//! schachtel as a CLAP plugin and standalone app (nih-plug). A thin adapter: host parameters,
//! MIDI and transport go into `schachtel-core`, nothing audible lives here.
//!
//! VST3 and AU are produced from the CLAP with clap-wrapper (P1); nih-plug's own VST3 export is
//! not used because its bindings are GPLv3.

use std::num::NonZeroU32;
use std::sync::Arc;

use nih_plug::prelude::*;
use schachtel_core::{Transport, NUM_PARAMS};

pub mod adapter;
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod editor;
mod editor_state;
mod fmt;
// Used by the webview editor (macOS/Windows); tested on every OS.
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
mod import_bridge;
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
mod page;
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
mod presets;
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
mod samples;
#[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
mod tuning_files;
pub mod viz;
#[rustfmt::skip]
mod params_gen;

pub use params_gen::SchachtelParams;

/// The plugin.
pub struct Schachtel {
    params: Arc<SchachtelParams>,
    core: adapter::Core,
    /// Output snapshot and meters for the editor (written only while it is open).
    viz: Arc<viz::VizTap>,
    sample_rate: f32,
    /// Last latency reported to the host (the FX Compressor's lookahead while it sits in the main rack, else `0`).
    last_latency: u32,
    /// Last `VizTap::routes_gen` synced into `core.synth`.
    last_routes_gen: u32,
    /// Preset audition note (requested from the editor through `viz`).
    audition: viz::Audition,
}

impl Default for Schachtel {
    fn default() -> Self {
        Self {
            params: Arc::new(SchachtelParams::default()),
            core: adapter::Core::new(),
            viz: Arc::default(),
            sample_rate: 48_000.0,
            last_latency: 0,
            last_routes_gen: 0,
            audition: viz::Audition::new(),
        }
    }
}

impl Schachtel {
    fn values(&self) -> [f32; NUM_PARAMS] {
        let mut v = [0.0; NUM_PARAMS];
        self.params.read_values(&mut v);
        v
    }
}

impl Plugin for Schachtel {
    const NAME: &'static str = "schachtel";
    const VENDOR: &'static str = "beatsexuell";
    const URL: &'static str = "https://github.com/Beatsex/schachtel";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];

    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    /// Web editor on macOS and Windows; elsewhere the host's generic parameter view.
    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            Some(Box::new(editor::WebEditor::new(
                self.params.clone(),
                self.viz.clone(),
                self.core.synth.table_loader(),
            )))
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            None
        }
    }

    fn initialize(
        &mut self,
        _layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        context: &mut impl InitContext<Self>,
    ) -> bool {
        // nih-plug calls this again after a state restore — on the audio thread if the host is
        // playing — so nothing here may block: tables are requested from the worker and install
        // at the start of a following block.
        if let Ok(blobs) = self.params.blobs.try_read() {
            self.core.request_tables(&blobs);
        }
        let values = self.values();
        self.sample_rate = buffer_config.sample_rate;
        self.viz.set_sample_rate(buffer_config.sample_rate);
        self.core.initialize(&values, buffer_config.sample_rate, buffer_config.max_buffer_size as usize);
        let lat = self.core.synth.latency_samples();
        self.last_latency = lat;
        context.set_latency_samples(lat);
        true
    }

    fn reset(&mut self) {
        self.core.synth.reset();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let rgen = self.viz.routes_gen();
        if rgen != self.last_routes_gen {
            if let Ok(blobs) = self.params.blobs.try_read() {
                // Routes + MSEG curves: `apply_blobs` is allocation-free (stack-only LUT bake).
                self.core.synth.apply_blobs(&blobs);
                self.last_routes_gen = rgen;
            }
        }
        let values = self.values();
        let t = context.transport();
        let transport = Transport {
            tempo_bpm: t.tempo.unwrap_or(120.0),
            beat_position: t.pos_beats(),
            playing: t.playing,
            time_sig: (
                t.time_sig_numerator.unwrap_or(4).clamp(1, 64) as u16,
                t.time_sig_denominator.unwrap_or(4).clamp(1, 64) as u16,
            ),
        };
        // Meters only while the editor is open (one relaxed load otherwise).
        let metering = self.viz.enabled();
        let started = metering.then(std::time::Instant::now);
        let channels = buffer.as_slice();
        if let [l, r, ..] = channels {
            self.core.synth.set_viz_enabled(metering);
            let levels = self.viz.levels_on();
            self.core.synth.set_meters(levels);
            let audition = self.audition.events(self.viz.take_audition(), l.len(), self.sample_rate);
            // Audition events sit at the block start, so they go ahead of the host's (later) events.
            let events = audition
                .into_iter()
                .flatten()
                .map(|b| (0u32, b))
                .chain(std::iter::from_fn(|| context.next_event()).filter_map(adapter::midi_from_event));
            self.core.process(&values, transport, events, l, r);
            let lat = self.core.synth.latency_samples();
            if lat != self.last_latency {
                self.last_latency = lat;
                context.set_latency_samples(lat);
            }
            if metering {
                let mut pts = [0u32; viz::CLOUD_POINTS];
                let mut bands = [0u8; schachtel_core::SPECTRUM_BANDS];
                for slot in 0..3 {
                    let (active, cap, n) = self.core.synth.granular_cloud(slot, &mut pts);
                    self.viz.write_grains(slot, active, cap, &pts[..n]);
                    let sp_active = self.core.synth.spectral_bands(slot, &mut bands);
                    self.viz.write_spectrum(slot, sp_active, &bands);
                }
            }
            if levels {
                let mut peaks = [0.0f32; viz::LEVELS];
                peaks[..schachtel_core::METER_CHANNELS].copy_from_slice(&self.core.synth.take_meter_peaks());
                peaks[viz::LEVELS - 1] = l.iter().chain(r.iter()).fold(0.0f32, |a, &x| a.max(x.abs()));
                self.viz.write_levels(&peaks);
            }
            self.viz.write(l);
            if let Some(t0) = started {
                let budget = l.len() as f32 / self.sample_rate;
                self.viz.write_meters(self.core.synth.active_voices(), t0.elapsed().as_secs_f32(), budget);
            }
        }
        ProcessStatus::KeepAlive
    }
}

impl ClapPlugin for Schachtel {
    const CLAP_ID: &'static str = "com.github.beatsex.schachtel";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Polyphonic wavetable synthesizer: 3 oscillators, sub and noise per voice");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] =
        &[ClapFeature::Instrument, ClapFeature::Synthesizer, ClapFeature::Stereo];
}

nih_export_clap!(Schachtel);

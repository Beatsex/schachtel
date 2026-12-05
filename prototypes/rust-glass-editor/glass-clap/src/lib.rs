//! PROTOTYPE — throwaway. A sine instrument with one host parameter (Level), whose editor is
//! the rust-glass panel. Tests: does the glass editor open, draw, take the mouse, record
//! automation and follow it, close and reopen cleanly inside a real DAW?

use std::any::Any;
use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use nih_plug::prelude::*;
use rust_glass_editor_prototype::embed::{self, Bridge, SIZE};
use rust_glass_editor_prototype::panel::Editor as Panel;

#[derive(Params)]
struct GlassParams {
    #[id = "level"]
    level: FloatParam,
}

struct GlassSpike {
    params: Arc<GlassParams>,
    /// Set by the host thread on parameter changes, read by the editor's frame.
    dirty: Arc<AtomicBool>,
    scale: Arc<AtomicU32>,
    rate: f32,
    phase: f32,
    freq: f32,
    note: Option<u8>,
    amp: f32,
}

impl Default for GlassSpike {
    fn default() -> Self {
        Self {
            params: Arc::new(GlassParams {
                level: FloatParam::new("Level", 0.8, FloatRange::Linear { min: 0.0, max: 1.0 })
                    .with_smoother(SmoothingStyle::Linear(20.0)),
            }),
            dirty: Arc::new(AtomicBool::new(true)),
            scale: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            rate: 48_000.0,
            phase: 0.0,
            freq: 220.0,
            note: None,
            amp: 0.0,
        }
    }
}

/// Host parameters ↔ panel: Level knob drags become begin/set/end gestures.
struct ParamBridge {
    params: Arc<GlassParams>,
    context: Arc<dyn GuiContext>,
    dirty: Arc<AtomicBool>,
    sent: f32,
    gesture: bool,
}

impl Bridge for ParamBridge {
    fn pull(&mut self, app: &mut Panel) -> bool {
        if !self.dirty.swap(false, Ordering::AcqRel) || self.gesture {
            return false;
        }
        let v = self.params.level.unmodulated_plain_value();
        self.sent = v;
        let changed = app.level != v;
        app.level = v;
        changed
    }

    fn push(&mut self, app: &Panel) {
        let setter = ParamSetter::new(&*self.context);
        let p = &self.params.level;
        let dragging = app.drag == Some("Level");
        if dragging && !self.gesture {
            setter.begin_set_parameter(p);
            self.gesture = true;
        }
        if app.level != self.sent {
            if !self.gesture {
                // Not a drag (double-click reset): one complete gesture.
                setter.begin_set_parameter(p);
                setter.set_parameter(p, app.level);
                setter.end_set_parameter(p);
            } else {
                setter.set_parameter(p, app.level);
            }
            self.sent = app.level;
        }
        if !dragging && self.gesture {
            setter.end_set_parameter(p);
            self.gesture = false;
        }
    }
}

struct GlassEditor {
    params: Arc<GlassParams>,
    dirty: Arc<AtomicBool>,
    scale: Arc<AtomicU32>,
}

struct Handle(baseview::WindowHandle);
// SAFETY: only used to close the window, which nih-plug does from the GUI thread that opened
// it (same as schachtel-plugin's EditorHandle).
unsafe impl Send for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl Editor for GlassEditor {
    fn spawn(&self, parent: ParentWindowHandle, context: Arc<dyn GuiContext>) -> Box<dyn Any + Send> {
        self.dirty.store(true, Ordering::Release);
        let bridge = ParamBridge {
            params: self.params.clone(),
            context,
            dirty: self.dirty.clone(),
            sent: f32::NAN,
            gesture: false,
        };
        let scale = if cfg!(target_os = "macos") {
            None
        } else {
            Some(f32::from_bits(self.scale.load(Ordering::Relaxed)) as f64)
        };
        Box::new(Handle(embed::open_parented(&parent, scale, Box::new(bridge))))
    }

    fn size(&self) -> (u32, u32) {
        let s = if cfg!(target_os = "macos") { 1.0 } else { f32::from_bits(self.scale.load(Ordering::Relaxed)) };
        ((SIZE.0 as f32 * s) as u32, (SIZE.1 as f32 * s) as u32)
    }

    fn set_scale_factor(&self, factor: f32) -> bool {
        self.scale.store(factor.to_bits(), Ordering::Relaxed);
        true
    }

    fn param_value_changed(&self, _id: &str, _normalized_value: f32) {
        self.dirty.store(true, Ordering::Release);
    }

    fn param_modulation_changed(&self, _id: &str, _modulation_offset: f32) {}

    fn param_values_changed(&self) {
        self.dirty.store(true, Ordering::Release);
    }
}

impl Plugin for GlassSpike {
    const NAME: &'static str = "schachtel glass spike";
    const VENDOR: &'static str = "beatsexuell";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = "0.0.0";
    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];
    const MIDI_INPUT: MidiConfig = MidiConfig::Basic;
    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        Some(Box::new(GlassEditor {
            params: self.params.clone(),
            dirty: self.dirty.clone(),
            scale: self.scale.clone(),
        }))
    }

    fn initialize(&mut self, _: &AudioIOLayout, config: &BufferConfig, _: &mut impl InitContext<Self>) -> bool {
        self.rate = config.sample_rate;
        true
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let mut next = context.next_event();
        for (i, mut frame) in buffer.iter_samples().enumerate() {
            while let Some(e) = next {
                if e.timing() as usize > i {
                    break;
                }
                match e {
                    NoteEvent::NoteOn { note, .. } => {
                        self.note = Some(note);
                        self.freq = util::midi_note_to_freq(note);
                    }
                    NoteEvent::NoteOff { note, .. } if self.note == Some(note) => self.note = None,
                    _ => {}
                }
                next = context.next_event();
            }
            let target = if self.note.is_some() { 1.0 } else { 0.0 };
            self.amp += (target - self.amp) * 0.002;
            let level = self.params.level.smoothed.next();
            let s = (self.phase * TAU).sin() * self.amp * level * 0.3;
            self.phase = (self.phase + self.freq / self.rate).fract();
            for out in frame.iter_mut() {
                *out = s;
            }
        }
        ProcessStatus::Normal
    }
}

impl ClapPlugin for GlassSpike {
    const CLAP_ID: &'static str = "com.github.beatsex.schachtel.glass-spike";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("PROTOTYPE: rust-glass editor spike");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] =
        &[ClapFeature::Instrument, ClapFeature::Synthesizer, ClapFeature::Stereo];
}

nih_export_clap!(GlassSpike);

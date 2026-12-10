//! Offline rendering of a [`Patch`] + note list through the real engine, deterministic and
//! faster than real time. Used by golden tests and the `schachtel-render` CLI.

use std::path::Path;

use schachtel_core::{Clock, InternalClock, Patch, Pid, Synth, TableRef};
use serde::{Deserialize, Serialize};

/// One note of a note list.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Start time in seconds.
    pub t: f64,
    /// MIDI note 0..127.
    pub note: u8,
    /// Velocity 1..127.
    #[serde(default = "default_vel")]
    pub vel: u8,
    /// Duration in seconds.
    pub dur: f64,
    /// MIDI channel 0..15.
    #[serde(default)]
    pub ch: u8,
}

fn default_vel() -> u8 {
    100
}

/// Render settings.
#[derive(Clone, Copy, Debug)]
pub struct RenderOptions {
    /// Sample rate in Hz.
    pub sample_rate: f32,
    /// Host block size in samples (the plugin path must use the same to be bit-identical).
    pub block_size: usize,
    /// Total length in seconds (`None` = last note end + 1 s).
    pub length: Option<f64>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self { sample_rate: 48_000.0, block_size: 128, length: None }
    }
}

/// Raw MIDI events at absolute sample positions, sorted by time (note-offs before note-ons at the
/// same sample so repeated notes retrigger cleanly).
pub fn note_events(notes: &[Note], sample_rate: f32) -> Vec<(usize, [u8; 3])> {
    let mut ev = Vec::with_capacity(notes.len() * 2);
    for n in notes {
        let on = (n.t.max(0.0) * sample_rate as f64).round() as usize;
        let off = ((n.t + n.dur).max(0.0) * sample_rate as f64).round() as usize;
        let ch = n.ch & 0x0F;
        ev.push((on, 1u8, [0x90 | ch, n.note & 0x7F, n.vel.clamp(1, 127)]));
        ev.push((off.max(on), 0u8, [0x80 | ch, n.note & 0x7F, 0]));
    }
    ev.sort_by_key(|(t, order, _)| (*t, *order));
    ev.into_iter().map(|(t, _, b)| (t, b)).collect()
}

/// Load the patch's tables and samples (blocking) and parameters into a synth prepared for `opts`.
pub fn prepare_synth(patch: &Patch, opts: &RenderOptions) -> Result<Synth, String> {
    let mut synth = Synth::new();
    synth.set_offline(true);
    let loader = synth.table_loader();
    for (slot, src) in patch.blobs.wavetables.iter().enumerate() {
        if *src != TableRef::default() {
            loader.load_blocking(slot, src.clone()).map_err(|e| format!("osc {}: {e}", slot + 1))?;
        }
    }
    for (slot, path) in patch.blobs.samples.iter().enumerate() {
        if path.is_some() {
            loader.load_sample_blocking(slot, path.clone()).map_err(|e| format!("osc {} sample: {e}", slot + 1))?;
        }
    }
    if patch.blobs.noise_sample.is_some() {
        loader
            .load_sample_blocking(schachtel_core::tables::NOISE_SLOT, patch.blobs.noise_sample.clone())
            .map_err(|e| format!("noise sample: {e}"))?;
    }
    synth.apply_patch_params(patch);
    // prepare() resets voices and snaps smoothers to the patch values.
    synth.prepare(opts.sample_rate, opts.block_size);
    synth.install_pending_tables();
    Ok(synth)
}

/// Render `patch` playing `notes`. Returns (left, right).
pub fn render(patch: &Patch, notes: &[Note], opts: &RenderOptions) -> Result<(Vec<f32>, Vec<f32>), String> {
    let mut synth = prepare_synth(patch, opts)?;
    let sr = opts.sample_rate;
    let end = notes.iter().map(|n| n.t + n.dur).fold(0.0f64, f64::max);
    let total = (opts.length.unwrap_or(end + 1.0) * sr as f64).round() as usize;
    let events = note_events(notes, sr);
    let mut l = vec![0.0f32; total];
    let mut r = vec![0.0f32; total];
    let mut clock = InternalClock::default();
    let mut ei = 0;
    let mut start = 0;
    let block = opts.block_size.max(1);
    while start < total {
        let stop = (start + block).min(total);
        while ei < events.len() && events[ei].0 < stop {
            let (t, b) = events[ei];
            synth.queue_midi(t.saturating_sub(start) as u32, b);
            ei += 1;
        }
        synth.set_transport(clock.transport());
        synth.process(&mut l[start..stop], &mut r[start..stop]);
        clock.advance(stop - start, sr);
        start = stop;
    }
    Ok((l, r))
}

/// Write a stereo WAV (16-bit int or 32-bit float).
pub fn write_wav(path: &Path, l: &[f32], r: &[f32], sample_rate: u32, float: bool) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample: if float { 32 } else { 16 },
        sample_format: if float { hound::SampleFormat::Float } else { hound::SampleFormat::Int },
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for (a, b) in l.iter().zip(r) {
        for v in [a, b] {
            if float {
                w.write_sample(*v).map_err(|e| e.to_string())?;
            } else {
                w.write_sample((v.clamp(-1.0, 1.0) * 32767.0).round() as i16).map_err(|e| e.to_string())?;
            }
        }
    }
    w.finalize().map_err(|e| e.to_string())
}

/// Read a stereo WAV written by [`write_wav`] as f32.
pub fn read_wav(path: &Path) -> Result<(Vec<f32>, Vec<f32>, u32), String> {
    let mut rd = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = rd.spec();
    let data: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => rd.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            rd.samples::<i32>().map(|s| s.map(|v| v as f32 / 32767.0)).collect::<Result<_, _>>()
        }
    }
    .map_err(|e| e.to_string())?;
    let ch = spec.channels.max(1) as usize;
    let l = data.iter().step_by(ch).copied().collect();
    let r = data.iter().skip(ch.min(2) - 1).step_by(ch).copied().collect();
    Ok((l, r, spec.sample_rate))
}

/// Peak absolute sample of both channels.
pub fn peak(l: &[f32], r: &[f32]) -> f32 {
    l.iter().chain(r).fold(0.0f32, |m, v| m.max(v.abs()))
}

/// The patch of the golden render test (uses every M1 source); also used by the plugin's
/// bit-identity test.
pub fn golden_patch() -> Patch {
    let mut p = Patch::default();
    p.meta.name = "Golden chord".into();
    for (pid, v) in [
        (Pid::Gain, 0.3),
        (Pid::Osc1Pos, 0.5),
        (Pid::Osc1Unison, 3.0),
        (Pid::Osc1Detune, 12.0),
        (Pid::Osc2On, 1.0),
        (Pid::Osc2Pos, 0.9),
        (Pid::Osc2Oct, -1.0),
        (Pid::Osc2Level, 0.3),
        (Pid::Osc2Pan, -0.4),
        (Pid::SubOn, 1.0),
        (Pid::SubShape, 1.0),
        (Pid::SubLevel, 0.3),
        (Pid::NoiseOn, 1.0),
        (Pid::NoiseColor, 1.0),
        (Pid::NoiseLevel, 0.05),
        (Pid::AmpRelease, 0.15),
    ] {
        p.set(pid, v);
    }
    p
}

/// C major across C3–C6 (10 notes), held 0.8 s.
pub fn golden_chord() -> Vec<Note> {
    [48u8, 52, 55, 60, 64, 67, 72, 76, 79, 84]
        .iter()
        .map(|&note| Note { t: 0.0, note, vel: 100, dur: 0.8, ch: 0 })
        .collect()
}

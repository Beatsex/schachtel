//! The oscillator engine trait. Engines hold per-voice state for all voices (structure of arrays)
//! and are dispatched statically through [`crate::OscEngine`].

use schachtel_dsp::interp::InterpMode;

/// Control-rate inputs for one voice of one oscillator for one control block (≤ 32 samples).
#[derive(Clone, Copy, Debug)]
pub struct ModFrame {
    /// Oscillator base frequency in Hz (note + octave/semi/fine + bend) at the start and end of
    /// the block; the phase increment ramps linearly in between (zipper-free bends).
    pub freq_hz: [f32; 2],
    /// Linear output gain at the start and end of the block (ramped per sample).
    pub level: [f32; 2],
    /// Pan -1 (left) .. 1 (right).
    pub pan: f32,
    /// Wavetable position 0..1 at the start and end of the block.
    pub position: [f32; 2],
    /// Unison voices 1..=16.
    pub unison: u8,
    /// Unison detune: outermost voices are ± this many cents.
    pub detune_cents: f32,
    /// Unison stereo width 0..1.
    pub width: f32,
    /// Interpolation quality.
    pub interp: InterpMode,
    /// Peak extra instantaneous frequency in Hz caused by FM/PM this block (0 = none); engines
    /// band-limit for `freq + fm_hz`.
    pub fm_hz: f32,
}

/// Interface every oscillator engine implements.
pub trait Engine {
    /// Allocate everything the engine needs; never allocate in `process`.
    fn prepare(&mut self, sample_rate: f32, max_block: usize);
    /// Start `voice` on `note` (0..127) with `velocity` 0..1; `seed` drives random start phases.
    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32);
    /// Release `voice` (engines without release behaviour ignore this).
    fn note_off(&mut self, voice: usize);
    /// Add one control block of `voice` into `out` (stereo, equal lengths ≤ 32 samples).
    /// `pm`: per-sample phase modulation in radians (`None` = no FM, fast path).
    /// `mono`: if given, overwritten with the block's mono signal before level and pan (what this
    /// oscillator feeds into FM/PM/AM routes as a modulator).
    fn process(
        &mut self,
        voice: usize,
        out: [&mut [f32]; 2],
        mods: &ModFrame,
        pm: Option<&[f32]>,
        mono: Option<&mut [f32]>,
    );
    /// Advance every phase of `voice` by `radians` (carries an FM-mode phase offset over into the
    /// oscillator when the modulation stops, so it doesn't jump back). Engines without a phase
    /// ignore it.
    fn shift_phase(&mut self, voice: usize, radians: f64);
    /// Clear all voice state.
    fn reset(&mut self);
}

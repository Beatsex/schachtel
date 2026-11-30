//! Static dispatch over oscillator engines. Only engines that work are listed; M2+ adds
//! Granular, Spectral, Stretch and Sampler variants.

use crate::engine::{Engine, ModFrame};
use crate::wavetable::WavetableEngine;

/// An oscillator slot's engine. Matched once per block, never per sample.
pub enum OscEngine {
    /// Band-limited wavetable oscillator.
    Wavetable(WavetableEngine),
}

impl OscEngine {
    /// The wavetable engine of this slot. Only wavetable slots are FM/PM carriers with a
    /// per-sample path; when other engines arrive this returns `Option`.
    pub fn wavetable_mut(&mut self) -> &mut WavetableEngine {
        match self {
            OscEngine::Wavetable(e) => e,
        }
    }

    /// Read-only access to the wavetable engine (see [`wavetable_mut`](Self::wavetable_mut)).
    pub fn wavetable_ref(&self) -> &WavetableEngine {
        match self {
            OscEngine::Wavetable(e) => e,
        }
    }
}

impl Engine for OscEngine {
    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        match self {
            OscEngine::Wavetable(e) => e.prepare(sample_rate, max_block),
        }
    }

    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32) {
        match self {
            OscEngine::Wavetable(e) => e.note_on(voice, note, velocity, seed),
        }
    }

    fn note_off(&mut self, voice: usize) {
        match self {
            OscEngine::Wavetable(e) => e.note_off(voice),
        }
    }

    #[inline]
    fn process(
        &mut self,
        voice: usize,
        out: [&mut [f32]; 2],
        mods: &ModFrame,
        pm: Option<&[f32]>,
        mono: Option<&mut [f32]>,
    ) {
        match self {
            OscEngine::Wavetable(e) => e.process(voice, out, mods, pm, mono),
        }
    }

    fn shift_phase(&mut self, voice: usize, radians: f64) {
        match self {
            OscEngine::Wavetable(e) => e.shift_phase(voice, radians),
        }
    }

    fn reset(&mut self) {
        match self {
            OscEngine::Wavetable(e) => e.reset(),
        }
    }
}

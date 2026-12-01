//! An oscillator slot: one preallocated instance of every engine it can run, so switching the
//! engine type never allocates. The type is taken per voice at note-on: notes already sounding
//! keep their engine when the slot's type changes (no cut, no click), new notes use the new one.
//! Dispatch is a match once per block, never per sample.

use std::sync::Arc;

use schachtel_dsp::wavetable::Wavetable;
use schachtel_dsp::MAX_VOICES;

use crate::engine::{Engine, ModFrame};
use crate::sampler::{SampleMap, SamplerEngine, SamplerVoice};
use crate::wavetable::{WavetableEngine, WtVoice};

/// Engine type of an osc slot. Order = registry option order (`oscN_type`); append only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OscKind {
    /// Band-limited wavetable oscillator (FM/PM carrier).
    #[default]
    Wavetable,
    /// Sample playback (no phase: as a carrier it only takes AM).
    Sampler,
}

impl OscKind {
    /// From the registry's option index.
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => OscKind::Sampler,
            _ => OscKind::Wavetable,
        }
    }
}

/// Engine state of one voice in a slot (both engines), for render-twice-and-crossfade.
#[derive(Clone, Copy)]
pub struct OscVoiceState {
    wt: WtVoice,
    smp: SamplerVoice,
}

/// An oscillator slot.
pub struct OscEngine {
    kind: OscKind,
    voice_kind: [OscKind; MAX_VOICES],
    wt: WavetableEngine,
    smp: SamplerEngine,
}

impl OscEngine {
    /// Slot with `table` for the wavetable engine and `samples` for the sampler.
    pub fn new(table: Arc<Wavetable>, samples: Arc<SampleMap>) -> Self {
        Self {
            kind: OscKind::Wavetable,
            voice_kind: [OscKind::Wavetable; MAX_VOICES],
            wt: WavetableEngine::new(table),
            smp: SamplerEngine::new(samples),
        }
    }

    /// Engine type for the following notes.
    pub fn set_kind(&mut self, kind: OscKind) {
        self.kind = kind;
    }

    /// Engine type new notes get.
    pub fn kind(&self) -> OscKind {
        self.kind
    }

    /// Engine type `voice` plays with (fixed at its note-on).
    #[inline]
    pub fn voice_kind(&self, voice: usize) -> OscKind {
        self.voice_kind.get(voice).copied().unwrap_or_default()
    }

    /// The wavetable engine (FM/PM carrier with a per-sample path).
    pub fn wavetable_mut(&mut self) -> &mut WavetableEngine {
        &mut self.wt
    }

    /// Read-only access to the wavetable engine.
    pub fn wavetable_ref(&self) -> &WavetableEngine {
        &self.wt
    }

    /// The sampler engine.
    pub fn sampler_mut(&mut self) -> &mut SamplerEngine {
        &mut self.smp
    }

    /// Read-only access to the sampler engine.
    pub fn sampler_ref(&self) -> &SamplerEngine {
        &self.smp
    }

    /// Both engines at once (split borrow).
    pub fn parts_mut(&mut self) -> (&mut WavetableEngine, &mut SamplerEngine) {
        (&mut self.wt, &mut self.smp)
    }

    /// Snapshot of `voice` in every engine.
    pub fn voice_state(&self, voice: usize) -> OscVoiceState {
        OscVoiceState { wt: self.wt.voice_state(voice), smp: self.smp.voice_state(voice) }
    }

    /// Restore a [`voice_state`](Self::voice_state) snapshot.
    pub fn set_voice_state(&mut self, voice: usize, st: OscVoiceState) {
        self.wt.set_voice_state(voice, st.wt);
        self.smp.set_voice_state(voice, st.smp);
    }
}

impl Engine for OscEngine {
    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        self.wt.prepare(sample_rate, max_block);
        self.smp.prepare(sample_rate, max_block);
    }

    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32) {
        if let Some(k) = self.voice_kind.get_mut(voice) {
            *k = self.kind;
        }
        match self.voice_kind(voice) {
            OscKind::Wavetable => {
                self.smp.stop_voice(voice);
                self.wt.note_on(voice, note, velocity, seed);
            }
            OscKind::Sampler => self.smp.note_on(voice, note, velocity, seed),
        }
    }

    fn note_off(&mut self, voice: usize) {
        match self.voice_kind(voice) {
            OscKind::Wavetable => self.wt.note_off(voice),
            OscKind::Sampler => self.smp.note_off(voice),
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
        match self.voice_kind(voice) {
            OscKind::Wavetable => self.wt.process(voice, out, mods, pm, mono),
            OscKind::Sampler => self.smp.process(voice, out, mods, pm, mono),
        }
    }

    fn shift_phase(&mut self, voice: usize, radians: f64) {
        match self.voice_kind(voice) {
            OscKind::Wavetable => self.wt.shift_phase(voice, radians),
            OscKind::Sampler => self.smp.shift_phase(voice, radians),
        }
    }

    fn reset(&mut self) {
        self.wt.reset();
        self.smp.reset();
    }
}

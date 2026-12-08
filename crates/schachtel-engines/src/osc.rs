//! An oscillator slot: one preallocated instance of every engine it can run, so switching the
//! engine type never allocates. The type is taken per voice at note-on: notes already sounding
//! keep their engine when the slot's type changes (no cut, no click), new notes use the new one.
//! Dispatch is a match once per block, never per sample.

use std::sync::Arc;

use schachtel_dsp::wavetable::Wavetable;
use schachtel_dsp::MAX_VOICES;

use crate::engine::{Engine, ModFrame};
use crate::granular::GranularEngine;
use crate::sampler::{SampleMap, SamplerEngine, SamplerVoice};
use crate::spectral::SpectralEngine;
use crate::stretch::StretchEngine;
use crate::wavetable::{WavetableEngine, WtVoice};

/// Engine type of an osc slot. Order = registry option order (`oscN_type`); append only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OscKind {
    /// Band-limited wavetable oscillator (FM/PM carrier).
    #[default]
    Wavetable,
    /// Sample playback (no phase: as a carrier it only takes AM).
    Sampler,
    /// Granular cloud synthesis over sample or wavetable (no phase: AM carrier only).
    Granular,
    /// STFT spectral phase-vocoder synthesis over sample or wavetable (no phase: AM carrier only).
    Spectral,
    /// Clean-room PaulStretch extreme time-stretch engine over sample or wavetable (AM carrier only).
    Stretch,
}

impl OscKind {
    /// From the registry's option index.
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => OscKind::Sampler,
            2 => OscKind::Granular,
            3 => OscKind::Spectral,
            4 => OscKind::Stretch,
            _ => OscKind::Wavetable,
        }
    }

    /// Whether this engine has a single carrier phase (supports PM/FM/hard sync).
    #[inline]
    pub fn has_phase(self) -> bool {
        matches!(self, OscKind::Wavetable)
    }
}

/// Engine state of one voice in a slot, for render-twice-and-crossfade on 2× oversampling entry.
/// Granular, Spectral and Stretch snapshots live preallocated inside their engines so this stays tiny.
#[derive(Clone, Copy)]
pub struct OscVoiceState {
    wt: WtVoice,
    smp: SamplerVoice,
    has_gr: bool,
    has_sp: bool,
    has_st: bool,
}

/// An oscillator slot.
pub struct OscEngine {
    kind: OscKind,
    voice_kind: [OscKind; MAX_VOICES],
    // Boxed: the five engines inline made a slot ~57 KB, and three slots plus their temporaries
    // overflowed the small stack a host may give the thread that creates the plugin.
    wt: Box<WavetableEngine>,
    smp: Box<SamplerEngine>,
    gr: Box<GranularEngine>,
    sp: Box<SpectralEngine>,
    st: Box<StretchEngine>,
}

impl OscEngine {
    /// Slot with `table` for wavetable/granular/spectral/stretch and `samples` for sampler/granular/spectral/stretch.
    pub fn new(table: Arc<Wavetable>, samples: Arc<SampleMap>) -> Self {
        Self {
            kind: OscKind::Wavetable,
            voice_kind: [OscKind::Wavetable; MAX_VOICES],
            wt: Box::new(WavetableEngine::new(table.clone())),
            smp: Box::new(SamplerEngine::new(samples.clone())),
            gr: Box::new(GranularEngine::new(table.clone(), samples.clone())),
            sp: Box::new(SpectralEngine::new(table.clone(), samples.clone())),
            st: Box::new(StretchEngine::new(table, samples)),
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

    /// The granular engine.
    pub fn granular_mut(&mut self) -> &mut GranularEngine {
        &mut self.gr
    }

    /// Read-only access to the granular engine.
    pub fn granular_ref(&self) -> &GranularEngine {
        &self.gr
    }

    /// The spectral engine.
    pub fn spectral_mut(&mut self) -> &mut SpectralEngine {
        &mut self.sp
    }

    /// Read-only access to the spectral engine.
    pub fn spectral_ref(&self) -> &SpectralEngine {
        &self.sp
    }

    /// The PaulStretch engine.
    pub fn stretch_mut(&mut self) -> &mut StretchEngine {
        &mut self.st
    }

    /// Read-only access to the PaulStretch engine.
    pub fn stretch_ref(&self) -> &StretchEngine {
        &self.st
    }

    /// All engines at once (split borrow).
    pub fn parts_mut(
        &mut self,
    ) -> (&mut WavetableEngine, &mut SamplerEngine, &mut GranularEngine, &mut SpectralEngine, &mut StretchEngine) {
        (&mut self.wt, &mut self.smp, &mut self.gr, &mut self.sp, &mut self.st)
    }

    /// Stop non-wavetable voice state when a voice finishes its amp envelope.
    pub fn stop_voice(&mut self, voice: usize) {
        self.smp.stop_voice(voice);
        self.gr.stop_voice(voice);
        self.sp.stop_voice(voice);
        self.st.stop_voice(voice);
    }

    /// Save snapshot of `voice` in every engine (granular, spectral & stretch use preallocated snapshots).
    pub fn save_voice_state(&mut self, voice: usize) -> OscVoiceState {
        let vk = self.voice_kind(voice);
        let has_gr = vk == OscKind::Granular;
        let has_sp = vk == OscKind::Spectral;
        let has_st = vk == OscKind::Stretch;
        if has_gr {
            self.gr.save_voice_state(voice);
        }
        if has_sp {
            self.sp.save_voice_state(voice);
        }
        if has_st {
            self.st.save_voice_state(voice);
        }
        OscVoiceState { wt: self.wt.voice_state(voice), smp: self.smp.voice_state(voice), has_gr, has_sp, has_st }
    }

    /// Restore a [`save_voice_state`](Self::save_voice_state) snapshot.
    pub fn restore_voice_state(&mut self, voice: usize, st: OscVoiceState) {
        self.wt.set_voice_state(voice, st.wt);
        self.smp.set_voice_state(voice, st.smp);
        if st.has_gr {
            self.gr.restore_voice_state();
        }
        if st.has_sp {
            self.sp.restore_voice_state();
        }
        if st.has_st {
            self.st.restore_voice_state();
        }
    }
}

impl Engine for OscEngine {
    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        self.wt.prepare(sample_rate, max_block);
        self.smp.prepare(sample_rate, max_block);
        self.gr.prepare(sample_rate, max_block);
        self.sp.prepare(sample_rate, max_block);
        self.st.prepare(sample_rate, max_block);
    }

    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32) {
        if let Some(k) = self.voice_kind.get_mut(voice) {
            *k = self.kind;
        }
        match self.voice_kind(voice) {
            OscKind::Wavetable => {
                self.smp.stop_voice(voice);
                self.gr.stop_voice(voice);
                self.sp.stop_voice(voice);
                self.st.stop_voice(voice);
                self.wt.note_on(voice, note, velocity, seed);
            }
            OscKind::Sampler => {
                self.gr.stop_voice(voice);
                self.sp.stop_voice(voice);
                self.st.stop_voice(voice);
                self.smp.note_on(voice, note, velocity, seed);
            }
            OscKind::Granular => {
                self.smp.stop_voice(voice);
                self.sp.stop_voice(voice);
                self.st.stop_voice(voice);
                self.gr.note_on(voice, note, velocity, seed);
            }
            OscKind::Spectral => {
                self.smp.stop_voice(voice);
                self.gr.stop_voice(voice);
                self.st.stop_voice(voice);
                self.sp.note_on(voice, note, velocity, seed);
            }
            OscKind::Stretch => {
                self.smp.stop_voice(voice);
                self.gr.stop_voice(voice);
                self.sp.stop_voice(voice);
                self.st.note_on(voice, note, velocity, seed);
            }
        }
    }

    fn note_off(&mut self, voice: usize) {
        match self.voice_kind(voice) {
            OscKind::Wavetable => self.wt.note_off(voice),
            OscKind::Sampler => self.smp.note_off(voice),
            OscKind::Granular => self.gr.note_off(voice),
            OscKind::Spectral => self.sp.note_off(voice),
            OscKind::Stretch => self.st.note_off(voice),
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
            OscKind::Granular => self.gr.process(voice, out, mods, pm, mono),
            OscKind::Spectral => self.sp.process(voice, out, mods, pm, mono),
            OscKind::Stretch => self.st.process(voice, out, mods, pm, mono),
        }
    }

    fn shift_phase(&mut self, voice: usize, radians: f64) {
        match self.voice_kind(voice) {
            OscKind::Wavetable => self.wt.shift_phase(voice, radians),
            OscKind::Sampler => self.smp.shift_phase(voice, radians),
            OscKind::Granular => self.gr.shift_phase(voice, radians),
            OscKind::Spectral => self.sp.shift_phase(voice, radians),
            OscKind::Stretch => self.st.shift_phase(voice, radians),
        }
    }

    fn reset(&mut self) {
        self.wt.reset();
        self.smp.reset();
        self.gr.reset();
        self.sp.reset();
        self.st.reset();
    }
}

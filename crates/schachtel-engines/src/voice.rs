//! Voice allocator: 16 voices, retrigger on repeated notes, oldest-note stealing (released voices
//! first). The synth fades a stolen voice out (~2 ms) before starting the pending note on it.

use schachtel_dsp::MAX_VOICES;

/// Allocation state of a voice.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum VoiceState {
    /// Not sounding.
    Free,
    /// Key held (or sustained by the pedal).
    Held,
    /// In release.
    Released,
    /// Fading out before a pending note starts on it.
    Stealing,
}

/// A note waiting for a stolen voice to finish fading.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PendingNote {
    /// MIDI channel 0..15.
    pub channel: u8,
    /// Note 0..127.
    pub note: u8,
    /// Velocity 0..1.
    pub velocity: f32,
    /// The key was released before the note could start.
    pub released: bool,
    /// The key was released while the sustain pedal was down: the pedal holds the note.
    pub sustained: bool,
}

/// Bookkeeping for one voice.
#[derive(Copy, Clone, Debug)]
pub struct VoiceInfo {
    /// Allocation state.
    pub state: VoiceState,
    /// MIDI channel 0..15.
    pub channel: u8,
    /// Note 0..127.
    pub note: u8,
    /// Velocity 0..1.
    pub velocity: f32,
    /// Start order (higher = newer).
    pub age: u64,
    /// Key is up but the sustain pedal holds the note.
    pub sustained: bool,
    /// Note to start once the steal fade is done.
    pub pending: Option<PendingNote>,
}

impl Default for VoiceInfo {
    fn default() -> Self {
        Self { state: VoiceState::Free, channel: 0, note: 0, velocity: 0.0, age: 0, sustained: false, pending: None }
    }
}

/// Voicing mode (`voice_mode` registry enum).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum VoiceMode {
    /// Polyphonic up to `voice_limit` (1..=16) voices.
    #[default]
    Poly = 0,
    /// Monophonic (voice 0), retriggers envelopes on every note-on, last-note priority stack.
    Mono = 1,
    /// Monophonic legato (voice 0), overlapping notes glide without retriggering envelopes.
    Legato = 2,
}

impl VoiceMode {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Mono,
            2 => Self::Legato,
            _ => Self::Poly,
        }
    }

    /// True if monophonic (`Mono` or `Legato`).
    #[inline]
    pub const fn is_mono(self) -> bool {
        !matches!(self, Self::Poly)
    }
}

/// What the synth has to do for a note-on.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NoteOnResult {
    /// Start a fresh voice.
    Start(usize),
    /// Same note (or mono retrigger) already sounding on this voice: restart envelopes from current level.
    Retrigger(usize),
    /// Overlapping note in Legato mode: glide to the new pitch without restarting envelopes/phases.
    Legato(usize),
    /// Voice is being stolen; fade it out, then call [`VoiceAllocator::finish_steal`].
    Steal(usize),
}

/// What the synth has to do for a note-off (supports mono note-stack return).
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum NoteOffAction {
    /// Nothing to release (sustained by pedal, or released key wasn't the active mono note).
    None,
    /// Release the voice's envelopes.
    Release(usize),
    /// In Mono/Legato mode, another held key remains on the stack: glide back to it.
    ReturnTo { voice: usize, channel: u8, note: u8, velocity: f32, retrigger: bool },
}

const MONO_STACK_CAP: usize = 32;

/// Fixed-size voice allocator (no allocation).
#[derive(Clone, Debug)]
pub struct VoiceAllocator {
    voices: [VoiceInfo; MAX_VOICES],
    counter: u64,
    mode: VoiceMode,
    limit: usize,
    mono_stack: [(u8, u8, f32); MONO_STACK_CAP],
    mono_len: usize,
}

impl Default for VoiceAllocator {
    fn default() -> Self {
        Self {
            voices: [VoiceInfo::default(); MAX_VOICES],
            counter: 0,
            mode: VoiceMode::Poly,
            limit: MAX_VOICES,
            mono_stack: [(0, 0, 0.0); MONO_STACK_CAP],
            mono_len: 0,
        }
    }
}

impl VoiceAllocator {
    /// Current voicing mode.
    #[inline]
    pub fn mode(&self) -> VoiceMode {
        self.mode
    }

    /// Current polyphonic voice limit (`1..=MAX_VOICES`).
    #[inline]
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Set voicing mode; fades out voices `1..` when switching into Mono/Legato.
    pub fn set_mode(&mut self, mode: VoiceMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.mono_len = 0;
        if mode.is_mono() {
            for v in self.voices.iter_mut().skip(1) {
                if v.state != VoiceState::Free {
                    v.state = VoiceState::Stealing;
                    v.pending = None;
                    v.sustained = false;
                }
            }
        }
    }

    /// Set maximum active voice count (`1..=MAX_VOICES`); fades out voices above `limit`.
    pub fn set_limit(&mut self, limit: usize) {
        let clamped = limit.clamp(1, MAX_VOICES);
        if self.limit == clamped {
            return;
        }
        self.limit = clamped;
        for v in self.voices.iter_mut().skip(clamped) {
            if v.state != VoiceState::Free {
                v.state = VoiceState::Stealing;
                v.pending = None;
                v.sustained = false;
            }
        }
    }

    /// Voice bookkeeping (read-only).
    pub fn voices(&self) -> &[VoiceInfo; MAX_VOICES] {
        &self.voices
    }

    /// Voice `v`.
    pub fn voice(&self, v: usize) -> &VoiceInfo {
        &self.voices[v.min(MAX_VOICES - 1)]
    }

    /// Whether any voice is not free.
    pub fn any_active(&self) -> bool {
        self.voices.iter().any(|v| v.state != VoiceState::Free)
    }

    /// True if at least one voice is currently held (useful for Legato glide trigger).
    pub fn any_held(&self) -> bool {
        self.voices.iter().any(|v| v.state == VoiceState::Held)
    }

    fn next_age(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn push_mono(&mut self, channel: u8, note: u8, velocity: f32) {
        // Remove any duplicate of (channel, note) first.
        self.remove_mono(channel, note);
        if self.mono_len >= MONO_STACK_CAP {
            self.mono_stack.copy_within(1..MONO_STACK_CAP, 0);
            self.mono_len = MONO_STACK_CAP - 1;
        }
        self.mono_stack[self.mono_len] = (channel, note, velocity);
        self.mono_len += 1;
    }

    fn remove_mono(&mut self, channel: u8, note: u8) -> bool {
        if let Some(pos) = self.mono_stack[..self.mono_len].iter().position(|&(c, n, _)| c == channel && n == note) {
            self.mono_stack.copy_within(pos + 1..self.mono_len, pos);
            self.mono_len -= 1;
            true
        } else {
            false
        }
    }

    /// Allocate a voice for a note-on.
    pub fn note_on(&mut self, channel: u8, note: u8, velocity: f32) -> NoteOnResult {
        let age = self.next_age();
        if self.mode.is_mono() {
            self.push_mono(channel, note, velocity);
            let v = &mut self.voices[0];
            let was_held = v.state == VoiceState::Held;
            let was_free = v.state == VoiceState::Free;
            v.state = VoiceState::Held;
            v.channel = channel;
            v.note = note;
            v.velocity = velocity;
            v.age = age;
            v.sustained = false;
            v.pending = None;
            return if was_free {
                NoteOnResult::Start(0)
            } else if was_held && self.mode == VoiceMode::Legato {
                NoteOnResult::Legato(0)
            } else {
                NoteOnResult::Retrigger(0)
            };
        }

        let lim = self.limit.clamp(1, MAX_VOICES);
        // Same key already sounding: retrigger in place.
        if let Some(i) = self.voices[..lim].iter().position(|v| {
            matches!(v.state, VoiceState::Held | VoiceState::Released) && v.channel == channel && v.note == note
        }) {
            let v = &mut self.voices[i];
            v.state = VoiceState::Held;
            v.velocity = velocity;
            v.age = age;
            v.sustained = false;
            return NoteOnResult::Retrigger(i);
        }
        if let Some(i) = self.voices[..lim].iter().position(|v| v.state == VoiceState::Free) {
            self.voices[i] =
                VoiceInfo { state: VoiceState::Held, channel, note, velocity, age, sustained: false, pending: None };
            return NoteOnResult::Start(i);
        }
        // Steal: oldest released voice, else oldest held, else replace the oldest pending note.
        let pick = |state: VoiceState, voices: &[VoiceInfo]| {
            voices.iter().enumerate().filter(|(_, v)| v.state == state).min_by_key(|(_, v)| v.age).map(|(i, _)| i)
        };
        let i = pick(VoiceState::Released, &self.voices[..lim])
            .or_else(|| pick(VoiceState::Held, &self.voices[..lim]))
            .or_else(|| pick(VoiceState::Stealing, &self.voices[..lim]))
            .unwrap_or(0);
        let v = &mut self.voices[i];
        v.state = VoiceState::Stealing;
        v.age = age;
        v.pending = Some(PendingNote { channel, note, velocity, released: false, sustained: false });
        NoteOnResult::Steal(i)
    }

    /// Note-on in MPE mode: one note per channel. A different note still sounding on `channel`
    /// (held or releasing) gives up the channel: it fades out (~2 ms) while the new note starts on
    /// a free voice, or, with no voice free, it is the voice that gets stolen.
    pub fn note_on_exclusive(&mut self, channel: u8, note: u8, velocity: f32) -> NoteOnResult {
        if self.mode.is_mono() {
            return self.note_on(channel, note, velocity);
        }
        let lim = self.limit.clamp(1, MAX_VOICES);
        // A note for this channel is still waiting for a steal fade: the new note replaces it, so
        // the channel never ends up with two notes.
        if let Some(i) = self.voices[..lim]
            .iter()
            .position(|v| v.state == VoiceState::Stealing && v.pending.is_some_and(|p| p.channel == channel))
        {
            let age = self.next_age();
            let v = &mut self.voices[i];
            v.age = age;
            v.pending = Some(PendingNote { channel, note, velocity, released: false, sustained: false });
            return NoteOnResult::Steal(i);
        }
        let owner = self.voices[..lim].iter().position(|v| {
            matches!(v.state, VoiceState::Held | VoiceState::Released) && v.channel == channel && v.note != note
        });
        let Some(i) = owner else { return self.note_on(channel, note, velocity) };
        let any_free = self.voices[..lim].iter().any(|v| v.state == VoiceState::Free);
        let age = self.next_age();
        let v = &mut self.voices[i];
        v.state = VoiceState::Stealing;
        v.sustained = false;
        if any_free {
            v.pending = None;
            self.note_on(channel, note, velocity)
        } else {
            v.age = age;
            v.pending = Some(PendingNote { channel, note, velocity, released: false, sustained: false });
            NoteOnResult::Steal(i)
        }
    }

    /// Key up (extended): supports returning to a previously held note in Mono/Legato mode.
    pub fn note_off_ex(&mut self, channel: u8, note: u8, sustain: bool) -> NoteOffAction {
        if self.mode.is_mono() {
            self.remove_mono(channel, note);
            let v = &mut self.voices[0];
            if v.state != VoiceState::Held || v.channel != channel || v.note != note || v.sustained {
                return NoteOffAction::None;
            }
            if self.mono_len > 0 {
                let (prev_ch, prev_note, prev_vel) = self.mono_stack[self.mono_len - 1];
                v.channel = prev_ch;
                v.note = prev_note;
                v.velocity = prev_vel;
                v.sustained = false;
                return NoteOffAction::ReturnTo {
                    voice: 0,
                    channel: prev_ch,
                    note: prev_note,
                    velocity: prev_vel,
                    retrigger: self.mode == VoiceMode::Mono,
                };
            }
            if sustain {
                v.sustained = true;
                return NoteOffAction::None;
            }
            v.state = VoiceState::Released;
            return NoteOffAction::Release(0);
        }
        match self.note_off(channel, note, sustain) {
            Some(i) => NoteOffAction::Release(i),
            None => NoteOffAction::None,
        }
    }

    /// Key up. Returns the voice to release (if any). With `sustain` held the voice keeps playing.
    pub fn note_off(&mut self, channel: u8, note: u8, sustain: bool) -> Option<usize> {
        for (i, v) in self.voices.iter_mut().enumerate() {
            match v.state {
                VoiceState::Held if v.channel == channel && v.note == note && !v.sustained => {
                    if sustain {
                        v.sustained = true;
                        return None;
                    }
                    v.state = VoiceState::Released;
                    return Some(i);
                }
                VoiceState::Stealing => {
                    if let Some(p) = v.pending.as_mut() {
                        if p.channel == channel && p.note == note && !p.released && !p.sustained {
                            if sustain {
                                p.sustained = true;
                            } else {
                                p.released = true;
                            }
                            return None;
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Sustain pedal up: release every sustained voice; `f` is called for each.
    pub fn sustain_off(&mut self, mut f: impl FnMut(usize)) {
        for (i, v) in self.voices.iter_mut().enumerate() {
            if v.state == VoiceState::Held && v.sustained {
                v.state = VoiceState::Released;
                v.sustained = false;
                f(i);
            }
            if let Some(p) = v.pending.as_mut() {
                if p.sustained {
                    p.sustained = false;
                    p.released = true;
                }
            }
        }
    }

    /// Release every held voice (all notes off); `f` is called for each.
    pub fn release_all(&mut self, mut f: impl FnMut(usize)) {
        self.mono_len = 0;
        for (i, v) in self.voices.iter_mut().enumerate() {
            if v.state == VoiceState::Held {
                v.state = VoiceState::Released;
                v.sustained = false;
                f(i);
            }
            if let Some(p) = v.pending.as_mut() {
                p.released = true;
                p.sustained = false;
            }
        }
    }

    /// All sound off: every sounding voice fades out (no pending note) and is then freed.
    pub fn kill_all(&mut self) {
        self.mono_len = 0;
        for v in self.voices.iter_mut() {
            if v.state != VoiceState::Free {
                v.state = VoiceState::Stealing;
                v.pending = None;
                v.sustained = false;
            }
        }
    }

    /// The steal fade on `v` is done: the pending note now owns the voice.
    pub fn finish_steal(&mut self, v: usize) -> Option<PendingNote> {
        let info = self.voices.get_mut(v)?;
        let p = info.pending.take()?;
        info.state = if p.released { VoiceState::Released } else { VoiceState::Held };
        info.channel = p.channel;
        info.note = p.note;
        info.velocity = p.velocity;
        info.sustained = p.sustained && !p.released;
        Some(p)
    }

    /// Voice `v` finished (envelope idle).
    pub fn free(&mut self, v: usize) {
        if let Some(info) = self.voices.get_mut(v) {
            *info = VoiceInfo::default();
        }
    }

    /// Free everything (preserving mode and limit).
    pub fn reset(&mut self) {
        let (mode, limit) = (self.mode, self.limit);
        *self = Self::default();
        self.mode = mode;
        self.limit = limit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steals_oldest_released_then_oldest_held() {
        let mut a = VoiceAllocator::default();
        for n in 0..16 {
            assert_eq!(a.note_on(0, n, 1.0), NoteOnResult::Start(n as usize));
        }
        // All held: oldest (note 0, voice 0) gets stolen.
        assert_eq!(a.note_on(0, 100, 1.0), NoteOnResult::Steal(0));
        // Release note 5 and 3: the older released (3, voice 3) goes first.
        a.note_off(0, 3, false);
        a.note_off(0, 5, false);
        assert_eq!(a.note_on(0, 101, 1.0), NoteOnResult::Steal(3));
        let p = a.finish_steal(0).unwrap();
        assert_eq!(p.note, 100);
        assert_eq!(a.voice(0).state, VoiceState::Held);
    }

    #[test]
    fn pedal_holds_a_pending_note_released_during_the_steal_fade() {
        let mut a = VoiceAllocator::default();
        for n in 0..16 {
            a.note_on(0, n, 1.0);
        }
        assert_eq!(a.note_on(0, 100, 1.0), NoteOnResult::Steal(0));
        // Key up with the pedal down, before the fade is over.
        assert_eq!(a.note_off(0, 100, true), None);
        let p = a.finish_steal(0).unwrap();
        assert!(!p.released);
        assert_eq!(a.voice(0).state, VoiceState::Held);
        assert!(a.voice(0).sustained);
        let mut released = vec![];
        a.sustain_off(|v| released.push(v));
        assert_eq!(released, vec![0]);
    }

    #[test]
    fn mpe_one_note_per_channel() {
        let mut a = VoiceAllocator::default();
        assert_eq!(a.note_on_exclusive(1, 60, 1.0), NoteOnResult::Start(0));
        assert_eq!(a.note_on_exclusive(2, 62, 1.0), NoteOnResult::Start(1));
        // New note on channel 1: the old one fades out, the new one starts on a free voice.
        assert_eq!(a.note_on_exclusive(1, 64, 1.0), NoteOnResult::Start(2));
        assert_eq!(a.voice(0).state, VoiceState::Stealing);
        assert_eq!(a.finish_steal(0), None);
        a.free(0); // the synth frees a killed voice once its fade is done
                   // Same note again on the same channel: retrigger.
        assert_eq!(a.note_on_exclusive(1, 64, 0.5), NoteOnResult::Retrigger(2));
        // All voices busy: the channel's own voice is the one stolen.
        for ch in 3..16 {
            a.note_on_exclusive(ch, 40 + ch, 1.0);
        }
        a.note_on(0, 30, 1.0);
        assert!(a.voices().iter().all(|v| v.state != VoiceState::Free));
        assert_eq!(a.note_on_exclusive(2, 70, 1.0), NoteOnResult::Steal(1));
    }

    #[test]
    fn mpe_second_note_replaces_a_pending_note_on_the_same_channel() {
        let mut a = VoiceAllocator::default();
        for ch in 0..16 {
            a.note_on_exclusive(ch, 40 + ch, 1.0);
        }
        // All busy: a new note on ch 2 steals ch 2's own voice (voice 2) …
        assert_eq!(a.note_on_exclusive(2, 70, 1.0), NoteOnResult::Steal(2));
        // … and another ch 2 note within the fade replaces the pending one instead of stealing.
        assert_eq!(a.note_on_exclusive(2, 72, 0.5), NoteOnResult::Steal(2));
        assert_eq!(a.voices().iter().filter(|v| v.state == VoiceState::Stealing).count(), 1);
        let p = a.finish_steal(2).unwrap();
        assert_eq!((p.note, p.velocity), (72, 0.5));
    }

    #[test]
    fn retrigger_same_note() {
        let mut a = VoiceAllocator::default();
        assert_eq!(a.note_on(0, 60, 1.0), NoteOnResult::Start(0));
        a.note_off(0, 60, false);
        assert_eq!(a.note_on(0, 60, 0.5), NoteOnResult::Retrigger(0));
    }

    #[test]
    fn sustain_defers_release() {
        let mut a = VoiceAllocator::default();
        a.note_on(0, 60, 1.0);
        assert_eq!(a.note_off(0, 60, true), None);
        assert_eq!(a.voice(0).state, VoiceState::Held);
        let mut released = vec![];
        a.sustain_off(|v| released.push(v));
        assert_eq!(released, vec![0]);
    }
}

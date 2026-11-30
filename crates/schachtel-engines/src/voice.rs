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

/// What the synth has to do for a note-on.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NoteOnResult {
    /// Start a fresh voice.
    Start(usize),
    /// Same note already sounding on this voice: restart its envelope from the current level.
    Retrigger(usize),
    /// Voice is being stolen; fade it out, then call [`VoiceAllocator::finish_steal`].
    Steal(usize),
}

/// Fixed-size voice allocator (no allocation).
#[derive(Clone, Debug)]
pub struct VoiceAllocator {
    voices: [VoiceInfo; MAX_VOICES],
    counter: u64,
}

impl Default for VoiceAllocator {
    fn default() -> Self {
        Self { voices: [VoiceInfo::default(); MAX_VOICES], counter: 0 }
    }
}

impl VoiceAllocator {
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

    fn next_age(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    /// Allocate a voice for a note-on.
    pub fn note_on(&mut self, channel: u8, note: u8, velocity: f32) -> NoteOnResult {
        let age = self.next_age();
        // Same key already sounding: retrigger in place.
        if let Some(i) = self.voices.iter().position(|v| {
            matches!(v.state, VoiceState::Held | VoiceState::Released) && v.channel == channel && v.note == note
        }) {
            let v = &mut self.voices[i];
            v.state = VoiceState::Held;
            v.velocity = velocity;
            v.age = age;
            v.sustained = false;
            return NoteOnResult::Retrigger(i);
        }
        if let Some(i) = self.voices.iter().position(|v| v.state == VoiceState::Free) {
            self.voices[i] =
                VoiceInfo { state: VoiceState::Held, channel, note, velocity, age, sustained: false, pending: None };
            return NoteOnResult::Start(i);
        }
        // Steal: oldest released voice, else oldest held, else replace the oldest pending note.
        let pick = |state: VoiceState, voices: &[VoiceInfo; MAX_VOICES]| {
            voices.iter().enumerate().filter(|(_, v)| v.state == state).min_by_key(|(_, v)| v.age).map(|(i, _)| i)
        };
        let i = pick(VoiceState::Released, &self.voices)
            .or_else(|| pick(VoiceState::Held, &self.voices))
            .or_else(|| pick(VoiceState::Stealing, &self.voices))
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
        // A note for this channel is still waiting for a steal fade: the new note replaces it, so
        // the channel never ends up with two notes.
        if let Some(i) = self
            .voices
            .iter()
            .position(|v| v.state == VoiceState::Stealing && v.pending.is_some_and(|p| p.channel == channel))
        {
            let age = self.next_age();
            let v = &mut self.voices[i];
            v.age = age;
            v.pending = Some(PendingNote { channel, note, velocity, released: false, sustained: false });
            return NoteOnResult::Steal(i);
        }
        let owner = self.voices.iter().position(|v| {
            matches!(v.state, VoiceState::Held | VoiceState::Released) && v.channel == channel && v.note != note
        });
        let Some(i) = owner else { return self.note_on(channel, note, velocity) };
        let any_free = self.voices.iter().any(|v| v.state == VoiceState::Free);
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

    /// Free everything.
    pub fn reset(&mut self) {
        *self = Self::default();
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

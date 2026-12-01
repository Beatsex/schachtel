//! Arpeggiator & 32-step Sequencer (runs before voice allocation on the shared transport clock).
//!
//! Zero-allocation on the audio thread: all note pools, active notes, and 32 sequencer steps
//! live in fixed-size arrays. Incoming MPE channel assignments are preserved per note.

use schachtel_dsp::lfo::SYNC_DIV_BEATS;
use schachtel_dsp::rng::XorShift32;

/// Maximum number of simultaneously held/latched input notes tracked by the arpeggiator.
pub const MAX_ARP_NOTES: usize = 16;
/// Number of steps in the step sequencer.
pub const SEQ_STEPS: usize = 32;

/// Arpeggiator playback order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ArpMode {
    /// Lowest to highest MIDI note.
    #[default]
    Up = 0,
    /// Highest to lowest MIDI note.
    Down = 1,
    /// Up then back down without repeating endpoints.
    UpDown = 2,
    /// Order in which keys were pressed.
    AsPlayed = 3,
    /// Deterministic pseudo-random pick from held notes.
    Random = 4,
    /// Trigger all held notes simultaneously on every step.
    Chord = 5,
}

impl ArpMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Down,
            2 => Self::UpDown,
            3 => Self::AsPlayed,
            4 => Self::Random,
            5 => Self::Chord,
            _ => Self::Up,
        }
    }
}

/// One step of the 32-step sequencer (+ 2 modulation lanes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeqStep {
    /// Step active (`false` = rest).
    pub on: bool,
    /// Step velocity scale (`0..1`).
    pub velocity: f32,
    /// Semitone transpose (`-24..24`).
    pub transpose: i8,
    /// Step gate multiplier (`0.05..1.0`).
    pub gate: f32,
    /// Tie into the next step (skip note-off and retrigger when next step is active).
    pub tie: bool,
    /// Trigger probability (`0..1`).
    pub probability: f32,
    /// Modulation lane 1 value (`0..1`, exposed as `ModSource::SeqMod1`).
    pub mod1: f32,
    /// Modulation lane 2 value (`0..1`, exposed as `ModSource::SeqMod2`).
    pub mod2: f32,
}

impl Default for SeqStep {
    fn default() -> Self {
        Self { on: true, velocity: 1.0, transpose: 0, gate: 1.0, tie: false, probability: 1.0, mod1: 0.5, mod2: 0.5 }
    }
}

/// Control parameters for [`ArpEngine`].
#[derive(Clone, Copy, Debug)]
pub struct ArpParams {
    /// Enable arpeggiator / sequencer.
    pub on: bool,
    /// Arpeggio note order mode.
    pub mode: ArpMode,
    /// Step rate index into [`SYNC_DIV_BEATS`].
    pub rate_div: usize,
    /// Octave span (`1..=4`).
    pub octaves: u8,
    /// Base gate length fraction (`0.05..1.0`).
    pub gate: f32,
    /// Swing amount (`0..0.75`; shifts odd steps later by up to 37.5 % of a step).
    pub swing: f32,
    /// Keep playing last chord after keys are released.
    pub latch: bool,
    /// Reset step index when a new chord starts from idle.
    pub retrigger: bool,
    /// Enable per-step sequencer modulation (on/vel/transpose/gate/tie/prob).
    pub seq_on: bool,
    /// Active sequencer pattern length (`1..=32`).
    pub seq_len: u8,
}

impl Default for ArpParams {
    fn default() -> Self {
        Self {
            on: false,
            mode: ArpMode::Up,
            rate_div: 2, // 1/16
            octaves: 1,
            gate: 0.65,
            swing: 0.0,
            latch: false,
            retrigger: true,
            seq_on: false,
            seq_len: 16,
        }
    }
}

/// Sample-accurate MIDI event emitted by [`ArpEngine`] within a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArpEvent {
    /// Sample offset within the current block (`0..block_len`).
    pub offset: usize,
    /// `true` = NoteOn, `false` = NoteOff.
    pub is_note_on: bool,
    /// MIDI channel (preserves MPE member channel).
    pub channel: u8,
    /// MIDI note number (`0..=127`).
    pub note: u8,
    /// MIDI velocity (`1..=127` for NoteOn, `0` for NoteOff).
    pub velocity: u8,
}

#[derive(Clone, Copy, Debug, Default)]
struct HeldNote {
    channel: u8,
    note: u8,
    velocity: u8,
    physically_held: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct ActiveArpNote {
    active: bool,
    channel: u8,
    note: u8,
    samples_left: u32,
}

/// Arpeggiator + 32-step Sequencer state (zero allocation).
pub struct ArpEngine {
    held: [HeldNote; MAX_ARP_NOTES],
    held_len: usize,
    active_notes: [ActiveArpNote; MAX_ARP_NOTES],
    steps: [SeqStep; SEQ_STEPS],
    /// Current step counter (monotonically advances per trigger).
    step_idx: usize,
    /// Beat-clock accumulator in step units (`1.0` = one step).
    phase_steps: f64,
    /// Whether the very first step should fire immediately on note-on.
    pending_first: bool,
    /// Current step's tied flag.
    prev_tied: bool,
    /// Current modulation lane values (`[SeqMod1, SeqMod2]`).
    mod_lanes: [f32; 2],
    /// Deterministic RNG for Random mode & step probability.
    rng: XorShift32,
}

impl Default for ArpEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ArpEngine {
    /// Create a new Arpeggiator & Step Sequencer with default 32-step pattern.
    pub fn new() -> Self {
        let mut steps = [SeqStep::default(); SEQ_STEPS];
        for (i, s) in steps.iter_mut().enumerate() {
            s.mod1 = (i % 16) as f32 / 15.0;
            s.mod2 = if i % 4 == 0 { 1.0 } else { 0.25 };
        }
        Self {
            held: [HeldNote::default(); MAX_ARP_NOTES],
            held_len: 0,
            active_notes: [ActiveArpNote::default(); MAX_ARP_NOTES],
            steps,
            step_idx: 0,
            phase_steps: 0.0,
            pending_first: false,
            prev_tied: false,
            mod_lanes: [0.5, 0.5],
            rng: XorShift32::new(0xA495_E001),
        }
    }

    /// Reset all held notes, sounding notes, and step phase.
    pub fn reset(&mut self) {
        self.held_len = 0;
        self.active_notes = [ActiveArpNote::default(); MAX_ARP_NOTES];
        self.step_idx = 0;
        self.phase_steps = 0.0;
        self.pending_first = false;
        self.prev_tied = false;
        self.mod_lanes = [0.5, 0.5];
        self.rng = XorShift32::new(0xA495_E001);
    }

    /// Replace sequencer step definitions (up to 32 steps). Real-time safe.
    pub fn set_steps(&mut self, steps: &[SeqStep]) {
        for (dst, src) in self.steps.iter_mut().zip(steps.iter()) {
            *dst = *src;
        }
    }

    /// Inspect all 32 sequencer steps.
    pub fn steps(&self) -> &[SeqStep; SEQ_STEPS] {
        &self.steps
    }

    /// Current modulation lane values `[SeqMod1, SeqMod2]` in `0..1`.
    #[inline]
    pub fn mod_lanes(&self) -> [f32; 2] {
        self.mod_lanes
    }

    /// Whether the arp currently has any held/latched notes or sounding arp notes.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.held_len > 0 || self.active_notes.iter().any(|a| a.active)
    }

    /// Feed an incoming MIDI Note-On into the arpeggiator.
    pub fn note_on(&mut self, channel: u8, note: u8, velocity: u8, params: &ArpParams) {
        let any_physical = self.held[..self.held_len].iter().any(|h| h.physically_held);
        // In Latch mode, pressing a fresh key after releasing all keys replaces the latched chord.
        if params.latch && !any_physical && self.held_len > 0 {
            self.held_len = 0;
        }
        let was_empty = self.held_len == 0;
        // Update if already present, else append.
        if let Some(h) = self.held[..self.held_len].iter_mut().find(|h| h.note == note && h.channel == channel) {
            h.velocity = velocity;
            h.physically_held = true;
        } else if self.held_len < MAX_ARP_NOTES {
            self.held[self.held_len] = HeldNote { channel, note, velocity, physically_held: true };
            self.held_len += 1;
        }
        if was_empty {
            if params.retrigger {
                self.step_idx = 0;
                self.phase_steps = 0.0;
            }
            self.pending_first = true;
            self.prev_tied = false;
        }
    }

    /// Feed an incoming MIDI Note-Off into the arpeggiator.
    pub fn note_off(&mut self, channel: u8, note: u8, params: &ArpParams) {
        if let Some(idx) = self.held[..self.held_len].iter().position(|h| h.note == note && h.channel == channel) {
            if params.latch {
                self.held[idx].physically_held = false;
            } else {
                self.held.copy_within(idx + 1..self.held_len, idx);
                self.held_len -= 1;
            }
        }
    }

    /// Emit Note-Offs for every currently sounding arpeggiator note (e.g. when `arp_on` turns off).
    pub fn flush_active(&mut self, out: &mut [ArpEvent]) -> usize {
        let mut count = 0;
        for a in &mut self.active_notes {
            if a.active && count < out.len() {
                out[count] = ArpEvent { offset: 0, is_note_on: false, channel: a.channel, note: a.note, velocity: 0 };
                count += 1;
                a.active = false;
            }
        }
        self.held_len = 0;
        self.pending_first = false;
        self.prev_tied = false;
        count
    }

    /// Advance the arpeggiator / step sequencer by `block_len` samples at `sr` Hz and `bpm` BPM,
    /// writing sample-accurate NoteOn/NoteOff events into `out` and returning the event count.
    pub fn advance(&mut self, block_len: usize, sr: f32, bpm: f64, params: &ArpParams, out: &mut [ArpEvent]) -> usize {
        let mut count = 0usize;
        if !params.on {
            return if self.active_notes.iter().any(|a| a.active) { self.flush_active(out) } else { 0 };
        }

        let beats_per_step = SYNC_DIV_BEATS[params.rate_div.min(SYNC_DIV_BEATS.len() - 1)];
        let bpm = bpm.clamp(20.0, 300.0);
        let step_samples = (beats_per_step * 60.0 / bpm * sr as f64).max(1.0);
        let steps_per_sample = 1.0 / step_samples;
        let swing = params.swing.clamp(0.0, 0.75) as f64;

        for s in 0..block_len {
            // 1. Check gate expirations for active arp notes.
            for a in &mut self.active_notes {
                if a.active {
                    if a.samples_left <= 1 {
                        if count < out.len() {
                            out[count] = ArpEvent {
                                offset: s,
                                is_note_on: false,
                                channel: a.channel,
                                note: a.note,
                                velocity: 0,
                            };
                            count += 1;
                        }
                        a.active = false;
                    } else {
                        a.samples_left -= 1;
                    }
                }
            }

            if self.held_len == 0 {
                self.pending_first = false;
                continue;
            }

            // 2. Check if a step triggers at sample `s`.
            // Odd steps are delayed by `swing * 0.5` step; even steps fire on the integer boundary.
            let next_odd = (self.step_idx % 2) == 1;
            let trigger_threshold = if next_odd { 1.0 + swing * 0.5 } else { 1.0 - swing * 0.5 };
            let should_fire = if self.pending_first {
                self.pending_first = false;
                self.phase_steps = 0.0;
                true
            } else {
                self.phase_steps += steps_per_sample;
                if self.phase_steps >= trigger_threshold {
                    self.phase_steps -= trigger_threshold;
                    true
                } else {
                    false
                }
            };

            if should_fire {
                count = self.trigger_step(s, step_samples, params, out, count);
            }
        }
        count
    }

    fn trigger_step(
        &mut self,
        offset: usize,
        step_samples: f64,
        params: &ArpParams,
        out: &mut [ArpEvent],
        mut count: usize,
    ) -> usize {
        let seq_len = (params.seq_len as usize).clamp(1, SEQ_STEPS);
        let seq_idx = self.step_idx % seq_len;
        let step = self.steps[seq_idx];
        self.mod_lanes = [step.mod1.clamp(0.0, 1.0), step.mod2.clamp(0.0, 1.0)];

        let cur_idx = self.step_idx;
        self.step_idx = self.step_idx.wrapping_add(1);

        // Sequencer rest / probability check.
        if params.seq_on {
            if !step.on {
                self.prev_tied = false;
                return count;
            }
            if step.probability < 0.999 && self.rng.next_unipolar() > step.probability {
                self.prev_tied = false;
                return count;
            }
        }

        let transpose = if params.seq_on { step.transpose as i32 } else { 0 };
        let vel_scale = if params.seq_on { step.velocity.clamp(0.05, 1.0) } else { 1.0 };
        let gate_frac =
            if params.seq_on { (params.gate * step.gate).clamp(0.05, 1.0) } else { params.gate.clamp(0.05, 1.0) };
        let tie_now = params.seq_on && step.tie;
        let gate_samples = if tie_now {
            (step_samples * 1.15).max(2.0) as u32
        } else {
            (step_samples * gate_frac as f64).max(2.0) as u32
        };

        // If previous step was tied, extend active notes instead of retriggering.
        if self.prev_tied && self.active_notes.iter().any(|a| a.active) {
            for a in &mut self.active_notes {
                if a.active {
                    a.samples_left = gate_samples;
                }
            }
            self.prev_tied = tie_now;
            return count;
        }
        self.prev_tied = tie_now;

        // Release any still-overlapping active notes before triggering the new step.
        for a in &mut self.active_notes {
            if a.active && count < out.len() {
                out[count] = ArpEvent { offset, is_note_on: false, channel: a.channel, note: a.note, velocity: 0 };
                count += 1;
                a.active = false;
            }
        }

        // Build expanded note list (held notes × octaves) on the stack.
        let mut pool = [HeldNote::default(); MAX_ARP_NOTES];
        let n = self.held_len;
        pool[..n].copy_from_slice(&self.held[..n]);
        if params.mode != ArpMode::AsPlayed {
            // Sort ascending by MIDI note (insertion sort, n <= 16).
            for i in 1..n {
                let key = pool[i];
                let mut j = i;
                while j > 0 && pool[j - 1].note > key.note {
                    pool[j] = pool[j - 1];
                    j -= 1;
                }
                pool[j] = key;
            }
        }

        let octs = (params.octaves as usize).clamp(1, 4);
        if params.mode == ArpMode::Chord {
            let oct = cur_idx % octs;
            for h in &pool[..n] {
                let midi_note = (h.note as i32 + (oct as i32) * 12 + transpose).clamp(0, 127) as u8;
                let vel = ((h.velocity as f32 * vel_scale).round() as u8).clamp(1, 127);
                if count < out.len() {
                    out[count] =
                        ArpEvent { offset, is_note_on: true, channel: h.channel, note: midi_note, velocity: vel };
                    count += 1;
                    self.push_active(h.channel, midi_note, gate_samples);
                }
            }
            return count;
        }

        let total = n * octs;
        let pick = match params.mode {
            ArpMode::Up | ArpMode::AsPlayed => cur_idx % total,
            ArpMode::Down => (total - 1) - (cur_idx % total),
            ArpMode::UpDown => {
                if total <= 1 {
                    0
                } else {
                    let cycle = 2 * total - 2;
                    let pos = cur_idx % cycle;
                    if pos < total {
                        pos
                    } else {
                        cycle - pos
                    }
                }
            }
            ArpMode::Random => (self.rng.next_u32() as usize) % total,
            ArpMode::Chord => 0,
        };
        let oct = pick / n;
        let note_i = pick % n;
        let h = pool[note_i];
        let midi_note = (h.note as i32 + (oct as i32) * 12 + transpose).clamp(0, 127) as u8;
        let vel = ((h.velocity as f32 * vel_scale).round() as u8).clamp(1, 127);
        if count < out.len() {
            out[count] = ArpEvent { offset, is_note_on: true, channel: h.channel, note: midi_note, velocity: vel };
            count += 1;
            self.push_active(h.channel, midi_note, gate_samples);
        }
        count
    }

    fn push_active(&mut self, channel: u8, note: u8, samples_left: u32) {
        if let Some(slot) = self.active_notes.iter_mut().find(|a| !a.active) {
            *slot = ActiveArpNote { active: true, channel, note, samples_left };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_notes(mode: ArpMode, octaves: u8, steps_to_run: usize) -> Vec<u8> {
        let mut arp = ArpEngine::new();
        let p = ArpParams { on: true, mode, rate_div: 2, octaves, gate: 0.5, ..ArpParams::default() };
        // Feed C4 (60), G4 (67), E4 (64) in non-sorted order to test AsPlayed vs Up/Down.
        arp.note_on(1, 60, 100, &p);
        arp.note_on(2, 67, 100, &p);
        arp.note_on(3, 64, 100, &p);

        let mut notes = Vec::new();
        let mut evs = [ArpEvent { offset: 0, is_note_on: false, channel: 0, note: 0, velocity: 0 }; 32];
        // At 120 BPM, 1/16 = 0.125 s = 6000 samples @ 48 kHz.
        for _ in 0..(steps_to_run * 6000 / 32 + 4) {
            let k = arp.advance(32, 48_000.0, 120.0, &p, &mut evs);
            for e in &evs[..k] {
                if e.is_note_on {
                    notes.push(e.note);
                    if notes.len() == steps_to_run {
                        return notes;
                    }
                }
            }
        }
        notes
    }

    #[test]
    fn arp_note_order_matches_each_mode() {
        assert_eq!(collect_notes(ArpMode::Up, 1, 6), vec![60, 64, 67, 60, 64, 67]);
        assert_eq!(collect_notes(ArpMode::Down, 1, 6), vec![67, 64, 60, 67, 64, 60]);
        assert_eq!(collect_notes(ArpMode::UpDown, 1, 6), vec![60, 64, 67, 64, 60, 64]);
        assert_eq!(collect_notes(ArpMode::AsPlayed, 1, 6), vec![60, 67, 64, 60, 67, 64]);
        assert_eq!(collect_notes(ArpMode::Up, 2, 6), vec![60, 64, 67, 72, 76, 79]);
        // Chord fires all 3 notes together on step 0.
        assert_eq!(collect_notes(ArpMode::Chord, 1, 3), vec![60, 64, 67]);
    }

    #[test]
    fn arp_swing_and_gate_timing_are_sample_accurate() {
        let mut arp = ArpEngine::new();
        // 120 BPM, 1/16 = 6000 samples/step. Swing = 0.4 -> odd step at 6000 * 1.2 = 7200,
        // next even step at + 6000 * 0.8 = 4800 -> total 12000 samples (exact 2-step grid!).
        let p = ArpParams {
            on: true,
            mode: ArpMode::Up,
            rate_div: 2,
            octaves: 1,
            gate: 0.5,
            swing: 0.4,
            ..ArpParams::default()
        };
        arp.note_on(1, 60, 100, &p);
        arp.note_on(2, 64, 100, &p);

        let mut on_times = Vec::new();
        let mut off_times = Vec::new();
        let mut evs = [ArpEvent { offset: 0, is_note_on: false, channel: 0, note: 0, velocity: 0 }; 32];
        for blk in 0..500 {
            let base = blk * 32;
            let k = arp.advance(32, 48_000.0, 120.0, &p, &mut evs);
            for e in &evs[..k] {
                if e.is_note_on {
                    on_times.push(base + e.offset);
                } else {
                    off_times.push(base + e.offset);
                }
            }
        }
        assert_eq!(on_times[0], 0);
        assert!((on_times[1] as isize - 7200).abs() <= 1, "swung odd step expected ~7200, got {}", on_times[1]);
        assert!((on_times[2] as isize - 12000).abs() <= 1, "even step expected ~12000, got {}", on_times[2]);
        // Gate = 0.5 of 6000 = 3000 samples.
        assert!((off_times[0] as isize - 3000).abs() <= 1, "gate off expected ~3000, got {}", off_times[0]);
    }
}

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
/// Number of switchable arp / sequence clips (clip 1 is the live `arp_*` / `seq_*` parameter set).
pub const NUM_CLIPS: usize = 12;
/// Most notes in one note clip.
pub const MAX_CLIP_NOTES: usize = 128;
/// Delay between successive keys of a strummed chord row, in beats.
pub const STRUM_BEATS: f64 = 1.0 / 32.0;
/// Marker for "no clip switch pending".
const NO_CLIP: u8 = u8::MAX;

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

/// When a requested clip switch takes effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ClipQuant {
    /// At once, at the sample of the request.
    #[default]
    Off = 0,
    /// At the next step boundary.
    Step = 1,
    /// At the next bar boundary (4 beats counted in steps from the pattern start).
    Bar = 2,
}

impl ClipQuant {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Step,
            2 => Self::Bar,
            _ => Self::Off,
        }
    }
}

/// Direction of a strummed chord row in a note clip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Strum {
    /// All held keys at once.
    #[default]
    None = 0,
    /// Lowest key first, each following key [`STRUM_BEATS`] later.
    Up = 1,
    /// Highest key first.
    Down = 2,
}

impl Strum {
    /// Decode from a stored index.
    pub fn from_index(i: u8) -> Self {
        match i {
            1 => Self::Up,
            2 => Self::Down,
            _ => Self::None,
        }
    }
}

/// One note of a [`NoteClip`], relative to the held keys.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClipNote {
    /// Start in beats from the clip start (`0..len_beats`).
    pub start: f32,
    /// Length in beats (`> 0`).
    pub len: f32,
    /// `>= 0`: index of a held key, lowest first (past the last key it wraps up an octave);
    /// `< 0`: a chord row that plays every held key.
    pub key: i8,
    /// Velocity `1..=127`, scaled with the held key's velocity.
    pub vel: u8,
    /// Strum direction of a chord row (ignored for single keys).
    pub strum: Strum,
}

/// A stretch of a note clip in which chord steps are strummed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StrumArea {
    /// Start in beats from the clip start.
    pub start: f32,
    /// Length in beats.
    pub len: f32,
    /// Strum direction ([`Strum::None`] = the area does nothing).
    pub dir: Strum,
}

/// Most strum areas in one note clip.
pub const MAX_STRUM_AREAS: usize = 16;

/// An arp clip as a note list in beats (Serum 2 `ArpClip`); fixed size, no heap use while playing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteClip {
    /// Loop length in beats (`> 0`).
    pub len_beats: f32,
    /// Number of used entries of `notes`; `0` = no note clip in this slot.
    pub count: usize,
    /// Notes sorted by `start`.
    pub notes: [ClipNote; MAX_CLIP_NOTES],
    /// Chord step mode: every note plays all held keys (a note past the last key adds octaves).
    pub chord: bool,
    /// Number of used entries of `strums`.
    pub strum_count: usize,
    /// Areas in which chord notes are strummed, in the direction of the area.
    pub strums: [StrumArea; MAX_STRUM_AREAS],
}

impl Default for NoteClip {
    fn default() -> Self {
        Self {
            len_beats: 4.0,
            count: 0,
            notes: [ClipNote::default(); MAX_CLIP_NOTES],
            chord: false,
            strum_count: 0,
            strums: [StrumArea::default(); MAX_STRUM_AREAS],
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PendingNote {
    active: bool,
    delay: u32,
    channel: u8,
    note: u8,
    velocity: u8,
    gate: u32,
}

/// Stored settings of clips 2..=12 (clip 1 is the live parameter set); all fixed-size, no heap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipData {
    /// Arpeggio note order mode.
    pub mode: ArpMode,
    /// Step rate index into [`SYNC_DIV_BEATS`].
    pub rate_div: u8,
    /// Octave span (`1..=4`).
    pub octaves: u8,
    /// Base gate length fraction (`0.05..1.0`).
    pub gate: f32,
    /// Swing amount (`0..0.75`).
    pub swing: f32,
    /// Keep playing last chord after keys are released.
    pub latch: bool,
    /// Reset step index when a new chord starts from idle.
    pub retrigger: bool,
    /// Active sequencer pattern length (`1..=32`).
    pub seq_len: u8,
    /// The 32 sequencer steps.
    pub steps: [SeqStep; SEQ_STEPS],
}

impl Default for ClipData {
    fn default() -> Self {
        let d = ArpParams::default();
        Self {
            mode: d.mode,
            rate_div: d.rate_div as u8,
            octaves: d.octaves,
            gate: d.gate,
            swing: d.swing,
            latch: d.latch,
            retrigger: d.retrigger,
            seq_len: d.seq_len,
            steps: [SeqStep::default(); SEQ_STEPS],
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
    /// Stored clips 2..=12 (index `clip - 2`).
    clips: [ClipData; NUM_CLIPS - 1],
    /// Note clips of slots 1..=12 (index `clip - 1`); a slot with `count > 0` plays its notes.
    note_clips: Box<[NoteClip; NUM_CLIPS]>,
    /// Position inside the active note clip in beats.
    clip_beat: f64,
    /// Index of the next note to start in the active note clip.
    next_note: usize,
    /// A clip switch just landed: a note clip starts at beat 0 on the next sample.
    note_restart: bool,
    /// Strummed keys waiting for their delay.
    pending_notes: [PendingNote; MAX_ARP_NOTES],
    /// Whether any entry of `pending_notes` is active (skips the scan while idle).
    any_pending: bool,
    /// Active clip, `0..12` (`0` = live parameters and `steps`).
    active_clip: u8,
    /// Requested clip waiting for its quantize point, or `NO_CLIP`.
    pending_clip: u8,
    /// Quantize mode of the pending clip.
    pending_quant: ClipQuant,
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

/// The built-in 32-step pattern of clip 1 (all steps on, sawtooth mod lane 1, accented mod lane 2).
pub fn default_steps() -> [SeqStep; SEQ_STEPS] {
    let mut steps = [SeqStep::default(); SEQ_STEPS];
    for (i, s) in steps.iter_mut().enumerate() {
        s.mod1 = (i % 16) as f32 / 15.0;
        s.mod2 = if i % 4 == 0 { 1.0 } else { 0.25 };
    }
    steps
}

impl Default for ArpEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ArpEngine {
    /// Create a new Arpeggiator & Step Sequencer with default 32-step pattern.
    pub fn new() -> Self {
        let steps = default_steps();
        Self {
            held: [HeldNote::default(); MAX_ARP_NOTES],
            held_len: 0,
            active_notes: [ActiveArpNote::default(); MAX_ARP_NOTES],
            steps,
            clips: [ClipData::default(); NUM_CLIPS - 1],
            note_clips: Box::new([NoteClip::default(); NUM_CLIPS]),
            clip_beat: 0.0,
            next_note: 0,
            note_restart: false,
            pending_notes: [PendingNote::default(); MAX_ARP_NOTES],
            any_pending: false,
            active_clip: 0,
            pending_clip: NO_CLIP,
            pending_quant: ClipQuant::Off,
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
        self.pending_notes = [PendingNote::default(); MAX_ARP_NOTES];
        self.any_pending = false;
        self.step_idx = 0;
        self.phase_steps = 0.0;
        self.clip_beat = 0.0;
        self.next_note = 0;
        self.pending_first = false;
        self.prev_tied = false;
        self.mod_lanes = [0.5, 0.5];
        self.rng = XorShift32::new(0xA495_E001);
    }

    /// Back to clip 1 with nothing pending (patch load / full reset; not on All Notes Off).
    pub fn reset_clip(&mut self) {
        self.active_clip = 0;
        self.pending_clip = NO_CLIP;
    }

    /// Replace sequencer step definitions (up to 32 steps). Real-time safe.
    pub fn set_steps(&mut self, steps: &[SeqStep]) {
        for (dst, src) in self.steps.iter_mut().zip(steps.iter()) {
            *dst = *src;
        }
    }

    /// Inspect all 32 sequencer steps of clip 1.
    pub fn steps(&self) -> &[SeqStep; SEQ_STEPS] {
        &self.steps
    }

    /// Store clip `clip` (`2..=12`; other values are ignored). Real-time safe.
    pub fn set_clip(&mut self, clip: usize, data: &ClipData) {
        if (2..=NUM_CLIPS).contains(&clip) {
            self.clips[clip - 2] = *data;
        }
    }

    /// Stored data of clip `clip` (`2..=12`).
    pub fn clip(&self, clip: usize) -> Option<&ClipData> {
        if (2..=NUM_CLIPS).contains(&clip) {
            Some(&self.clips[clip - 2])
        } else {
            None
        }
    }

    /// Active clip, `0..12` (`0` = clip 1).
    #[inline]
    pub fn active_clip(&self) -> usize {
        self.active_clip as usize
    }

    /// Switch to clip `clip` (`0..12`) now or at the next `quant` boundary. Real-time safe.
    pub fn request_clip(&mut self, clip: usize, quant: ClipQuant) {
        if clip >= NUM_CLIPS {
            return;
        }
        if clip == self.active_clip as usize {
            self.pending_clip = NO_CLIP;
        } else if quant == ClipQuant::Off || self.held_len == 0 {
            self.pending_clip = clip as u8;
            self.apply_pending();
        } else {
            self.pending_clip = clip as u8;
            self.pending_quant = quant;
        }
    }

    /// Store the note clip of slot `clip` (`1..=12`); notes are sorted by start and the list is
    /// cut at [`MAX_CLIP_NOTES`]. An empty `notes` removes the note clip. Real-time safe.
    pub fn set_note_clip(&mut self, clip: usize, len_beats: f32, notes: &[ClipNote]) {
        if !(1..=NUM_CLIPS).contains(&clip) {
            return;
        }
        let dst = &mut self.note_clips[clip - 1];
        let n = notes.len().min(MAX_CLIP_NOTES);
        dst.notes[..n].copy_from_slice(&notes[..n]);
        dst.notes[..n].sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
        dst.count = n;
        dst.len_beats = if len_beats.is_finite() { len_beats.max(0.25) } else { 4.0 };
    }

    /// Set the chord step mode and the strum areas of the note clip in slot `clip` (`1..=12`).
    /// Real-time safe; areas past [`MAX_STRUM_AREAS`] are dropped.
    pub fn set_note_clip_options(&mut self, clip: usize, chord: bool, strums: &[StrumArea]) {
        if !(1..=NUM_CLIPS).contains(&clip) {
            return;
        }
        let dst = &mut self.note_clips[clip - 1];
        let n = strums.len().min(MAX_STRUM_AREAS);
        dst.strums[..n].copy_from_slice(&strums[..n]);
        dst.strum_count = n;
        dst.chord = chord;
    }

    /// Note clip of slot `clip` (`1..=12`); `count == 0` means none.
    pub fn note_clip(&self, clip: usize) -> Option<&NoteClip> {
        if (1..=NUM_CLIPS).contains(&clip) {
            Some(&self.note_clips[clip - 1])
        } else {
            None
        }
    }

    #[inline]
    fn plays_notes(&self) -> bool {
        self.note_clips[self.active_clip as usize].count > 0
    }

    fn apply_pending(&mut self) {
        if self.pending_clip != NO_CLIP {
            self.active_clip = self.pending_clip;
            self.pending_clip = NO_CLIP;
            self.clip_beat = 0.0;
            self.next_note = 0;
            self.note_restart = true;
            // A new clip starts at its first step; the beat clock keeps running.
            self.step_idx = 0;
            self.prev_tied = false;
        }
    }

    /// Parameters in force for the active clip: clip 1 uses `base`, others their stored settings.
    pub fn effective_params(&self, base: &ArpParams) -> ArpParams {
        if self.active_clip == 0 {
            return *base;
        }
        let c = &self.clips[self.active_clip as usize - 1];
        ArpParams {
            on: base.on,
            seq_on: base.seq_on,
            mode: c.mode,
            rate_div: c.rate_div as usize,
            octaves: c.octaves,
            gate: c.gate,
            swing: c.swing,
            latch: c.latch,
            retrigger: c.retrigger,
            seq_len: c.seq_len,
        }
    }

    #[inline]
    fn cur_steps(&self) -> &[SeqStep; SEQ_STEPS] {
        if self.active_clip == 0 {
            &self.steps
        } else {
            &self.clips[self.active_clip as usize - 1].steps
        }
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
    pub fn advance(&mut self, block_len: usize, sr: f32, bpm: f64, base: &ArpParams, out: &mut [ArpEvent]) -> usize {
        let mut count = 0usize;
        if !base.on {
            self.apply_pending();
            return if self.active_notes.iter().any(|a| a.active) { self.flush_active(out) } else { 0 };
        }
        if self.held_len == 0 {
            self.apply_pending();
        }

        let bpm = bpm.clamp(20.0, 300.0);
        let mut params = self.effective_params(base);
        let mut step_samples = Self::step_samples(&params, bpm, sr);
        let mut steps_per_sample = 1.0 / step_samples;
        let mut swing = params.swing.clamp(0.0, 0.75) as f64;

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

            // Strummed keys whose delay ran out.
            if self.any_pending {
                let mut left = false;
                for i in 0..MAX_ARP_NOTES {
                    if self.pending_notes[i].active {
                        if self.pending_notes[i].delay == 0 {
                            let p = self.pending_notes[i];
                            self.pending_notes[i].active = false;
                            count = self.emit_note(s, p.channel, p.note, p.velocity, p.gate, out, count);
                        } else {
                            self.pending_notes[i].delay -= 1;
                            left = true;
                        }
                    }
                }
                self.any_pending = left;
            }

            if self.held_len == 0 {
                self.pending_first = false;
                continue;
            }

            if self.plays_notes() {
                count = self.note_clip_sample(s, bpm, sr, base, &mut params, out, count);
                if !self.plays_notes() {
                    step_samples = Self::step_samples(&params, bpm, sr);
                    steps_per_sample = 1.0 / step_samples;
                    swing = params.swing.clamp(0.0, 0.75) as f64;
                }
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
                // A pending clip switch lands exactly on this step (Step) or on the next bar line (Bar).
                if self.pending_clip != NO_CLIP {
                    let at_bar = {
                        let beats = SYNC_DIV_BEATS[params.rate_div.min(SYNC_DIV_BEATS.len() - 1)];
                        let per_bar = (4.0 / beats).round().max(1.0) as usize;
                        self.step_idx.is_multiple_of(per_bar)
                    };
                    if self.pending_quant == ClipQuant::Step || at_bar {
                        self.apply_pending();
                        params = self.effective_params(base);
                        step_samples = Self::step_samples(&params, bpm, sr);
                        steps_per_sample = 1.0 / step_samples;
                        swing = params.swing.clamp(0.0, 0.75) as f64;
                        if self.plays_notes() {
                            // The new clip is a note clip: it takes over from the next sample.
                            continue;
                        }
                    }
                }
                count = self.trigger_step(s, step_samples, &params, out, count);
            }
        }
        count
    }

    /// One sample of the active note clip: advance the beat clock, apply a pending clip switch at
    /// its quantize point and start every note that is due.
    #[allow(clippy::too_many_arguments)]
    fn note_clip_sample(
        &mut self,
        s: usize,
        bpm: f64,
        sr: f32,
        base: &ArpParams,
        params: &mut ArpParams,
        out: &mut [ArpEvent],
        mut count: usize,
    ) -> usize {
        let slot = self.active_clip as usize;
        let len = self.note_clips[slot].len_beats.max(0.25) as f64;
        let prev = self.clip_beat;
        let restart = self.pending_first || self.note_restart;
        self.pending_first = false;
        self.note_restart = false;
        if restart {
            self.clip_beat = 0.0;
            self.next_note = 0;
        } else {
            self.clip_beat += bpm / 60.0 / sr as f64;
            if self.clip_beat >= len {
                self.clip_beat -= len;
                self.next_note = 0;
            }
        }
        if self.pending_clip != NO_CLIP && !restart {
            let q = if self.pending_quant == ClipQuant::Bar { 4.0 } else { 0.25 };
            let wrapped = self.clip_beat < prev;
            if wrapped || (prev / q).floor() != (self.clip_beat / q).floor() {
                self.apply_pending();
                *params = self.effective_params(base);
                if !self.plays_notes() {
                    // Back to a step clip: it starts at its first step on the next sample.
                    self.note_restart = false;
                    self.pending_first = true;
                    self.phase_steps = 0.0;
                }
                // (A note clip restarts at beat 0 on the next sample: `apply_pending` set the flag.)
                return count;
            }
        }
        let slot = self.active_clip as usize;
        while self.next_note < self.note_clips[slot].count
            && self.note_clips[slot].notes[self.next_note].start as f64 <= self.clip_beat
        {
            let n = self.note_clips[slot].notes[self.next_note];
            self.next_note += 1;
            let clip = &self.note_clips[slot];
            let mut n = n;
            if clip.chord && n.key >= 0 {
                // Chord step mode: a note plays all held keys; notes sharing a start make one chord.
                let i = self.next_note - 1;
                if i > 0 && clip.notes[i - 1].start == n.start {
                    continue;
                }
                n.key = -1;
            }
            if n.key < 0 && n.strum == Strum::None {
                // A chord inside a strum area is strummed in the direction of the area.
                if let Some(a) =
                    clip.strums[..clip.strum_count].iter().find(|a| n.start >= a.start && n.start < a.start + a.len)
                {
                    n.strum = a.dir;
                }
            }
            count = self.start_clip_note(&n, s, bpm, sr, out, count);
        }
        count
    }

    /// Start one clip note on the held keys at sample `s`.
    fn start_clip_note(
        &mut self,
        n: &ClipNote,
        s: usize,
        bpm: f64,
        sr: f32,
        out: &mut [ArpEvent],
        mut count: usize,
    ) -> usize {
        let nh = self.held_len;
        if nh == 0 {
            return count;
        }
        let mut pool = [HeldNote::default(); MAX_ARP_NOTES];
        pool[..nh].copy_from_slice(&self.held[..nh]);
        for i in 1..nh {
            let key = pool[i];
            let mut j = i;
            while j > 0 && pool[j - 1].note > key.note {
                pool[j] = pool[j - 1];
                j -= 1;
            }
            pool[j] = key;
        }
        let secs = n.len.max(0.001) as f64 * 60.0 / bpm;
        let gate = (secs * sr as f64).max(2.0) as u32;
        let vel = |h: &HeldNote| ((h.velocity as f32 * n.vel as f32 / 127.0).round() as u8).clamp(1, 127);
        if n.key >= 0 {
            let k = n.key as usize;
            let h = pool[k % nh];
            let note = (h.note as i32 + 12 * (k / nh) as i32).clamp(0, 127) as u8;
            return self.emit_note(s, h.channel, note, vel(&h), gate, out, count);
        }
        let strum = (STRUM_BEATS * 60.0 / bpm * sr as f64) as u32;
        for j in 0..nh {
            let h = pool[if n.strum == Strum::Down { nh - 1 - j } else { j }];
            let delay = if n.strum == Strum::None { 0 } else { j as u32 * strum };
            if delay == 0 {
                count = self.emit_note(s, h.channel, h.note, vel(&h), gate, out, count);
            } else if let Some(p) = self.pending_notes.iter_mut().find(|p| !p.active) {
                *p = PendingNote { active: true, delay, channel: h.channel, note: h.note, velocity: vel(&h), gate };
                self.any_pending = true;
            }
        }
        count
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_note(
        &mut self,
        offset: usize,
        channel: u8,
        note: u8,
        velocity: u8,
        gate: u32,
        out: &mut [ArpEvent],
        count: usize,
    ) -> usize {
        if count < out.len() {
            out[count] = ArpEvent { offset, is_note_on: true, channel, note, velocity };
            self.push_active(channel, note, gate);
            count + 1
        } else {
            count
        }
    }

    #[inline]
    fn step_samples(params: &ArpParams, bpm: f64, sr: f32) -> f64 {
        let beats_per_step = SYNC_DIV_BEATS[params.rate_div.min(SYNC_DIV_BEATS.len() - 1)];
        (beats_per_step * 60.0 / bpm * sr as f64).max(1.0)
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
        let step = self.cur_steps()[seq_idx];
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

    fn clip_notes(quant: ClipQuant, switch_at_block: usize, n_blocks: usize) -> Vec<(usize, u8)> {
        let mut arp = ArpEngine::new();
        // Clip 3: Down, two octaves.
        let c = ClipData { mode: ArpMode::Down, ..Default::default() };
        arp.set_clip(3, &c);
        let p = ArpParams { on: true, mode: ArpMode::Up, rate_div: 2, gate: 0.5, ..ArpParams::default() };
        arp.note_on(1, 60, 100, &p);
        arp.note_on(1, 64, 100, &p);
        arp.note_on(1, 67, 100, &p);
        let mut evs = [ArpEvent { offset: 0, is_note_on: false, channel: 0, note: 0, velocity: 0 }; 32];
        let mut out = Vec::new();
        for b in 0..n_blocks {
            if b == switch_at_block {
                arp.request_clip(2, quant);
            }
            let k = arp.advance(32, 48_000.0, 120.0, &p, &mut evs);
            for e in &evs[..k] {
                if e.is_note_on {
                    out.push((b * 32 + e.offset, e.note));
                }
            }
        }
        out
    }

    #[test]
    fn clip_switch_is_immediate_or_quantized_to_the_step() {
        // 6000 samples per 1/16 step at 120 BPM. Block 100 = sample 3200 (mid step 0).
        let off = clip_notes(ClipQuant::Off, 100, 600);
        // Immediate: step_idx restarts at 0, so the Down clip is already in force for the next step.
        assert_eq!(off[0], (0, 60));
        assert_eq!(off[1], (6001, 67), "Down order after an immediate switch: {off:?}");
        let step = clip_notes(ClipQuant::Step, 100, 600);
        assert_eq!(step[1].0, 6001, "step boundary stays on the grid");
        assert_eq!(step[1].1, 67);
        // Bar = 16 steps of 1/16: the Up pattern keeps running until sample 96000.
        let bar = clip_notes(ClipQuant::Bar, 100, 4000);
        let at_bar: Vec<_> = bar.iter().filter(|(t, _)| *t >= 95_000).take(2).collect();
        assert!((at_bar[0].0 as i64 - 96_000).abs() <= 2, "switch lands on the bar line: {at_bar:?}");
        assert_eq!(at_bar[0].1, 67, "the new clip (Down) starts at its first step");
        assert!(bar.iter().filter(|(t, _)| *t < 95_000).map(|x| x.1).eq((0..16).map(|i| [60, 64, 67][i % 3])));
    }

    #[test]
    fn clip_settings_do_not_leak_into_clip_one() {
        let mut arp = ArpEngine::new();
        let c = ClipData { rate_div: 4, ..Default::default() };
        arp.set_clip(2, &c);
        let p = ArpParams { on: true, rate_div: 2, ..ArpParams::default() };
        assert_eq!(arp.effective_params(&p).rate_div, 2);
        arp.request_clip(1, ClipQuant::Off);
        assert_eq!(arp.effective_params(&p).rate_div, 4);
        assert!(arp.effective_params(&p).on);
        arp.request_clip(0, ClipQuant::Off);
        assert_eq!(arp.effective_params(&p).rate_div, 2);
        assert!(arp.clip(1).is_none() && arp.clip(13).is_none() && arp.clip(2).is_some());
    }

    fn note_clip_events(strum: Strum, blocks: usize) -> Vec<(usize, u8, bool)> {
        let mut arp = ArpEngine::new();
        let note = |start: f32, len: f32, key: i8, strum: Strum| ClipNote { start, len, key, vel: 127, strum };
        // Out of order on purpose: the engine sorts by start.
        arp.set_note_clip(
            1,
            4.0,
            &[note(2.0, 0.5, -1, strum), note(1.0, 0.5, 1, Strum::None), note(0.0, 0.5, 0, Strum::None)],
        );
        let p = ArpParams { on: true, ..ArpParams::default() };
        for n in [67, 60, 64] {
            arp.note_on(1, n, 127, &p);
        }
        let mut evs = [ArpEvent { offset: 0, is_note_on: false, channel: 0, note: 0, velocity: 0 }; 32];
        let mut out = Vec::new();
        for b in 0..blocks {
            let k = arp.advance(32, 48_000.0, 120.0, &p, &mut evs);
            for e in &evs[..k] {
                out.push((b * 32 + e.offset, e.note, e.is_note_on));
            }
        }
        out
    }

    #[test]
    fn note_clip_plays_keys_and_chord_rows_on_the_beat_clock() {
        // 120 BPM at 48 kHz: one beat is 24000 samples. Two bars = 192000 samples.
        let ev = note_clip_events(Strum::Up, 6200);
        let on: Vec<_> = ev.iter().filter(|e| e.2).map(|e| (e.0, e.1)).collect();
        let near = |a: usize, b: usize| (a as i64 - b as i64).abs() <= 2;
        assert!(near(on[0].0, 0) && on[0].1 == 60, "{on:?}");
        assert!(near(on[1].0, 24_000) && on[1].1 == 64, "{on:?}");
        // Chord row at beat 2 strummed up: 1/32 beat = 750 samples between keys.
        assert!(near(on[2].0, 48_000) && on[2].1 == 60);
        assert!(near(on[3].0, 48_750) && on[3].1 == 64);
        assert!(near(on[4].0, 49_500) && on[4].1 == 67);
        // The clip loops after 4 beats.
        assert!(near(on[5].0, 96_000) && on[5].1 == 60, "{on:?}");
        // Gate: the first note ends half a beat later.
        let off = ev.iter().find(|e| !e.2).unwrap();
        assert!(near(off.0, 12_000) && off.1 == 60);
        // Down strum starts on the highest key.
        let down = note_clip_events(Strum::Down, 2000);
        let on: Vec<_> = down.iter().filter(|e| e.2).map(|e| e.1).collect();
        assert_eq!(&on[2..5], &[67, 64, 60]);
    }

    #[test]
    fn chord_mode_plays_all_keys_and_strum_areas_pick_the_direction() {
        let mut arp = ArpEngine::new();
        let note = |start: f32, key: i8| ClipNote { start, len: 0.5, key, vel: 127, strum: Strum::None };
        // Two key notes at beat 0 make one chord; beat 1 lies in a Down area; beat 2 is plain.
        arp.set_note_clip(1, 4.0, &[note(0.0, 0), note(0.0, 1), note(1.0, 0), note(2.0, 0)]);
        arp.set_note_clip_options(1, true, &[StrumArea { start: 0.5, len: 1.0, dir: Strum::Down }]);
        let p = ArpParams { on: true, ..ArpParams::default() };
        for n in [60, 64, 67] {
            arp.note_on(1, n, 127, &p);
        }
        let mut evs = [ArpEvent { offset: 0, is_note_on: false, channel: 0, note: 0, velocity: 0 }; 32];
        let mut on = Vec::new();
        for b in 0..2200 {
            let k = arp.advance(32, 48_000.0, 120.0, &p, &mut evs);
            on.extend(evs[..k].iter().filter(|e| e.is_note_on).map(|e| (b * 32 + e.offset, e.note)));
        }
        let near = |a: usize, b: usize| (a as i64 - b as i64).abs() <= 2;
        let notes: Vec<u8> = on.iter().map(|e| e.1).collect();
        // Beat 0: one chord, together. Beat 1: strummed down. Beat 2: together again.
        assert_eq!(&notes[..9], &[60, 64, 67, 67, 64, 60, 60, 64, 67], "{on:?}");
        assert!(near(on[0].0, 0) && near(on[2].0, 0));
        assert!(near(on[3].0, 24_000) && near(on[4].0, 24_750) && near(on[5].0, 25_500));
        assert!(near(on[6].0, 48_000) && near(on[8].0, 48_000));
    }

    #[test]
    fn switching_between_step_and_note_clips_keeps_timing() {
        let mut arp = ArpEngine::new();
        let note = ClipNote { start: 0.0, len: 0.25, key: 0, vel: 100, strum: Strum::None };
        arp.set_note_clip(3, 1.0, &[note]);
        let p = ArpParams { on: true, ..ArpParams::default() };
        arp.note_on(1, 60, 100, &p);
        let mut evs = [ArpEvent { offset: 0, is_note_on: false, channel: 0, note: 0, velocity: 0 }; 32];
        let mut hits = Vec::new();
        for b in 0..1600 {
            if b == 100 {
                arp.request_clip(2, ClipQuant::Off);
            }
            if b == 800 {
                arp.request_clip(0, ClipQuant::Off);
            }
            let k = arp.advance(32, 48_000.0, 120.0, &p, &mut evs);
            for e in &evs[..k] {
                if e.is_note_on {
                    hits.push((b, e.offset));
                }
            }
        }
        // Step clip: one note per 6000 samples before block 100; the note clip then fires every beat
        // (24000 samples = 750 blocks) from the switch; clip 1 resumes after block 800.
        let in_note_clip: Vec<_> = hits.iter().filter(|h| h.0 >= 100 && h.0 < 800).collect();
        assert_eq!(in_note_clip.len(), 1, "{hits:?}");
        assert_eq!(*in_note_clip[0], (100, 0));
        assert!(hits.iter().any(|h| h.0 >= 800), "step clip resumes");
    }
}

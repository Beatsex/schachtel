//! MIDI expression state: per-channel pitch bend, slide (CC74) and pressure, MPE zones (RPN 6)
//! and bend ranges (RPN 0), plus the non-MPE fallback where all channels act as one (global bend,
//! mod wheel, channel and poly aftertouch). Fixed-size, no allocation: safe on the audio thread.
//!
//! Voices read their values at control rate through [`Expression::voice`]; values that arrive
//! before a note-on (MPE controllers send initial bend/slide/pressure first) are simply already
//! in the channel state when the note starts.

use schachtel_engines::midi::MidiMessage;

/// MPE zone selection.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ZoneMode {
    /// Follow the controller's MPE Configuration Message (RPN 6); lower zone with 15 members
    /// until one arrives.
    Auto,
    /// Lower zone: master channel 1, members 2–16.
    Lower,
    /// Upper zone: master channel 16, members 15 down to 1.
    Upper,
}

impl ZoneMode {
    /// From the registry enum index of `mpe_zone`.
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => ZoneMode::Lower,
            2 => ZoneMode::Upper,
            _ => ZoneMode::Auto,
        }
    }
}

/// Expression values for one voice.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct VoiceExpr {
    /// Pitch offset in semitones (bend × range; MPE: member + master channel).
    pub pitch: f32,
    /// Slide / timbre 0..1; 0.5 is neutral.
    pub slide: f32,
    /// Pressure 0..1.
    pub pressure: f32,
}

impl Default for VoiceExpr {
    fn default() -> Self {
        Self { pitch: 0.0, slide: 0.5, pressure: 0.0 }
    }
}

const RPN_BEND_RANGE: u16 = 0;
const RPN_MPE_CONFIG: u16 = 6;
/// MIDI channel indices of the zone masters.
const LOWER_MASTER: usize = 0;
const UPPER_MASTER: usize = 15;

#[derive(Copy, Clone, Debug)]
struct Channel {
    /// Pitch bend -1..1.
    bend: f32,
    /// Bend range in semitones.
    range: f32,
    /// CC74, if any was received.
    slide: Option<f32>,
    /// Channel pressure 0..1.
    pressure: f32,
    rpn_msb: u8,
    rpn_lsb: u8,
    /// An RPN (not an NRPN, not the null RPN) is selected.
    rpn_valid: bool,
    data_msb: u8,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            bend: 0.0,
            range: 2.0,
            slide: None,
            pressure: 0.0,
            rpn_msb: 127,
            rpn_lsb: 127,
            rpn_valid: false,
            data_msb: 0,
        }
    }
}

/// Role of a MIDI channel in MPE mode.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Role {
    /// Zone master: its expression applies to every member of the zone.
    Master,
    /// Member channel of the zone whose master is at this index.
    Member(usize),
    /// Outside any zone: a channel with its own expression.
    Free,
}

/// MIDI CC resting values (0..1): Volume (7) and Expression (11) full, Pan (10) centred.
const CC_REST: [f32; 128] = {
    let mut v = [0.0; 128];
    v[7] = 1.0;
    v[10] = 0.5;
    v[11] = 1.0;
    v
};

/// Expression state of the whole synth.
#[derive(Clone, Debug)]
pub struct Expression {
    ch: [Channel; 16],
    mpe: bool,
    mode: ZoneMode,
    /// Lower / upper zone member counts from RPN 6 (used in [`ZoneMode::Auto`]).
    lower: u8,
    upper: u8,
    member_range: f32,
    master_range: f32,
    // Non-MPE fallback: all channels act as one.
    bend: f32,
    range: f32,
    slide: Option<f32>,
    mod_wheel: f32,
    /// Last value of every CC number on any channel, `0..1` (selectable mod sources CC A–D).
    cc: [f32; 128],
    pressure: f32,
    poly: [f32; 128],
}

impl Default for Expression {
    fn default() -> Self {
        let mut e = Self {
            ch: [Channel::default(); 16],
            mpe: false,
            mode: ZoneMode::Auto,
            lower: 15,
            upper: 0,
            member_range: 48.0,
            master_range: 2.0,
            bend: 0.0,
            range: 2.0,
            slide: None,
            mod_wheel: 0.0,
            cc: CC_REST,
            pressure: 0.0,
            poly: [0.0; 128],
        };
        e.reset_ranges();
        e
    }
}

impl Expression {
    /// Apply parameter settings. Changing any of them resets the bend ranges to these defaults
    /// (overriding earlier RPN 0 messages).
    pub fn configure(&mut self, mpe: bool, mode: ZoneMode, member_range: f32, master_range: f32) {
        if (mpe, mode, member_range, master_range) == (self.mpe, self.mode, self.member_range, self.master_range) {
            return;
        }
        self.mpe = mpe;
        self.mode = mode;
        self.member_range = member_range;
        self.master_range = master_range;
        self.reset_ranges();
    }

    /// Whether MPE mode is on.
    pub fn mpe(&self) -> bool {
        self.mpe
    }

    /// Global mod wheel (CC 1), `0..1`.
    pub fn mod_wheel(&self) -> f32 {
        self.mod_wheel
    }

    /// Last value of controller `n` (`0..127`), `0..1`: any channel, or in MPE mode masters and
    /// channels outside the zones (member channels carry per-note expression).
    pub fn cc(&self, n: u8) -> f32 {
        self.cc[n as usize & 127]
    }

    /// Global normalized pitch bend, `-1..+1`.
    pub fn global_bend(&self) -> f32 {
        self.bend
    }

    /// Forget all controller state (bend, slide, pressure, RPN selection); keeps the configuration.
    pub fn reset(&mut self) {
        for c in self.ch.iter_mut() {
            let range = c.range;
            *c = Channel { range, ..Channel::default() };
        }
        self.bend = 0.0;
        self.slide = None;
        self.mod_wheel = 0.0;
        self.pressure = 0.0;
        self.poly = [0.0; 128];
        self.cc = CC_REST;
    }

    fn zones(&self) -> (u8, u8) {
        match self.mode {
            ZoneMode::Auto => (self.lower, self.upper),
            ZoneMode::Lower => (15, 0),
            ZoneMode::Upper => (0, 15),
        }
    }

    fn role(&self, ch: usize) -> Role {
        let (lower, upper) = self.zones();
        if lower > 0 && ch == LOWER_MASTER || upper > 0 && ch == UPPER_MASTER {
            Role::Master
        } else if lower > 0 && (1..=lower as usize).contains(&ch) {
            Role::Member(LOWER_MASTER)
        } else if upper > 0 && ch >= 15 - upper as usize && ch < UPPER_MASTER {
            Role::Member(UPPER_MASTER)
        } else {
            Role::Free
        }
    }

    /// In MPE mode, whether notes on `channel` own the channel's expression (one note per
    /// channel). Only zone member channels do; zone masters and channels outside every zone (e.g.
    /// after RPN 6 with zone size 0) play polyphonically like a normal keyboard channel.
    pub fn is_per_note_channel(&self, channel: u8) -> bool {
        self.mpe && matches!(self.role(channel as usize & 15), Role::Member(_))
    }

    /// A note on `channel` was released. Pressure belongs to the note: a per-note channel and the
    /// key's poly aftertouch drop to 0 so the next note there starts at 0 (CLAUDE.md "MPE": initial
    /// pressure 0) even if the controller never sent a final pressure 0. Bend keeps tracking in
    /// the release and slide keeps the last CC74, so both stay.
    pub fn note_off(&mut self, channel: u8, note: u8) {
        if self.is_per_note_channel(channel) {
            self.ch[channel as usize & 15].pressure = 0.0;
        }
        self.poly[note as usize & 127] = 0.0;
    }

    fn reset_ranges(&mut self) {
        for i in 0..16 {
            let member = self.mpe && matches!(self.role(i), Role::Member(_));
            self.ch[i].range = if member { self.member_range } else { self.master_range };
        }
        self.range = self.master_range;
    }

    /// Update the state from a channel message (notes are ignored here).
    pub fn handle(&mut self, msg: MidiMessage) {
        match msg {
            MidiMessage::PitchBend { channel, value } => {
                let b = ((value as f32 - 8192.0) / 8192.0).clamp(-1.0, 1.0);
                self.ch[channel as usize & 15].bend = b;
                self.bend = b;
            }
            MidiMessage::ChannelPressure { channel, value } => {
                let p = value as f32 / 127.0;
                self.ch[channel as usize & 15].pressure = p;
                self.pressure = p;
            }
            MidiMessage::PolyPressure { note, value, .. } => {
                self.poly[note as usize & 127] = value as f32 / 127.0;
            }
            MidiMessage::ControlChange { channel, controller, value } => {
                self.control_change(channel as usize & 15, controller, value)
            }
            _ => {}
        }
    }

    fn control_change(&mut self, ch: usize, cc: u8, value: u8) {
        let v = value as f32 / 127.0;
        // CC sources are global: MPE member channels carry per-note expression instead.
        if !self.is_per_note_channel(ch as u8) {
            self.cc[cc as usize & 127] = v;
        }
        let c = &mut self.ch[ch];
        match cc {
            1 => self.mod_wheel = v,
            74 => {
                c.slide = Some(v);
                self.slide = Some(v);
            }
            101 => {
                c.rpn_msb = value;
                c.rpn_valid = !(c.rpn_msb == 127 && c.rpn_lsb == 127);
            }
            100 => {
                c.rpn_lsb = value;
                c.rpn_valid = !(c.rpn_msb == 127 && c.rpn_lsb == 127);
            }
            // NRPN selection: data entry no longer addresses an RPN.
            98 | 99 => c.rpn_valid = false,
            6 => {
                c.data_msb = value;
                self.data_entry(ch, value, 0);
            }
            38 => {
                let msb = c.data_msb;
                self.data_entry(ch, msb, value);
            }
            121 => {
                // Reset all controllers.
                let c = &mut self.ch[ch];
                c.bend = 0.0;
                c.slide = None;
                c.pressure = 0.0;
                self.bend = 0.0;
                self.slide = None;
                self.mod_wheel = 0.0;
                self.pressure = 0.0;
                self.poly = [0.0; 128];
                // RP-015: Expression back to 127; keep Bank Select, Volume, Pan, sound controllers
                // (70–79) and effect depths (91–95); other controllers go to 0.
                for (n, v) in self.cc.iter_mut().enumerate() {
                    if !matches!(n, 0 | 7 | 10 | 32 | 70..=79 | 91..=95) {
                        *v = CC_REST[n];
                    }
                }
            }
            _ => {}
        }
    }

    fn data_entry(&mut self, ch: usize, msb: u8, lsb: u8) {
        let c = self.ch[ch];
        if !c.rpn_valid {
            return;
        }
        match ((c.rpn_msb as u16) << 7) | c.rpn_lsb as u16 {
            RPN_BEND_RANGE => {
                let range = (msb as f32 + lsb.min(99) as f32 / 100.0).min(96.0);
                self.range = range;
                match (self.mpe, self.role(ch)) {
                    // A member channel's RPN 0 sets the range of every member of its zone.
                    (true, Role::Member(m)) => {
                        for i in 0..16 {
                            if self.role(i) == Role::Member(m) {
                                self.ch[i].range = range;
                            }
                        }
                    }
                    _ => self.ch[ch].range = range,
                }
            }
            RPN_MPE_CONFIG if self.mode == ZoneMode::Auto && lsb == 0 => {
                let n = msb.min(15);
                // With both zones active there are 14 member channels between the two masters;
                // configuring one zone shrinks the other so they never overlap.
                match ch {
                    LOWER_MASTER => {
                        self.lower = n;
                        if n > 0 {
                            self.upper = self.upper.min(14u8.saturating_sub(n));
                        }
                    }
                    UPPER_MASTER => {
                        self.upper = n;
                        if n > 0 {
                            self.lower = self.lower.min(14u8.saturating_sub(n));
                        }
                    }
                    _ => return,
                }
                // A (re)configured zone starts with default bend ranges (MPE spec).
                self.reset_ranges();
            }
            _ => {}
        }
    }

    /// Expression of a note on `channel`.
    pub fn voice(&self, channel: u8, note: u8) -> VoiceExpr {
        if !self.mpe {
            return VoiceExpr {
                pitch: self.bend * self.range,
                slide: (self.slide.unwrap_or(0.5) + 0.5 * self.mod_wheel).clamp(0.0, 1.0),
                pressure: self.pressure.max(self.poly[note as usize & 127]),
            };
        }
        let ch = channel as usize & 15;
        let c = &self.ch[ch];
        let own = VoiceExpr { pitch: c.bend * c.range, slide: c.slide.unwrap_or(0.5), pressure: c.pressure };
        match self.role(ch) {
            Role::Member(m) => {
                let m = &self.ch[m];
                VoiceExpr {
                    pitch: own.pitch + m.bend * m.range,
                    slide: (own.slide + m.slide.unwrap_or(0.5) - 0.5).clamp(0.0, 1.0),
                    pressure: (own.pressure + m.pressure).clamp(0.0, 1.0),
                }
            }
            Role::Master | Role::Free => own,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use schachtel_engines::midi::parse;

    fn send(e: &mut Expression, bytes: &[[u8; 3]]) {
        for b in bytes {
            if let Some(m) = parse(*b) {
                e.handle(m);
            }
        }
    }

    fn mpe() -> Expression {
        let mut e = Expression::default();
        e.configure(true, ZoneMode::Auto, 48.0, 2.0);
        e
    }

    #[test]
    fn member_bend_moves_only_its_channel_master_moves_all() {
        let mut e = mpe();
        // Ch 2 (index 1) bends up fully: +48 st × 8191/8192.
        send(&mut e, &[[0xE1, 0x7F, 0x7F]]);
        assert!((e.voice(1, 60).pitch - 48.0 * 8191.0 / 8192.0).abs() < 1e-3);
        assert_eq!(e.voice(2, 60).pitch, 0.0);
        // Master (ch 1) bends down fully: −2 st on every member.
        send(&mut e, &[[0xE0, 0x00, 0x00]]);
        assert!((e.voice(2, 60).pitch + 2.0).abs() < 1e-4);
        assert!((e.voice(1, 60).pitch - (48.0 * 8191.0 / 8192.0 - 2.0)).abs() < 1e-3);
    }

    #[test]
    fn rpn0_sets_bend_range_for_the_zone_members() {
        let mut e = mpe();
        // RPN 0 on ch 3 (member): 12 semitones.
        send(&mut e, &[[0xB2, 101, 0], [0xB2, 100, 0], [0xB2, 6, 12], [0xB2, 38, 0]]);
        send(&mut e, &[[0xE4, 0x7F, 0x7F]]);
        assert!((e.voice(4, 60).pitch - 12.0 * 8191.0 / 8192.0).abs() < 1e-3);
        // NRPN data entry must not change the range.
        send(&mut e, &[[0xB4, 99, 0], [0xB4, 98, 0], [0xB4, 6, 1]]);
        assert!((e.voice(4, 60).pitch - 12.0 * 8191.0 / 8192.0).abs() < 1e-3);
    }

    #[test]
    fn rpn6_configures_the_upper_zone() {
        let mut e = mpe();
        // MPE configuration on ch 16: upper zone with 7 members (ch 9–15), lower zone shrinks to
        // 7 members (ch 2–8) so the zones don't overlap.
        send(&mut e, &[[0xBF, 101, 0], [0xBF, 100, 6], [0xBF, 6, 7]]);
        assert_eq!(e.zones(), (7, 7));
        assert_eq!(e.role(15), Role::Master);
        assert_eq!(e.role(14), Role::Member(UPPER_MASTER));
        assert_eq!(e.role(8), Role::Member(UPPER_MASTER));
        assert_eq!(e.role(7), Role::Member(LOWER_MASTER));
        // Upper master bend reaches upper members only.
        send(&mut e, &[[0xEF, 0x7F, 0x7F]]);
        assert!(e.voice(10, 60).pitch > 1.9);
        assert_eq!(e.voice(3, 60).pitch, 0.0);
        // A fixed zone mode ignores RPN 6.
        e.configure(true, ZoneMode::Lower, 48.0, 2.0);
        assert_eq!(e.zones(), (15, 0));
    }

    #[test]
    fn slide_and_pressure_defaults_and_master_combination() {
        let mut e = mpe();
        assert_eq!(e.voice(1, 60), VoiceExpr { pitch: 0.0, slide: 0.5, pressure: 0.0 });
        send(&mut e, &[[0xB1, 74, 127], [0xD1, 64, 0]]);
        let v = e.voice(1, 60);
        assert_eq!(v.slide, 1.0);
        assert!((v.pressure - 64.0 / 127.0).abs() < 1e-6);
    }

    #[test]
    fn zone_size_zero_turns_the_zone_off() {
        let mut e = mpe();
        // RPN 6 on ch 1 with 0 members: no zone left, every channel is a normal channel.
        send(&mut e, &[[0xB0, 101, 0], [0xB0, 100, 6], [0xB0, 6, 0]]);
        assert_eq!(e.zones(), (0, 0));
        for ch in 0..16 {
            assert_eq!(e.role(ch), Role::Free);
            assert!(!e.is_per_note_channel(ch as u8), "ch {ch} must stay polyphonic");
        }
        // Normal channels get the master (keyboard) bend range, not ±48.
        send(&mut e, &[[0xE0, 0x7F, 0x7F]]);
        assert!((e.voice(0, 60).pitch - 2.0 * 8191.0 / 8192.0).abs() < 1e-3);
        // A 7-member lower zone leaves ch 9–16 outside every zone.
        send(&mut e, &[[0xB0, 6, 7]]);
        assert!(e.is_per_note_channel(7));
        assert!(!e.is_per_note_channel(8));
    }

    #[test]
    fn null_rpn_and_cents() {
        let mut e = mpe();
        // RPN 0 with 12 semitones + 50 cents (CC 38) on member ch 2.
        send(&mut e, &[[0xB1, 101, 0], [0xB1, 100, 0], [0xB1, 6, 12], [0xB1, 38, 50]]);
        send(&mut e, &[[0xE1, 0x7F, 0x7F]]);
        assert!((e.voice(1, 60).pitch - 12.5 * 8191.0 / 8192.0).abs() < 1e-3);
        // Null RPN (127/127): later data entry changes nothing.
        send(&mut e, &[[0xB1, 101, 127], [0xB1, 100, 127], [0xB1, 6, 3]]);
        assert!((e.voice(1, 60).pitch - 12.5 * 8191.0 / 8192.0).abs() < 1e-3);
    }

    #[test]
    fn note_off_resets_pressure_but_keeps_bend_and_slide() {
        let mut e = mpe();
        send(&mut e, &[[0xE1, 0x00, 0x50], [0xB1, 74, 100], [0xD1, 90, 0]]);
        e.note_off(1, 60);
        let v = e.voice(1, 62);
        assert_eq!(v.pressure, 0.0);
        assert_eq!(v.slide, 100.0 / 127.0);
        assert!(v.pitch != 0.0);
        // Without any CC74, slide starts at the neutral 0.5.
        assert_eq!(e.voice(2, 60).slide, 0.5);
        // Poly aftertouch of a released key is gone too (non-MPE).
        let mut e = Expression::default();
        send(&mut e, &[[0xA0, 60, 100]]);
        e.note_off(0, 60);
        assert_eq!(e.voice(0, 60).pressure, 0.0);
    }

    #[test]
    fn non_mpe_maps_wheel_aftertouch_and_global_bend() {
        let mut e = Expression::default();
        send(&mut e, &[[0xB0, 1, 127]]);
        assert_eq!(e.voice(0, 60).slide, 1.0);
        send(&mut e, &[[0xD3, 32, 0], [0xA0, 60, 100]]);
        // Channel aftertouch on any channel, poly aftertouch per note: the larger wins.
        assert!((e.voice(5, 61).pressure - 32.0 / 127.0).abs() < 1e-6);
        assert!((e.voice(5, 60).pressure - 100.0 / 127.0).abs() < 1e-6);
        // Bend on any channel bends every note by ±bend_range.
        send(&mut e, &[[0xE7, 0x00, 0x00]]);
        assert!((e.voice(0, 60).pitch + 2.0).abs() < 1e-6);
        send(&mut e, &[[0xB0, 121, 0]]);
        assert_eq!(e.voice(0, 60).pitch, 0.0);
    }

    #[test]
    fn cc_values_start_and_reset_at_their_midi_resting_values() {
        let mut e = Expression::default();
        // Volume and Expression rest at full, Pan centred, everything else at 0.
        assert_eq!((e.cc(7), e.cc(10), e.cc(11), e.cc(1), e.cc(74)), (1.0, 0.5, 1.0, 0.0, 0.0));
        send(&mut e, &[[0xB0, 7, 20], [0xB0, 10, 0], [0xB0, 11, 30], [0xB0, 2, 99], [0xB0, 74, 99], [0xB0, 91, 99]]);
        // Reset All Controllers (RP-015): Expression back to 127; Volume, Pan, sound controllers
        // (70–79) and effect depths (91–95) are kept; other controllers go to 0.
        send(&mut e, &[[0xB0, 121, 0]]);
        assert_eq!(e.cc(11), 1.0);
        assert_eq!(e.cc(2), 0.0);
        assert!((e.cc(7) - 20.0 / 127.0).abs() < 1e-6);
        assert_eq!(e.cc(10), 0.0);
        assert!((e.cc(74) - 99.0 / 127.0).abs() < 1e-6);
        assert!((e.cc(91) - 99.0 / 127.0).abs() < 1e-6);
        e.reset();
        assert_eq!((e.cc(7), e.cc(10), e.cc(11), e.cc(74)), (1.0, 0.5, 1.0, 0.0));
    }

    #[test]
    fn cc_sources_ignore_mpe_member_channels() {
        // Lower zone: master ch 1 (0), members 2–16. Member CC 74 is per-note Slide, not a CC source.
        let mut e = mpe();
        send(&mut e, &[[0xB3, 74, 127]]);
        assert_eq!(e.cc(74), 0.0, "member channel CC must not move the global CC source");
        send(&mut e, &[[0xB0, 74, 127]]);
        assert_eq!(e.cc(74), 1.0, "master channel CC drives the CC source");
        // Without MPE every channel counts.
        let mut e = Expression::default();
        send(&mut e, &[[0xB3, 74, 127]]);
        assert_eq!(e.cc(74), 1.0);
    }
}

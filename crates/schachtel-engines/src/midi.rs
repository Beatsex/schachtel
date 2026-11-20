//! Raw MIDI 1.0 channel-message parser. The channel is kept on every message so MPE (M1c) can be
//! added without restructuring.

/// A parsed channel message. `channel` is 0..=15.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MidiMessage {
    /// Note on with velocity > 0.
    NoteOn { channel: u8, note: u8, velocity: u8 },
    /// Note off (also note on with velocity 0, which reports release velocity 64).
    NoteOff { channel: u8, note: u8, velocity: u8 },
    /// Polyphonic key pressure.
    PolyPressure { channel: u8, note: u8, value: u8 },
    /// Control change.
    ControlChange { channel: u8, controller: u8, value: u8 },
    /// Program change.
    ProgramChange { channel: u8, program: u8 },
    /// Channel pressure.
    ChannelPressure { channel: u8, value: u8 },
    /// Pitch bend, 14-bit, 8192 = centre.
    PitchBend { channel: u8, value: u16 },
}

/// Parse one 3-byte channel message (unused trailing bytes ignored). System and malformed
/// messages return `None`.
pub fn parse(bytes: [u8; 3]) -> Option<MidiMessage> {
    let status = bytes[0];
    if status & 0x80 == 0 || status >= 0xF0 {
        return None;
    }
    let channel = status & 0x0F;
    let d1 = bytes[1] & 0x7F;
    let d2 = bytes[2] & 0x7F;
    Some(match status & 0xF0 {
        0x80 => MidiMessage::NoteOff { channel, note: d1, velocity: d2 },
        0x90 if d2 == 0 => MidiMessage::NoteOff { channel, note: d1, velocity: 64 },
        0x90 => MidiMessage::NoteOn { channel, note: d1, velocity: d2 },
        0xA0 => MidiMessage::PolyPressure { channel, note: d1, value: d2 },
        0xB0 => MidiMessage::ControlChange { channel, controller: d1, value: d2 },
        0xC0 => MidiMessage::ProgramChange { channel, program: d1 },
        0xD0 => MidiMessage::ChannelPressure { channel, value: d1 },
        0xE0 => MidiMessage::PitchBend { channel, value: (d1 as u16) | ((d2 as u16) << 7) },
        _ => return None,
    })
}

/// CC number: sustain pedal.
pub const CC_SUSTAIN: u8 = 64;
/// CC number: all sound off.
pub const CC_ALL_SOUND_OFF: u8 = 120;
/// CC number: all notes off.
pub const CC_ALL_NOTES_OFF: u8 = 123;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_channel_messages() {
        assert_eq!(parse([0x93, 60, 100]), Some(MidiMessage::NoteOn { channel: 3, note: 60, velocity: 100 }));
        assert_eq!(parse([0x93, 60, 0]), Some(MidiMessage::NoteOff { channel: 3, note: 60, velocity: 64 }));
        assert_eq!(parse([0x8F, 61, 20]), Some(MidiMessage::NoteOff { channel: 15, note: 61, velocity: 20 }));
        assert_eq!(parse([0xE0, 0x00, 0x40]), Some(MidiMessage::PitchBend { channel: 0, value: 8192 }));
        assert_eq!(parse([0xE1, 0x7F, 0x7F]), Some(MidiMessage::PitchBend { channel: 1, value: 16383 }));
        assert_eq!(parse([0xB2, 123, 0]), Some(MidiMessage::ControlChange { channel: 2, controller: 123, value: 0 }));
        assert_eq!(parse([0xD4, 77, 0]), Some(MidiMessage::ChannelPressure { channel: 4, value: 77 }));
        assert_eq!(parse([0xF8, 0, 0]), None);
        assert_eq!(parse([0x40, 0, 0]), None);
    }
}

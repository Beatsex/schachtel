//! Oscillator engines, the voice allocator and the raw MIDI parser. No host or framework types.

pub mod engine;
pub mod midi;
pub mod osc;
pub mod voice;
pub mod wavetable;

pub use engine::{Engine, ModFrame};
pub use osc::OscEngine;
pub use voice::{NoteOnResult, VoiceAllocator, VoiceState};
pub use wavetable::{WavetableEngine, WtVoice};

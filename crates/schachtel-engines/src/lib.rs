//! Oscillator engines, the voice allocator and the raw MIDI parser. No host or framework types.

pub mod engine;
pub mod granular;
pub mod midi;
pub mod osc;
pub mod sampler;
pub mod voice;
pub mod wavetable;

pub use engine::{Engine, ModFrame};
pub use granular::{
    pack_grain_point, unpack_grain_point, GranularEngine, GranularSettings, GranularSource, GranularVoice, MAX_GRAINS,
};
pub use osc::{OscEngine, OscKind, OscVoiceState};
pub use sampler::{LoopMode, SampleMap, SampleSettings, SamplerEngine, SamplerVoice, Zone};
pub use voice::{NoteOnResult, VoiceAllocator, VoiceState};
pub use wavetable::{WavetableEngine, WtVoice};

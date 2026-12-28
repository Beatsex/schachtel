//! Oscillator engines, the voice allocator and the raw MIDI parser. No host or framework types.

pub mod arp;
pub mod engine;
pub mod granular;
pub mod midi;
pub mod osc;
pub mod sampler;
pub mod spectral;
pub mod stretch;
pub mod voice;
pub mod wavetable;
pub mod wt_warp;

pub use arp::{
    default_steps, ArpEngine, ArpEvent, ArpMode, ArpParams, ClipData, ClipNote, ClipQuant, NoteClip, SeqStep, Strum,
    StrumArea, MAX_CLIP_NOTES, MAX_STRUM_AREAS, NUM_CLIPS, SEQ_STEPS,
};
pub use engine::{Engine, ModFrame};
pub use granular::{
    pack_grain_point, unpack_grain_point, DensityMode, GrainLoop, GranularEngine, GranularSettings, GranularSource,
    GranularVoice, GranularVoiceMod, LengthMode, ScanMode, SpawnPattern, MAX_GRAINS,
};
pub use osc::{OscEngine, OscKind, OscVoiceState};
pub use sampler::{LoopMode, SampleMap, SampleSettings, SamplerEngine, SamplerVoice, Zone};
pub use schachtel_dsp::phase_warp::{PhaseWarpExt, PhaseWarpMode, PhaseWarpSlot, REMAP_POINTS};
pub use schachtel_dsp::wavetable::SpectralWarpMode;
pub use spectral::{
    SpWarpMode, SpectralEngine, SpectralFilterMode, SpectralModMode, SpectralModSource, SpectralSettings,
    SpectralSource, SpectralVoice, SpectralVoiceMod, UNI_MAX as SPECTRAL_UNI_MAX,
};
pub use stretch::{StretchEngine, StretchSettings, StretchSource, StretchVoice, StretchVoiceMod};
pub use voice::{NoteOffAction, NoteOnResult, VoiceAllocator, VoiceMode, VoiceState};
pub use wavetable::{UnisonCurve, UnisonMode, UnisonSettings, UnisonStack, WavetableEngine, WtVoice};

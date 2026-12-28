//! Host-agnostic schachtel synthesizer. Owns everything audible and every parameter; front ends
//! (CLAP/standalone, later Max for Live) are thin adapters over [`Synth`].

pub mod audio;
mod b64;
pub mod cycles;
pub mod drift;
pub mod expression;
pub mod ir;
pub mod mod_matrix;
pub mod params;
pub mod patch;
pub mod pitch_quant;
pub mod synth;
pub mod tables;
pub mod transport;
pub mod tuning;
pub mod wav;
pub mod zones;

pub use expression::{VoiceExpr, ZoneMode};
pub use mod_matrix::{
    ModCurve, ModMatrix, ModRoute, ModSource, ModTarget, RouteCurvePoints, MAX_LFO_POINTS, MAX_MOD_ROUTES,
    MAX_ROUTE_CURVE_POINTS,
};
pub use params::{
    ParamKind, ParamSpec, Pid, Unit, BUS_FX_BASE, BUS_LEVELS, BUS_SENDS, FX_RACK_PARAMS, NUM_PARAMS, PARAMS,
};
pub use patch::{
    ClipSpec, IrSource, LfoPointSpec, NoteClipSpec, NoteSpec, Patch, PatchBlobs, SampleSource, SeqStepSpec,
    StrumAreaSpec, TableRef, WtImport, ZoneSpec,
};
pub use schachtel_dsp::fx::{
    FxLane, FxModuleId, FxRack, IrLayout, PreparedIr, CONVOLVE_LATENCY, DEFAULT_FX_ORDER, FX_SLOTS,
};
pub use schachtel_dsp::stft::{pack_spectrum_bands, unpack_spectrum_bands, SPECTRAL_LATENCY, SPECTRUM_BANDS};
pub use schachtel_dsp::wavetable::BUILTIN_NAMES;
pub use schachtel_engines::{
    pack_grain_point, unpack_grain_point, ArpMode, ClipData, ClipNote, ClipQuant, NoteClip, SeqStep, Strum, StrumArea,
    MAX_CLIP_NOTES, MAX_STRUM_AREAS, NUM_CLIPS, SEQ_STEPS,
};
pub use synth::{Synth, METER_CHANNELS};
pub use tables::{TableLoader, SAMPLE_RETRY_EVERY};
pub use transport::{Clock, InternalClock, Transport};
pub use tuning::{KeyMap, Scale, Tuning, TuningSource};

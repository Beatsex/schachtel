//! Pure DSP building blocks for schachtel: math helpers, interpolation, band-limited wavetables,
//! sub-oscillator shapes, noise, envelopes, smoothers. No host or framework types.

pub mod env;
pub mod filter;
pub mod fx;
pub mod interp;
pub mod lfo;
pub mod math;
pub mod noise;
pub mod output;
pub mod oversample;
pub mod pan;
pub mod paulstretch;
pub mod phase_warp;
pub mod rng;
pub mod sample;
pub mod smooth;
pub mod spectrum;
pub mod stft;
pub mod subosc;
pub mod wavetable;
pub mod window;

/// Control-rate block length in samples. Modulation, envelopes and parameter smoothing are
/// evaluated once per control block and ramped linearly in between.
pub const CONTROL_BLOCK: usize = 32;

/// Maximum polyphony.
pub const MAX_VOICES: usize = 16;

/// Maximum unison voices per oscillator.
pub const MAX_UNISON: usize = 16;

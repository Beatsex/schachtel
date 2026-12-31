//! 64-slot modulation matrix with auxiliary source scaling, remap curves, and zero-cost
//! evaluation when inactive.
//!
//! Only active, unmuted routes with non-zero amount are evaluated, and bitmasks track which
//! LFOs and secondary envelopes are referenced so unused modulators cost 0 CPU.

use schachtel_dsp::lfo::LfoCurveLut;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::patch::LfoPointSpec;

/// Maximum number of modulation routes in one patch.
pub const MAX_MOD_ROUTES: usize = 64;
/// Number of user macro knobs (`macro_1` .. `macro_8`).
pub const NUM_MACROS: usize = 8;
/// Number of modulation LFOs (`lfo1` .. `lfo10`).
pub const NUM_LFOS: usize = 10;
/// Most breakpoints of a custom LFO curve a route can address.
pub const MAX_LFO_POINTS: usize = 64;
/// Number of envelopes (`env1` = amp, `env2`, `env3`).
pub const NUM_ENVS: usize = 3;

/// Modulation source selector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ModSource {
    /// Disabled / no source (aux = `None` means unscaled `1.0`).
    #[default]
    None = 0,
    /// Amp envelope (Env 1), `0..1`.
    Env1 = 1,
    /// Modulation envelope 2, `0..1`.
    Env2 = 2,
    /// Modulation envelope 3, `0..1`.
    Env3 = 3,
    /// LFO 1, `-1..+1` (or `0..1` if unipolar).
    Lfo1 = 4,
    /// LFO 2, `-1..+1`.
    Lfo2 = 5,
    /// LFO 3, `-1..+1`.
    Lfo3 = 6,
    /// LFO 4, `-1..+1`.
    Lfo4 = 7,
    /// LFO 5, `-1..+1`.
    Lfo5 = 8,
    /// LFO 6, `-1..+1`.
    Lfo6 = 9,
    /// LFO 7, `-1..+1`.
    Lfo7 = 10,
    /// LFO 8, `-1..+1`.
    Lfo8 = 11,
    /// Macro 1, `0..1`.
    Macro1 = 12,
    /// Macro 2, `0..1`.
    Macro2 = 13,
    /// Macro 3, `0..1`.
    Macro3 = 14,
    /// Macro 4, `0..1`.
    Macro4 = 15,
    /// Macro 5, `0..1`.
    Macro5 = 16,
    /// Macro 6, `0..1`.
    Macro6 = 17,
    /// Macro 7, `0..1`.
    Macro7 = 18,
    /// Macro 8, `0..1`.
    Macro8 = 19,
    /// Note-on velocity (Strike), `0..1`.
    Velocity = 20,
    /// MIDI note relative to C4 (60), `[-1, +1]` over ±4 octaves.
    Keytrack = 21,
    /// Per-note deterministic random value, `0..1`.
    Random = 22,
    /// Mod wheel (CC 1), `0..1`.
    ModWheel = 23,
    /// Pitch bend, `-1..+1`.
    PitchBend = 24,
    /// Channel / MPE pressure (aftertouch), `0..1`.
    Aftertouch = 25,
    /// MPE Slide / CC 74, `0..1`.
    Slide = 26,
    /// Note-off release velocity (Lift), `0..1`.
    Lift = 27,
    /// Step sequencer modulation lane 1 (M5e), `0..1`.
    SeqMod1 = 28,
    /// Step sequencer modulation lane 2 (M5e), `0..1`.
    SeqMod2 = 29,
    /// Modulation envelope 4, `0..1`.
    Env4 = 30,
    /// Modulation envelope 5, `0..1`.
    Env5 = 31,
    /// Modulation envelope 6, `0..1`.
    Env6 = 32,
    /// MIDI CC chosen by `cc1_num`, `0..1` (last value on any channel).
    Cc1 = 33,
    /// MIDI CC chosen by `cc2_num`, `0..1`.
    Cc2 = 34,
    /// MIDI CC chosen by `cc3_num`, `0..1`.
    Cc3 = 35,
    /// MIDI CC chosen by `cc4_num`, `0..1`.
    Cc4 = 36,
    /// LFO 9, `-1..+1`.
    Lfo9 = 37,
    /// LFO 10, `-1..+1`.
    Lfo10 = 38,
    /// LFO 1 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo1Y = 39,
    /// LFO 2 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo2Y = 40,
    /// LFO 3 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo3Y = 41,
    /// LFO 4 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo4Y = 42,
    /// LFO 5 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo5Y = 43,
    /// LFO 6 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo6Y = 44,
    /// LFO 7 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo7Y = 45,
    /// LFO 8 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo8Y = 46,
    /// LFO 9 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo9Y = 47,
    /// LFO 10 secondary Y axis (Path / 2D Chaos), `-1..+1`.
    Lfo10Y = 48,
    /// Active voice count normalized to voice limit (`active / limit`, `0..1`).
    ActiveVoices = 49,
    /// Alternating 0/1 per note-on.
    Alt1 = 50,
    /// Alternating 1/0 per note-on (inverse of `Alt1`).
    Alt2 = 51,
    /// Second independent per-note deterministic random value, `0..1`.
    Random2 = 52,
    /// Per-route independent deterministic random value, `0..1`.
    DiscreteRandom = 53,
    /// Normalized voice index (`voice / (limit - 1)`, `0..1`).
    VoiceIndex = 54,
    /// Constant `1.0` source.
    Fixed = 55,
}

/// Sources of the modulation envelopes Env 2 … Env 6, in envelope order.
pub const MOD_ENV_SOURCES: [ModSource; 5] =
    [ModSource::Env2, ModSource::Env3, ModSource::Env4, ModSource::Env5, ModSource::Env6];

/// Sources of the four selectable MIDI CC slots.
pub const CC_SOURCES: [ModSource; 4] = [ModSource::Cc1, ModSource::Cc2, ModSource::Cc3, ModSource::Cc4];

/// Primary (X) sources of LFO 1–10.
pub const LFO_SOURCES: [ModSource; NUM_LFOS] = [
    ModSource::Lfo1,
    ModSource::Lfo2,
    ModSource::Lfo3,
    ModSource::Lfo4,
    ModSource::Lfo5,
    ModSource::Lfo6,
    ModSource::Lfo7,
    ModSource::Lfo8,
    ModSource::Lfo9,
    ModSource::Lfo10,
];

/// Secondary (Y) sources of LFO 1–10.
pub const LFO_Y_SOURCES: [ModSource; NUM_LFOS] = [
    ModSource::Lfo1Y,
    ModSource::Lfo2Y,
    ModSource::Lfo3Y,
    ModSource::Lfo4Y,
    ModSource::Lfo5Y,
    ModSource::Lfo6Y,
    ModSource::Lfo7Y,
    ModSource::Lfo8Y,
    ModSource::Lfo9Y,
    ModSource::Lfo10Y,
];

impl ModSource {
    /// Total number of source variants.
    pub const COUNT: usize = 56;

    /// All source variants in UI dropdown order.
    pub const ALL: [ModSource; Self::COUNT] = [
        Self::None,
        Self::Env1,
        Self::Env2,
        Self::Env3,
        Self::Env4,
        Self::Env5,
        Self::Env6,
        Self::Lfo1,
        Self::Lfo2,
        Self::Lfo3,
        Self::Lfo4,
        Self::Lfo5,
        Self::Lfo6,
        Self::Lfo7,
        Self::Lfo8,
        Self::Lfo9,
        Self::Lfo10,
        Self::Lfo1Y,
        Self::Lfo2Y,
        Self::Lfo3Y,
        Self::Lfo4Y,
        Self::Lfo5Y,
        Self::Lfo6Y,
        Self::Lfo7Y,
        Self::Lfo8Y,
        Self::Lfo9Y,
        Self::Lfo10Y,
        Self::Macro1,
        Self::Macro2,
        Self::Macro3,
        Self::Macro4,
        Self::Macro5,
        Self::Macro6,
        Self::Macro7,
        Self::Macro8,
        Self::Velocity,
        Self::Keytrack,
        Self::Random,
        Self::Random2,
        Self::DiscreteRandom,
        Self::Alt1,
        Self::Alt2,
        Self::ActiveVoices,
        Self::VoiceIndex,
        Self::Fixed,
        Self::ModWheel,
        Self::Cc1,
        Self::Cc2,
        Self::Cc3,
        Self::Cc4,
        Self::PitchBend,
        Self::Aftertouch,
        Self::Slide,
        Self::Lift,
        Self::SeqMod1,
        Self::SeqMod2,
    ];

    /// Short display label for the Studio Grid Matrix UI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::Env1 => "ENV 1",
            Self::Env2 => "ENV 2",
            Self::Env3 => "ENV 3",
            Self::Env4 => "ENV 4",
            Self::Env5 => "ENV 5",
            Self::Env6 => "ENV 6",
            Self::Cc1 => "CC A",
            Self::Cc2 => "CC B",
            Self::Cc3 => "CC C",
            Self::Cc4 => "CC D",
            Self::Lfo1 => "LFO 1",
            Self::Lfo2 => "LFO 2",
            Self::Lfo3 => "LFO 3",
            Self::Lfo4 => "LFO 4",
            Self::Lfo5 => "LFO 5",
            Self::Lfo6 => "LFO 6",
            Self::Lfo7 => "LFO 7",
            Self::Lfo8 => "LFO 8",
            Self::Lfo9 => "LFO 9",
            Self::Lfo10 => "LFO 10",
            Self::Lfo1Y => "LFO 1 Y",
            Self::Lfo2Y => "LFO 2 Y",
            Self::Lfo3Y => "LFO 3 Y",
            Self::Lfo4Y => "LFO 4 Y",
            Self::Lfo5Y => "LFO 5 Y",
            Self::Lfo6Y => "LFO 6 Y",
            Self::Lfo7Y => "LFO 7 Y",
            Self::Lfo8Y => "LFO 8 Y",
            Self::Lfo9Y => "LFO 9 Y",
            Self::Lfo10Y => "LFO 10 Y",
            Self::Macro1 => "M1",
            Self::Macro2 => "M2",
            Self::Macro3 => "M3",
            Self::Macro4 => "M4",
            Self::Macro5 => "M5",
            Self::Macro6 => "M6",
            Self::Macro7 => "M7",
            Self::Macro8 => "M8",
            Self::Velocity => "VELO",
            Self::Keytrack => "NOTE",
            Self::Random => "RAND",
            Self::Random2 => "RAND 2",
            Self::DiscreteRandom => "DISC RND",
            Self::Alt1 => "ALT 1",
            Self::Alt2 => "ALT 2",
            Self::ActiveVoices => "VOICES",
            Self::VoiceIndex => "V IDX",
            Self::Fixed => "FIXED",
            Self::ModWheel => "MOD W",
            Self::PitchBend => "BEND",
            Self::Aftertouch => "PRESS",
            Self::Slide => "SLIDE",
            Self::Lift => "LIFT",
            Self::SeqMod1 => "SEQ 1",
            Self::SeqMod2 => "SEQ 2",
        }
    }

    /// Convert from the discriminant (`source as usize`, as editor messages carry it).
    /// `ALL` is only the dropdown order, so it may differ from the discriminant order.
    #[inline]
    pub fn from_index(i: usize) -> Self {
        Self::ALL.iter().copied().find(|s| *s as usize == i).unwrap_or(Self::None)
    }

    /// True if this source is naturally bipolar (`-1..+1`).
    #[inline]
    pub const fn is_bipolar(self) -> bool {
        matches!(
            self,
            Self::Lfo1
                | Self::Lfo2
                | Self::Lfo3
                | Self::Lfo4
                | Self::Lfo5
                | Self::Lfo6
                | Self::Lfo7
                | Self::Lfo8
                | Self::Lfo9
                | Self::Lfo10
                | Self::Lfo1Y
                | Self::Lfo2Y
                | Self::Lfo3Y
                | Self::Lfo4Y
                | Self::Lfo5Y
                | Self::Lfo6Y
                | Self::Lfo7Y
                | Self::Lfo8Y
                | Self::Lfo9Y
                | Self::Lfo10Y
                | Self::Keytrack
                | Self::PitchBend
        )
    }
}

/// Remap transfer curve applied to a route's source value before scaling by `amount`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ModCurve {
    /// Identity (`x`).
    #[default]
    Linear = 0,
    /// Exponential (`sign(x) * x^2`).
    Exp = 1,
    /// Logarithmic / square-root (`sign(x) * sqrt(|x|)`).
    Log = 2,
    /// Smooth S-curve (`sign(x) * (3x^2 - 2|x|^3)`).
    SCurve = 3,
    /// 4-step quantized staircase.
    Step = 4,
    /// Drawn curve: the route's own breakpoints ([`ModRoute::points`]).
    Custom = 5,
}

impl ModCurve {
    /// Total number of curve variants.
    pub const COUNT: usize = 6;

    /// All curve variants in UI order.
    pub const ALL: [ModCurve; Self::COUNT] =
        [Self::Linear, Self::Exp, Self::Log, Self::SCurve, Self::Step, Self::Custom];

    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Linear => "LIN",
            Self::Exp => "EXP",
            Self::Log => "LOG",
            Self::SCurve => "S-CRV",
            Self::Step => "STEP",
            Self::Custom => "DRAW",
        }
    }

    /// Convert from integer index.
    #[inline]
    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Linear)
    }

    /// Apply curve to `x` in `[-1, 1]` (`Custom` is evaluated by the matrix; identity here).
    #[inline]
    pub fn apply(self, x: f32) -> f32 {
        let x = x.clamp(-1.0, 1.0);
        match self {
            Self::Linear => x,
            Self::Exp => x * x.abs(),
            Self::Log => x.signum() * x.abs().sqrt(),
            Self::SCurve => {
                let a = x.abs();
                x.signum() * (a * a * (3.0 - 2.0 * a))
            }
            Self::Step => (x * 4.0).round() * 0.25,
            Self::Custom => x,
        }
    }
}

/// Continuous modulation destination target (every variant is live-wired in `Synth`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u16)]
pub enum ModTarget {
    /// Unassigned.
    #[default]
    None = 0,
    // Osc 1
    /// Osc 1 wavetable morph position (`±1.0`).
    Osc1Pos = 1,
    /// Osc 1 level (`±1.0`).
    Osc1Level = 2,
    /// Osc 1 stereo pan (`±1.0`).
    Osc1Pan = 3,
    /// Osc 1 pitch (`±24` semitones).
    Osc1Pitch = 4,
    /// Osc 1 unison detune (`±50` cents).
    Osc1Detune = 5,
    /// Osc 1 granular position (`±1.0`).
    Osc1GrPos = 6,
    // Osc 2
    /// Osc 2 wavetable morph position (`±1.0`).
    Osc2Pos = 7,
    /// Osc 2 level (`±1.0`).
    Osc2Level = 8,
    /// Osc 2 stereo pan (`±1.0`).
    Osc2Pan = 9,
    /// Osc 2 pitch (`±24` semitones).
    Osc2Pitch = 10,
    /// Osc 2 unison detune (`±50` cents).
    Osc2Detune = 11,
    /// Osc 2 granular position (`±1.0`).
    Osc2GrPos = 12,
    // Osc 3
    /// Osc 3 wavetable morph position (`±1.0`).
    Osc3Pos = 13,
    /// Osc 3 level (`±1.0`).
    Osc3Level = 14,
    /// Osc 3 stereo pan (`±1.0`).
    Osc3Pan = 15,
    /// Osc 3 pitch (`±24` semitones).
    Osc3Pitch = 16,
    /// Osc 3 unison detune (`±50` cents).
    Osc3Detune = 17,
    /// Osc 3 granular position (`±1.0`).
    Osc3GrPos = 18,
    // Sub & Noise
    /// Sub osc level (`±1.0`).
    SubLevel = 19,
    /// Sub osc pan (`±1.0`).
    SubPan = 20,
    /// Noise level (`±1.0`).
    NoiseLevel = 21,
    /// Noise tilt tone (`±1.0`).
    NoiseTone = 22,
    /// Noise pan (`±1.0`).
    NoisePan = 23,
    // Filters 1 & 2
    /// Filter 1 cutoff (`±4` octaves).
    Flt1Cutoff = 24,
    /// Filter 1 resonance (`±1.0`).
    Flt1Res = 25,
    /// Filter 1 drive (`±24` dB).
    Flt1Drive = 26,
    /// Filter 1 dry/wet mix (`±1.0`).
    Flt1Mix = 27,
    /// Filter 2 cutoff (`±4` octaves).
    Flt2Cutoff = 28,
    /// Filter 2 resonance (`±1.0`).
    Flt2Res = 29,
    /// Filter 2 drive (`±24` dB).
    Flt2Drive = 30,
    /// Filter 2 dry/wet mix (`±1.0`).
    Flt2Mix = 31,
    // FM & Global
    /// FM Osc 2 -> Osc 1 amount (`±1.0`).
    Fm2To1 = 32,
    /// FM Osc 3 -> Osc 1 amount (`±1.0`).
    Fm3To1 = 33,
    /// FM Osc 3 -> Osc 2 amount (`±1.0`).
    Fm3To2 = 34,
    /// Osc 1 self-feedback (`±1.0`).
    Fm1Fb = 35,
    /// Voice amplitude gain multiplier (`±1.0`).
    AmpLevel = 36,
    /// LFO 1 rate (`±3` octaves).
    Lfo1Rate = 37,
    /// LFO 2 rate (`±3` octaves).
    Lfo2Rate = 38,
    /// LFO 3 rate (`±3` octaves).
    Lfo3Rate = 39,
    /// LFO 4 rate (`±3` octaves).
    Lfo4Rate = 40,
    // M4d: Osc 1 Wavetable Spectral Warp, Spectral Engine, and Stretch Engine targets
    /// Osc 1 wavetable spectral warp amount (`±1.0`).
    Osc1WtWarpAmt = 41,
    /// Osc 1 spectral position (`±1.0`).
    Osc1SpPos = 42,
    /// Osc 1 spectral speed (`±2.0`).
    Osc1SpSpeed = 43,
    /// Osc 1 spectral blur (`±1.0`).
    Osc1SpBlur = 44,
    /// Osc 1 spectral bin shift (`±500 Hz`).
    Osc1SpShift = 45,
    /// Osc 1 spectral tilt (`±12 dB/oct`).
    Osc1SpTilt = 46,
    /// Osc 1 spectral lo-cut (`±4 octaves`).
    Osc1SpLoCut = 47,
    /// Osc 1 spectral hi-cut (`±4 octaves`).
    Osc1SpHiCut = 48,
    /// Osc 1 spectral phase randomization (`±1.0`).
    Osc1SpPhase = 49,
    /// Osc 1 cross-osc spectral mod amount (`±1.0`).
    Osc1SpModAmt = 50,
    /// Osc 1 spectral motion depth (`±1.0`).
    Osc1SpMotion = 51,
    /// Osc 1 stretch read position (`±1.0`).
    Osc1StPos = 52,
    /// Osc 1 stretch harmonics emphasis (`±1.0`).
    Osc1StHarm = 53,
    /// Osc 1 stretch sub-octave mix (`±1.0`).
    Osc1StOctSub = 54,
    /// Osc 1 stretch upper-octave mix (`±1.0`).
    Osc1StOctHi = 55,
    /// Osc 1 stretch spread (`±1.0`).
    Osc1StSpread = 56,
    /// Osc 1 stretch tonal ↔ noise (`±1.0`).
    Osc1StTonal = 57,
    /// Osc 1 stretch lo-cut (`±4 octaves`).
    Osc1StLoCut = 58,
    /// Osc 1 stretch hi-cut (`±4 octaves`).
    Osc1StHiCut = 59,
    /// Osc 1 stretch compressor (`±1.0`).
    Osc1StComp = 60,
    // M4d: Osc 2
    /// Osc 2 wavetable spectral warp amount (`±1.0`).
    Osc2WtWarpAmt = 61,
    /// Osc 2 spectral position (`±1.0`).
    Osc2SpPos = 62,
    /// Osc 2 spectral speed (`±2.0`).
    Osc2SpSpeed = 63,
    /// Osc 2 spectral blur (`±1.0`).
    Osc2SpBlur = 64,
    /// Osc 2 spectral bin shift (`±500 Hz`).
    Osc2SpShift = 65,
    /// Osc 2 spectral tilt (`±12 dB/oct`).
    Osc2SpTilt = 66,
    /// Osc 2 spectral lo-cut (`±4 octaves`).
    Osc2SpLoCut = 67,
    /// Osc 2 spectral hi-cut (`±4 octaves`).
    Osc2SpHiCut = 68,
    /// Osc 2 spectral phase randomization (`±1.0`).
    Osc2SpPhase = 69,
    /// Osc 2 cross-osc spectral mod amount (`±1.0`).
    Osc2SpModAmt = 70,
    /// Osc 2 spectral motion depth (`±1.0`).
    Osc2SpMotion = 71,
    /// Osc 2 stretch read position (`±1.0`).
    Osc2StPos = 72,
    /// Osc 2 stretch harmonics emphasis (`±1.0`).
    Osc2StHarm = 73,
    /// Osc 2 stretch sub-octave mix (`±1.0`).
    Osc2StOctSub = 74,
    /// Osc 2 stretch upper-octave mix (`±1.0`).
    Osc2StOctHi = 75,
    /// Osc 2 stretch spread (`±1.0`).
    Osc2StSpread = 76,
    /// Osc 2 stretch tonal ↔ noise (`±1.0`).
    Osc2StTonal = 77,
    /// Osc 2 stretch lo-cut (`±4 octaves`).
    Osc2StLoCut = 78,
    /// Osc 2 stretch hi-cut (`±4 octaves`).
    Osc2StHiCut = 79,
    /// Osc 2 stretch compressor (`±1.0`).
    Osc2StComp = 80,
    // M4d: Osc 3
    /// Osc 3 wavetable spectral warp amount (`±1.0`).
    Osc3WtWarpAmt = 81,
    /// Osc 3 spectral position (`±1.0`).
    Osc3SpPos = 82,
    /// Osc 3 spectral speed (`±2.0`).
    Osc3SpSpeed = 83,
    /// Osc 3 spectral blur (`±1.0`).
    Osc3SpBlur = 84,
    /// Osc 3 spectral bin shift (`±500 Hz`).
    Osc3SpShift = 85,
    /// Osc 3 spectral tilt (`±12 dB/oct`).
    Osc3SpTilt = 86,
    /// Osc 3 spectral lo-cut (`±4 octaves`).
    Osc3SpLoCut = 87,
    /// Osc 3 spectral hi-cut (`±4 octaves`).
    Osc3SpHiCut = 88,
    /// Osc 3 spectral phase randomization (`±1.0`).
    Osc3SpPhase = 89,
    /// Osc 3 cross-osc spectral mod amount (`±1.0`).
    Osc3SpModAmt = 90,
    /// Osc 3 spectral motion depth (`±1.0`).
    Osc3SpMotion = 91,
    /// Osc 3 stretch read position (`±1.0`).
    Osc3StPos = 92,
    /// Osc 3 stretch harmonics emphasis (`±1.0`).
    Osc3StHarm = 93,
    /// Osc 3 stretch sub-octave mix (`±1.0`).
    Osc3StOctSub = 94,
    /// Osc 3 stretch upper-octave mix (`±1.0`).
    Osc3StOctHi = 95,
    /// Osc 3 stretch spread (`±1.0`).
    Osc3StSpread = 96,
    /// Osc 3 stretch tonal ↔ noise (`±1.0`).
    Osc3StTonal = 97,
    /// Osc 3 stretch lo-cut (`±4 octaves`).
    Osc3StLoCut = 98,
    /// Osc 3 stretch hi-cut (`±4 octaves`).
    Osc3StHiCut = 99,
    /// Osc 3 stretch compressor (`±1.0`).
    Osc3StComp = 100,
    // M5c: Phase-warp slot 1 & 2 amounts
    /// Osc 1 phase-warp slot 1 amount (`±1.0`).
    Osc1Warp1Amt = 101,
    /// Osc 1 phase-warp slot 2 amount (`±1.0`).
    Osc1Warp2Amt = 102,
    /// Osc 2 phase-warp slot 1 amount (`±1.0`).
    Osc2Warp1Amt = 103,
    /// Osc 2 phase-warp slot 2 amount (`±1.0`).
    Osc2Warp2Amt = 104,
    /// Osc 3 phase-warp slot 1 amount (`±1.0`).
    Osc3Warp1Amt = 105,
    /// Osc 3 phase-warp slot 2 amount (`±1.0`).
    Osc3Warp2Amt = 106,
    // M5d: FX Rack modulation targets
    /// FX Distortion drive (`±18` dB).
    FxDistDrive = 107,
    /// FX Distortion mix (`±1.0`).
    FxDistMix = 108,
    /// FX Multiband compression amount (`±1.0`).
    FxMbAmt = 109,
    /// FX Multiband mix (`±1.0`).
    FxMbMix = 110,
    /// FX EQ low shelf gain (`±18` dB).
    FxEqLoGain = 111,
    /// FX EQ high shelf gain (`±18` dB).
    FxEqHiGain = 112,
    /// FX Chorus LFO rate (`±4` Hz).
    FxChrRate = 113,
    /// FX Chorus mix (`±1.0`).
    FxChrMix = 114,
    /// FX Flanger LFO rate (`±4` Hz).
    FxFlgRate = 115,
    /// FX Flanger mix (`±1.0`).
    FxFlgMix = 116,
    /// FX Phaser LFO rate (`±4` Hz).
    FxPhsRate = 117,
    /// FX Phaser mix (`±1.0`).
    FxPhsMix = 118,
    /// FX Delay feedback (`±0.5`).
    FxDlyFb = 119,
    /// FX Delay mix (`±1.0`).
    FxDlyMix = 120,
    /// FX Reverb decay (`±5` s).
    FxRevDecay = 121,
    /// FX Reverb mix (`±1.0`).
    FxRevMix = 122,
    /// FX Convolve mix (`±1.0`).
    FxConvMix = 123,
    /// FX Frequency Shifter coarse shift (`±500` Hz).
    FxFshHz = 124,
    /// FX Frequency Shifter mix (`±1.0`).
    FxFshMix = 125,
    /// FX Utility gain (`±12` dB).
    FxUtilGain = 126,
    /// FX Utility stereo width (`±1.0`).
    FxUtilWidth = 127,
    /// FX Splitter crossover frequency (`±3` octaves).
    FxSplitFreq = 128,
    /// LFO 5 rate (`±3` octaves).
    Lfo5Rate = 129,
    /// LFO 6 rate (`±3` octaves).
    Lfo6Rate = 130,
    /// LFO 7 rate (`±3` octaves).
    Lfo7Rate = 131,
    /// LFO 8 rate (`±3` octaves).
    Lfo8Rate = 132,
    /// Filter 1 shelf/bell gain (`±24` dB).
    Flt1Gain = 133,
    /// Filter 2 shelf/bell gain (`±24` dB).
    Flt2Gain = 134,
    /// Filter 1 Dual second-stage offset (`±48` semitones).
    Flt1Offset = 135,
    /// Filter 2 Dual second-stage offset (`±48` semitones).
    Flt2Offset = 136,
    /// Sub osc pitch (`±24` semitones, on top of Sub Coarse).
    SubPitch = 137,
    /// FX Splitter second crossover frequency (`±3` octaves).
    FxSplitFreq2 = 138,
    /// Analog Drift amount (`±1` adds to the Drift parameter).
    Drift = 139,
    /// LFO 9 rate (`±3` octaves).
    Lfo9Rate = 140,
    /// LFO 10 rate (`±3` octaves).
    Lfo10Rate = 141,
    // Wave 1B: Envelope timing modulation targets (±2 octaves)
    /// Env 1 attack time (`±2` octaves).
    Env1Attack = 142,
    /// Env 1 decay time (`±2` octaves).
    Env1Decay = 143,
    /// Env 1 release time (`±2` octaves).
    Env1Release = 144,
    /// Env 2 attack time (`±2` octaves).
    Env2Attack = 145,
    /// Env 2 decay time (`±2` octaves).
    Env2Decay = 146,
    /// Env 2 release time (`±2` octaves).
    Env2Release = 147,
    /// Env 3 attack time (`±2` octaves).
    Env3Attack = 148,
    /// Env 3 decay time (`±2` octaves).
    Env3Decay = 149,
    /// Env 3 release time (`±2` octaves).
    Env3Release = 150,
    /// Env 4 attack time (`±2` octaves).
    Env4Attack = 151,
    /// Env 4 decay time (`±2` octaves).
    Env4Decay = 152,
    /// Env 4 release time (`±2` octaves).
    Env4Release = 153,
    /// Env 5 attack time (`±2` octaves).
    Env5Attack = 154,
    /// Env 5 decay time (`±2` octaves).
    Env5Decay = 155,
    /// Env 5 release time (`±2` octaves).
    Env5Release = 156,
    /// Env 6 attack time (`±2` octaves).
    Env6Attack = 157,
    /// Env 6 decay time (`±2` octaves).
    Env6Decay = 158,
    /// Env 6 release time (`±2` octaves).
    Env6Release = 159,
    /// Filter 1 morph parameter (`±1`).
    Flt1Morph = 160,
    /// Filter 2 morph parameter (`±1`).
    Flt2Morph = 161,
    /// Filter 1 output level (`±24` dB).
    Flt1Level = 162,
    /// Filter 2 output level (`±24` dB).
    Flt2Level = 163,
    /// Osc 1 F1<->F2 blend (`±1`).
    Osc1FltBlend = 164,
    /// Osc 2 F1<->F2 blend (`±1`).
    Osc2FltBlend = 165,
    /// Osc 3 F1<->F2 blend (`±1`).
    Osc3FltBlend = 166,
    /// Osc 1 sampler loop start (`±1` of the sample length; with Loop Link the loop end follows).
    Osc1LoopStart = 167,
    /// Osc 2 sampler loop start (`±1` of the sample length; with Loop Link the loop end follows).
    Osc2LoopStart = 168,
    /// Osc 3 sampler loop start (`±1` of the sample length; with Loop Link the loop end follows).
    Osc3LoopStart = 169,
    /// Noise sample pitch (`±1` = ±24 semitones; sample mode only).
    NoisePitch = 170,
    /// Osc 1 granular density (×2^±3).
    Osc1GrDensity = 171,
    /// Osc 1 granular grain size (×2^±2).
    Osc1GrSize = 172,
    /// Osc 1 granular spray (±1).
    Osc1GrSpray = 173,
    /// Osc 1 granular reverse probability (±1).
    Osc1GrReverse = 174,
    /// Osc 1 granular pitch spread (±12 st).
    Osc1GrPitchSpread = 175,
    /// Osc 1 granular pan spread (±1).
    Osc1GrPanSpread = 176,
    /// Osc 1 granular window amount (±1).
    Osc1GrWinAmt = 177,
    /// Osc 1 granular window skew (±2).
    Osc1GrWinSkew = 178,
    /// Osc 1 granular grain length randomness (±1).
    Osc1GrLenRand = 179,
    /// Osc 1 granular grain level randomness (±1).
    Osc1GrLevelRand = 180,
    /// Osc 1 granular window amount randomness (±1).
    Osc1GrWinAmtRand = 181,
    /// Osc 1 granular window skew randomness (±1).
    Osc1GrWinSkewRand = 182,
    /// Osc 2 granular density (×2^±3).
    Osc2GrDensity = 183,
    /// Osc 2 granular grain size (×2^±2).
    Osc2GrSize = 184,
    /// Osc 2 granular spray (±1).
    Osc2GrSpray = 185,
    /// Osc 2 granular reverse probability (±1).
    Osc2GrReverse = 186,
    /// Osc 2 granular pitch spread (±12 st).
    Osc2GrPitchSpread = 187,
    /// Osc 2 granular pan spread (±1).
    Osc2GrPanSpread = 188,
    /// Osc 2 granular window amount (±1).
    Osc2GrWinAmt = 189,
    /// Osc 2 granular window skew (±2).
    Osc2GrWinSkew = 190,
    /// Osc 2 granular grain length randomness (±1).
    Osc2GrLenRand = 191,
    /// Osc 2 granular grain level randomness (±1).
    Osc2GrLevelRand = 192,
    /// Osc 2 granular window amount randomness (±1).
    Osc2GrWinAmtRand = 193,
    /// Osc 2 granular window skew randomness (±1).
    Osc2GrWinSkewRand = 194,
    /// Osc 3 granular density (×2^±3).
    Osc3GrDensity = 195,
    /// Osc 3 granular grain size (×2^±2).
    Osc3GrSize = 196,
    /// Osc 3 granular spray (±1).
    Osc3GrSpray = 197,
    /// Osc 3 granular reverse probability (±1).
    Osc3GrReverse = 198,
    /// Osc 3 granular pitch spread (±12 st).
    Osc3GrPitchSpread = 199,
    /// Osc 3 granular pan spread (±1).
    Osc3GrPanSpread = 200,
    /// Osc 3 granular window amount (±1).
    Osc3GrWinAmt = 201,
    /// Osc 3 granular window skew (±2).
    Osc3GrWinSkew = 202,
    /// Osc 3 granular grain length randomness (±1).
    Osc3GrLenRand = 203,
    /// Osc 3 granular grain level randomness (±1).
    Osc3GrLevelRand = 204,
    /// Osc 3 granular window amount randomness (±1).
    Osc3GrWinAmtRand = 205,
    /// Osc 3 granular window skew randomness (±1).
    Osc3GrWinSkewRand = 206,
    /// Osc 1 wavetable scan rate (`±8` table passes per second added to the Scan Rate parameter).
    Osc1Scan = 207,
    /// Osc 2 wavetable scan rate (`±8` table passes per second).
    Osc2Scan = 208,
    /// Osc 3 wavetable scan rate (`±8` table passes per second).
    Osc3Scan = 209,
    /// Osc 1 initial phase, read at note-on (`±1.0` = one full cycle).
    Osc1InitPhase = 210,
    /// Osc 2 initial phase, read at note-on (`±1.0` = one full cycle).
    Osc2InitPhase = 211,
    /// Osc 3 initial phase, read at note-on (`±1.0` = one full cycle).
    Osc3InitPhase = 212,
    /// Osc 1 Spectral warp 1 amount (`±1.0`).
    Osc1SpWarp1 = 213,
    /// Osc 1 Spectral warp 2 amount (`±1.0`).
    Osc1SpWarp2 = 214,
    /// Osc 1 Spectral filter cutoff (`±4` octaves).
    Osc1SpFltCut = 215,
    /// Osc 1 Spectral filter wet/dry (`±1.0`).
    Osc1SpFltMix = 216,
    /// Osc 2 Spectral warp 1 amount (`±1.0`).
    Osc2SpWarp1 = 217,
    /// Osc 2 Spectral warp 2 amount (`±1.0`).
    Osc2SpWarp2 = 218,
    /// Osc 2 Spectral filter cutoff (`±4` octaves).
    Osc2SpFltCut = 219,
    /// Osc 2 Spectral filter wet/dry (`±1.0`).
    Osc2SpFltMix = 220,
    /// Osc 3 Spectral warp 1 amount (`±1.0`).
    Osc3SpWarp1 = 221,
    /// Osc 3 Spectral warp 2 amount (`±1.0`).
    Osc3SpWarp2 = 222,
    /// Osc 3 Spectral filter cutoff (`±4` octaves).
    Osc3SpFltCut = 223,
    /// Osc 3 Spectral filter wet/dry (`±1.0`).
    Osc3SpFltMix = 224,
    /// LFO 1 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo1Point = 225,
    /// LFO 2 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo2Point = 226,
    /// LFO 3 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo3Point = 227,
    /// LFO 4 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo4Point = 228,
    /// LFO 5 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo5Point = 229,
    /// LFO 6 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo6Point = 230,
    /// LFO 7 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo7Point = 231,
    /// LFO 8 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo8Point = 232,
    /// LFO 9 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo9Point = 233,
    /// LFO 10 curve breakpoint `Route::point` height (`±1.0`, global sources only).
    Lfo10Point = 234,
}

/// `[Attack, Decay, Release]` modulation targets for Env 1..6.
pub const ENV_TIME_TARGETS: [[ModTarget; 3]; 6] = [
    [ModTarget::Env1Attack, ModTarget::Env1Decay, ModTarget::Env1Release],
    [ModTarget::Env2Attack, ModTarget::Env2Decay, ModTarget::Env2Release],
    [ModTarget::Env3Attack, ModTarget::Env3Decay, ModTarget::Env3Release],
    [ModTarget::Env4Attack, ModTarget::Env4Decay, ModTarget::Env4Release],
    [ModTarget::Env5Attack, ModTarget::Env5Decay, ModTarget::Env5Release],
    [ModTarget::Env6Attack, ModTarget::Env6Decay, ModTarget::Env6Release],
];

impl ModTarget {
    /// Total number of target variants.
    pub const COUNT: usize = 235;

    /// All target variants in UI dropdown order.
    pub const ALL: [ModTarget; Self::COUNT] = [
        Self::None,
        Self::Osc1Pos,
        Self::Osc1Level,
        Self::Osc1Pan,
        Self::Osc1Pitch,
        Self::Osc1Detune,
        Self::Osc1GrPos,
        Self::Osc1WtWarpAmt,
        Self::Osc1Warp1Amt,
        Self::Osc1Warp2Amt,
        Self::Osc1SpPos,
        Self::Osc1SpSpeed,
        Self::Osc1SpBlur,
        Self::Osc1SpShift,
        Self::Osc1SpTilt,
        Self::Osc1SpLoCut,
        Self::Osc1SpHiCut,
        Self::Osc1SpPhase,
        Self::Osc1SpModAmt,
        Self::Osc1SpMotion,
        Self::Osc1StPos,
        Self::Osc1StHarm,
        Self::Osc1StOctSub,
        Self::Osc1StOctHi,
        Self::Osc1StSpread,
        Self::Osc1StTonal,
        Self::Osc1StLoCut,
        Self::Osc1StHiCut,
        Self::Osc1StComp,
        Self::Osc2Pos,
        Self::Osc2Level,
        Self::Osc2Pan,
        Self::Osc2Pitch,
        Self::Osc2Detune,
        Self::Osc2GrPos,
        Self::Osc2WtWarpAmt,
        Self::Osc2Warp1Amt,
        Self::Osc2Warp2Amt,
        Self::Osc2SpPos,
        Self::Osc2SpSpeed,
        Self::Osc2SpBlur,
        Self::Osc2SpShift,
        Self::Osc2SpTilt,
        Self::Osc2SpLoCut,
        Self::Osc2SpHiCut,
        Self::Osc2SpPhase,
        Self::Osc2SpModAmt,
        Self::Osc2SpMotion,
        Self::Osc2StPos,
        Self::Osc2StHarm,
        Self::Osc2StOctSub,
        Self::Osc2StOctHi,
        Self::Osc2StSpread,
        Self::Osc2StTonal,
        Self::Osc2StLoCut,
        Self::Osc2StHiCut,
        Self::Osc2StComp,
        Self::Osc3Pos,
        Self::Osc3Level,
        Self::Osc3Pan,
        Self::Osc3Pitch,
        Self::Osc3Detune,
        Self::Osc3GrPos,
        Self::Osc3WtWarpAmt,
        Self::Osc3Warp1Amt,
        Self::Osc3Warp2Amt,
        Self::Osc3SpPos,
        Self::Osc3SpSpeed,
        Self::Osc3SpBlur,
        Self::Osc3SpShift,
        Self::Osc3SpTilt,
        Self::Osc3SpLoCut,
        Self::Osc3SpHiCut,
        Self::Osc3SpPhase,
        Self::Osc3SpModAmt,
        Self::Osc3SpMotion,
        Self::Osc3StPos,
        Self::Osc3StHarm,
        Self::Osc3StOctSub,
        Self::Osc3StOctHi,
        Self::Osc3StSpread,
        Self::Osc3StTonal,
        Self::Osc3StLoCut,
        Self::Osc3StHiCut,
        Self::Osc3StComp,
        Self::SubLevel,
        Self::SubPan,
        Self::NoiseLevel,
        Self::NoiseTone,
        Self::NoisePan,
        Self::Flt1Cutoff,
        Self::Flt1Res,
        Self::Flt1Drive,
        Self::Flt1Mix,
        Self::Flt2Cutoff,
        Self::Flt2Res,
        Self::Flt2Drive,
        Self::Flt2Mix,
        Self::Fm2To1,
        Self::Fm3To1,
        Self::Fm3To2,
        Self::Fm1Fb,
        Self::AmpLevel,
        Self::Lfo1Rate,
        Self::Lfo2Rate,
        Self::Lfo3Rate,
        Self::Lfo4Rate,
        Self::Lfo5Rate,
        Self::Lfo6Rate,
        Self::Lfo7Rate,
        Self::Lfo8Rate,
        Self::Lfo9Rate,
        Self::Lfo10Rate,
        Self::Env1Attack,
        Self::Env1Decay,
        Self::Env1Release,
        Self::Env2Attack,
        Self::Env2Decay,
        Self::Env2Release,
        Self::Env3Attack,
        Self::Env3Decay,
        Self::Env3Release,
        Self::Env4Attack,
        Self::Env4Decay,
        Self::Env4Release,
        Self::Env5Attack,
        Self::Env5Decay,
        Self::Env5Release,
        Self::Env6Attack,
        Self::Env6Decay,
        Self::Env6Release,
        Self::FxDistDrive,
        Self::FxDistMix,
        Self::FxMbAmt,
        Self::FxMbMix,
        Self::FxEqLoGain,
        Self::FxEqHiGain,
        Self::FxChrRate,
        Self::FxChrMix,
        Self::FxFlgRate,
        Self::FxFlgMix,
        Self::FxPhsRate,
        Self::FxPhsMix,
        Self::FxDlyFb,
        Self::FxDlyMix,
        Self::FxRevDecay,
        Self::FxRevMix,
        Self::FxConvMix,
        Self::FxFshHz,
        Self::FxFshMix,
        Self::FxUtilGain,
        Self::FxUtilWidth,
        Self::FxSplitFreq,
        Self::Flt1Gain,
        Self::Flt2Gain,
        Self::Flt1Offset,
        Self::Flt2Offset,
        Self::Flt1Morph,
        Self::Flt2Morph,
        Self::Flt1Level,
        Self::Flt2Level,
        Self::Osc1FltBlend,
        Self::Osc2FltBlend,
        Self::Osc3FltBlend,
        Self::SubPitch,
        Self::FxSplitFreq2,
        Self::Drift,
        Self::Osc1LoopStart,
        Self::Osc2LoopStart,
        Self::Osc3LoopStart,
        Self::NoisePitch,
        Self::Osc1GrDensity,
        Self::Osc1GrSize,
        Self::Osc1GrSpray,
        Self::Osc1GrReverse,
        Self::Osc1GrPitchSpread,
        Self::Osc1GrPanSpread,
        Self::Osc1GrWinAmt,
        Self::Osc1GrWinSkew,
        Self::Osc1GrLenRand,
        Self::Osc1GrLevelRand,
        Self::Osc1GrWinAmtRand,
        Self::Osc1GrWinSkewRand,
        Self::Osc2GrDensity,
        Self::Osc2GrSize,
        Self::Osc2GrSpray,
        Self::Osc2GrReverse,
        Self::Osc2GrPitchSpread,
        Self::Osc2GrPanSpread,
        Self::Osc2GrWinAmt,
        Self::Osc2GrWinSkew,
        Self::Osc2GrLenRand,
        Self::Osc2GrLevelRand,
        Self::Osc2GrWinAmtRand,
        Self::Osc2GrWinSkewRand,
        Self::Osc3GrDensity,
        Self::Osc3GrSize,
        Self::Osc3GrSpray,
        Self::Osc3GrReverse,
        Self::Osc3GrPitchSpread,
        Self::Osc3GrPanSpread,
        Self::Osc3GrWinAmt,
        Self::Osc3GrWinSkew,
        Self::Osc3GrLenRand,
        Self::Osc3GrLevelRand,
        Self::Osc3GrWinAmtRand,
        Self::Osc3GrWinSkewRand,
        Self::Osc1Scan,
        Self::Osc2Scan,
        Self::Osc3Scan,
        Self::Osc1InitPhase,
        Self::Osc2InitPhase,
        Self::Osc3InitPhase,
        Self::Osc1SpWarp1,
        Self::Osc1SpWarp2,
        Self::Osc1SpFltCut,
        Self::Osc1SpFltMix,
        Self::Osc2SpWarp1,
        Self::Osc2SpWarp2,
        Self::Osc2SpFltCut,
        Self::Osc2SpFltMix,
        Self::Osc3SpWarp1,
        Self::Osc3SpWarp2,
        Self::Osc3SpFltCut,
        Self::Osc3SpFltMix,
        Self::Lfo1Point,
        Self::Lfo2Point,
        Self::Lfo3Point,
        Self::Lfo4Point,
        Self::Lfo5Point,
        Self::Lfo6Point,
        Self::Lfo7Point,
        Self::Lfo8Point,
        Self::Lfo9Point,
        Self::Lfo10Point,
    ];

    /// LFO slot (`0..10`) whose curve breakpoints this target moves; `None` for any other target.
    pub const fn lfo_point_slot(self) -> Option<usize> {
        let id = self as usize;
        if id >= Self::Lfo1Point as usize && id <= Self::Lfo10Point as usize {
            Some(id - Self::Lfo1Point as usize)
        } else {
            None
        }
    }

    /// Display label for the Studio Grid Matrix UI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::Osc1Pos => "OSC 1 POS",
            Self::Osc1Level => "OSC 1 LVL",
            Self::Osc1Pan => "OSC 1 PAN",
            Self::Osc1Pitch => "OSC 1 PITCH",
            Self::Osc1Detune => "OSC 1 DET",
            Self::Osc1GrPos => "OSC 1 GR POS",
            Self::Osc1WtWarpAmt => "O1 WT WARP",
            Self::Osc1Warp1Amt => "O1 WARP 1",
            Self::Osc1Warp2Amt => "O1 WARP 2",
            Self::Osc1SpPos => "O1 SP POS",
            Self::Osc1SpSpeed => "O1 SP SPD",
            Self::Osc1SpBlur => "O1 SP BLUR",
            Self::Osc1SpShift => "O1 SP SHF",
            Self::Osc1SpTilt => "O1 SP TILT",
            Self::Osc1SpLoCut => "O1 SP LO",
            Self::Osc1SpHiCut => "O1 SP HI",
            Self::Osc1SpPhase => "O1 SP PHS",
            Self::Osc1SpModAmt => "O1 SP MOD",
            Self::Osc1SpMotion => "O1 SP MOT",
            Self::Osc1StPos => "O1 ST POS",
            Self::Osc1StHarm => "O1 ST HARM",
            Self::Osc1StOctSub => "O1 ST OCT-",
            Self::Osc1StOctHi => "O1 ST OCT+",
            Self::Osc1StSpread => "O1 ST SPRD",
            Self::Osc1StTonal => "O1 ST TONE",
            Self::Osc1StLoCut => "O1 ST LO",
            Self::Osc1StHiCut => "O1 ST HI",
            Self::Osc1StComp => "O1 ST COMP",
            Self::Osc2Pos => "OSC 2 POS",
            Self::Osc2Level => "OSC 2 LVL",
            Self::Osc2Pan => "OSC 2 PAN",
            Self::Osc2Pitch => "OSC 2 PITCH",
            Self::Osc2Detune => "OSC 2 DET",
            Self::Osc2GrPos => "OSC 2 GR POS",
            Self::Osc2WtWarpAmt => "O2 WT WARP",
            Self::Osc2Warp1Amt => "O2 WARP 1",
            Self::Osc2Warp2Amt => "O2 WARP 2",
            Self::Osc2SpPos => "O2 SP POS",
            Self::Osc2SpSpeed => "O2 SP SPD",
            Self::Osc2SpBlur => "O2 SP BLUR",
            Self::Osc2SpShift => "O2 SP SHF",
            Self::Osc2SpTilt => "O2 SP TILT",
            Self::Osc2SpLoCut => "O2 SP LO",
            Self::Osc2SpHiCut => "O2 SP HI",
            Self::Osc2SpPhase => "O2 SP PHS",
            Self::Osc2SpModAmt => "O2 SP MOD",
            Self::Osc2SpMotion => "O2 SP MOT",
            Self::Osc2StPos => "O2 ST POS",
            Self::Osc2StHarm => "O2 ST HARM",
            Self::Osc2StOctSub => "O2 ST OCT-",
            Self::Osc2StOctHi => "O2 ST OCT+",
            Self::Osc2StSpread => "O2 ST SPRD",
            Self::Osc2StTonal => "O2 ST TONE",
            Self::Osc2StLoCut => "O2 ST LO",
            Self::Osc2StHiCut => "O2 ST HI",
            Self::Osc2StComp => "O2 ST COMP",
            Self::Osc3Pos => "OSC 3 POS",
            Self::Osc3Level => "OSC 3 LVL",
            Self::Osc3Pan => "OSC 3 PAN",
            Self::Osc3Pitch => "OSC 3 PITCH",
            Self::Osc3Detune => "OSC 3 DET",
            Self::Osc3GrPos => "OSC 3 GR POS",
            Self::Osc3WtWarpAmt => "O3 WT WARP",
            Self::Osc3Warp1Amt => "O3 WARP 1",
            Self::Osc3Warp2Amt => "O3 WARP 2",
            Self::Osc3SpPos => "O3 SP POS",
            Self::Osc3SpSpeed => "O3 SP SPD",
            Self::Osc3SpBlur => "O3 SP BLUR",
            Self::Osc3SpShift => "O3 SP SHF",
            Self::Osc3SpTilt => "O3 SP TILT",
            Self::Osc3SpLoCut => "O3 SP LO",
            Self::Osc3SpHiCut => "O3 SP HI",
            Self::Osc3SpPhase => "O3 SP PHS",
            Self::Osc3SpModAmt => "O3 SP MOD",
            Self::Osc3SpMotion => "O3 SP MOT",
            Self::Osc3StPos => "O3 ST POS",
            Self::Osc3StHarm => "O3 ST HARM",
            Self::Osc3StOctSub => "O3 ST OCT-",
            Self::Osc3StOctHi => "O3 ST OCT+",
            Self::Osc3StSpread => "O3 ST SPRD",
            Self::Osc3StTonal => "O3 ST TONE",
            Self::Osc3StLoCut => "O3 ST LO",
            Self::Osc3StHiCut => "O3 ST HI",
            Self::Osc3StComp => "O3 ST COMP",
            Self::SubLevel => "SUB LVL",
            Self::SubPan => "SUB PAN",
            Self::SubPitch => "SUB PITCH",
            Self::NoiseLevel => "NSE LVL",
            Self::NoiseTone => "NSE TONE",
            Self::NoisePan => "NSE PAN",
            Self::Flt1Cutoff => "F1 CUTOFF",
            Self::Flt1Res => "F1 RES",
            Self::Flt1Drive => "F1 DRIVE",
            Self::Flt1Mix => "F1 MIX",
            Self::Flt2Cutoff => "F2 CUTOFF",
            Self::Flt2Res => "F2 RES",
            Self::Flt2Drive => "F2 DRIVE",
            Self::Flt2Mix => "F2 MIX",
            Self::Fm2To1 => "FM 2 > 1",
            Self::Fm3To1 => "FM 3 > 1",
            Self::Fm3To2 => "FM 3 > 2",
            Self::Fm1Fb => "OSC 1 FB",
            Self::AmpLevel => "AMP LEVEL",
            Self::Lfo1Rate => "LFO 1 RATE",
            Self::Lfo2Rate => "LFO 2 RATE",
            Self::Lfo3Rate => "LFO 3 RATE",
            Self::Lfo4Rate => "LFO 4 RATE",
            Self::Lfo5Rate => "LFO 5 RATE",
            Self::Lfo6Rate => "LFO 6 RATE",
            Self::Lfo7Rate => "LFO 7 RATE",
            Self::Lfo8Rate => "LFO 8 RATE",
            Self::Lfo9Rate => "LFO 9 RATE",
            Self::Lfo10Rate => "LFO 10 RATE",
            Self::Env1Attack => "ENV 1 ATK",
            Self::Env1Decay => "ENV 1 DEC",
            Self::Env1Release => "ENV 1 REL",
            Self::Env2Attack => "ENV 2 ATK",
            Self::Env2Decay => "ENV 2 DEC",
            Self::Env2Release => "ENV 2 REL",
            Self::Env3Attack => "ENV 3 ATK",
            Self::Env3Decay => "ENV 3 DEC",
            Self::Env3Release => "ENV 3 REL",
            Self::Env4Attack => "ENV 4 ATK",
            Self::Env4Decay => "ENV 4 DEC",
            Self::Env4Release => "ENV 4 REL",
            Self::Env5Attack => "ENV 5 ATK",
            Self::Env5Decay => "ENV 5 DEC",
            Self::Env5Release => "ENV 5 REL",
            Self::Env6Attack => "ENV 6 ATK",
            Self::Env6Decay => "ENV 6 DEC",
            Self::Env6Release => "ENV 6 REL",
            Self::Flt1Gain => "F1 GAIN",
            Self::Flt2Gain => "F2 GAIN",
            Self::Flt1Offset => "F1 OFFS",
            Self::Flt2Offset => "F2 OFFS",
            Self::FxDistDrive => "FX DIST DRV",
            Self::FxDistMix => "FX DIST MIX",
            Self::FxMbAmt => "FX MB AMT",
            Self::FxMbMix => "FX MB MIX",
            Self::FxEqLoGain => "FX EQ LO",
            Self::FxEqHiGain => "FX EQ HI",
            Self::FxChrRate => "FX CHR RATE",
            Self::FxChrMix => "FX CHR MIX",
            Self::FxFlgRate => "FX FLG RATE",
            Self::FxFlgMix => "FX FLG MIX",
            Self::FxPhsRate => "FX PHS RATE",
            Self::FxPhsMix => "FX PHS MIX",
            Self::FxDlyFb => "FX DLY FB",
            Self::FxDlyMix => "FX DLY MIX",
            Self::FxRevDecay => "FX REV DEC",
            Self::FxRevMix => "FX REV MIX",
            Self::FxConvMix => "FX CNV MIX",
            Self::FxFshHz => "FX FSH HZ",
            Self::FxFshMix => "FX FSH MIX",
            Self::FxUtilGain => "FX UTL GAIN",
            Self::FxUtilWidth => "FX UTL WID",
            Self::FxSplitFreq => "FX SPL FRQ",
            Self::FxSplitFreq2 => "FX SPL FRQ2",
            Self::Drift => "DRIFT",
            Self::Flt1Morph => "F1 MORPH",
            Self::Flt2Morph => "F2 MORPH",
            Self::Flt1Level => "F1 LVL",
            Self::Flt2Level => "F2 LVL",
            Self::Osc1FltBlend => "O1 FLT BLD",
            Self::Osc1LoopStart => "O1 LOOP IN",
            Self::Osc2FltBlend => "O2 FLT BLD",
            Self::Osc2LoopStart => "O2 LOOP IN",
            Self::Osc3FltBlend => "O3 FLT BLD",
            Self::Osc3LoopStart => "O3 LOOP IN",
            Self::NoisePitch => "NSE PITCH",
            Self::Osc1GrDensity => "O1 GR DENS",
            Self::Osc1GrSize => "O1 GR SIZE",
            Self::Osc1GrSpray => "O1 GR SPRAY",
            Self::Osc1GrReverse => "O1 GR REV",
            Self::Osc1GrPitchSpread => "O1 GR PITCH SPR",
            Self::Osc1GrPanSpread => "O1 GR PAN SPR",
            Self::Osc1GrWinAmt => "O1 GR WIN AMT",
            Self::Osc1GrWinSkew => "O1 GR WIN SKEW",
            Self::Osc1GrLenRand => "O1 GR LEN RND",
            Self::Osc1GrLevelRand => "O1 GR LVL RND",
            Self::Osc1GrWinAmtRand => "O1 GR WAMT RND",
            Self::Osc1GrWinSkewRand => "O1 GR WSKW RND",
            Self::Osc2GrDensity => "O2 GR DENS",
            Self::Osc2GrSize => "O2 GR SIZE",
            Self::Osc2GrSpray => "O2 GR SPRAY",
            Self::Osc2GrReverse => "O2 GR REV",
            Self::Osc2GrPitchSpread => "O2 GR PITCH SPR",
            Self::Osc2GrPanSpread => "O2 GR PAN SPR",
            Self::Osc2GrWinAmt => "O2 GR WIN AMT",
            Self::Osc2GrWinSkew => "O2 GR WIN SKEW",
            Self::Osc2GrLenRand => "O2 GR LEN RND",
            Self::Osc2GrLevelRand => "O2 GR LVL RND",
            Self::Osc2GrWinAmtRand => "O2 GR WAMT RND",
            Self::Osc2GrWinSkewRand => "O2 GR WSKW RND",
            Self::Osc3GrDensity => "O3 GR DENS",
            Self::Osc3GrSize => "O3 GR SIZE",
            Self::Osc3GrSpray => "O3 GR SPRAY",
            Self::Osc3GrReverse => "O3 GR REV",
            Self::Osc3GrPitchSpread => "O3 GR PITCH SPR",
            Self::Osc3GrPanSpread => "O3 GR PAN SPR",
            Self::Osc3GrWinAmt => "O3 GR WIN AMT",
            Self::Osc3GrWinSkew => "O3 GR WIN SKEW",
            Self::Osc3GrLenRand => "O3 GR LEN RND",
            Self::Osc3GrLevelRand => "O3 GR LVL RND",
            Self::Osc3GrWinAmtRand => "O3 GR WAMT RND",
            Self::Osc3GrWinSkewRand => "O3 GR WSKW RND",
            Self::Osc1Scan => "OSC 1 SCAN",
            Self::Osc2Scan => "OSC 2 SCAN",
            Self::Osc3Scan => "OSC 3 SCAN",
            Self::Osc1InitPhase => "OSC 1 INIT PHS",
            Self::Osc2InitPhase => "OSC 2 INIT PHS",
            Self::Osc3InitPhase => "OSC 3 INIT PHS",
            Self::Osc1SpWarp1 => "O1 SP WRP1",
            Self::Osc1SpWarp2 => "O1 SP WRP2",
            Self::Osc1SpFltCut => "O1 SP FLT CUT",
            Self::Osc1SpFltMix => "O1 SP FLT MIX",
            Self::Osc2SpWarp1 => "O2 SP WRP1",
            Self::Osc2SpWarp2 => "O2 SP WRP2",
            Self::Osc2SpFltCut => "O2 SP FLT CUT",
            Self::Osc2SpFltMix => "O2 SP FLT MIX",
            Self::Osc3SpWarp1 => "O3 SP WRP1",
            Self::Osc3SpWarp2 => "O3 SP WRP2",
            Self::Osc3SpFltCut => "O3 SP FLT CUT",
            Self::Osc3SpFltMix => "O3 SP FLT MIX",
            Self::Lfo1Point => "LFO 1 POINT",
            Self::Lfo2Point => "LFO 2 POINT",
            Self::Lfo3Point => "LFO 3 POINT",
            Self::Lfo4Point => "LFO 4 POINT",
            Self::Lfo5Point => "LFO 5 POINT",
            Self::Lfo6Point => "LFO 6 POINT",
            Self::Lfo7Point => "LFO 7 POINT",
            Self::Lfo8Point => "LFO 8 POINT",
            Self::Lfo9Point => "LFO 9 POINT",
            Self::Lfo10Point => "LFO 10 POINT",
        }
    }

    /// The registry parameter whose knob shows this target's mod ring (`None` when no knob matches).
    pub const fn param(self) -> Option<crate::params::Pid> {
        use crate::params::Pid;
        Some(match self {
            Self::None | Self::AmpLevel => return None,
            Self::Lfo1Point
            | Self::Lfo2Point
            | Self::Lfo3Point
            | Self::Lfo4Point
            | Self::Lfo5Point
            | Self::Lfo6Point
            | Self::Lfo7Point
            | Self::Lfo8Point
            | Self::Lfo9Point
            | Self::Lfo10Point => return None,
            Self::Osc1Pitch => Pid::Osc1Semi,
            Self::Osc2Pitch => Pid::Osc2Semi,
            Self::Osc3Pitch => Pid::Osc3Semi,
            Self::Fm1Fb => Pid::Fb1,
            Self::SubPitch => Pid::SubCoarse,
            Self::Osc1Pos => Pid::Osc1Pos,
            Self::Osc1Level => Pid::Osc1Level,
            Self::Osc1Pan => Pid::Osc1Pan,
            Self::Osc1Detune => Pid::Osc1Detune,
            Self::Osc1GrPos => Pid::Osc1GrPos,
            Self::Osc2Pos => Pid::Osc2Pos,
            Self::Osc2Level => Pid::Osc2Level,
            Self::Osc2Pan => Pid::Osc2Pan,
            Self::Osc2Detune => Pid::Osc2Detune,
            Self::Osc2GrPos => Pid::Osc2GrPos,
            Self::Osc3Pos => Pid::Osc3Pos,
            Self::Osc3Level => Pid::Osc3Level,
            Self::Osc3Pan => Pid::Osc3Pan,
            Self::Osc3Detune => Pid::Osc3Detune,
            Self::Osc3GrPos => Pid::Osc3GrPos,
            Self::SubLevel => Pid::SubLevel,
            Self::SubPan => Pid::SubPan,
            Self::NoiseLevel => Pid::NoiseLevel,
            Self::NoiseTone => Pid::NoiseTone,
            Self::NoisePan => Pid::NoisePan,
            Self::Flt1Cutoff => Pid::Flt1Cutoff,
            Self::Flt1Res => Pid::Flt1Res,
            Self::Flt1Drive => Pid::Flt1Drive,
            Self::Flt1Mix => Pid::Flt1Mix,
            Self::Flt2Cutoff => Pid::Flt2Cutoff,
            Self::Flt2Res => Pid::Flt2Res,
            Self::Flt2Drive => Pid::Flt2Drive,
            Self::Flt2Mix => Pid::Flt2Mix,
            Self::Fm2To1 => Pid::Fm2To1,
            Self::Fm3To1 => Pid::Fm3To1,
            Self::Fm3To2 => Pid::Fm3To2,
            Self::Lfo1Rate => Pid::Lfo1Rate,
            Self::Lfo2Rate => Pid::Lfo2Rate,
            Self::Lfo3Rate => Pid::Lfo3Rate,
            Self::Lfo4Rate => Pid::Lfo4Rate,
            Self::Osc1WtWarpAmt => Pid::Osc1WtWarpAmt,
            Self::Osc1SpPos => Pid::Osc1SpPos,
            Self::Osc1SpSpeed => Pid::Osc1SpSpeed,
            Self::Osc1SpBlur => Pid::Osc1SpBlur,
            Self::Osc1SpShift => Pid::Osc1SpShift,
            Self::Osc1SpTilt => Pid::Osc1SpTilt,
            Self::Osc1SpLoCut => Pid::Osc1SpLoCut,
            Self::Osc1SpHiCut => Pid::Osc1SpHiCut,
            Self::Osc1SpPhase => Pid::Osc1SpPhase,
            Self::Osc1SpModAmt => Pid::Osc1SpModAmt,
            Self::Osc1SpMotion => Pid::Osc1SpMotion,
            Self::Osc1StPos => Pid::Osc1StPos,
            Self::Osc1StHarm => Pid::Osc1StHarm,
            Self::Osc1StOctSub => Pid::Osc1StOctSub,
            Self::Osc1StOctHi => Pid::Osc1StOctHi,
            Self::Osc1StSpread => Pid::Osc1StSpread,
            Self::Osc1StTonal => Pid::Osc1StTonal,
            Self::Osc1StLoCut => Pid::Osc1StLoCut,
            Self::Osc1StHiCut => Pid::Osc1StHiCut,
            Self::Osc1StComp => Pid::Osc1StComp,
            Self::Osc2WtWarpAmt => Pid::Osc2WtWarpAmt,
            Self::Osc2SpPos => Pid::Osc2SpPos,
            Self::Osc2SpSpeed => Pid::Osc2SpSpeed,
            Self::Osc2SpBlur => Pid::Osc2SpBlur,
            Self::Osc2SpShift => Pid::Osc2SpShift,
            Self::Osc2SpTilt => Pid::Osc2SpTilt,
            Self::Osc2SpLoCut => Pid::Osc2SpLoCut,
            Self::Osc2SpHiCut => Pid::Osc2SpHiCut,
            Self::Osc2SpPhase => Pid::Osc2SpPhase,
            Self::Osc2SpModAmt => Pid::Osc2SpModAmt,
            Self::Osc2SpMotion => Pid::Osc2SpMotion,
            Self::Osc2StPos => Pid::Osc2StPos,
            Self::Osc2StHarm => Pid::Osc2StHarm,
            Self::Osc2StOctSub => Pid::Osc2StOctSub,
            Self::Osc2StOctHi => Pid::Osc2StOctHi,
            Self::Osc2StSpread => Pid::Osc2StSpread,
            Self::Osc2StTonal => Pid::Osc2StTonal,
            Self::Osc2StLoCut => Pid::Osc2StLoCut,
            Self::Osc2StHiCut => Pid::Osc2StHiCut,
            Self::Osc2StComp => Pid::Osc2StComp,
            Self::Osc3WtWarpAmt => Pid::Osc3WtWarpAmt,
            Self::Osc3SpPos => Pid::Osc3SpPos,
            Self::Osc3SpSpeed => Pid::Osc3SpSpeed,
            Self::Osc3SpBlur => Pid::Osc3SpBlur,
            Self::Osc3SpShift => Pid::Osc3SpShift,
            Self::Osc3SpTilt => Pid::Osc3SpTilt,
            Self::Osc3SpLoCut => Pid::Osc3SpLoCut,
            Self::Osc3SpHiCut => Pid::Osc3SpHiCut,
            Self::Osc3SpPhase => Pid::Osc3SpPhase,
            Self::Osc3SpModAmt => Pid::Osc3SpModAmt,
            Self::Osc3SpMotion => Pid::Osc3SpMotion,
            Self::Osc3StPos => Pid::Osc3StPos,
            Self::Osc3StHarm => Pid::Osc3StHarm,
            Self::Osc3StOctSub => Pid::Osc3StOctSub,
            Self::Osc3StOctHi => Pid::Osc3StOctHi,
            Self::Osc3StSpread => Pid::Osc3StSpread,
            Self::Osc3StTonal => Pid::Osc3StTonal,
            Self::Osc3StLoCut => Pid::Osc3StLoCut,
            Self::Osc3StHiCut => Pid::Osc3StHiCut,
            Self::Osc3StComp => Pid::Osc3StComp,
            Self::Osc1Warp1Amt => Pid::Osc1Warp1Amt,
            Self::Osc1Warp2Amt => Pid::Osc1Warp2Amt,
            Self::Osc2Warp1Amt => Pid::Osc2Warp1Amt,
            Self::Osc2Warp2Amt => Pid::Osc2Warp2Amt,
            Self::Osc3Warp1Amt => Pid::Osc3Warp1Amt,
            Self::Osc3Warp2Amt => Pid::Osc3Warp2Amt,
            Self::FxDistDrive => Pid::FxDistDrive,
            Self::FxDistMix => Pid::FxDistMix,
            Self::FxMbAmt => Pid::FxMbAmt,
            Self::FxMbMix => Pid::FxMbMix,
            Self::FxEqLoGain => Pid::FxEqLoGain,
            Self::FxEqHiGain => Pid::FxEqHiGain,
            Self::FxChrRate => Pid::FxChrRate,
            Self::FxChrMix => Pid::FxChrMix,
            Self::FxFlgRate => Pid::FxFlgRate,
            Self::FxFlgMix => Pid::FxFlgMix,
            Self::FxPhsRate => Pid::FxPhsRate,
            Self::FxPhsMix => Pid::FxPhsMix,
            Self::FxDlyFb => Pid::FxDlyFb,
            Self::FxDlyMix => Pid::FxDlyMix,
            Self::FxRevDecay => Pid::FxRevDecay,
            Self::FxRevMix => Pid::FxRevMix,
            Self::FxConvMix => Pid::FxConvMix,
            Self::FxFshHz => Pid::FxFshHz,
            Self::FxFshMix => Pid::FxFshMix,
            Self::FxUtilGain => Pid::FxUtilGain,
            Self::FxUtilWidth => Pid::FxUtilWidth,
            Self::FxSplitFreq => Pid::FxSplitFreq,
            Self::Lfo5Rate => Pid::Lfo5Rate,
            Self::Lfo6Rate => Pid::Lfo6Rate,
            Self::Lfo7Rate => Pid::Lfo7Rate,
            Self::Lfo8Rate => Pid::Lfo8Rate,
            Self::Lfo9Rate => Pid::Lfo9Rate,
            Self::Lfo10Rate => Pid::Lfo10Rate,
            Self::Env1Attack => Pid::AmpAttack,
            Self::Env1Decay => Pid::AmpDecay,
            Self::Env1Release => Pid::AmpRelease,
            Self::Env2Attack => Pid::Env2Attack,
            Self::Env2Decay => Pid::Env2Decay,
            Self::Env2Release => Pid::Env2Release,
            Self::Env3Attack => Pid::Env3Attack,
            Self::Env3Decay => Pid::Env3Decay,
            Self::Env3Release => Pid::Env3Release,
            Self::Env4Attack => Pid::Env4Attack,
            Self::Env4Decay => Pid::Env4Decay,
            Self::Env4Release => Pid::Env4Release,
            Self::Env5Attack => Pid::Env5Attack,
            Self::Env5Decay => Pid::Env5Decay,
            Self::Env5Release => Pid::Env5Release,
            Self::Env6Attack => Pid::Env6Attack,
            Self::Env6Decay => Pid::Env6Decay,
            Self::Env6Release => Pid::Env6Release,
            Self::Flt1Gain => Pid::Flt1Gain,
            Self::Flt2Gain => Pid::Flt2Gain,
            Self::Flt1Offset => Pid::Flt1Offset,
            Self::Flt2Offset => Pid::Flt2Offset,
            Self::FxSplitFreq2 => Pid::FxSplitFreq2,
            Self::Drift => Pid::Drift,
            Self::Flt1Morph => Pid::Flt1Morph,
            Self::Flt2Morph => Pid::Flt2Morph,
            Self::Flt1Level => Pid::Flt1Level,
            Self::Flt2Level => Pid::Flt2Level,
            Self::Osc1FltBlend => Pid::Osc1FltBlend,
            Self::Osc1LoopStart => Pid::Osc1LoopStart,
            Self::Osc2FltBlend => Pid::Osc2FltBlend,
            Self::Osc2LoopStart => Pid::Osc2LoopStart,
            Self::Osc3FltBlend => Pid::Osc3FltBlend,
            Self::Osc3LoopStart => Pid::Osc3LoopStart,
            Self::NoisePitch => Pid::NoiseSmpPitch,
            Self::Osc1GrDensity => Pid::Osc1GrDensity,
            Self::Osc1GrSize => Pid::Osc1GrSize,
            Self::Osc1GrSpray => Pid::Osc1GrSpray,
            Self::Osc1GrReverse => Pid::Osc1GrReverse,
            Self::Osc1GrPitchSpread => Pid::Osc1GrPitchSpread,
            Self::Osc1GrPanSpread => Pid::Osc1GrPanSpread,
            Self::Osc1GrWinAmt => Pid::Osc1GrWinAmt,
            Self::Osc1GrWinSkew => Pid::Osc1GrWinSkew,
            Self::Osc1GrLenRand => Pid::Osc1GrLenRand,
            Self::Osc1GrLevelRand => Pid::Osc1GrLevelRand,
            Self::Osc1GrWinAmtRand => Pid::Osc1GrWinAmtRand,
            Self::Osc1GrWinSkewRand => Pid::Osc1GrWinSkewRand,
            Self::Osc2GrDensity => Pid::Osc2GrDensity,
            Self::Osc2GrSize => Pid::Osc2GrSize,
            Self::Osc2GrSpray => Pid::Osc2GrSpray,
            Self::Osc2GrReverse => Pid::Osc2GrReverse,
            Self::Osc2GrPitchSpread => Pid::Osc2GrPitchSpread,
            Self::Osc2GrPanSpread => Pid::Osc2GrPanSpread,
            Self::Osc2GrWinAmt => Pid::Osc2GrWinAmt,
            Self::Osc2GrWinSkew => Pid::Osc2GrWinSkew,
            Self::Osc2GrLenRand => Pid::Osc2GrLenRand,
            Self::Osc2GrLevelRand => Pid::Osc2GrLevelRand,
            Self::Osc2GrWinAmtRand => Pid::Osc2GrWinAmtRand,
            Self::Osc2GrWinSkewRand => Pid::Osc2GrWinSkewRand,
            Self::Osc3GrDensity => Pid::Osc3GrDensity,
            Self::Osc3GrSize => Pid::Osc3GrSize,
            Self::Osc3GrSpray => Pid::Osc3GrSpray,
            Self::Osc3GrReverse => Pid::Osc3GrReverse,
            Self::Osc3GrPitchSpread => Pid::Osc3GrPitchSpread,
            Self::Osc3GrPanSpread => Pid::Osc3GrPanSpread,
            Self::Osc3GrWinAmt => Pid::Osc3GrWinAmt,
            Self::Osc3GrWinSkew => Pid::Osc3GrWinSkew,
            Self::Osc3GrLenRand => Pid::Osc3GrLenRand,
            Self::Osc3GrLevelRand => Pid::Osc3GrLevelRand,
            Self::Osc3GrWinAmtRand => Pid::Osc3GrWinAmtRand,
            Self::Osc3GrWinSkewRand => Pid::Osc3GrWinSkewRand,
            Self::Osc1Scan => Pid::Osc1Scan,
            Self::Osc2Scan => Pid::Osc2Scan,
            Self::Osc3Scan => Pid::Osc3Scan,
            Self::Osc1InitPhase => Pid::Osc1Phase,
            Self::Osc2InitPhase => Pid::Osc2Phase,
            Self::Osc3InitPhase => Pid::Osc3Phase,
            Self::Osc1SpWarp1 => Pid::Osc1SpWarp1Amt,
            Self::Osc1SpWarp2 => Pid::Osc1SpWarp2Amt,
            Self::Osc1SpFltCut => Pid::Osc1SpFltCut,
            Self::Osc1SpFltMix => Pid::Osc1SpFltMix,
            Self::Osc2SpWarp1 => Pid::Osc2SpWarp1Amt,
            Self::Osc2SpWarp2 => Pid::Osc2SpWarp2Amt,
            Self::Osc2SpFltCut => Pid::Osc2SpFltCut,
            Self::Osc2SpFltMix => Pid::Osc2SpFltMix,
            Self::Osc3SpWarp1 => Pid::Osc3SpWarp1Amt,
            Self::Osc3SpWarp2 => Pid::Osc3SpWarp2Amt,
            Self::Osc3SpFltCut => Pid::Osc3SpFltCut,
            Self::Osc3SpFltMix => Pid::Osc3SpFltMix,
        })
    }

    /// Accent color group for the Matrix row dot (`osc1`, `osc2`, `osc3`, `sub`, `flt`, `mod`).
    pub const fn color_group(self) -> &'static str {
        match self {
            Self::Osc1Pos
            | Self::Osc1Level
            | Self::Osc1Pan
            | Self::Osc1Pitch
            | Self::Osc1Detune
            | Self::Osc1GrPos
            | Self::Osc1Scan
            | Self::Osc1InitPhase
            | Self::Osc1WtWarpAmt
            | Self::Osc1Warp1Amt
            | Self::Osc1Warp2Amt
            | Self::Osc1SpPos
            | Self::Osc1SpSpeed
            | Self::Osc1SpBlur
            | Self::Osc1SpShift
            | Self::Osc1SpTilt
            | Self::Osc1SpLoCut
            | Self::Osc1SpHiCut
            | Self::Osc1SpPhase
            | Self::Osc1SpModAmt
            | Self::Osc1SpMotion
            | Self::Osc1StPos
            | Self::Osc1StHarm
            | Self::Osc1StOctSub
            | Self::Osc1StOctHi
            | Self::Osc1StSpread
            | Self::Osc1StTonal
            | Self::Osc1StLoCut
            | Self::Osc1StHiCut
            | Self::Osc1StComp
            | Self::Osc1FltBlend
            | Self::Osc1LoopStart
            | Self::Osc1GrDensity
            | Self::Osc1GrSize
            | Self::Osc1GrSpray
            | Self::Osc1GrReverse
            | Self::Osc1GrPitchSpread
            | Self::Osc1GrPanSpread
            | Self::Osc1GrWinAmt
            | Self::Osc1GrWinSkew
            | Self::Osc1GrLenRand
            | Self::Osc1GrLevelRand
            | Self::Osc1GrWinAmtRand
            | Self::Osc1GrWinSkewRand
            | Self::Osc1SpWarp1
            | Self::Osc1SpWarp2
            | Self::Osc1SpFltCut
            | Self::Osc1SpFltMix => "osc1",
            Self::Osc2Pos
            | Self::Osc2Level
            | Self::Osc2Pan
            | Self::Osc2Pitch
            | Self::Osc2Detune
            | Self::Osc2GrPos
            | Self::Osc2Scan
            | Self::Osc2InitPhase
            | Self::Osc2WtWarpAmt
            | Self::Osc2Warp1Amt
            | Self::Osc2Warp2Amt
            | Self::Osc2SpPos
            | Self::Osc2SpSpeed
            | Self::Osc2SpBlur
            | Self::Osc2SpShift
            | Self::Osc2SpTilt
            | Self::Osc2SpLoCut
            | Self::Osc2SpHiCut
            | Self::Osc2SpPhase
            | Self::Osc2SpModAmt
            | Self::Osc2SpMotion
            | Self::Osc2StPos
            | Self::Osc2StHarm
            | Self::Osc2StOctSub
            | Self::Osc2StOctHi
            | Self::Osc2StSpread
            | Self::Osc2StTonal
            | Self::Osc2StLoCut
            | Self::Osc2StHiCut
            | Self::Osc2StComp
            | Self::Osc2FltBlend
            | Self::Osc2LoopStart
            | Self::Osc2GrDensity
            | Self::Osc2GrSize
            | Self::Osc2GrSpray
            | Self::Osc2GrReverse
            | Self::Osc2GrPitchSpread
            | Self::Osc2GrPanSpread
            | Self::Osc2GrWinAmt
            | Self::Osc2GrWinSkew
            | Self::Osc2GrLenRand
            | Self::Osc2GrLevelRand
            | Self::Osc2GrWinAmtRand
            | Self::Osc2GrWinSkewRand
            | Self::Osc2SpWarp1
            | Self::Osc2SpWarp2
            | Self::Osc2SpFltCut
            | Self::Osc2SpFltMix => "osc2",
            Self::Osc3Pos
            | Self::Osc3Level
            | Self::Osc3Pan
            | Self::Osc3Pitch
            | Self::Osc3Detune
            | Self::Osc3GrPos
            | Self::Osc3Scan
            | Self::Osc3InitPhase
            | Self::Osc3WtWarpAmt
            | Self::Osc3Warp1Amt
            | Self::Osc3Warp2Amt
            | Self::Osc3SpPos
            | Self::Osc3SpSpeed
            | Self::Osc3SpBlur
            | Self::Osc3SpShift
            | Self::Osc3SpTilt
            | Self::Osc3SpLoCut
            | Self::Osc3SpHiCut
            | Self::Osc3SpPhase
            | Self::Osc3SpModAmt
            | Self::Osc3SpMotion
            | Self::Osc3StPos
            | Self::Osc3StHarm
            | Self::Osc3StOctSub
            | Self::Osc3StOctHi
            | Self::Osc3StSpread
            | Self::Osc3StTonal
            | Self::Osc3StLoCut
            | Self::Osc3StHiCut
            | Self::Osc3StComp
            | Self::Osc3FltBlend
            | Self::Osc3LoopStart
            | Self::Osc3GrDensity
            | Self::Osc3GrSize
            | Self::Osc3GrSpray
            | Self::Osc3GrReverse
            | Self::Osc3GrPitchSpread
            | Self::Osc3GrPanSpread
            | Self::Osc3GrWinAmt
            | Self::Osc3GrWinSkew
            | Self::Osc3GrLenRand
            | Self::Osc3GrLevelRand
            | Self::Osc3GrWinAmtRand
            | Self::Osc3GrWinSkewRand
            | Self::Osc3SpWarp1
            | Self::Osc3SpWarp2
            | Self::Osc3SpFltCut
            | Self::Osc3SpFltMix => "osc3",
            Self::SubLevel
            | Self::SubPan
            | Self::SubPitch
            | Self::NoiseLevel
            | Self::NoiseTone
            | Self::NoisePan
            | Self::NoisePitch => "sub",
            Self::Flt1Cutoff
            | Self::Flt1Res
            | Self::Flt1Drive
            | Self::Flt1Mix
            | Self::Flt2Cutoff
            | Self::Flt2Res
            | Self::Flt2Drive
            | Self::Flt2Mix
            | Self::Flt1Gain
            | Self::Flt2Gain
            | Self::Flt1Offset
            | Self::Flt2Offset
            | Self::Flt1Morph
            | Self::Flt2Morph
            | Self::Flt1Level
            | Self::Flt2Level => "flt",
            _ => "mod",
        }
    }

    /// Convert from integer index.
    #[inline]
    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::None)
    }
}

/// Most breakpoints in a drawn route curve.
pub const MAX_ROUTE_CURVE_POINTS: usize = 16;

/// Breakpoints of a drawn route curve: `[x, y, tension]`, x (input) and y (output) in `[0, 1]`,
/// tension in `[-1, 1]` (0 = straight segment). Fixed size so routes stay `Copy`; saved as a list
/// of `{x, y, curve}` like the custom LFO shapes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RouteCurvePoints {
    n: u8,
    p: [[f32; 3]; MAX_ROUTE_CURVE_POINTS],
}

impl RouteCurvePoints {
    /// Up to [`MAX_ROUTE_CURVE_POINTS`] finite points (later ones are dropped), clamped and sorted by x.
    pub fn from_points(pts: impl IntoIterator<Item = (f32, f32, f32)>) -> Self {
        let mut out = Self::default();
        for (x, y, c) in pts {
            if (out.n as usize) < MAX_ROUTE_CURVE_POINTS && x.is_finite() && y.is_finite() {
                let c = if c.is_finite() { c.clamp(-1.0, 1.0) } else { 0.0 };
                out.p[out.n as usize] = [x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), c];
                out.n += 1;
            }
        }
        out.p[..out.n as usize].sort_unstable_by(|a, b| a[0].total_cmp(&b[0]));
        out
    }

    /// The stored points.
    pub fn points(&self) -> &[[f32; 3]] {
        &self.p[..self.n as usize]
    }

    /// True when no curve was drawn (a `Custom` route then acts as a straight line).
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Bake into a lookup table: no points give the identity line, one point a flat line at its y.
    pub fn bake(&self) -> LfoCurveLut {
        let mut raw = [(0.0f32, 0.0f32, 0.0f32); MAX_ROUTE_CURVE_POINTS];
        for (d, p) in raw.iter_mut().zip(self.points()) {
            *d = (p[0], p[1], p[2]);
        }
        match self.n {
            0 => return LfoCurveLut::from_breakpoints(&[(0.0, 0.0, 0.0), (1.0, 1.0, 0.0)]),
            1 => return LfoCurveLut::from_breakpoints(&[(0.0, raw[0].1, 0.0), (1.0, raw[0].1, 0.0)]),
            _ => {}
        }
        LfoCurveLut::from_breakpoints(&raw[..self.n as usize])
    }
}

impl Serialize for RouteCurvePoints {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(self.points().iter().map(|p| LfoPointSpec { x: p[0], y: p[1], curve: p[2] }))
    }
}

impl<'de> Deserialize<'de> for RouteCurvePoints {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Vec::<LfoPointSpec>::deserialize(d)?;
        Ok(Self::from_points(v.into_iter().map(|p| (p.x, p.y, p.curve))))
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_one(x: &f32) -> bool {
    *x == 1.0
}

fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

fn is_linear_curve(c: &ModCurve) -> bool {
    *c == ModCurve::Linear
}

fn default_one() -> f32 {
    1.0
}

/// One modulation route in the 64-slot matrix.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModRoute {
    /// Primary modulation source.
    pub src: ModSource,
    /// Destination target.
    pub dst: ModTarget,
    /// Bipolar modulation depth in `[-1.0, 1.0]`.
    pub amount: f32,
    /// Optional auxiliary source scaling `amount` (`ModSource::None` = unscaled).
    #[serde(default)]
    pub aux: ModSource,
    /// Remap transfer curve applied to the source value.
    #[serde(default)]
    pub curve: ModCurve,
    /// `true` = keep bipolar sources in `[-1, 1]`; `false` = map bipolar sources into `[0, 1]`.
    #[serde(default = "default_true")]
    pub bipolar: bool,
    /// Mute this route without deleting it.
    #[serde(default)]
    pub muted: bool,
    /// Invert the aux source (`1 - aux`): the aux then turns the route down instead of up.
    #[serde(default, skip_serializing_if = "is_false")]
    pub aux_invert: bool,
    /// Output level after curve, amount and aux, in `[0, 1]` (a trim that leaves `amount` alone).
    #[serde(default = "default_one", skip_serializing_if = "is_one")]
    pub output: f32,
    /// Breakpoints of the drawn curve, used when `curve` is [`ModCurve::Custom`].
    #[serde(default, skip_serializing_if = "RouteCurvePoints::is_empty")]
    pub points: RouteCurvePoints,
    /// Independent rise slew time constant in milliseconds (`0..2000`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rise_ms: f32,
    /// Independent fall slew time constant in milliseconds (`0..2000`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fall_ms: f32,
    /// Remap transfer curve applied to the auxiliary source before `aux_invert`.
    #[serde(default, skip_serializing_if = "is_linear_curve")]
    pub aux_curve: ModCurve,
    /// Breakpoints of the drawn auxiliary curve, used when `aux_curve` is [`ModCurve::Custom`].
    #[serde(default, skip_serializing_if = "RouteCurvePoints::is_empty")]
    pub aux_points: RouteCurvePoints,
    /// Breakpoint (`0..64`, in the order the LFO curve lists them) that an `Lfo*Point` target moves.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub point: u8,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn default_true() -> bool {
    true
}

impl Default for ModRoute {
    fn default() -> Self {
        Self {
            src: ModSource::None,
            dst: ModTarget::None,
            amount: 0.0,
            aux: ModSource::None,
            curve: ModCurve::Linear,
            bipolar: true,
            muted: false,
            aux_invert: false,
            output: 1.0,
            points: RouteCurvePoints { n: 0, p: [[0.0; 3]; MAX_ROUTE_CURVE_POINTS] },
            rise_ms: 0.0,
            fall_ms: 0.0,
            aux_curve: ModCurve::Linear,
            aux_points: RouteCurvePoints { n: 0, p: [[0.0; 3]; MAX_ROUTE_CURVE_POINTS] },
            point: 0,
        }
    }
}

impl ModRoute {
    /// Convenience constructor for an active linear route without aux source.
    pub const fn new(src: ModSource, dst: ModTarget, amount: f32) -> Self {
        Self {
            src,
            dst,
            amount,
            aux: ModSource::None,
            curve: ModCurve::Linear,
            bipolar: true,
            muted: false,
            aux_invert: false,
            output: 1.0,
            points: RouteCurvePoints { n: 0, p: [[0.0; 3]; MAX_ROUTE_CURVE_POINTS] },
            rise_ms: 0.0,
            fall_ms: 0.0,
            aux_curve: ModCurve::Linear,
            aux_points: RouteCurvePoints { n: 0, p: [[0.0; 3]; MAX_ROUTE_CURVE_POINTS] },
            point: 0,
        }
    }

    /// True if this route contributes non-zero modulation.
    #[inline]
    pub fn is_active(&self) -> bool {
        !self.muted
            && self.src != ModSource::None
            && self.dst != ModTarget::None
            && self.amount.is_finite()
            && self.amount.abs() > 1e-6
            && self.output.is_finite()
            && self.output > 1e-6
    }
}

/// Evaluated modulation source values for one voice at one control-rate instant.
#[derive(Clone, Copy, Debug)]
pub struct ModSourceValues {
    /// Indexed by `ModSource as usize`.
    pub v: [f32; ModSource::COUNT],
}

impl ModSourceValues {
    /// Set the CC A–D sources (`0..1`).
    pub fn set_ccs(&mut self, cc: [f32; 4]) {
        for (s, v) in CC_SOURCES.iter().zip(cc) {
            self.v[*s as usize] = v;
        }
    }
}

impl Default for ModSourceValues {
    fn default() -> Self {
        Self { v: [0.0; ModSource::COUNT] }
    }
}

/// Evaluated control-rate modulation offsets for one voice, indexed by `ModTarget as usize`.
#[derive(Clone, Copy, Debug)]
pub struct ModOffsets {
    /// Accumulated modulation sums per target (unscaled normalized units; callers apply target range).
    pub t: [f32; ModTarget::COUNT],
}

impl Default for ModOffsets {
    fn default() -> Self {
        Self { t: [0.0; ModTarget::COUNT] }
    }
}

impl ModOffsets {
    /// Read the accumulated modulation offset for `target`.
    #[inline(always)]
    pub fn get(&self, target: ModTarget) -> f32 {
        self.t[target as usize]
    }
}

/// What `evaluate` needs of one active route, packed small for the per-voice loop.
#[derive(Clone, Copy, Debug)]
struct ActiveRoute {
    src: ModSource,
    dst: ModTarget,
    aux: ModSource,
    curve: ModCurve,
    aux_curve: ModCurve,
    bipolar: bool,
    aux_invert: bool,
    /// Index into `ModMatrix::luts` / `aux_luts` / slew state (the stored route's index).
    lut: u8,
    /// `amount * output`.
    gain: f32,
    /// Rise slew time in seconds (`0` = instant).
    rise_s: f32,
    /// Fall slew time in seconds (`0` = instant).
    fall_s: f32,
    /// Breakpoint an `Lfo*Point` target moves.
    point: u8,
}

const NO_ROUTE: ActiveRoute = ActiveRoute {
    src: ModSource::None,
    dst: ModTarget::None,
    aux: ModSource::None,
    curve: ModCurve::Linear,
    aux_curve: ModCurve::Linear,
    bipolar: true,
    aux_invert: false,
    lut: 0,
    gain: 0.0,
    rise_s: 0.0,
    fall_s: 0.0,
    point: 0,
};

/// Deterministic per-route random in `[0, 1]` from `(voice_seed, route_slot)`.
#[inline]
fn discrete_rand(seed: u32, slot: u8) -> f32 {
    let mut x = seed ^ ((slot as u32).wrapping_add(1)).wrapping_mul(0x9E37_79B9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 13;
    x = x.wrapping_mul(0xC2B2_AE35);
    x ^= x >> 16;
    (x >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Preallocated, packed 64-slot modulation matrix.
/// Zero-cost when empty (`active_len == 0`).
#[derive(Clone, Debug)]
pub struct ModMatrix {
    /// Preserve all existing `ModRoute` entries and `len` while initializing heap arrays directly
    /// (avoiding placing ~180 KB on the thread stack).
    routes: Box<[ModRoute; MAX_MOD_ROUTES]>,
    /// Number of stored routes (`<= MAX_MOD_ROUTES`).
    len: usize,
    /// Packed active routes for tight branch-free evaluation on the audio thread.
    active: Box<[ActiveRoute; MAX_MOD_ROUTES]>,
    /// Number of packed active routes.
    active_len: usize,
    /// Bitmask of secondary envelopes referenced (`bit 0 = Env2` … `bit 4 = Env6`).
    env_mask: u8,
    /// Bitmask of LFOs referenced (`bit 0..9 = Lfo1..10`, X or Y).
    lfo_mask: u16,
    /// Bitmask of envelopes (Env 1..6) whose Attack/Decay/Release timing is targeted.
    env_time_mod_mask: u8,
    /// True if any active route uses non-zero rise/fall slew smoothing.
    any_slew: bool,
    /// Bit per LFO slot with an active breakpoint route.
    point_mask: u16,
    /// Baked drawn curves, by stored route index (only filled for active `Custom` routes), so
    /// deleting or reordering other routes bakes nothing again.
    luts: Box<[LfoCurveLut; MAX_MOD_ROUTES]>,
    /// Points each entry of `luts` was baked from, so unchanged curves are not baked again.
    baked: Box<[Option<RouteCurvePoints>; MAX_MOD_ROUTES]>,
    /// Baked drawn auxiliary curves, by stored route index.
    aux_luts: Box<[LfoCurveLut; MAX_MOD_ROUTES]>,
    /// Points each entry of `aux_luts` was baked from.
    baked_aux: Box<[Option<RouteCurvePoints>; MAX_MOD_ROUTES]>,
}

fn boxed_mod_array<T>(mut f: impl FnMut(usize) -> T) -> Box<[T; MAX_MOD_ROUTES]> {
    let v: Box<[T]> = (0..MAX_MOD_ROUTES).map(&mut f).collect();
    match v.try_into() {
        Ok(a) => a,
        Err(_) => unreachable!("iterator yields MAX_MOD_ROUTES items"),
    }
}

impl Default for ModMatrix {
    fn default() -> Self {
        Self {
            routes: boxed_mod_array(|_| ModRoute::default()),
            len: 0,
            active: boxed_mod_array(|_| NO_ROUTE),
            active_len: 0,
            env_mask: 0,
            lfo_mask: 0,
            env_time_mod_mask: 0,
            any_slew: false,
            point_mask: 0,
            luts: boxed_mod_array(|_| LfoCurveLut::default()),
            baked: boxed_mod_array(|_| None),
            aux_luts: boxed_mod_array(|_| LfoCurveLut::default()),
            baked_aux: boxed_mod_array(|_| None),
        }
    }
}

impl ModMatrix {
    /// Replace all routes from a slice (clamped to [`MAX_MOD_ROUTES`]) and rebuild packed active cache.
    pub fn set_routes(&mut self, src: &[ModRoute]) {
        self.len = src.len().min(MAX_MOD_ROUTES);
        self.routes[..self.len].copy_from_slice(&src[..self.len]);
        self.rebuild_active();
    }

    /// Stored routes slice (for saving into `Patch` / UI sync).
    pub fn routes(&self) -> &[ModRoute] {
        &self.routes[..self.len]
    }

    /// True if any unmuted route with a non-zero amount modulates `target`.
    pub fn targets(&self, target: ModTarget) -> bool {
        self.routes().iter().any(|r| r.dst == target && !r.muted && r.amount != 0.0)
    }

    /// Number of active, unmuted routes with non-zero amount.
    #[inline]
    pub fn active_count(&self) -> usize {
        self.active_len
    }

    /// True if secondary envelope `idx` (`0` = Env 2 … `4` = Env 6) is used by any active route.
    #[inline]
    pub fn env_used(&self, idx: usize) -> bool {
        idx < MOD_ENV_SOURCES.len() && (self.env_mask & (1 << idx)) != 0
    }

    /// True if envelope `idx` (`0` = Env 1 … `5` = Env 6) has any active timing modulation target.
    #[inline]
    pub fn env_time_modulated(&self, idx: usize) -> bool {
        idx < 6 && (self.env_time_mod_mask & (1 << idx)) != 0
    }

    /// True if LFO `idx` (`0..10` = LFO 1..10) is used by any active route.
    #[inline]
    pub fn lfo_used(&self, idx: usize) -> bool {
        idx < NUM_LFOS && (self.lfo_mask & (1 << idx)) != 0
    }

    /// True if any active route uses rise/fall slew smoothing.
    #[inline]
    pub fn any_slew(&self) -> bool {
        self.any_slew
    }

    /// Rebuild packed active route list and usage bitmasks.
    fn rebuild_active(&mut self) {
        self.active_len = 0;
        self.env_mask = 0;
        self.lfo_mask = 0;
        self.env_time_mod_mask = 0;
        self.any_slew = false;
        self.point_mask = 0;
        let mark_src = |s: ModSource, env_m: &mut u8, lfo_m: &mut u16| match s {
            ModSource::Env2 => *env_m |= 1 << 0,
            ModSource::Env3 => *env_m |= 1 << 1,
            ModSource::Env4 => *env_m |= 1 << 2,
            ModSource::Env5 => *env_m |= 1 << 3,
            ModSource::Env6 => *env_m |= 1 << 4,
            ModSource::Lfo1 | ModSource::Lfo1Y => *lfo_m |= 1 << 0,
            ModSource::Lfo2 | ModSource::Lfo2Y => *lfo_m |= 1 << 1,
            ModSource::Lfo3 | ModSource::Lfo3Y => *lfo_m |= 1 << 2,
            ModSource::Lfo4 | ModSource::Lfo4Y => *lfo_m |= 1 << 3,
            ModSource::Lfo5 | ModSource::Lfo5Y => *lfo_m |= 1 << 4,
            ModSource::Lfo6 | ModSource::Lfo6Y => *lfo_m |= 1 << 5,
            ModSource::Lfo7 | ModSource::Lfo7Y => *lfo_m |= 1 << 6,
            ModSource::Lfo8 | ModSource::Lfo8Y => *lfo_m |= 1 << 7,
            ModSource::Lfo9 | ModSource::Lfo9Y => *lfo_m |= 1 << 8,
            ModSource::Lfo10 | ModSource::Lfo10Y => *lfo_m |= 1 << 9,
            _ => {}
        };
        let env_bit = |dst: ModTarget| -> u8 {
            match dst {
                ModTarget::Env1Attack | ModTarget::Env1Decay | ModTarget::Env1Release => 1 << 0,
                ModTarget::Env2Attack | ModTarget::Env2Decay | ModTarget::Env2Release => 1 << 1,
                ModTarget::Env3Attack | ModTarget::Env3Decay | ModTarget::Env3Release => 1 << 2,
                ModTarget::Env4Attack | ModTarget::Env4Decay | ModTarget::Env4Release => 1 << 3,
                ModTarget::Env5Attack | ModTarget::Env5Decay | ModTarget::Env5Release => 1 << 4,
                ModTarget::Env6Attack | ModTarget::Env6Decay | ModTarget::Env6Release => 1 << 5,
                _ => 0,
            }
        };
        for (i, r) in self.routes[..self.len].iter().enumerate() {
            if r.is_active() {
                let clean = *r;
                if clean.curve == ModCurve::Custom && self.baked[i] != Some(clean.points) {
                    self.luts[i] = clean.points.bake();
                    self.baked[i] = Some(clean.points);
                }
                if clean.aux_curve == ModCurve::Custom && self.baked_aux[i] != Some(clean.aux_points) {
                    self.aux_luts[i] = clean.aux_points.bake();
                    self.baked_aux[i] = Some(clean.aux_points);
                }
                let rise_s = if clean.rise_ms.is_finite() { (clean.rise_ms * 0.001).clamp(0.0, 2.0) } else { 0.0 };
                let fall_s = if clean.fall_ms.is_finite() { (clean.fall_ms * 0.001).clamp(0.0, 2.0) } else { 0.0 };
                if rise_s > 1e-5 || fall_s > 1e-5 {
                    self.any_slew = true;
                }
                self.active[self.active_len] = ActiveRoute {
                    src: clean.src,
                    dst: clean.dst,
                    aux: clean.aux,
                    curve: clean.curve,
                    aux_curve: clean.aux_curve,
                    bipolar: clean.bipolar,
                    aux_invert: clean.aux_invert,
                    lut: i as u8,
                    gain: clean.amount.clamp(-1.0, 1.0) * clean.output.min(1.0),
                    rise_s,
                    fall_s,
                    point: clean.point.min(MAX_LFO_POINTS as u8 - 1),
                };
                if let Some(slot) = clean.dst.lfo_point_slot() {
                    self.point_mask |= 1 << slot;
                }
                self.active_len += 1;
                mark_src(clean.src, &mut self.env_mask, &mut self.lfo_mask);
                if clean.aux != ModSource::None {
                    mark_src(clean.aux, &mut self.env_mask, &mut self.lfo_mask);
                }
                self.env_time_mod_mask |= env_bit(clean.dst);
            }
        }
    }

    /// Auxiliary-source scale of route `r` (`1.0` without an aux source).
    #[inline]
    fn aux_scale(&self, r: &ActiveRoute, src: &ModSourceValues, voice_seed: u32) -> f32 {
        if r.aux == ModSource::None {
            return 1.0;
        }
        let av = if r.aux == ModSource::DiscreteRandom {
            discrete_rand(voice_seed, r.lut ^ 0x40)
        } else {
            src.v[r.aux as usize]
        };
        let a_raw = if r.aux.is_bipolar() { 0.5 * (av + 1.0) } else { av };
        let a = if r.aux_curve == ModCurve::Custom {
            0.5 * (self.aux_luts[r.lut as usize].eval(a_raw) + 1.0)
        } else {
            r.aux_curve.apply(a_raw).clamp(0.0, 1.0)
        };
        if r.aux_invert {
            1.0 - a
        } else {
            a
        }
    }

    /// Bit `n` is set when LFO `n + 1` has an active breakpoint route (`Lfo*Point` target).
    #[inline]
    pub fn point_mask(&self) -> u16 {
        self.point_mask
    }

    /// Add every active `Lfo*Point` route (no slew) into `out[lfo][point]`; zero cost without such routes.
    #[inline]
    pub fn evaluate_points(&self, src: &ModSourceValues, out: &mut [[f32; MAX_LFO_POINTS]; NUM_LFOS]) {
        if self.point_mask == 0 {
            return;
        }
        for r in &self.active[..self.active_len] {
            if let Some(slot) = r.dst.lfo_point_slot() {
                out[slot][r.point as usize] += self.shape_main(r, src, 0) * r.gain * self.aux_scale(r, src, 0);
            }
        }
    }

    #[inline]
    fn shape_main(&self, r: &ActiveRoute, src: &ModSourceValues, voice_seed: u32) -> f32 {
        let mut val =
            if r.src == ModSource::DiscreteRandom { discrete_rand(voice_seed, r.lut) } else { src.v[r.src as usize] };
        let bip = r.src.is_bipolar();
        if !r.bipolar && bip {
            val = 0.5 * (val + 1.0);
        }
        if r.curve == ModCurve::Custom {
            // The drawn curve maps the source's own range onto itself (x, y in 0..1).
            let lut = &self.luts[r.lut as usize];
            if bip && r.bipolar {
                lut.eval(0.5 * (val + 1.0))
            } else {
                0.5 * (lut.eval(val) + 1.0)
            }
        } else {
            r.curve.apply(val)
        }
    }

    /// Seed per-voice slew state from initial t=0 source values so notes don't pop from 0.
    pub fn init_slew_state(&self, src: &ModSourceValues, voice_seed: u32, slew_state: &mut [f32; MAX_MOD_ROUTES]) {
        if !self.any_slew {
            return;
        }
        for r in &self.active[..self.active_len] {
            slew_state[r.lut as usize] = self.shape_main(r, src, voice_seed);
        }
    }

    /// Evaluate all active routes without slew or per-route random seed (zero-cost if `active_len == 0`).
    #[inline]
    pub fn evaluate(&self, src: &ModSourceValues) -> ModOffsets {
        self.evaluate_with_slew(src, 0, None, 0.0)
    }

    /// Evaluate all active routes with per-voice `DiscreteRandom` seed and optional rise/fall slew.
    #[inline]
    pub fn evaluate_with_slew(
        &self,
        src: &ModSourceValues,
        voice_seed: u32,
        mut slew_state: Option<&mut [f32; MAX_MOD_ROUTES]>,
        dt_s: f32,
    ) -> ModOffsets {
        let mut out = ModOffsets::default();
        if self.active_len == 0 {
            return out;
        }
        for r in &self.active[..self.active_len] {
            let mut shaped = self.shape_main(r, src, voice_seed);
            if let Some(ref mut st) = slew_state {
                let tau = if shaped >= st[r.lut as usize] { r.rise_s } else { r.fall_s };
                if tau > 1e-5 && dt_s > 0.0 {
                    let k = (-dt_s / tau).exp();
                    shaped += (st[r.lut as usize] - shaped) * k;
                }
                st[r.lut as usize] = shaped;
            }
            let aux_scale = self.aux_scale(r, src, voice_seed);
            out.t[r.dst as usize] += shaped * r.gain * aux_scale;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_target_with_a_knob_names_one_distinct_continuous_param() {
        use crate::params::{ParamKind, PARAMS};
        let mut seen = std::collections::HashSet::new();
        for t in ModTarget::ALL {
            match t.param() {
                None => assert!(
                    matches!(t, ModTarget::None | ModTarget::AmpLevel) || t.lfo_point_slot().is_some(),
                    "{t:?} has no param"
                ),
                Some(p) => {
                    assert!(seen.insert(p), "{t:?} shares its param");
                    assert!(!matches!(PARAMS[p as usize].kind, ParamKind::Bool { .. }), "{t:?} maps to a switch");
                }
            }
        }
    }

    use super::*;

    #[test]
    fn targets_name_the_knob_they_modulate() {
        use crate::params::Pid;
        assert_eq!(ModTarget::None.param(), None);
        assert_eq!(ModTarget::AmpLevel.param(), None);
        assert_eq!(ModTarget::Osc1Pos.param(), Some(Pid::Osc1Pos));
        assert_eq!(ModTarget::Osc2Pitch.param(), Some(Pid::Osc2Semi));
        assert_eq!(ModTarget::Fm1Fb.param(), Some(Pid::Fb1));
        assert_eq!(ModTarget::Flt2Cutoff.param(), Some(Pid::Flt2Cutoff));
        assert_eq!(ModTarget::Lfo8Rate.param(), Some(Pid::Lfo8Rate));
        assert_eq!(ModTarget::Drift.param(), Some(Pid::Drift));
        assert!(ModTarget::ALL.iter().filter(|t| t.param().is_some()).count() >= ModTarget::ALL.len() - 12);
    }

    #[test]
    fn aux_source_zero_silences_route_and_linear_curve_is_identity() {
        let mut mx = ModMatrix::default();
        let mut r = ModRoute::new(ModSource::Lfo1, ModTarget::Flt1Cutoff, 0.75);
        r.aux = ModSource::ModWheel;
        r.curve = ModCurve::Linear;
        mx.set_routes(&[r]);

        let mut src = ModSourceValues::default();
        src.v[ModSource::Lfo1 as usize] = 0.6;
        src.v[ModSource::ModWheel as usize] = 0.0;
        assert_eq!(mx.evaluate(&src).get(ModTarget::Flt1Cutoff), 0.0);

        src.v[ModSource::ModWheel as usize] = 1.0;
        assert!((mx.evaluate(&src).get(ModTarget::Flt1Cutoff) - 0.45).abs() < 1e-6);
    }

    #[test]
    fn remap_curves_behave_as_expected() {
        assert!((ModCurve::Linear.apply(0.5) - 0.5).abs() < 1e-6);
        assert!((ModCurve::Exp.apply(0.5) - 0.25).abs() < 1e-6);
        assert!((ModCurve::Exp.apply(-0.5) + 0.25).abs() < 1e-6);
        assert!((ModCurve::Log.apply(0.25) - 0.5).abs() < 1e-6);
        assert!((ModCurve::SCurve.apply(0.5) - 0.5).abs() < 1e-6);
        assert!((ModCurve::Step.apply(0.3) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn aux_invert_and_output_scale_the_route() {
        let mut r = ModRoute::new(ModSource::Lfo1, ModTarget::Flt1Cutoff, 0.8);
        r.aux = ModSource::ModWheel;
        r.aux_invert = true;
        r.output = 0.5;
        let mut mx = ModMatrix::default();
        mx.set_routes(&[r]);
        let mut src = ModSourceValues::default();
        src.v[ModSource::Lfo1 as usize] = 1.0;
        src.v[ModSource::ModWheel as usize] = 0.25;
        // 1.0 * 0.8 * (1 - 0.25) * 0.5
        assert!((mx.evaluate(&src).get(ModTarget::Flt1Cutoff) - 0.3).abs() < 1e-6);
        src.v[ModSource::ModWheel as usize] = 1.0;
        assert_eq!(mx.evaluate(&src).get(ModTarget::Flt1Cutoff), 0.0);
        // Output 0 makes the route inactive (costs nothing).
        r.output = 0.0;
        mx.set_routes(&[r]);
        assert_eq!(mx.active_count(), 0);
    }

    #[test]
    fn drawn_curve_maps_the_source_range_and_defaults_to_identity() {
        let eval = |r: ModRoute, x: f32| {
            let mut mx = ModMatrix::default();
            mx.set_routes(&[r]);
            let mut src = ModSourceValues::default();
            src.v[r.src as usize] = x;
            mx.evaluate(&src).get(r.dst)
        };
        let mut r = ModRoute::new(ModSource::Lfo1, ModTarget::Osc1Pos, 1.0);
        r.curve = ModCurve::Custom;
        // No points drawn: identity, for bipolar and unipolar sources alike.
        for x in [-1.0, -0.4, 0.0, 0.7, 1.0] {
            assert!((eval(r, x) - x).abs() < 1e-3, "{x}");
        }
        let mut u = r;
        u.src = ModSource::ModWheel;
        assert!((eval(u, 0.3) - 0.3).abs() < 1e-3);
        // A drawn inverted V on a bipolar source: -1 -> -1, 0 -> +1, +1 -> -1.
        r.points = RouteCurvePoints::from_points([(0.0, 0.0, 0.0), (0.5, 1.0, 0.0), (1.0, 0.0, 0.0)]);
        // Two drawn routes ahead of it don't disturb its baked table after a delete.
        let mut mx = ModMatrix::default();
        let mut a = r;
        a.points = RouteCurvePoints::from_points([(0.0, 1.0, 0.0), (1.0, 1.0, 0.0)]);
        mx.set_routes(&[a, a, r]);
        mx.set_routes(&[a, r]);
        let mut src = ModSourceValues::default();
        src.v[ModSource::Lfo1 as usize] = 0.0;
        assert!((mx.evaluate(&src).get(r.dst) - 2.0).abs() < 1e-2, "flat 1.0 + peak 1.0");
        // A single point is a flat line at its height.
        let mut one = u;
        one.points = RouteCurvePoints::from_points([(0.3, 0.25, 0.0)]);
        assert!((eval(one, 0.9) - 0.25).abs() < 1e-3);
        assert!((eval(r, -1.0) + 1.0).abs() < 1e-3);
        assert!((eval(r, 0.0) - 1.0).abs() < 1e-2);
        assert!((eval(r, 1.0) + 1.0).abs() < 1e-3);
        // Unipolar source: output stays in 0..1.
        u.points = r.points;
        assert!((eval(u, 0.5) - 1.0).abs() < 1e-2 && eval(u, 0.0).abs() < 1e-3);
    }

    #[test]
    fn new_route_fields_round_trip_and_old_routes_load_with_defaults() {
        let mut r = ModRoute::new(ModSource::Lfo2, ModTarget::Osc1Pos, -0.5);
        r.aux = ModSource::Velocity;
        r.aux_invert = true;
        r.output = 0.25;
        r.curve = ModCurve::Custom;
        r.points = RouteCurvePoints::from_points([(1.0, 0.0, 0.5), (0.0, 1.0, 0.0)]);
        let json = serde_json::to_string(&r).unwrap();
        let back: ModRoute = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
        assert_eq!(back.points.points()[0], [0.0, 1.0, 0.0], "points sorted by x");
        // A route saved before these fields existed.
        let old =
            r#"{"src":"lfo1","dst":"osc1_pos","amount":0.5,"aux":"none","curve":"exp","bipolar":true,"muted":false}"#;
        let o: ModRoute = serde_json::from_str(old).unwrap();
        assert!(!o.aux_invert && o.output == 1.0 && o.points.is_empty() && o.curve == ModCurve::Exp);
        // Defaults are left out of new files.
        let plain = serde_json::to_string(&ModRoute::new(ModSource::Lfo1, ModTarget::Osc1Pos, 0.5)).unwrap();
        assert!(!plain.contains("aux_invert") && !plain.contains("output") && !plain.contains("points"));
    }

    #[test]
    fn usage_masks_skip_unreferenced_modulators() {
        let mut mx = ModMatrix::default();
        assert!(!mx.env_used(0) && !mx.lfo_used(0));
        mx.set_routes(&[ModRoute::new(ModSource::Lfo2, ModTarget::Osc1Pos, 0.5)]);
        assert!(!mx.lfo_used(0) && mx.lfo_used(1) && !mx.lfo_used(2));
        assert!(!mx.env_used(0) && !mx.env_used(1));
    }

    #[test]
    fn slew_and_aux_curve_and_discrete_random_work() {
        let mut mx = ModMatrix::default();
        let mut r = ModRoute::new(ModSource::Macro1, ModTarget::Flt1Cutoff, 1.0);
        r.rise_ms = 50.0;
        r.fall_ms = 200.0;
        r.aux = ModSource::ModWheel;
        r.aux_curve = ModCurve::Exp;
        let mut r2 = ModRoute::new(ModSource::DiscreteRandom, ModTarget::Osc1Pan, 1.0);
        r2.bipolar = false;
        mx.set_routes(&[r, r2]);
        assert!(mx.any_slew());

        let mut slew = [0.0f32; MAX_MOD_ROUTES];
        let mut src = ModSourceValues::default();
        src.v[ModSource::Macro1 as usize] = 0.0;
        src.v[ModSource::ModWheel as usize] = 0.5; // Exp(0.5) = 0.25
        mx.init_slew_state(&src, 42, &mut slew);

        src.v[ModSource::Macro1 as usize] = 1.0;
        let o1 = mx.evaluate_with_slew(&src, 42, Some(&mut slew), 0.01);
        let c1 = o1.get(ModTarget::Flt1Cutoff);
        // Slew shouldn't jump straight to 0.25 on 10 ms step with 50 ms rise.
        assert!(c1 > 0.01 && c1 < 0.12, "rise slew c1={c1}");
        let d1 = o1.get(ModTarget::Osc1Pan);
        let o_other = mx.evaluate_with_slew(&src, 99, Some(&mut slew), 0.01);
        assert_ne!(d1, o_other.get(ModTarget::Osc1Pan));
    }
}

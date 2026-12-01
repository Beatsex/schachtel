//! 64-slot modulation matrix with auxiliary source scaling, remap curves, and zero-cost
//! evaluation when inactive.
//!
//! Only active, unmuted routes with non-zero amount are evaluated, and bitmasks track which
//! LFOs and secondary envelopes are referenced so unused modulators cost 0 CPU.

use serde::{Deserialize, Serialize};

/// Maximum number of modulation routes in one patch.
pub const MAX_MOD_ROUTES: usize = 64;
/// Number of user macro knobs (`macro_1` .. `macro_8`).
pub const NUM_MACROS: usize = 8;
/// Number of modulation LFOs (`lfo1` .. `lfo4`).
pub const NUM_LFOS: usize = 4;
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
    /// Macro 1, `0..1`.
    Macro1 = 8,
    /// Macro 2, `0..1`.
    Macro2 = 9,
    /// Macro 3, `0..1`.
    Macro3 = 10,
    /// Macro 4, `0..1`.
    Macro4 = 11,
    /// Macro 5, `0..1`.
    Macro5 = 12,
    /// Macro 6, `0..1`.
    Macro6 = 13,
    /// Macro 7, `0..1`.
    Macro7 = 14,
    /// Macro 8, `0..1`.
    Macro8 = 15,
    /// Note-on velocity (Strike), `0..1`.
    Velocity = 16,
    /// MIDI note relative to C4 (60), `[-1, +1]` over ±4 octaves.
    Keytrack = 17,
    /// Per-note deterministic random value, `0..1`.
    Random = 18,
    /// Mod wheel (CC 1), `0..1`.
    ModWheel = 19,
    /// Pitch bend, `-1..+1`.
    PitchBend = 20,
    /// Channel / MPE pressure (aftertouch), `0..1`.
    Aftertouch = 21,
    /// MPE Slide / CC 74, `0..1`.
    Slide = 22,
    /// Note-off release velocity (Lift), `0..1`.
    Lift = 23,
}

impl ModSource {
    /// Total number of source variants.
    pub const COUNT: usize = 24;

    /// All source variants in UI dropdown order.
    pub const ALL: [ModSource; Self::COUNT] = [
        Self::None,
        Self::Env1,
        Self::Env2,
        Self::Env3,
        Self::Lfo1,
        Self::Lfo2,
        Self::Lfo3,
        Self::Lfo4,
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
        Self::ModWheel,
        Self::PitchBend,
        Self::Aftertouch,
        Self::Slide,
        Self::Lift,
    ];

    /// Short display label for the Studio Grid Matrix UI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::Env1 => "ENV 1",
            Self::Env2 => "ENV 2",
            Self::Env3 => "ENV 3",
            Self::Lfo1 => "LFO 1",
            Self::Lfo2 => "LFO 2",
            Self::Lfo3 => "LFO 3",
            Self::Lfo4 => "LFO 4",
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
            Self::ModWheel => "MOD W",
            Self::PitchBend => "BEND",
            Self::Aftertouch => "PRESS",
            Self::Slide => "SLIDE",
            Self::Lift => "LIFT",
        }
    }

    /// Convert from integer index (for editor messages).
    #[inline]
    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::None)
    }

    /// True if this source is naturally bipolar (`-1..+1`).
    #[inline]
    pub const fn is_bipolar(self) -> bool {
        matches!(self, Self::Lfo1 | Self::Lfo2 | Self::Lfo3 | Self::Lfo4 | Self::Keytrack | Self::PitchBend)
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
}

impl ModCurve {
    /// Total number of curve variants.
    pub const COUNT: usize = 5;

    /// All curve variants in UI order.
    pub const ALL: [ModCurve; Self::COUNT] = [Self::Linear, Self::Exp, Self::Log, Self::SCurve, Self::Step];

    /// Short display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Linear => "LIN",
            Self::Exp => "EXP",
            Self::Log => "LOG",
            Self::SCurve => "S-CRV",
            Self::Step => "STEP",
        }
    }

    /// Convert from integer index.
    #[inline]
    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::Linear)
    }

    /// Apply curve to `x` in `[-1, 1]`.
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
        }
    }
}

/// Continuous modulation destination target (every variant is live-wired in `Synth`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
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
}

impl ModTarget {
    /// Total number of target variants.
    pub const COUNT: usize = 41;

    /// All target variants in UI dropdown order.
    pub const ALL: [ModTarget; Self::COUNT] = [
        Self::None,
        Self::Osc1Pos,
        Self::Osc1Level,
        Self::Osc1Pan,
        Self::Osc1Pitch,
        Self::Osc1Detune,
        Self::Osc1GrPos,
        Self::Osc2Pos,
        Self::Osc2Level,
        Self::Osc2Pan,
        Self::Osc2Pitch,
        Self::Osc2Detune,
        Self::Osc2GrPos,
        Self::Osc3Pos,
        Self::Osc3Level,
        Self::Osc3Pan,
        Self::Osc3Pitch,
        Self::Osc3Detune,
        Self::Osc3GrPos,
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
    ];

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
            Self::Osc2Pos => "OSC 2 POS",
            Self::Osc2Level => "OSC 2 LVL",
            Self::Osc2Pan => "OSC 2 PAN",
            Self::Osc2Pitch => "OSC 2 PITCH",
            Self::Osc2Detune => "OSC 2 DET",
            Self::Osc2GrPos => "OSC 2 GR POS",
            Self::Osc3Pos => "OSC 3 POS",
            Self::Osc3Level => "OSC 3 LVL",
            Self::Osc3Pan => "OSC 3 PAN",
            Self::Osc3Pitch => "OSC 3 PITCH",
            Self::Osc3Detune => "OSC 3 DET",
            Self::Osc3GrPos => "OSC 3 GR POS",
            Self::SubLevel => "SUB LVL",
            Self::SubPan => "SUB PAN",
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
        }
    }

    /// Accent color group for the Matrix row dot (`osc1`, `osc2`, `osc3`, `sub`, `flt`, `mod`).
    pub const fn color_group(self) -> &'static str {
        match self {
            Self::Osc1Pos | Self::Osc1Level | Self::Osc1Pan | Self::Osc1Pitch | Self::Osc1Detune | Self::Osc1GrPos => {
                "osc1"
            }
            Self::Osc2Pos | Self::Osc2Level | Self::Osc2Pan | Self::Osc2Pitch | Self::Osc2Detune | Self::Osc2GrPos => {
                "osc2"
            }
            Self::Osc3Pos | Self::Osc3Level | Self::Osc3Pan | Self::Osc3Pitch | Self::Osc3Detune | Self::Osc3GrPos => {
                "osc3"
            }
            Self::SubLevel | Self::SubPan | Self::NoiseLevel | Self::NoiseTone | Self::NoisePan => "sub",
            Self::Flt1Cutoff
            | Self::Flt1Res
            | Self::Flt1Drive
            | Self::Flt1Mix
            | Self::Flt2Cutoff
            | Self::Flt2Res
            | Self::Flt2Drive
            | Self::Flt2Mix => "flt",
            _ => "mod",
        }
    }

    /// Convert from integer index.
    #[inline]
    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or(Self::None)
    }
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
        }
    }
}

impl ModRoute {
    /// Convenience constructor for an active linear route without aux source.
    pub const fn new(src: ModSource, dst: ModTarget, amount: f32) -> Self {
        Self { src, dst, amount, aux: ModSource::None, curve: ModCurve::Linear, bipolar: true, muted: false }
    }

    /// True if this route contributes non-zero modulation.
    #[inline]
    pub fn is_active(&self) -> bool {
        !self.muted
            && self.src != ModSource::None
            && self.dst != ModTarget::None
            && self.amount.is_finite()
            && self.amount.abs() > 1e-6
    }
}

/// Evaluated modulation source values for one voice at one control-rate instant.
#[derive(Clone, Copy, Debug, Default)]
pub struct ModSourceValues {
    /// Indexed by `ModSource as usize`.
    pub v: [f32; ModSource::COUNT],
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

/// Preallocated, packed 64-slot modulation matrix.
/// Zero-cost when empty (`active_len == 0`).
#[derive(Clone, Debug)]
pub struct ModMatrix {
    /// Full route list (as edited/saved in patches, up to [`MAX_MOD_ROUTES`]).
    routes: [ModRoute; MAX_MOD_ROUTES],
    /// Number of stored routes (`<= MAX_MOD_ROUTES`).
    len: usize,
    /// Packed active routes for tight branch-free evaluation on the audio thread.
    active: [ModRoute; MAX_MOD_ROUTES],
    /// Number of packed active routes.
    active_len: usize,
    /// Bitmask of secondary envelopes referenced (`bit 0 = Env2`, `bit 1 = Env3`).
    env_mask: u8,
    /// Bitmask of LFOs referenced (`bit 0..3 = Lfo1..4`).
    lfo_mask: u8,
}

impl Default for ModMatrix {
    fn default() -> Self {
        Self {
            routes: [ModRoute::default(); MAX_MOD_ROUTES],
            len: 0,
            active: [ModRoute::default(); MAX_MOD_ROUTES],
            active_len: 0,
            env_mask: 0,
            lfo_mask: 0,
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

    /// Number of active, unmuted routes with non-zero amount.
    #[inline]
    pub fn active_count(&self) -> usize {
        self.active_len
    }

    /// True if secondary envelope `idx` (`0` = Env 2, `1` = Env 3) is used by any active route.
    #[inline]
    pub fn env_used(&self, idx: usize) -> bool {
        idx < 2 && (self.env_mask & (1 << idx)) != 0
    }

    /// True if LFO `idx` (`0..4` = LFO 1..4) is used by any active route.
    #[inline]
    pub fn lfo_used(&self, idx: usize) -> bool {
        idx < NUM_LFOS && (self.lfo_mask & (1 << idx)) != 0
    }

    /// Rebuild packed active route list and usage bitmasks.
    fn rebuild_active(&mut self) {
        self.active_len = 0;
        self.env_mask = 0;
        self.lfo_mask = 0;
        let mark_src = |s: ModSource, env_m: &mut u8, lfo_m: &mut u8| match s {
            ModSource::Env2 => *env_m |= 1 << 0,
            ModSource::Env3 => *env_m |= 1 << 1,
            ModSource::Lfo1 => *lfo_m |= 1 << 0,
            ModSource::Lfo2 => *lfo_m |= 1 << 1,
            ModSource::Lfo3 => *lfo_m |= 1 << 2,
            ModSource::Lfo4 => *lfo_m |= 1 << 3,
            _ => {}
        };
        for r in &self.routes[..self.len] {
            if r.is_active() {
                let mut clean = *r;
                clean.amount = clean.amount.clamp(-1.0, 1.0);
                self.active[self.active_len] = clean;
                self.active_len += 1;
                mark_src(clean.src, &mut self.env_mask, &mut self.lfo_mask);
                if clean.aux != ModSource::None {
                    mark_src(clean.aux, &mut self.env_mask, &mut self.lfo_mask);
                }
            }
        }
    }

    /// Evaluate all active routes for one voice into `out` (zero-cost if `active_len == 0`).
    #[inline]
    pub fn evaluate(&self, src: &ModSourceValues) -> ModOffsets {
        let mut out = ModOffsets::default();
        if self.active_len == 0 {
            return out;
        }
        for r in &self.active[..self.active_len] {
            let mut val = src.v[r.src as usize];
            if !r.bipolar && r.src.is_bipolar() {
                val = 0.5 * (val + 1.0);
            }
            let shaped = r.curve.apply(val);
            let aux_scale = if r.aux == ModSource::None {
                1.0
            } else {
                let av = src.v[r.aux as usize];
                if r.aux.is_bipolar() {
                    0.5 * (av + 1.0)
                } else {
                    av
                }
            };
            out.t[r.dst as usize] += shaped * r.amount * aux_scale;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn usage_masks_skip_unreferenced_modulators() {
        let mut mx = ModMatrix::default();
        assert!(!mx.env_used(0) && !mx.lfo_used(0));
        mx.set_routes(&[ModRoute::new(ModSource::Lfo2, ModTarget::Osc1Pos, 0.5)]);
        assert!(!mx.lfo_used(0) && mx.lfo_used(1) && !mx.lfo_used(2));
        assert!(!mx.env_used(0) && !mx.env_used(1));
    }
}

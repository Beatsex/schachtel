//! Zero-delay-feedback (TPT) stereo voice filters for schachtel (M5b).
//!
//! Fourteen filter models share one preallocated [`StereoFilter`] struct per voice filter slot:
//! - `LadderLp`: 4-pole nonlinear TPT transistor ladder (24 dB/oct, self-oscillating)
//! - `SvfLp12`, `SvfLp24`, `SvfHp12`, `SvfHp24`, `SvfBp12`, `SvfNotch`, `SvfPeak`: TPT Cytomic
//!   state-variable filters (single or 2× cascaded)
//! - `CombPos`, `CombNeg`: fractional Hermite feedback comb filters (cutoff = fundamental Hz)
//! - `Formant`: 3 parallel TPT bandpass resonators morphing across vowels A → E → I → O → U
//! - `Phaser`: 6-stage TPT allpass network with feedback
//! - `Moog`: 4-pole transistor ladder (coefficients after fundsp's `Moog` node, unity-gain stages,
//!   tanh saturation in the input pair and every stage after Huovilainen's model); classic
//!   behaviour: the passband drops as resonance rises, loud input bends cutoff and resonance
//! - `AcidDiode`: 4-pole TPT diode ladder after the TB-303 (coupled RC stages, lowest capacitor
//!   half the size of the others, per-stage diode-pair saturation, 14 Hz high-pass in the
//!   resonance feedback): softer knee than `LadderLp`, resonance peak on the cutoff, rings long
//!   but doesn't self-oscillate
//!
//! Real-time rules: all state (including the comb delay ring buffer) is allocated once in `new()`,
//! coefficients are computed at control rate with per-sample `g` ramping across each block, and
//! every model stays finite and bounded under full-range audio-rate cutoff modulation.

use std::f32::consts::{PI, TAU};

use crate::interp::hermite;
use crate::math::{db_to_gain, fast_exp2, flush_tiny};
use crate::oversample::{Decimator2x, Upsampler2x};

/// Comb delay buffer length (power of two; covers down to ~23 Hz at 48 kHz and ~47 Hz at 96 kHz,
/// and 4096 covers down to ~11.7 Hz at 48 kHz / ~23.4 Hz at 96 kHz).
const COMB_BUF_LEN: usize = 4096;
const COMB_MASK: usize = COMB_BUF_LEN - 1;

/// Filter algorithm selector. Order matches `flt{1,2}_type` in the parameter registry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterType {
    /// Nonlinear 4-pole TPT transistor ladder lowpass (24 dB/oct).
    #[default]
    LadderLp,
    /// 2-pole TPT state-variable lowpass (12 dB/oct).
    SvfLp12,
    /// 4-pole cascaded TPT state-variable lowpass (24 dB/oct).
    SvfLp24,
    /// 2-pole TPT state-variable highpass (12 dB/oct).
    SvfHp12,
    /// 4-pole cascaded TPT state-variable highpass (24 dB/oct).
    SvfHp24,
    /// 2-pole TPT state-variable bandpass (12 dB/oct).
    SvfBp12,
    /// 2-pole TPT state-variable notch (band-reject).
    SvfNotch,
    /// 2-pole TPT state-variable resonant peak.
    SvfPeak,
    /// Positive-feedback fractional comb filter (harmonic peaks at multiples of cutoff).
    CombPos,
    /// Negative-feedback fractional comb filter (hollow odd-harmonic peaks).
    CombNeg,
    /// 3-band parallel formant/vowel filter morphing A → E → I → O → U across cutoff.
    Formant,
    /// 6-stage TPT allpass phaser filter with resonant feedback.
    Phaser,
    /// 4-pole analog-style Moog ladder lowpass (24 dB/oct; saturating stages, passband drops with resonance, self-oscillates in tune).
    Moog,
    /// 4-pole TPT diode ladder lowpass (303-style coupled stages; rings, no self-oscillation).
    /// The cutoff is where the resonance peaks; at res 0 it is much darker than `LadderLp`
    /// (about -25 dB at the cutoff, -3 dB near 0.1x the cutoff). Per-stage saturating couplings
    /// limit a loud resonance; the bass the feedback removes is made up (DC stays unity).
    AcidDiode,
    /// TPT SVF low shelf: `gain_db` below the cutoff, unity above (resonance = shelf Q).
    LowShelf,
    /// TPT SVF high shelf: `gain_db` above the cutoff, unity below.
    HighShelf,
    /// TPT SVF bell (peaking EQ): `gain_db` at the cutoff, resonance narrows it.
    Bell,
    /// Two 2-pole TPT SVFs in series (12 dB/oct each); the pair picks each stage's response and
    /// the second cutoff sits `dual_offset_st` semitones from the first. Resonance drives both.
    Dual(DualPair),
    // ---- Slope variants (picked by `flt*_slope`, not part of the `flt*_type` list) ----
    /// Ladder lowpass taken after pole 1 (6 dB/oct); resonance still comes from pole 4.
    LadderLp6,
    /// Ladder lowpass taken after pole 2 (12 dB/oct).
    LadderLp12,
    /// Ladder lowpass taken after pole 3 (18 dB/oct).
    LadderLp18,
    /// 1-pole TPT lowpass (6 dB/oct, no resonance).
    SvfLp6,
    /// 1-pole lowpass into a resonant 2-pole SVF lowpass (18 dB/oct).
    SvfLp18,
    /// 1-pole TPT highpass (6 dB/oct, no resonance).
    SvfHp6,
    /// 1-pole highpass into a resonant 2-pole SVF highpass (18 dB/oct).
    SvfHp18,
    /// Two cascaded SVF bandpass stages (steeper skirts).
    SvfBp24,
    /// Two cascaded SVF notch stages (wider, deeper notch).
    SvfNotch24,
    /// Two cascaded SVF peak stages.
    SvfPeak24,
    // ---- Extended Serum-2-parity filter models (picked by `flt*_ext_type`, not `flt*_type`) ----
    /// 3-way TPT SVF morph: LP -> BP -> HP (`morph` 0..1).
    MorphLBH,
    /// 3-way TPT SVF morph: LP -> Peak -> HP (`morph` 0..1).
    MorphLPH,
    /// 3-way SEM-style SVF morph: LP -> Notch -> HP (`morph` 0..1).
    MorphLNH,
    /// 3-way TPT SVF morph: Notch -> Peak -> BP (`morph` 0..1).
    MorphBPN,
    /// Buzzy saturated LP -> Band-Reject -> HP morph (`morph` 0..1).
    Wsp,
    /// DJM-style bipolar LP (<50%) / bypass (50%) / HP (>50%) filter.
    DjFilter,
    /// 8-stage cascaded TPT allpass dispersion network (flat magnitude, chirped group delay).
    Diffuser,
    /// Clean 4-pole TPT transistor ladder with cutoff modulation slew (`morph` = smooth 0..80 ms).
    MgClean,
    /// 4-pole EMS-style asymmetric diode ladder.
    EmsLadder,
    /// Nonlinear saturating 4-pole ladder with thermal `Heat` asymmetry (`morph`).
    MgDirty,
    /// Dual interfering fractional Hermite comb filters (`dual_offset_st`, `morph` = balance).
    Comb2,
    /// Quadrature internal-oscillator ring modulator at `cutoff_hz`.
    RingMod,
    /// Sample-and-hold decimation clocked at `cutoff_hz`.
    Sampled,
    /// Quantized difference isolator (`Sampled - dry`).
    SampledMinus,
    /// Nonlinear dual-resonance 4-pole lowpass.
    FrenchLp,
    /// Zero-delay-feedback 4-pole lowpass with algebraic feedback saturation.
    GermanLp,
    /// Phase-rotated parallel lowpass + matched allpass thru (coherent sub/bass boost).
    AddBass,
    /// Variable-width dual-SVF band-reject (`morph` = width).
    BandReject,
    /// Saturated feedback comb LP.
    DistComb,
    /// High-feedback saturated resonant delay/LP filter.
    Scream,
    /// Positive-feedback short comb flanger filter.
    FlangerPos,
    /// Negative-feedback short comb flanger filter.
    FlangerNeg,
    /// 4-stage resonant allpass phase-shifter (`morph` = damping).
    Allpass,
}

/// Extended filter algorithm selector (`flt{1,2}_ext_type`, appended for freeze compatibility).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FilterExtType {
    /// Use the base `FilterType` (`flt*_type`).
    #[default]
    Classic = 0,
    MorphLBH = 1,
    MorphLPH = 2,
    MorphLNH = 3,
    MorphBPN = 4,
    Wsp = 5,
    DjFilter = 6,
    Diffuser = 7,
    MgClean = 8,
    EmsLadder = 9,
    MgDirty = 10,
    Comb2 = 11,
    RingMod = 12,
    Sampled = 13,
    SampledMinus = 14,
    FrenchLp = 15,
    GermanLp = 16,
    AddBass = 17,
    BandReject = 18,
    DistComb = 19,
    Scream = 20,
    FlangerPos = 21,
    FlangerNeg = 22,
    Allpass = 23,
}

impl FilterExtType {
    /// From registry choice index (`0..=23`).
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::MorphLBH,
            2 => Self::MorphLPH,
            3 => Self::MorphLNH,
            4 => Self::MorphBPN,
            5 => Self::Wsp,
            6 => Self::DjFilter,
            7 => Self::Diffuser,
            8 => Self::MgClean,
            9 => Self::EmsLadder,
            10 => Self::MgDirty,
            11 => Self::Comb2,
            12 => Self::RingMod,
            13 => Self::Sampled,
            14 => Self::SampledMinus,
            15 => Self::FrenchLp,
            16 => Self::GermanLp,
            17 => Self::AddBass,
            18 => Self::BandReject,
            19 => Self::DistComb,
            20 => Self::Scream,
            21 => Self::FlangerPos,
            22 => Self::FlangerNeg,
            23 => Self::Allpass,
            _ => Self::Classic,
        }
    }

    /// Resolve effective [`FilterType`] given the base filter type.
    #[inline]
    pub const fn resolve(self, base: FilterType) -> FilterType {
        match self {
            Self::Classic => base,
            Self::MorphLBH => FilterType::MorphLBH,
            Self::MorphLPH => FilterType::MorphLPH,
            Self::MorphLNH => FilterType::MorphLNH,
            Self::MorphBPN => FilterType::MorphBPN,
            Self::Wsp => FilterType::Wsp,
            Self::DjFilter => FilterType::DjFilter,
            Self::Diffuser => FilterType::Diffuser,
            Self::MgClean => FilterType::MgClean,
            Self::EmsLadder => FilterType::EmsLadder,
            Self::MgDirty => FilterType::MgDirty,
            Self::Comb2 => FilterType::Comb2,
            Self::RingMod => FilterType::RingMod,
            Self::Sampled => FilterType::Sampled,
            Self::SampledMinus => FilterType::SampledMinus,
            Self::FrenchLp => FilterType::FrenchLp,
            Self::GermanLp => FilterType::GermanLp,
            Self::AddBass => FilterType::AddBass,
            Self::BandReject => FilterType::BandReject,
            Self::DistComb => FilterType::DistComb,
            Self::Scream => FilterType::Scream,
            Self::FlangerPos => FilterType::FlangerPos,
            Self::FlangerNeg => FilterType::FlangerNeg,
            Self::Allpass => FilterType::Allpass,
        }
    }
}

/// Response of one stage of the `Dual` filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvfTap {
    /// Lowpass.
    Low,
    /// Highpass.
    High,
    /// Bandpass.
    Band,
    /// Resonant peak (`lp - hp`).
    Peak,
    /// Notch (`lp + hp`).
    Notch,
}

/// Stage pair of the `Dual` filter (`flt*_pair`): first letter = stage 1, second = stage 2.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DualPair {
    /// Low → High (band-pass when cutoff 2 is below cutoff 1).
    #[default]
    LH,
    /// Low → Band.
    LB,
    /// Low → Peak.
    LP,
    /// Low → Notch.
    LN,
    /// High → Band.
    HB,
    /// High → Peak.
    HP,
    /// High → Notch.
    HN,
    /// Band → Peak.
    BP,
    /// Band → Notch.
    BN,
    /// Peak → Peak.
    PP,
    /// Peak → Notch.
    PN,
    /// Notch → Notch.
    NN,
}

impl DualPair {
    /// From the parameter registry's option index (`0..12`).
    #[inline]
    pub fn from_index(i: u32) -> Self {
        use DualPair::*;
        [LH, LB, LP, LN, HB, HP, HN, BP, BN, PP, PN, NN][(i as usize).min(11)]
    }

    /// Responses of stage 1 and stage 2.
    #[inline]
    pub fn taps(self) -> (SvfTap, SvfTap) {
        use DualPair::*;
        use SvfTap::*;
        match self {
            LH => (Low, High),
            LB => (Low, Band),
            LP => (Low, Peak),
            LN => (Low, Notch),
            HB => (High, Band),
            HP => (High, Peak),
            HN => (High, Notch),
            BP => (Band, Peak),
            BN => (Band, Notch),
            PP => (Peak, Peak),
            PN => (Peak, Notch),
            NN => (Notch, Notch),
        }
    }
}

/// One SVF output picked by `tap`; band and peak are scaled by `norm_k` (`k` gives unity at the
/// centre, 1 keeps the resonant gain).
#[inline(always)]
fn svf_tap(tap: SvfTap, (lp, bp, hp): (f32, f32, f32), norm_k: f32) -> f32 {
    match tap {
        SvfTap::Low => lp,
        SvfTap::High => hp,
        SvfTap::Band => bp * norm_k,
        SvfTap::Peak => (lp - hp) * (0.5 * norm_k),
        SvfTap::Notch => lp + hp,
    }
}

/// Filter slope selector (`flt*_slope`): `Native` keeps the type as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterSlope {
    /// The type's own slope (bit-identical to before slopes existed).
    #[default]
    Native,
    /// 6 dB/oct.
    Db6,
    /// 12 dB/oct.
    Db12,
    /// 18 dB/oct.
    Db18,
    /// 24 dB/oct.
    Db24,
}

impl FilterSlope {
    /// From the parameter registry's option index (`0..5`).
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => FilterSlope::Db6,
            2 => FilterSlope::Db12,
            3 => FilterSlope::Db18,
            4 => FilterSlope::Db24,
            _ => FilterSlope::Native,
        }
    }
}

impl FilterType {
    /// True for the linear-stage ladder types (the only ones per-stage saturation applies to).
    #[inline]
    pub fn is_ladder_lp(self) -> bool {
        matches!(self, Self::LadderLp | Self::LadderLp6 | Self::LadderLp12 | Self::LadderLp18)
    }

    /// From the parameter registry's option index (`0..18`); `Dual` starts as `LH`, see `with_pair`.
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            0 => FilterType::LadderLp,
            1 => FilterType::SvfLp12,
            2 => FilterType::SvfLp24,
            3 => FilterType::SvfHp12,
            4 => FilterType::SvfHp24,
            5 => FilterType::SvfBp12,
            6 => FilterType::SvfNotch,
            7 => FilterType::SvfPeak,
            8 => FilterType::CombPos,
            9 => FilterType::CombNeg,
            10 => FilterType::Formant,
            11 => FilterType::Phaser,
            12 => FilterType::Moog,
            13 => FilterType::AcidDiode,
            14 => FilterType::LowShelf,
            15 => FilterType::HighShelf,
            16 => FilterType::Bell,
            17 => FilterType::Dual(DualPair::LH),
            _ => FilterType::LadderLp,
        }
    }

    /// The variant of this type with `slope`. Types without slope variants (comb, formant,
    /// phaser, Moog, Acid) ignore it; band-pass, notch and peak only have a steeper 24 dB form.
    #[inline]
    pub fn with_slope(self, slope: FilterSlope) -> Self {
        use FilterSlope as S;
        use FilterType as T;
        match (self, slope) {
            (_, S::Native) => self,
            (T::LadderLp, S::Db6) => T::LadderLp6,
            (T::LadderLp, S::Db12) => T::LadderLp12,
            (T::LadderLp, S::Db18) => T::LadderLp18,
            (T::LadderLp, S::Db24) => T::LadderLp,
            (T::SvfLp12 | T::SvfLp24, S::Db6) => T::SvfLp6,
            (T::SvfLp12 | T::SvfLp24, S::Db12) => T::SvfLp12,
            (T::SvfLp12 | T::SvfLp24, S::Db18) => T::SvfLp18,
            (T::SvfLp12 | T::SvfLp24, S::Db24) => T::SvfLp24,
            (T::SvfHp12 | T::SvfHp24, S::Db6) => T::SvfHp6,
            (T::SvfHp12 | T::SvfHp24, S::Db12) => T::SvfHp12,
            (T::SvfHp12 | T::SvfHp24, S::Db18) => T::SvfHp18,
            (T::SvfHp12 | T::SvfHp24, S::Db24) => T::SvfHp24,
            (T::SvfBp12, S::Db24) => T::SvfBp24,
            (T::SvfNotch, S::Db24) => T::SvfNotch24,
            (T::SvfPeak, S::Db24) => T::SvfPeak24,
            _ => self,
        }
    }

    /// `Dual` with the stage pair `flt*_pair` (index `0..12`); other types ignore it.
    #[inline]
    pub fn with_pair(self, pair: u32) -> Self {
        match self {
            FilterType::Dual(_) => FilterType::Dual(DualPair::from_index(pair)),
            _ => self,
        }
    }

    /// Slope switches that reuse the filter memory instead of clearing it (no cut-off tail):
    /// the ladder taps share one ladder, and 12 <-> 18 dB LP/HP share the SVF stage.
    #[inline]
    fn shares_state_with(self, other: Self) -> bool {
        use FilterType as T;
        let fam = |t: T| match t {
            T::LadderLp | T::LadderLp6 | T::LadderLp12 | T::LadderLp18 => 1,
            T::SvfLp12 | T::SvfLp18 => 2,
            T::SvfHp12 | T::SvfHp18 => 3,
            // Every pair runs the same two SVF stages; only the output taps differ.
            T::Dual(_) => 4,
            _ => 0,
        };
        fam(self) != 0 && fam(self) == fam(other)
    }
}

/// Control-rate parameters for one filter block (start/end ramps over ≤ 32 samples).
#[derive(Clone, Copy, Debug)]
pub struct FilterParams {
    /// Filter algorithm.
    pub kind: FilterType,
    /// Cutoff frequency in Hz at block start and end (`20..22_050`), left channel.
    pub cutoff_hz: [f32; 2],
    /// Right-channel cutoff in Hz (`20..22_050`); equal to `cutoff_hz` for no stereo spread
    /// (then both channels share one coefficient set, bit-identical to a mono-coefficient filter).
    pub cutoff_r_hz: [f32; 2],
    /// Normalized resonance (`0..1`).
    pub res: [f32; 2],
    /// Pre-filter drive in dB (`0..24`).
    pub drive_db: [f32; 2],
    /// Dry/wet mix (`0..1`).
    pub mix: [f32; 2],
    /// Saturation inside the resonance loop (`0..1`, ladder and SVF types; 0 = off, bit-identical).
    pub fat: [f32; 2],
    /// Shelf/bell gain in dB (`-24..24`; only `LowShelf`, `HighShelf`, `Bell`; 0 = unity).
    pub gain_db: [f32; 2],
    /// `Dual`/`Comb2` only: stage-2 cutoff offset from the cutoff in semitones (`-48..48`).
    pub dual_offset_st: [f32; 2],
    /// Morph / character parameter (`0..1`) for morphing, WSP, MgClean smooth, MgDirty heat, etc.
    pub morph: [f32; 2],
    /// Clean mode: -24 dB input attenuation before nonlinearities + +24 dB makeup after.
    pub clean: bool,
    /// Filter output trim level in dB (`-24..24`, 0.0 = unity/bypass).
    pub level_db: [f32; 2],
    /// Per-stage saturation of the ladder types (`0..1`; 0 = off, bit-identical): each of the four
    /// stages soft-clips its input, so the resonance compresses and thickens like a transistor ladder.
    pub stage_sat: [f32; 2],
}

impl Default for FilterParams {
    fn default() -> Self {
        Self {
            kind: FilterType::LadderLp,
            cutoff_hz: [1000.0; 2],
            cutoff_r_hz: [1000.0; 2],
            res: [0.0; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [0.0; 2],
            morph: [0.5; 2],
            clean: false,
            level_db: [0.0; 2],
            stage_sat: [0.0; 2],
        }
    }
}

/// Fast smooth saturation (`tanh` rational approximation, `|x| <= 1`, exact 0 at 0, unity slope).
#[inline(always)]
fn fast_tanh(x: f32) -> f32 {
    let x = x.clamp(-4.5, 4.5);
    let x2 = x * x;
    x * (27.0 + x2) / (27.0 + 9.0 * x2)
}

/// Per-sample FAT knee for an SVF stage, shared by both channels.
#[derive(Clone, Copy, Debug)]
struct FatKnee {
    knee: f32,
    inv_knee: f32,
    amount: f32,
}

impl FatKnee {
    /// `fat` in `0..1`, `k` the stage's damping. Knee ≈ the state's level at the resonant peak
    /// (`~1/k`), lowered as FAT rises; faded in over the first quarter of the range. The state also
    /// carries `g·hp`, so FAT bites a little harder at very high cutoffs (still bounded).
    #[inline(always)]
    fn new(fat: f32, k: f32) -> Self {
        let inv_knee = k.max(0.02) / ((0.5 * k.max(0.02) + 1.0) * (1.5 - fat));
        FatKnee { knee: 1.0 / inv_knee, inv_knee, amount: (fat * 4.0).min(1.0) }
    }
}

/// Ladder FAT saturator on the feedback estimate: `tanh(x·d)/d` with `d = 1 + 5·fat` (earlier
/// knee as FAT rises), faded in over the first quarter of the range so FAT just above 0 is
/// continuous with FAT off.
#[inline(always)]
fn fat_sat(x: f32, fat: f32) -> f32 {
    let d = 1.0 + 5.0 * fat;
    x + (fast_tanh(x * d) * (1.0 / d) - x) * (fat * 4.0).min(1.0)
}

/// Pre-warped TPT integrator gain `g = tan(π · fc / sr)`, clamped safely below Nyquist.
#[inline(always)]
fn tpt_g(cutoff_hz: f32, sr: f32) -> f32 {
    let raw = if cutoff_hz.is_finite() { cutoff_hz } else { 1000.0 };
    let fc = raw.clamp(16.0, (sr * 0.49).min(22_050.0));
    (PI * fc / sr).tan()
}

/// Precomputed per-sample TPT SVF coefficients shared across stereo L/R channels.
#[derive(Clone, Copy, Debug)]
struct SvfCoefs {
    a1: f32,
    a2: f32,
    a3: f32,
    k: f32,
}

impl SvfCoefs {
    /// Placeholder for paths that skip the SVF stage.
    const UNUSED: Self = SvfCoefs { a1: 0.0, a2: 0.0, a3: 0.0, k: 0.0 };

    #[inline(always)]
    fn new(g: f32, k: f32) -> Self {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        Self { a1, a2, a3, k }
    }
}

/// One TPT Cytomic SVF stage (2-pole, stereo pair uses two of these).
#[derive(Clone, Copy, Debug, Default)]
struct SvfStage {
    ic1eq: f32,
    ic2eq: f32,
}

impl SvfStage {
    #[inline(always)]
    fn reset(&mut self) {
        self.ic1eq = 0.0;
        self.ic2eq = 0.0;
    }

    /// Process one sample with precomputed coefficients and return `(lp, bp, hp)`.
    #[inline(always)]
    fn tick(&mut self, v0: f32, c: SvfCoefs) -> (f32, f32, f32) {
        let v3 = v0 - self.ic2eq;
        let v1 = c.a1 * self.ic1eq + c.a2 * v3;
        let v2 = self.ic2eq + c.a2 * self.ic1eq + c.a3 * v3;
        self.ic1eq = 2.0 * v1 - self.ic1eq;
        self.ic2eq = 2.0 * v2 - self.ic2eq;
        let hp = v0 - c.k * v1 - v2;
        (v2, v1, hp)
    }

    /// FAT: soft-limit the band-pass integrator by `fat` (`0..1`; `k` = the stage's damping).
    /// The knee sits above the state's level at the resonant peak (`~1/k`) and drops as FAT rises,
    /// so the peak is compressed by up to ~10 dB and gains odd harmonics; quiet signals and the
    /// passband stay nearly untouched.
    #[inline(always)]
    fn fatten(&mut self, f: FatKnee) {
        let x = self.ic1eq;
        self.ic1eq = x + (f.knee * fast_tanh(x * f.inv_knee) - x) * f.amount;
    }

    #[inline(always)]
    fn flush(&mut self) {
        self.ic1eq = flush_tiny(self.ic1eq);
        self.ic2eq = flush_tiny(self.ic2eq);
    }
}

/// 5 classic vowel formant tables `(f1, f2, f3)` in Hz and linear gains `(g1, g2, g3)`:
/// A ("ah"), E ("eh"), I ("ee"), O ("oh"), U ("oo").
const VOWEL_FREQS: [[f32; 3]; 5] = [
    [730.0, 1090.0, 2440.0], // A
    [530.0, 1840.0, 2480.0], // E
    [270.0, 2290.0, 3010.0], // I
    [570.0, 840.0, 2410.0],  // O
    [300.0, 870.0, 2240.0],  // U
];
const VOWEL_GAINS: [[f32; 3]; 5] =
    [[1.00, 0.72, 0.35], [0.95, 0.78, 0.42], [0.90, 0.68, 0.50], [1.00, 0.65, 0.25], [0.95, 0.55, 0.20]];

/// Compute sample-rate-invariant one-pole LP coefficient for comb HF damping (~10 kHz).
#[inline]
fn comb_damp_coef(sr: f32) -> f32 {
    let fc = (10_000.0f32).min(sr * 0.42);
    1.0 - (-2.0 * PI * fc / sr.max(8_000.0)).exp()
}

/// Which channels of a stereo filter to process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    /// Left and right.
    Both,
    /// Left only; the right channel is passed through and its state paused.
    Left,
    /// Right only; the left channel is passed through and its state paused.
    Right,
}

/// Stereo voice filter holding all per-channel states for all classic and extended filter models.
/// Allocated once per voice slot (comb delay lives on the heap so the struct stays small).
pub struct StereoFilter {
    sr: f32,
    comb_damp: f32,
    last_kind: FilterType,
    /// True after a dry-bypass reset so re-enabling mix doesn't replay stale resonator state.
    bypassed: bool,
    /// 4-pole ladder integrators per channel (`[L, R][0..4]`).
    ladder: [[f32; 4]; 2],
    /// Up to 3 SVF stages per channel (1 for 12 dB, 2 for 24 dB, 3 for Formant).
    svf: [[SvfStage; 3]; 2],
    /// Up to 8-stage allpass state + 1-sample feedback per channel (Phaser / Diffuser / Allpass).
    ap: [[f32; 8]; 2],
    ap_fb: [f32; 2],
    /// 1-pole TPT state per channel (6 and 18 dB slopes).
    one_pole: [f32; 2],
    /// Moog ladder state per channel.
    moog: [MoogLadder; 2],
    /// Diode ladder trapezoidal integrator states per channel.
    diode: [DiodeState; 2],
    /// Heap-allocated comb delay ring buffers (`[L, R][COMB_BUF_LEN]`).
    comb_buf: Box<[[f32; COMB_BUF_LEN]; 2]>,
    comb_pos: usize,
    /// The comb delay lines hold signal (skips clearing 2 × 4096 zeros on every reset).
    comb_dirty: bool,
    /// One-pole lowpass damping inside comb feedback loop (prevents harsh Nyquist ringing).
    comb_lp: [f32; 2],
    /// Second heap-allocated comb delay ring buffer for `Comb2`.
    comb2_buf: Box<[[f32; COMB_BUF_LEN]; 2]>,
    comb2_pos: usize,
    comb2_dirty: bool,
    comb2_lp: [f32; 2],
    /// Quadrature phase accumulator for `RingMod` (`[L, R]`).
    ring_phase: [f32; 2],
    /// Sample-and-hold phase & held sample for `Sampled` / `SampledMinus`.
    sh_phase: [f32; 2],
    sh_hold: [f32; 2],
    /// Smoothed cutoff (Hz) per channel for `MgClean` (`< 0` = uninitialized).
    smooth_cut: [f32; 2],
    /// Clean state of the active/previous block (`None` when reset or bypassed).
    last_clean: Option<bool>,
    /// True right after a mid-note clean-mode toggle clear so the next block fades wet in from 0.
    clean_fade_in: bool,
    /// 2× polyphase halfband upsampler/decimator for alias-free driven TPT filter saturation.
    up: [Upsampler2x; 2],
    down: [Decimator2x; 2],
    /// Second halfband stage (2× → 4×) of the Ultra 4× path.
    up4: [Upsampler2x; 2],
    down4: [Decimator2x; 2],
    os_active: bool,
    /// Oversampling factor (2 or 4) the stages above are primed for.
    os_factor: u32,
}

impl StereoFilter {
    /// Allocate a new stereo filter initialized for `sr` Hz (off the audio thread).
    pub fn new(sr: f32) -> Self {
        let sr = sr.max(8_000.0);
        Self {
            sr,
            comb_damp: comb_damp_coef(sr),
            last_kind: FilterType::LadderLp,
            bypassed: true,
            ladder: [[0.0; 4]; 2],
            svf: [[SvfStage::default(); 3]; 2],
            ap: [[0.0; 8]; 2],
            ap_fb: [0.0; 2],
            one_pole: [0.0; 2],
            moog: [MoogLadder::default(); 2],
            diode: [DiodeState::default(); 2],
            comb_buf: Box::new([[0.0; COMB_BUF_LEN]; 2]),
            comb_pos: 0,
            comb_dirty: false,
            comb_lp: [0.0; 2],
            comb2_buf: Box::new([[0.0; COMB_BUF_LEN]; 2]),
            comb2_pos: 0,
            comb2_dirty: false,
            comb2_lp: [0.0; 2],
            ring_phase: [0.0; 2],
            sh_phase: [0.0; 2],
            sh_hold: [0.0; 2],
            smooth_cut: [-1.0; 2],
            last_clean: None,
            clean_fade_in: false,
            up: [Upsampler2x::default(); 2],
            down: [Decimator2x::default(); 2],
            up4: [Upsampler2x::default(); 2],
            down4: [Decimator2x::default(); 2],
            os_active: false,
            os_factor: 2,
        }
    }

    /// Update sample rate and clear states.
    pub fn prepare(&mut self, sr: f32) {
        self.sr = sr.max(8_000.0);
        self.comb_damp = comb_damp_coef(self.sr);
        self.reset();
    }

    /// Clear all filter memories (called on `note_on` and `reset`).
    pub fn reset(&mut self) {
        self.bypassed = true;
        self.os_active = false;
        self.up = [Upsampler2x::default(); 2];
        self.down = [Decimator2x::default(); 2];
        self.up4 = [Upsampler2x::default(); 2];
        self.down4 = [Decimator2x::default(); 2];
        self.ladder = [[0.0; 4]; 2];
        for ch in &mut self.svf {
            for s in ch {
                s.reset();
            }
        }
        self.ap = [[0.0; 8]; 2];
        self.ap_fb = [0.0; 2];
        self.one_pole = [0.0; 2];
        self.moog = [MoogLadder::default(); 2];
        self.diode = [DiodeState::default(); 2];
        self.ring_phase = [0.0; 2];
        self.sh_phase = [0.0; 2];
        self.sh_hold = [0.0; 2];
        self.smooth_cut = [-1.0; 2];
        self.last_clean = None;
        self.clean_fade_in = false;
        self.clear_comb();
        self.clear_comb2();
    }

    fn clear_comb(&mut self) {
        if self.comb_dirty {
            self.comb_buf[0].fill(0.0);
            self.comb_buf[1].fill(0.0);
            self.comb_dirty = false;
        }
        self.comb_pos = 0;
        self.comb_lp = [0.0; 2];
    }

    fn clear_comb2(&mut self) {
        if self.comb2_dirty {
            self.comb2_buf[0].fill(0.0);
            self.comb2_buf[1].fill(0.0);
            self.comb2_dirty = false;
        }
        self.comb2_pos = 0;
        self.comb2_lp = [0.0; 2];
    }

    /// Clear only the memory of the newly selected filter family when switching `FilterType` mid-note.
    fn clear_for_kind(&mut self, kind: FilterType) {
        match kind {
            FilterType::LadderLp
            | FilterType::LadderLp6
            | FilterType::LadderLp12
            | FilterType::LadderLp18
            | FilterType::MgClean
            | FilterType::EmsLadder
            | FilterType::MgDirty
            | FilterType::GermanLp => {
                self.ladder = [[0.0; 4]; 2];
                self.smooth_cut = [-1.0; 2];
            }
            FilterType::SvfLp6 | FilterType::SvfHp6 => self.one_pole = [0.0; 2],
            FilterType::SvfLp18 | FilterType::SvfHp18 => {
                self.one_pole = [0.0; 2];
                for ch in &mut self.svf {
                    ch[0].reset();
                }
            }
            FilterType::SvfBp24
            | FilterType::SvfNotch24
            | FilterType::SvfPeak24
            | FilterType::Dual(_)
            | FilterType::FrenchLp
            | FilterType::BandReject => {
                for ch in &mut self.svf {
                    ch[0].reset();
                    ch[1].reset();
                }
            }
            FilterType::SvfLp12
            | FilterType::SvfLp24
            | FilterType::SvfHp12
            | FilterType::SvfHp24
            | FilterType::SvfBp12
            | FilterType::SvfNotch
            | FilterType::SvfPeak
            | FilterType::LowShelf
            | FilterType::HighShelf
            | FilterType::Bell
            | FilterType::Formant
            | FilterType::MorphLBH
            | FilterType::MorphLPH
            | FilterType::MorphLNH
            | FilterType::MorphBPN
            | FilterType::Wsp
            | FilterType::DjFilter
            | FilterType::AddBass => {
                for ch in &mut self.svf {
                    for s in ch {
                        s.reset();
                    }
                }
            }
            FilterType::CombPos
            | FilterType::CombNeg
            | FilterType::DistComb
            | FilterType::FlangerPos
            | FilterType::FlangerNeg => self.clear_comb(),
            FilterType::Comb2 => {
                self.clear_comb();
                self.clear_comb2();
            }
            FilterType::Scream => {
                self.clear_comb();
                for ch in &mut self.svf {
                    ch[0].reset();
                }
            }
            FilterType::Phaser | FilterType::Diffuser | FilterType::Allpass => {
                self.ap = [[0.0; 8]; 2];
                self.ap_fb = [0.0; 2];
            }
            FilterType::Moog => {
                self.moog = [MoogLadder::default(); 2];
            }
            FilterType::AcidDiode => self.diode = [DiodeState::default(); 2],
            FilterType::RingMod => self.ring_phase = [0.0; 2],
            FilterType::Sampled | FilterType::SampledMinus => {
                self.sh_phase = [0.0; 2];
                self.sh_hold = [0.0; 2];
            }
        }
    }

    /// Process one stereo control block in place, optionally running nonlinear TPT filter models
    /// at 2× oversampling (zero heap allocation, stack-chunked by 32 samples).
    pub fn process_os(&mut self, l: &mut [f32], r: &mut [f32], p: &FilterParams, oversample_2x: bool) {
        self.process_os_ch(l, r, p, oversample_2x, Channels::Both);
    }

    /// Like `process_os`, but only for `ch`: a channel left out keeps its input untouched and its
    /// filter state paused (half the cost for a filter whose other channel is not heard).
    pub fn process_os_ch(&mut self, l: &mut [f32], r: &mut [f32], p: &FilterParams, oversample_2x: bool, ch: Channels) {
        self.process_os_ch_n(l, r, p, if oversample_2x { 2 } else { 1 }, ch);
    }

    /// Like `process_os_ch` with an oversampling `factor` of 1 (off), 2 or 4 (Quality Ultra).
    pub fn process_os_ch_n(&mut self, l: &mut [f32], r: &mut [f32], p: &FilterParams, factor: u32, ch: Channels) {
        match ch {
            Channels::Both => self.run_os::<true, true>(l, r, p, factor),
            Channels::Left => self.run_os::<true, false>(l, r, p, factor),
            Channels::Right => self.run_os::<false, true>(l, r, p, factor),
        }
    }

    fn run_os<const L: bool, const R: bool>(&mut self, l: &mut [f32], r: &mut [f32], p: &FilterParams, factor: u32) {
        let supports_os = !matches!(
            p.kind,
            FilterType::CombPos
                | FilterType::CombNeg
                | FilterType::Phaser
                | FilterType::Comb2
                | FilterType::DistComb
                | FilterType::Scream
                | FilterType::FlangerPos
                | FilterType::FlangerNeg
                | FilterType::Sampled
                | FilterType::SampledMinus
        );
        let use_os = factor >= 2 && supports_os;
        let factor = if factor >= 4 { 4 } else { 2 };
        if !use_os {
            if self.os_active {
                self.os_active = false;
                self.up = [Upsampler2x::default(); 2];
                self.down = [Decimator2x::default(); 2];
                self.up4 = [Upsampler2x::default(); 2];
                self.down4 = [Decimator2x::default(); 2];
            }
            self.run::<L, R>(l, r, p);
            return;
        }
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        if !self.os_active || self.os_factor != factor {
            self.os_active = true;
            self.os_factor = factor;
            if L {
                self.up[0].prime(l[0]);
                self.down[0].prime(l[0]);
                self.up4[0].prime(l[0]);
                self.down4[0].prime(l[0]);
            }
            if R {
                self.up[1].prime(r[0]);
                self.down[1].prime(r[0]);
                self.up4[1].prime(r[0]);
                self.down4[1].prime(r[0]);
            }
        }
        let fz = factor as usize;
        let base_sr = self.sr;
        let mut os_l = [0.0f32; 128];
        let mut os_r = [0.0f32; 128];
        let mut pos = 0;
        while pos < n {
            let chunk = (n - pos).min(32);
            let t0 = pos as f32 / n as f32;
            let t1 = (pos + chunk) as f32 / n as f32;
            let lerp = |a: [f32; 2], t: f32| a[0] + (a[1] - a[0]) * t;
            let sub_p = FilterParams {
                kind: p.kind,
                cutoff_hz: [lerp(p.cutoff_hz, t0), lerp(p.cutoff_hz, t1)],
                cutoff_r_hz: [lerp(p.cutoff_r_hz, t0), lerp(p.cutoff_r_hz, t1)],
                res: [lerp(p.res, t0), lerp(p.res, t1)],
                drive_db: [lerp(p.drive_db, t0), lerp(p.drive_db, t1)],
                mix: [lerp(p.mix, t0), lerp(p.mix, t1)],
                fat: [lerp(p.fat, t0), lerp(p.fat, t1)],
                gain_db: [lerp(p.gain_db, t0), lerp(p.gain_db, t1)],
                dual_offset_st: [lerp(p.dual_offset_st, t0), lerp(p.dual_offset_st, t1)],
                morph: [lerp(p.morph, t0), lerp(p.morph, t1)],
                clean: p.clean,
                level_db: [lerp(p.level_db, t0), lerp(p.level_db, t1)],
                stage_sat: [lerp(p.stage_sat, t0), lerp(p.stage_sat, t1)],
            };
            if fz == 4 {
                for i in 0..chunk {
                    if L {
                        let [el, ol] = self.up[0].process_sample(l[pos + i]);
                        let [a, b] = self.up4[0].process_sample(el);
                        let [c, d] = self.up4[0].process_sample(ol);
                        os_l[4 * i..4 * i + 4].copy_from_slice(&[a, b, c, d]);
                    }
                    if R {
                        let [er, or] = self.up[1].process_sample(r[pos + i]);
                        let [a, b] = self.up4[1].process_sample(er);
                        let [c, d] = self.up4[1].process_sample(or);
                        os_r[4 * i..4 * i + 4].copy_from_slice(&[a, b, c, d]);
                    }
                }
            } else {
                for i in 0..chunk {
                    if L {
                        let [el, ol] = self.up[0].process_sample(l[pos + i]);
                        os_l[2 * i] = el;
                        os_l[2 * i + 1] = ol;
                    }
                    if R {
                        let [er, or] = self.up[1].process_sample(r[pos + i]);
                        os_r[2 * i] = er;
                        os_r[2 * i + 1] = or;
                    }
                }
            }
            self.sr = base_sr * fz as f32;
            self.run::<L, R>(&mut os_l[..fz * chunk], &mut os_r[..fz * chunk], &sub_p);
            self.sr = base_sr;
            if fz == 4 {
                for i in 0..chunk {
                    if L {
                        let e = self.down4[0].process_sample(os_l[4 * i], os_l[4 * i + 1]);
                        let o = self.down4[0].process_sample(os_l[4 * i + 2], os_l[4 * i + 3]);
                        l[pos + i] = self.down[0].process_sample(e, o);
                    }
                    if R {
                        let e = self.down4[1].process_sample(os_r[4 * i], os_r[4 * i + 1]);
                        let o = self.down4[1].process_sample(os_r[4 * i + 2], os_r[4 * i + 3]);
                        r[pos + i] = self.down[1].process_sample(e, o);
                    }
                }
            } else {
                for i in 0..chunk {
                    if L {
                        l[pos + i] = self.down[0].process_sample(os_l[2 * i], os_l[2 * i + 1]);
                    }
                    if R {
                        r[pos + i] = self.down[1].process_sample(os_r[2 * i], os_r[2 * i + 1]);
                    }
                }
            }
            pos += chunk;
        }
        self.up[0].flush_denormals();
        self.up[1].flush_denormals();
        self.down[0].flush_denormals();
        self.down[1].flush_denormals();
        for c in 0..2 {
            self.up4[c].flush_denormals();
            self.down4[c].flush_denormals();
        }
    }

    /// Process one stereo control block in place (`l` and `r` must have equal length).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: &FilterParams) {
        self.run::<true, true>(l, r, p);
    }

    /// Kernel for the channels `L` / `R`; a channel left out keeps its input and its state.
    fn run<const L: bool, const R: bool>(&mut self, l: &mut [f32], r: &mut [f32], p: &FilterParams) {
        // Stereo spread: the right channel gets its own coefficients only when its cutoff differs
        // (and only when it is processed at all). A const parameter keeps the test out of the loops.
        if R && p.cutoff_r_hz != p.cutoff_hz {
            self.run_k::<L, R, true>(l, r, p);
        } else {
            self.run_k::<L, R, false>(l, r, p);
        }
    }

    fn run_k<const L: bool, const R: bool, const STEREO: bool>(
        &mut self,
        l: &mut [f32],
        r: &mut [f32],
        p: &FilterParams,
    ) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let (l, r) = (&mut l[..n], &mut r[..n]);
        if p.kind != self.last_kind {
            if !self.last_kind.shares_state_with(p.kind) {
                self.clear_for_kind(p.kind);
            } else if matches!(p.kind, FilterType::SvfLp18 | FilterType::SvfHp18) {
                // 12 -> 18: the SVF stage keeps ringing, only the new 1-pole starts fresh.
                self.one_pole = [0.0; 2];
            }
            self.last_kind = p.kind;
        }
        // Early-out if completely dry; clear state once so re-enabling doesn't replay stale tails.
        if p.mix[0] <= 1e-5 && p.mix[1] <= 1e-5 {
            if !self.bypassed {
                self.clear_for_kind(p.kind);
                self.bypassed = true;
            }
            self.last_clean = None;
            self.clean_fade_in = false;
            return;
        }
        self.bypassed = false;

        let inv_n = 1.0 / n as f32;
        let drive_active = p.drive_db[0] > 0.05 || p.drive_db[1] > 0.05;
        let d0 = if drive_active { db_to_gain(p.drive_db[0].clamp(0.0, 24.0)) } else { 1.0 };
        let d1 = if drive_active { db_to_gain(p.drive_db[1].clamp(0.0, 24.0)) } else { 1.0 };
        let dd = (d1 - d0) * inv_n;

        let clean_switching = self.last_clean.is_some_and(|prev| prev != p.clean);
        let active_clean = if clean_switching { self.last_clean.unwrap_or(p.clean) } else { p.clean };
        let mix0 = if self.clean_fade_in {
            self.clean_fade_in = false;
            0.0
        } else {
            p.mix[0].clamp(0.0, 1.0)
        };
        let mix1 = if clean_switching { 0.0 } else { p.mix[1].clamp(0.0, 1.0) };
        let dmix = (mix1 - mix0) * inv_n;

        let sr = self.sr;
        let recip_sr = 1.0 / sr;
        let stereo = STEREO;
        let res0 = p.res[0].clamp(0.0, 0.995);
        let res1 = p.res[1].clamp(0.0, 0.995);
        let dres = (res1 - res0) * inv_n;
        // FAT (ladder + SVF arms only). Off = the exact old code path.
        let fat_on = p.fat[0] > 0.0 || p.fat[1] > 0.0;
        let fat0 = p.fat[0].clamp(0.0, 1.0);
        let dfat = (p.fat[1].clamp(0.0, 1.0) - fat0) * inv_n;
        // Ladder only: per-stage saturation amount, ramped like FAT (0 = the original loop).
        let stage_on = p.stage_sat[0] > 0.0 || p.stage_sat[1] > 0.0;
        let stage0 = p.stage_sat[0].clamp(0.0, 1.0);
        let dstage = (p.stage_sat[1].clamp(0.0, 1.0) - stage0) * inv_n;

        let morph0 = p.morph[0].clamp(0.0, 1.0);
        let morph1 = p.morph[1].clamp(0.0, 1.0);
        let dmorph = (morph1 - morph0) * inv_n;

        // Clean Mode (-24 dB before nonlinear stages, +24 dB makeup after).
        const CLEAN_IN: f32 = 0.063_095_73;
        const CLEAN_OUT: f32 = 15.848_932;
        if active_clean {
            if L {
                for x in l.iter_mut() {
                    *x *= CLEAN_IN;
                }
            }
            if R {
                for x in r.iter_mut() {
                    *x *= CLEAN_IN;
                }
            }
        }

        match p.kind {
            FilterType::LadderLp | FilterType::LadderLp6 | FilterType::LadderLp12 | FilterType::LadderLp18 => {
                // Output tap: pole 1..4 (6..24 dB/oct); feedback always from pole 4.
                let tap = match p.kind {
                    FilterType::LadderLp6 => 0,
                    FilterType::LadderLp12 => 1,
                    FilterType::LadderLp18 => 2,
                    _ => 3,
                };
                // Feedback comes from pole 4, and each pole is ~-3 dB at the resonant peak, so the
                // earlier taps would ring up to ~9 dB louder: pull them down as resonance rises.
                // Tap 3 gets exactly 1.0 (bit-identical).
                let tap_att = std::f32::consts::FRAC_1_SQRT_2.powi(3 - tap as i32) - 1.0;
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix) = (g0, gr0, res0, d0, mix0);
                let mut fat = fat0;
                let mut stage = stage0;
                // Two copies of the block loop (stage saturation on/off) so the plain ladder keeps
                // its original, branch-free inner loop.
                macro_rules! ladder_block {
                    ($sat:expr) => {
                        for i in 0..n {
                            // Resonance feedback k in [0..3.92] (self-oscillates smoothly near 1.0).
                            let k = res * 3.92;
                            let coefs = |g: f32| {
                                let gp = g / (1.0 + g);
                                let gp2 = gp * gp;
                                (gp, 1.0 - gp, gp2, gp2 * gp, 1.0 / (1.0 + k * gp2 * gp2))
                            };
                            let cl = coefs(g);
                            let cr = if stereo { coefs(gr) } else { cl };
                            // Passband bass compensation so raising resonance doesn't thin out the low end.
                            let comp = 1.0 + 0.35 * k;
                            for (ch, sample, (gp, one_m_gp, gp2, gp3, inv_denom)) in
                                [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)]
                            {
                                if skipped::<L, R>(sample) {
                                    continue;
                                }
                                let dry = *ch;
                                let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                                let s = &mut self.ladder[sample];
                                let sigma = one_m_gp * (gp3 * s[0] + gp2 * s[1] + gp * s[2] + s[3]);
                                // FAT: saturate the feedback estimate (resonance compresses, gains harmonics).
                                let (sigma, comp) = if fat_on {
                                    // Passband gain is comp / (1 + k·feedback): with FAT limiting the feedback
                                    // by `ratio`, scale comp to keep that gain, so loud bass isn't boosted.
                                    let sat = fat_sat(sigma, fat);
                                    let ratio = if sigma.abs() > 1e-6 { sat / sigma } else { 1.0 };
                                    (sat, comp * (1.0 + k * ratio) / (1.0 + k))
                                } else {
                                    (sigma, comp)
                                };
                                let u = (x * comp - k * sigma) * inv_denom;
                                // Nonlinear stage saturation with +6 dB headroom keeps unity passband clean
                                // while self-oscillation stays bounded and warm.
                                let u_sat = 2.0 * fast_tanh(u * 0.5);
                                let mut y = u_sat;
                                let mut ys = [0.0f32; 4];
                                if $sat {
                                    for (st, out) in s.iter_mut().zip(ys.iter_mut()) {
                                        // Per-stage saturation (same +6 dB headroom as the input): the stage's
                                        // input is blended toward its soft-clipped value, 0 = linear stage.
                                        y += (2.0 * fast_tanh(y * 0.5) - y) * stage;
                                        let v = (y - *st) * gp;
                                        y = v + *st;
                                        *st = y + v;
                                        *out = y;
                                    }
                                } else {
                                    for (st, out) in s.iter_mut().zip(ys.iter_mut()) {
                                        let v = (y - *st) * gp;
                                        y = v + *st;
                                        *st = y + v;
                                        *out = y;
                                    }
                                }
                                *ch = dry + (ys[tap] * (1.0 + res * tap_att) - dry) * mix;
                            }
                            g += dg;
                            gr += dgr;
                            res += dres;
                            drv += dd;
                            mix += dmix;
                            fat += dfat;
                            stage += dstage;
                        }
                    };
                }
                if stage_on {
                    ladder_block!(true);
                } else {
                    ladder_block!(false);
                }
                for ch in &mut self.ladder {
                    for st in ch.iter_mut() {
                        *st = flush_tiny(*st);
                    }
                }
            }

            FilterType::SvfLp12
            | FilterType::SvfHp12
            | FilterType::SvfBp12
            | FilterType::SvfNotch
            | FilterType::SvfPeak => {
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix) = (g0, gr0, res0, d0, mix0);
                let mut fat = fat0;
                let kind = p.kind;
                for i in 0..n {
                    // Damping k = 2*(1 - res) clamped >= 0.04 (max Q = 25, always stable).
                    let k = (2.0 * (1.0 - res)).max(0.04);
                    let fq =
                        if fat_on { FatKnee::new(fat, k) } else { FatKnee { knee: 1.0, inv_knee: 1.0, amount: 0.0 } };
                    let cl = SvfCoefs::new(g, k);
                    let cr = if stereo { SvfCoefs::new(gr, k) } else { cl };
                    // Smoothly crossfade soft saturation in over res 0.75..0.90 (click-free).
                    let sat_mix = ((res - 0.75) * (1.0 / 0.15)).clamp(0.0, 1.0);
                    for (sample_ref, ch, c) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let (lp, bp, hp) = self.svf[ch][0].tick(x, c);
                        if fat_on {
                            self.svf[ch][0].fatten(fq);
                        }
                        let wet = match kind {
                            FilterType::SvfLp12 => lp,
                            FilterType::SvfHp12 => hp,
                            FilterType::SvfBp12 => bp,
                            FilterType::SvfNotch => lp + hp,
                            FilterType::SvfPeak => lp - hp,
                            _ => lp,
                        };
                        let wet = if sat_mix > 0.0 {
                            let sat = fast_tanh(wet * 0.5) * 2.0;
                            wet + (sat - wet) * sat_mix
                        } else {
                            wet
                        };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    fat += dfat;
                }
                self.svf[0][0].flush();
                self.svf[1][0].flush();
            }

            FilterType::LowShelf | FilterType::HighShelf | FilterType::Bell => {
                // Simper/Cytomic TPT SVF EQ forms; A = 10^(dB/40). Gain 0 dB gives exactly the
                // input (all correction terms vanish). Q from resonance: bell 0.707 … 5.7; shelves
                // 0.707 … 1.5, since a high-Q shelf adds a resonant bump of 10 dB+ at the corner.
                let a_of = |db: f32| db_to_gain(0.5 * db.clamp(-24.0, 24.0));
                let q_exp = if p.kind == FilterType::Bell { -3.0 } else { -1.1 };
                let k_of = |r: f32| std::f32::consts::SQRT_2 * fast_exp2(q_exp * r);
                let (a0, a1) = (a_of(p.gain_db[0]), a_of(p.gain_db[1]));
                let (k0, k1) = (k_of(res0), k_of(res1));
                let (da, dk) = ((a1 - a0) * inv_n, (k1 - k0) * inv_n);
                let (g0, _, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, 0.0, dg) };
                let (mut g, mut gr, mut a, mut kq, mut drv, mut mix) = (g0, gr0, a0, k0, d0, mix0);
                let kind = p.kind;
                for i in 0..n {
                    let sa = a.sqrt();
                    // Shelves move the integrator gain by √A so the cutoff sits at the half-gain point.
                    let (gs, grs, k) = match kind {
                        FilterType::LowShelf => (g / sa, gr / sa, kq),
                        FilterType::HighShelf => (g * sa, gr * sa, kq),
                        _ => (g, gr, kq / a),
                    };
                    let cl = SvfCoefs::new(gs, k);
                    let cr = if stereo { SvfCoefs::new(grs, k) } else { cl };
                    let a2 = a * a;
                    for (sample_ref, ch, c) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let (lp, bp, _hp) = self.svf[ch][0].tick(x, c);
                        let wet = match kind {
                            FilterType::LowShelf => x + k * (a - 1.0) * bp + (a2 - 1.0) * lp,
                            FilterType::HighShelf => a2 * x + k * (1.0 - a) * a * bp + (1.0 - a2) * lp,
                            _ => x + k * (a2 - 1.0) * bp,
                        };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    a += da;
                    kq += dk;
                    drv += dd;
                    mix += dmix;
                }
                self.svf[0][0].flush();
                self.svf[1][0].flush();
            }

            FilterType::SvfLp24 | FilterType::SvfHp24 => {
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix) = (g0, gr0, res0, d0, mix0);
                let mut fat = fat0;
                let is_hp = p.kind == FilterType::SvfHp24;
                for i in 0..n {
                    // Two cascaded TPT stages: stage 1 Butterworth-ish, stage 2 carries resonance.
                    let k1 = (1.65 - res * 1.15).max(0.25);
                    let k2 = (1.9 - res * 1.84).max(0.06);
                    let fq =
                        if fat_on { FatKnee::new(fat, k2) } else { FatKnee { knee: 1.0, inv_knee: 1.0, amount: 0.0 } };
                    let cl = (SvfCoefs::new(g, k1), SvfCoefs::new(g, k2));
                    let cr = if stereo { (SvfCoefs::new(gr, k1), SvfCoefs::new(gr, k2)) } else { cl };
                    for (sample_ref, ch, (c1, c2)) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let (lp1, _, hp1) = self.svf[ch][0].tick(x, c1);
                        let mid = 2.0 * fast_tanh(0.5 * if is_hp { hp1 } else { lp1 });
                        let (lp2, _, hp2) = self.svf[ch][1].tick(mid, c2);
                        if fat_on {
                            self.svf[ch][1].fatten(fq);
                        }
                        let wet = if is_hp { hp2 } else { lp2 };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    fat += dfat;
                }
                for ch in 0..2 {
                    self.svf[ch][0].flush();
                    self.svf[ch][1].flush();
                }
            }

            FilterType::SvfLp6 | FilterType::SvfHp6 | FilterType::SvfLp18 | FilterType::SvfHp18 => {
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix) = (g0, gr0, res0, d0, mix0);
                let mut fat = fat0;
                let is_hp = matches!(p.kind, FilterType::SvfHp6 | FilterType::SvfHp18);
                let resonant = matches!(p.kind, FilterType::SvfLp18 | FilterType::SvfHp18);
                for i in 0..n {
                    // Butterworth k = sqrt 2 at res 0: SVF -3 dB + 1-pole -3 dB = -6 dB at the cutoff,
                    // like the 12/24 dB types.
                    let k = (std::f32::consts::SQRT_2 * (1.0 - res)).max(0.04);
                    let fq = if fat_on && resonant {
                        FatKnee::new(fat, k)
                    } else {
                        FatKnee { knee: 1.0, inv_knee: 1.0, amount: 0.0 }
                    };
                    let coefs = |g: f32| if resonant { SvfCoefs::new(g, k) } else { SvfCoefs::UNUSED };
                    let cl = (g / (1.0 + g), coefs(g));
                    let cr = if stereo { (gr / (1.0 + gr), coefs(gr)) } else { cl };
                    let sat_mix = ((res - 0.75) * (1.0 / 0.15)).clamp(0.0, 1.0);
                    for (sample_ref, ch, (gp, c)) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        // 1-pole TPT stage.
                        let s = &mut self.one_pole[ch];
                        let v = (x - *s) * gp;
                        let lp1 = v + *s;
                        *s = lp1 + v;
                        let one = if is_hp { x - lp1 } else { lp1 };
                        let wet = if resonant {
                            let (lp, _, hp) = self.svf[ch][0].tick(one, c);
                            if fat_on {
                                self.svf[ch][0].fatten(fq);
                            }
                            let w = if is_hp { hp } else { lp };
                            if sat_mix > 0.0 {
                                w + (fast_tanh(w * 0.5) * 2.0 - w) * sat_mix
                            } else {
                                w
                            }
                        } else {
                            one
                        };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    fat += dfat;
                }
                self.one_pole = self.one_pole.map(flush_tiny);
                self.svf[0][0].flush();
                self.svf[1][0].flush();
            }

            FilterType::SvfBp24 | FilterType::SvfNotch24 | FilterType::SvfPeak24 => {
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix) = (g0, gr0, res0, d0, mix0);
                let mut fat = fat0;
                let kind = p.kind;
                // Stage 1 fixed and moderate (band-pass scaled to unity at the centre), stage 2
                // carries the resonance.
                const K1: f32 = 1.4;
                for i in 0..n {
                    let k2 = (2.0 * (1.0 - res)).max(0.04);
                    let fq =
                        if fat_on { FatKnee::new(fat, k2) } else { FatKnee { knee: 1.0, inv_knee: 1.0, amount: 0.0 } };
                    let cl = (SvfCoefs::new(g, K1), SvfCoefs::new(g, k2));
                    let cr = if stereo { (SvfCoefs::new(gr, K1), SvfCoefs::new(gr, k2)) } else { cl };
                    let sat_mix = ((res - 0.75) * (1.0 / 0.15)).clamp(0.0, 1.0);
                    for (sample_ref, ch, (c1, c2)) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        // `scale` normalizes stage 1 to unity at the centre: bp peaks at 1/k and
                        // lp - hp at 2/k. Stage 2 passes scale 1 and keeps its resonant gain.
                        let pick = |(lp, bp, hp): (f32, f32, f32), bp_scale: f32, peak_scale: f32| match kind {
                            FilterType::SvfBp24 => bp * bp_scale,
                            FilterType::SvfNotch24 => lp + hp,
                            _ => (lp - hp) * peak_scale,
                        };
                        let mid = pick(self.svf[ch][0].tick(x, c1), K1, K1 * 0.5);
                        let w = pick(self.svf[ch][1].tick(mid, c2), 1.0, 1.0);
                        if fat_on {
                            self.svf[ch][1].fatten(fq);
                        }
                        let wet = if sat_mix > 0.0 { w + (fast_tanh(w * 0.5) * 2.0 - w) * sat_mix } else { w };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    fat += dfat;
                }
                for ch in 0..2 {
                    self.svf[ch][0].flush();
                    self.svf[ch][1].flush();
                }
            }

            FilterType::Dual(pair) => {
                // Stage 2's cutoff follows stage 1's by a semitone offset (control rate).
                let ratio = |st: f32| fast_exp2(st.clamp(-48.0, 48.0) * (1.0 / 12.0));
                let (q0, q1) = (ratio(p.dual_offset_st[0]), ratio(p.dual_offset_st[1]));
                let shift = |c: [f32; 2]| [c[0] * q0, c[1] * q1];
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (h0, h1, dh) = ramp_g(shift(p.cutoff_hz), sr, inv_n);
                let (hr0, _, dhr) = if stereo { ramp_g(shift(p.cutoff_r_hz), sr, inv_n) } else { (h0, h1, dh) };
                let (mut g, mut gr, mut h, mut hr) = (g0, gr0, h0, hr0);
                let (mut res, mut drv, mut mix) = (res0, d0, mix0);
                let (t1, t2) = pair.taps();
                for i in 0..n {
                    // Both stages resonate, but stage 1 stops at Q 2 (stage 2 at Q 10) so lined-up
                    // peaks stay within ~6 dB of a single resonant SVF. Stage 1's band/peak is
                    // normalized to unity at the centre.
                    let k = (2.0 * (1.0 - res)).max(0.1);
                    let k1 = k.max(0.5);
                    let cl = (SvfCoefs::new(g, k1), SvfCoefs::new(h, k));
                    let cr = if stereo { (SvfCoefs::new(gr, k1), SvfCoefs::new(hr, k)) } else { cl };
                    let sat_mix = ((res - 0.75) * (1.0 / 0.15)).clamp(0.0, 1.0);
                    for (sample_ref, ch, (c1, c2)) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let mid = svf_tap(t1, self.svf[ch][0].tick(x, c1), k1);
                        let w = svf_tap(t2, self.svf[ch][1].tick(mid, c2), 1.0);
                        let wet = if sat_mix > 0.0 { w + (fast_tanh(w * 0.5) * 2.0 - w) * sat_mix } else { w };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    h += dh;
                    hr += dhr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                }
                for ch in 0..2 {
                    self.svf[ch][0].flush();
                    self.svf[ch][1].flush();
                }
            }

            FilterType::CombPos | FilterType::CombNeg => {
                let sign = if p.kind == FilterType::CombPos { 1.0f32 } else { -1.0f32 };
                let delay = |hz: f32| (sr / hz.clamp(20.0, 12_000.0)).clamp(2.0, (COMB_BUF_LEN - 4) as f32);
                let (del0, del1) = (delay(p.cutoff_hz[0]), delay(p.cutoff_hz[1]));
                let ddel = (del1 - del0) * inv_n;
                let (delr0, ddelr) = if stereo {
                    let (a, b) = (delay(p.cutoff_r_hz[0]), delay(p.cutoff_r_hz[1]));
                    (a, (b - a) * inv_n)
                } else {
                    (del0, ddel)
                };
                let damp = self.comb_damp;
                self.comb_dirty = true;
                let (mut del, mut delr, mut res, mut drv, mut mix) = (del0, delr0, res0, d0, mix0);
                for i in 0..n {
                    let fb = sign * (res * 0.94);
                    let wp = self.comb_pos;
                    // Increasing-delay order so hermite(xm1, x0, x1, x2, frac) interpolates
                    // smoothly from delay `int_d` (frac=0) to `int_d + 1` (frac=1).
                    let taps = |del: f32| {
                        let int_d = (del as usize).clamp(2, COMB_BUF_LEN - 3);
                        let frac = (del - int_d as f32).clamp(0.0, 1.0);
                        (
                            wp.wrapping_sub(int_d - 1) & COMB_MASK,
                            wp.wrapping_sub(int_d) & COMB_MASK,
                            wp.wrapping_sub(int_d + 1) & COMB_MASK,
                            wp.wrapping_sub(int_d + 2) & COMB_MASK,
                            frac,
                        )
                    };
                    let tl = taps(del);
                    let tr = if stereo { taps(delr) } else { tl };
                    for (sample_ref, ch, (i0, i1, i2, i3, frac)) in [(&mut l[i], 0usize, tl), (&mut r[i], 1usize, tr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let buf = &mut self.comb_buf[ch];
                        let delayed = hermite(buf[i0], buf[i1], buf[i2], buf[i3], frac);
                        // Gentle SR-invariant HF damping in the comb feedback loop.
                        self.comb_lp[ch] += damp * (delayed - self.comb_lp[ch]);
                        let wet = 2.0 * fast_tanh(0.5 * (x + fb * self.comb_lp[ch]));
                        buf[wp] = wet;
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    self.comb_pos = (wp + 1) & COMB_MASK;
                    del += ddel;
                    delr += ddelr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                }
                self.comb_lp[0] = flush_tiny(self.comb_lp[0]);
                self.comb_lp[1] = flush_tiny(self.comb_lp[1]);
            }

            FilterType::Formant => {
                // Map cutoff (20 Hz .. 20 kHz log) to vowel morph 0.0 (A) .. 4.0 (U).
                let morph = |hz: f32| -> f32 {
                    ((hz.clamp(20.0, 20_000.0) / 20.0).ln() / 1000.0f32.ln()).clamp(0.0, 1.0) * 4.0
                };
                let vowel_fg = |m: f32| -> ([f32; 3], [f32; 3]) {
                    let i0 = (m as usize).min(3);
                    let f = (m - i0 as f32).clamp(0.0, 1.0);
                    let mut gs = [0.0; 3];
                    let mut amps = [0.0; 3];
                    for b in 0..3 {
                        let hz = VOWEL_FREQS[i0][b] + (VOWEL_FREQS[i0 + 1][b] - VOWEL_FREQS[i0][b]) * f;
                        gs[b] = tpt_g(hz, sr);
                        amps[b] = VOWEL_GAINS[i0][b] + (VOWEL_GAINS[i0 + 1][b] - VOWEL_GAINS[i0][b]) * f;
                    }
                    (gs, amps)
                };
                // Per channel (`[L, R]`): band coefficients, gains and their per-sample steps.
                let ramp_vowel = |cut: [f32; 2]| {
                    let (g0, a0) = vowel_fg(morph(cut[0]));
                    let (g1, a1) = vowel_fg(morph(cut[1]));
                    let dg = [(g1[0] - g0[0]) * inv_n, (g1[1] - g0[1]) * inv_n, (g1[2] - g0[2]) * inv_n];
                    let da = [(a1[0] - a0[0]) * inv_n, (a1[1] - a0[1]) * inv_n, (a1[2] - a0[2]) * inv_n];
                    (g0, a0, dg, da)
                };
                let vl = ramp_vowel(p.cutoff_hz);
                let vr = if stereo { ramp_vowel(p.cutoff_r_hz) } else { vl };
                let (mut gs, mut amps) = ([vl.0, vr.0], [vl.1, vr.1]);
                let (dg, da) = ([vl.2, vr.2], [vl.3, vr.3]);
                let (mut res, mut drv, mut mix) = (res0, d0, mix0);
                for i in 0..n {
                    // Formant Q from ~3.5 (res=0) to ~16 (res=1).
                    let k = (0.32 - res * 0.26).max(0.06);
                    let band = |g: [f32; 3]| [SvfCoefs::new(g[0], k), SvfCoefs::new(g[1], k), SvfCoefs::new(g[2], k)];
                    let csl = band(gs[0]);
                    let csr = if stereo { band(gs[1]) } else { csl };
                    for (sample_ref, ch, cs) in [(&mut l[i], 0usize, csl), (&mut r[i], 1usize, csr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let mut sum = 0.0f32;
                        for b in 0..3 {
                            let (_, bp, _) = self.svf[ch][b].tick(x, cs[b]);
                            sum += bp * amps[ch][b];
                        }
                        let wet = fast_tanh(sum * 0.75);
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    for ch in 0..2 {
                        for b in 0..3 {
                            gs[ch][b] += dg[ch][b];
                            amps[ch][b] += da[ch][b];
                        }
                    }
                    res += dres;
                    drv += dd;
                    mix += dmix;
                }
                for ch in 0..2 {
                    for b in 0..3 {
                        self.svf[ch][b].flush();
                    }
                }
            }

            FilterType::Moog => {
                // Coefficients at block start and end (one `sin` each), linear per-sample ramps.
                let fc_max = sr * 0.45;
                // Clamp after tuning too: the tuned cutoff stays below 0.45·sr (no ringing Nyquist mode).
                let fc =
                    |hz: f32| moog_tune(if hz.is_finite() { hz.clamp(16.0, fc_max) } else { 1000.0 }, sr).min(fc_max);
                let q0 = res0.clamp(0.0, 0.995);
                let q1 = res1.clamp(0.0, 0.995);
                let cl0 = MoogCoefs::new(fc(p.cutoff_hz[0]), q0, sr);
                let cl1 = MoogCoefs::new(fc(p.cutoff_hz[1]), q1, sr);
                let (cr0, cr1) = if stereo {
                    (MoogCoefs::new(fc(p.cutoff_r_hz[0]), q0, sr), MoogCoefs::new(fc(p.cutoff_r_hz[1]), q1, sr))
                } else {
                    (cl0, cl1)
                };
                let (dl, dr) = (cl0.step_to(cl1, inv_n), cr0.step_to(cr1, inv_n));
                let (mut cl, mut cr, mut drv, mut mix) = (cl0, cr0, d0, mix0);
                let (mk0, mk1) = (d0.sqrt().sqrt().recip(), d1.sqrt().sqrt().recip());
                let (mut drv_makeup, dmk) = (mk0, (mk1 - mk0) * inv_n);
                for i in 0..n {
                    for (sample_ref, ch, c) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        // Drive is plain gain into the ladder: its own input pair and stages
                        // saturate (ladder overdrive, not a clipper in front), with a quarter of the drive
                        // gain (in dB) taken back after it.
                        let y = if drive_active {
                            self.moog[ch].tick(dry * drv, c) * (drv_makeup * MOOG_TRIM)
                        } else {
                            self.moog[ch].tick(dry, c) * MOOG_TRIM
                        };
                        *sample_ref = dry + (y - dry) * mix;
                    }
                    cl.add(dl);
                    cr.add(dr);
                    drv += dd;
                    drv_makeup += dmk;
                    mix += dmix;
                }
                for m in &mut self.moog {
                    m.flush();
                }
            }

            FilterType::AcidDiode => {
                // Model after Stinchcombe's published TB-303 diode ladder analysis. Stage j (j = 0
                // is nearest the input) obeys y_j' = r_j·(i_j - i_{j+1}) with the coupling current
                // i_j = sat(y_{j-1} - y_j) (y_{-1} = u = x - feedback, i_4 = 0), i.e. the chain
                // matrix A = (-2 1 / 1 -2 1 / 1 -2 1 / 1 -1) with per-stage rates r. The 303's
                // lowest capacitor (the one at the output end, y3) is half the others, so r =
                // (1, 1, 1, 2): the normalized denominator becomes s^4 + 6.727 s^3 + 14.142 s^2 +
                // 9.514 s + 1 (equal caps: 7, 15, 10). Derived numerically, for `u = x - k·y3`:
                //   * with unity DC gain the loop reaches -180° at sqrt(2) times the rate
                //     (det of the rate-scaled matrix is 2, w180 = 2^(1/2)): scale the cutoff by
                //     1/sqrt(2) and the resonance peak sits on the cutoff (the old equal-cap
                //     chain needed 1/1.1954);
                //   * |H| there is 1/17, so the loop oscillates at k = 17; k = 16.5 (97 %) rings
                //     long without self-oscillating.
                // Saturation: one linear tridiagonal solve per sample. The gain of each coupling
                // sat(x)/x with x = d/2 (a clamped `fast_tanh` shape: sat(x) = x·(27 + x²)/(27 + 9x²)
                // up to |x| = 4.5, constant beyond, unity at small signals) is evaluated at the
                // previous sample's difference d (averaged with the one before, against sample-to-
                // sample alternation at high cutoffs) and scales that coupling's rate; a loud
                // resonance therefore limits the current into the chain, which makes a separate
                // saturator in the feedback redundant (none is used).
                // Feedback high-pass (coupling capacitor, 14 Hz, TPT): hp = ah·(y3 - s), linear
                // in y3, so it is folded into the zero-delay solve for u. Without further help the
                // loop removes the bass (like every ladder: the passband drops by 1 + k). Only what
                // the feedback removed is made up: wet = y3 + BASS_COMP·k·hp, with hp the feedback
                // high-pass output. Below the 14 Hz corner there is no feedback, hp is 0 and DC
                // stays at unity (no subsonic boost); in band it is the same as boosting by
                // 1 + BASS_COMP·k. The saturators see the unboosted level. 0.68 keeps 50 Hz within
                // 3 dB at res 0.9 (the 303 keeps its bass with resonance, unlike a Moog). OUT_TRIM (-5 dB)
                // brings a full-scale saw at res 0.5/0.9 to the level of the old Acid (within ~1.5 dB,
                // 300 Hz..3 kHz); res 0 is therefore ~5 dB quieter than before. A resonance-dependent
                // trim would keep res 0 at unity but bring back the ladder's bass loss. The high-pass corner is 14 Hz, not the 303's
                // 7.4 Hz: the loop's slow DC mode decays with 1/(1 + k) of the corner, which at 7.4 Hz
                // still left 3e-3 one second after a loud burst at res 0.995.
                // Tuning: the cutoff is converted with tan() unscaled, then the coefficient is scaled by
                // 1/sqrt(2) (the -180° point of the loop, so the peak sits on the cutoff) and 3 %
                // (trim for the tan() warp of the 4-pole loop). The feedback high-pass leads the
                // phase a little and leaves the peak ~+0.4 st sharp at 100 Hz and ~+0.9 st at 30 Hz.
                const RATE_SCALE: f32 = std::f32::consts::FRAC_1_SQRT_2 * 1.03;
                const K_MAX: f32 = 16.5;
                const HP_HZ: f32 = 14.0;
                const BASS_COMP: f32 = 0.68;
                const OUT_TRIM: f32 = 0.55;
                let ah = 1.0 / (1.0 + (PI * HP_HZ / sr).tan());
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (g0, dg, gr0, dgr) = (g0 * RATE_SCALE, dg * RATE_SCALE, gr0 * RATE_SCALE, dgr * RATE_SCALE);
                let (mut g, mut gr, mut res, mut drv, mut mix) = (g0, gr0, res0, d0, mix0);
                for i in 0..n {
                    let k = res * K_MAX;
                    let ka = k * ah;
                    let bc = BASS_COMP * k;
                    for (ch, sample, gc) in [(&mut l[i], 0usize, g), (&mut r[i], 1usize, gr)] {
                        if skipped::<L, R>(sample) {
                            continue;
                        }
                        let dry = *ch;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let st = &mut self.diode[sample];
                        let c = DiodeCoefs::new([gc, gc, gc, 2.0 * gc], st.sig);
                        let v = c.solve(st.s);
                        // u = x - k·hp(y3), y3 = v3 + w3·u, hp = ah·(y3 - st.hp).
                        let mut u = (x - ka * (v[3] - st.hp)) / (1.0 + ka * c.w[3]);
                        if !u.is_finite() {
                            // An Inf/NaN input must not spread through the state for the rest of the block.
                            u = 0.0;
                        }
                        let mut y = [0.0f32; 4];
                        for j in 0..4 {
                            y[j] = v[j] + c.w[j] * u;
                            st.s[j] = 2.0 * y[j] - st.s[j];
                        }
                        let hp = ah * (y[3] - st.hp);
                        st.hp = 2.0 * (y[3] - hp) - st.hp;
                        let new = diode_sat_gain([u - y[0], y[0] - y[1], y[1] - y[2], y[2] - y[3]]);
                        for (sg, nw) in st.sig.iter_mut().zip(new) {
                            *sg = 0.5 * (*sg + nw);
                        }
                        let wet = (y[3] + bc * hp) * OUT_TRIM;
                        *ch = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                }
                for st in &mut self.diode {
                    if st.s.iter().chain([&st.hp]).all(|v| v.is_finite()) && st.sig.iter().all(|v| v.is_finite()) {
                        for v in st.s.iter_mut().chain([&mut st.hp]) {
                            *v = flush_tiny(*v);
                        }
                    } else {
                        // An Inf input turns the feedback into NaN; don't keep it past this block.
                        *st = DiodeState::default();
                    }
                }
            }

            FilterType::Phaser => {
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix) = (g0, gr0, res0, d0, mix0);
                for i in 0..n {
                    let gpl = g / (1.0 + g);
                    let gpr = if stereo { gr / (1.0 + gr) } else { gpl };
                    let fb = res * 0.88;
                    for (sample_ref, ch, gp) in [(&mut l[i], 0usize, gpl), (&mut r[i], 1usize, gpr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let mut y = fast_tanh(x - fb * self.ap_fb[ch]);
                        for st in &mut self.ap[ch][..6] {
                            let v = (y - *st) * gp;
                            let lp = v + *st;
                            *st = lp + v;
                            y = 2.0 * lp - y;
                        }
                        self.ap_fb[ch] = y;
                        // 50/50 sum with dry creates 3 deep phaser notches.
                        let wet = 0.5 * (x + y);
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                }
                for ch in 0..2 {
                    for st in &mut self.ap[ch][..6] {
                        *st = flush_tiny(*st);
                    }
                    self.ap_fb[ch] = flush_tiny(self.ap_fb[ch]);
                }
            }

            FilterType::MorphLBH
            | FilterType::MorphLPH
            | FilterType::MorphLNH
            | FilterType::MorphBPN
            | FilterType::Wsp => {
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix, mut m) = (g0, gr0, res0, d0, mix0, morph0);
                // Basis triples [lp_w, bp_w, hp_w] at m = 0.0, 0.5, 1.0 hoisted outside the loop.
                let (w_a, w_b, w_c, is_wsp) = match p.kind {
                    FilterType::MorphLBH => ([1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], false),
                    FilterType::MorphLPH => ([1.0, 0.0, 0.0], [0.5, 0.0, -0.5], [0.0, 0.0, 1.0], false),
                    FilterType::MorphLNH => ([1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0], false),
                    FilterType::MorphBPN => ([1.0, 0.0, 1.0], [0.5, 0.0, -0.5], [0.0, 1.0, 0.0], false),
                    _ => ([1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0], true),
                };
                for i in 0..n {
                    let k = (2.0 * (1.0 - res)).max(0.05);
                    let cl = SvfCoefs::new(g, k);
                    let cr = if stereo { SvfCoefs::new(gr, k) } else { cl };
                    let sat_mix = ((res - 0.75) * (1.0 / 0.15)).clamp(0.0, 1.0);
                    let (wl, wb, wh) = if m < 0.5 {
                        let t = m * 2.0;
                        (w_a[0] + (w_b[0] - w_a[0]) * t, w_a[1] + (w_b[1] - w_a[1]) * t, w_a[2] + (w_b[2] - w_a[2]) * t)
                    } else {
                        let t = (m - 0.5) * 2.0;
                        (w_b[0] + (w_c[0] - w_b[0]) * t, w_b[1] + (w_c[1] - w_b[1]) * t, w_b[2] + (w_c[2] - w_b[2]) * t)
                    };
                    for (sample_ref, ch, c) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let mut x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        if is_wsp {
                            x = fast_tanh(x * 1.4 + 0.12 * x * x.abs());
                        }
                        let (lp, bp, hp) = self.svf[ch][0].tick(x, c);
                        let mut wet = wl * lp + wb * bp + wh * hp;
                        if is_wsp {
                            wet = fast_tanh(wet + 0.1 * wet * wet.abs());
                        }
                        let wet = if sat_mix > 0.0 { wet + (fast_tanh(wet * 0.5) * 2.0 - wet) * sat_mix } else { wet };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                }
                self.svf[0][0].flush();
                self.svf[1][0].flush();
            }

            FilterType::DjFilter => {
                // DJM-style bipolar filter controlled by Cutoff (log-centered around ~630 Hz).
                let norm = |hz: f32| -> f32 {
                    let f = if hz.is_finite() { hz.clamp(20.0, 20_000.0) } else { 630.0 };
                    ((f / 20.0).ln() / 1000.0f32.ln()).clamp(0.0, 1.0)
                };
                let dj_params = |hz: f32| -> (f32, f32, f32, f32) {
                    let u = norm(hz);
                    if u < 0.48 {
                        let t = (u / 0.48).clamp(0.0, 1.0);
                        let fc = 20.0 * fast_exp2(t * 9.8); // 20 Hz .. ~17.8 kHz
                        let w = ((0.48 - u) / 0.06).clamp(0.0, 1.0);
                        (tpt_g(fc, sr), 0.0, w, u)
                    } else if u > 0.52 {
                        let t = ((u - 0.52) / 0.48).clamp(0.0, 1.0);
                        let fc = 20.0 * fast_exp2(t * 9.5); // 20 Hz .. ~14.5 kHz
                        let w = ((u - 0.52) / 0.06).clamp(0.0, 1.0);
                        (tpt_g(fc, sr), 1.0, w, u)
                    } else {
                        (tpt_g(1000.0, sr), 0.0, 0.0, u)
                    }
                };
                let (gl0, mut hpl0, wl0, ul0) = dj_params(p.cutoff_hz[0]);
                let (gl1, mut hpl1, mut wl1, ul1) = dj_params(p.cutoff_hz[1]);
                if (ul0 < 0.5) != (ul1 < 0.5) {
                    // Crossing the center deadband: fade wet cleanly to 0 instead of jumping LP <-> HP.
                    hpl1 = hpl0;
                    wl1 = 0.0;
                } else if (0.48..=0.52).contains(&ul0) {
                    hpl0 = hpl1;
                }
                let (dgl, dhpl, dwl) = ((gl1 - gl0) * inv_n, (hpl1 - hpl0) * inv_n, (wl1 - wl0) * inv_n);
                let (gr0, hpr0, wr0, dgr, dhpr, dwr) = if stereo {
                    let (a, mut ha, wa, ua) = dj_params(p.cutoff_r_hz[0]);
                    let (b, mut hb, mut wb, ub) = dj_params(p.cutoff_r_hz[1]);
                    if (ua < 0.5) != (ub < 0.5) {
                        hb = ha;
                        wb = 0.0;
                    } else if (0.48..=0.52).contains(&ua) {
                        ha = hb;
                    }
                    (a, ha, wa, (b - a) * inv_n, (hb - ha) * inv_n, (wb - wa) * inv_n)
                } else {
                    (gl0, hpl0, wl0, dgl, dhpl, dwl)
                };
                let (mut gl, mut gr, mut hpl, mut hpr, mut wl, mut wr) = (gl0, gr0, hpl0, hpr0, wl0, wr0);
                let (mut res, mut drv, mut mix) = (res0, d0, mix0);
                for i in 0..n {
                    let k = (1.6 - res * 1.48).max(0.08);
                    let cl = SvfCoefs::new(gl, k);
                    let cr = if stereo { SvfCoefs::new(gr, k) } else { cl };
                    for (sample_ref, ch, c, hp_mix, wet_w) in
                        [(&mut l[i], 0usize, cl, hpl, wl), (&mut r[i], 1usize, cr, hpr, wr)]
                    {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let (lp, _, hp) = self.svf[ch][0].tick(x, c);
                        let filt = lp + (hp - lp) * hp_mix;
                        let wet = dry + (filt - dry) * wet_w;
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    gl += dgl;
                    gr += dgr;
                    hpl += dhpl;
                    hpr += dhpr;
                    wl += dwl;
                    wr += dwr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                }
                self.svf[0][0].flush();
                self.svf[1][0].flush();
            }

            FilterType::Diffuser | FilterType::Allpass => {
                let stages = if p.kind == FilterType::Diffuser { 8 } else { 4 };
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix, mut m) = (g0, gr0, res0, d0, mix0, morph0);
                for i in 0..n {
                    let gpl = g / (1.0 + g);
                    let gpr = if stereo { gr / (1.0 + gr) } else { gpl };
                    let fb = res * (0.65 - m * 0.25);
                    for (sample_ref, ch, gp) in [(&mut l[i], 0usize, gpl), (&mut r[i], 1usize, gpr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let mut y = fast_tanh(x - fb * self.ap_fb[ch]);
                        for st in &mut self.ap[ch][..stages] {
                            let v = (y - *st) * gp;
                            let lp = v + *st;
                            *st = lp + v;
                            y = 2.0 * lp - y;
                        }
                        self.ap_fb[ch] = y;
                        let wet = if stages == 8 { y } else { 0.5 * (x + y) };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                }
                for ch in 0..2 {
                    for st in &mut self.ap[ch][..stages] {
                        *st = flush_tiny(*st);
                    }
                    self.ap_fb[ch] = flush_tiny(self.ap_fb[ch]);
                }
            }

            FilterType::MgClean => {
                // Clean 4-pole linear transistor ladder with control-rate cutoff slew (`morph` = 0..80 ms).
                let tau_s = ((morph0 + morph1) * 0.5) * 0.08;
                let slew_k = if tau_s > 1e-4 { 1.0 - (-(n as f32) / (tau_s * sr)).exp() } else { 1.0 };
                let fc_max = (sr * 0.45).min(22_050.0);
                let fc_clamp = |hz: f32| if hz.is_finite() { hz.clamp(16.0, fc_max) } else { 1000.0 };
                let tgt_l = fc_clamp(p.cutoff_hz[1]);
                let tgt_r = if stereo { fc_clamp(p.cutoff_r_hz[1]) } else { tgt_l };
                if !self.smooth_cut[0].is_finite() || self.smooth_cut[0] < 0.0 {
                    self.smooth_cut[0] = fc_clamp(p.cutoff_hz[0]);
                }
                if !self.smooth_cut[1].is_finite() || self.smooth_cut[1] < 0.0 {
                    self.smooth_cut[1] = if stereo { fc_clamp(p.cutoff_r_hz[0]) } else { self.smooth_cut[0] };
                }
                let prev_l = self.smooth_cut[0];
                let prev_r = self.smooth_cut[1];
                self.smooth_cut[0] += (tgt_l - prev_l) * slew_k;
                self.smooth_cut[1] += (tgt_r - prev_r) * slew_k;
                let (gl0, _, dgl) = ramp_g([prev_l, self.smooth_cut[0]], sr, inv_n);
                let (gr0, _, dgr) =
                    if stereo { ramp_g([prev_r, self.smooth_cut[1]], sr, inv_n) } else { (gl0, 0.0, dgl) };
                let (mut gl, mut gr, mut res, mut drv, mut mix) = (gl0, gr0, res0, d0, mix0);
                for i in 0..n {
                    let k = res * 3.85;
                    let coefs = |g: f32| {
                        let gp = g / (1.0 + g);
                        let gp2 = gp * gp;
                        (gp, 1.0 - gp, gp2, gp2 * gp, 1.0 / (1.0 + k * gp2 * gp2))
                    };
                    let cl = coefs(gl);
                    let cr = if stereo { coefs(gr) } else { cl };
                    let comp = 1.0 + 0.35 * k;
                    for (ch, sample, (gp, one_m_gp, gp2, gp3, inv_denom)) in
                        [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)]
                    {
                        if skipped::<L, R>(sample) {
                            continue;
                        }
                        let dry = *ch;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let s = &mut self.ladder[sample];
                        let sigma = one_m_gp * (gp3 * s[0] + gp2 * s[1] + gp * s[2] + s[3]);
                        let mut y = (x * comp - k * sigma) * inv_denom;
                        for st in s.iter_mut() {
                            let v = (y - *st) * gp;
                            y = v + *st;
                            *st = y + v;
                        }
                        *ch = dry + (y - dry) * mix;
                    }
                    gl += dgl;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                }
                for ch in &mut self.ladder {
                    for st in ch.iter_mut() {
                        *st = if st.is_finite() { flush_tiny(*st) } else { 0.0 };
                    }
                }
            }

            FilterType::EmsLadder | FilterType::MgDirty | FilterType::GermanLp => {
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix, mut m) = (g0, gr0, res0, d0, mix0, morph0);
                let (k_scale, mode) = match p.kind {
                    FilterType::EmsLadder => (3.65f32, 0u8),
                    FilterType::MgDirty => (3.92f32, 1u8),
                    _ => (3.88f32, 2u8),
                };
                for i in 0..n {
                    let k = res * k_scale;
                    let coefs = |g: f32| {
                        let gp = g / (1.0 + g);
                        let gp2 = gp * gp;
                        (gp, 1.0 - gp, gp2, gp2 * gp, 1.0 / (1.0 + k * gp2 * gp2))
                    };
                    let cl = coefs(g);
                    let cr = if stereo { coefs(gr) } else { cl };
                    let comp = 1.0 + 0.35 * k;
                    for (ch, sample, (gp, one_m_gp, gp2, gp3, inv_denom)) in
                        [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)]
                    {
                        if skipped::<L, R>(sample) {
                            continue;
                        }
                        let dry = *ch;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let s = &mut self.ladder[sample];
                        let sigma = one_m_gp * (gp3 * s[0] + gp2 * s[1] + gp * s[2] + s[3]);
                        let mut y = if mode == 1 {
                            // Zero-input DC offsets subtracted so silence produces exact 0.0.
                            let h_fb = 1.0 + m * 2.8;
                            let fb_off = m * 0.12;
                            let fb_sig = (fast_tanh(sigma * h_fb + fb_off) - fast_tanh(fb_off)) / h_fb;
                            let u = (x * comp - k * fb_sig) * inv_denom;
                            let h_u = 1.0 + m * 2.2;
                            let u_off = m * 0.08;
                            (fast_tanh(u * 0.5 * h_u + u_off) - fast_tanh(u_off)) * (2.0 / h_u)
                        } else {
                            let fb_sig = if mode == 2 {
                                fast_tanh(sigma)
                            } else {
                                fast_tanh(sigma * 1.15 + 0.08 * sigma * sigma.abs())
                            };
                            let u = (x * comp - k * fb_sig) * inv_denom;
                            2.0 * fast_tanh(u * 0.5)
                        };
                        for (idx, st) in s.iter_mut().enumerate() {
                            let v = (y - *st) * gp;
                            let next = v + *st;
                            *st = next + v;
                            y = if mode == 0 && idx < 3 {
                                fast_tanh(next * 0.85 + 0.08 * next * next)
                            } else if mode == 1 {
                                let heat = 1.0 + m * 1.6;
                                fast_tanh(next * heat) / heat
                            } else {
                                next
                            };
                        }
                        *ch = dry + (y - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                }
                for ch in &mut self.ladder {
                    for st in ch.iter_mut() {
                        *st = if st.is_finite() { flush_tiny(*st) } else { 0.0 };
                    }
                }
            }

            FilterType::FrenchLp => {
                // Dual resonant 2-pole stages with nonlinear inter-stage saturation (`morph` tunes 2nd res).
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix, mut m) = (g0, gr0, res0, d0, mix0, morph0);
                for i in 0..n {
                    let k1 = (1.85 - res * 1.75).max(0.06);
                    let k2 = (1.6 - res * (1.2 + 0.35 * m)).max(0.06);
                    let cl = (SvfCoefs::new(g, k1), SvfCoefs::new(g, k2));
                    let cr = if stereo { (SvfCoefs::new(gr, k1), SvfCoefs::new(gr, k2)) } else { cl };
                    for (sample_ref, ch, (c1, c2)) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let (lp1, _, _) = self.svf[ch][0].tick(x, c1);
                        let mid = 1.5 * fast_tanh(lp1 * 0.67);
                        let (lp2, _, _) = self.svf[ch][1].tick(mid, c2);
                        let wet = 1.5 * fast_tanh(lp2 * 0.67);
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                }
                for ch in 0..2 {
                    self.svf[ch][0].flush();
                    self.svf[ch][1].flush();
                }
            }

            FilterType::AddBass => {
                // Phase-rotated parallel LP + matched allpass thru (prevents sub phase cancellation).
                let (g0, g1, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, g1, dg) };
                let (mut g, mut gr, mut res, mut drv, mut mix, mut m) = (g0, gr0, res0, d0, mix0, morph0);
                for i in 0..n {
                    let k = (2.0 * (1.0 - res)).max(0.15);
                    let cl = SvfCoefs::new(g, k);
                    let cr = if stereo { SvfCoefs::new(gr, k) } else { cl };
                    let bass_gain = 0.5 + 1.5 * m;
                    for (sample_ref, ch, c) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let (lp, bp, hp) = self.svf[ch][0].tick(x, c);
                        let ap = lp - c.k * bp + hp;
                        let wet = ap + lp * bass_gain;
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                }
                self.svf[0][0].flush();
                self.svf[1][0].flush();
            }

            FilterType::BandReject => {
                // Variable-width dual-SVF band-reject (`morph` spreads stage cutoffs ±0.05..1.30 oct).
                let spread0 = (0.05 + morph0 * 1.25).clamp(0.05, 1.5);
                let spread1 = (0.05 + morph1 * 1.25).clamp(0.05, 1.5);
                let lo0 = fast_exp2(-spread0);
                let lo1 = fast_exp2(-spread1);
                let hi0 = fast_exp2(spread0);
                let hi1 = fast_exp2(spread1);
                let scale = |c: [f32; 2], f0: f32, f1: f32| {
                    let c0 = if c[0].is_finite() { c[0] * f0 } else { 1000.0 * f0 };
                    let c1 = if c[1].is_finite() { c[1] * f1 } else { 1000.0 * f1 };
                    [c0, c1]
                };
                let (gl0, _, dgl) = ramp_g(scale(p.cutoff_hz, lo0, lo1), sr, inv_n);
                let (gh0, _, dgh) = ramp_g(scale(p.cutoff_hz, hi0, hi1), sr, inv_n);
                let (grl0, dgrl) = if stereo {
                    let (a, b, d) = ramp_g(scale(p.cutoff_r_hz, lo0, lo1), sr, inv_n);
                    let _ = b;
                    (a, d)
                } else {
                    (gl0, dgl)
                };
                let (grh0, dgrh) = if stereo {
                    let (a, b, d) = ramp_g(scale(p.cutoff_r_hz, hi0, hi1), sr, inv_n);
                    let _ = b;
                    (a, d)
                } else {
                    (gh0, dgh)
                };
                let (mut gl, mut gh, mut grl, mut grh) = (gl0, gh0, grl0, grh0);
                let (mut res, mut drv, mut mix) = (res0, d0, mix0);
                for i in 0..n {
                    let k = (2.0 * (1.0 - res)).max(0.08);
                    let cl = (SvfCoefs::new(gl, k), SvfCoefs::new(gh, k));
                    let cr = if stereo { (SvfCoefs::new(grl, k), SvfCoefs::new(grh, k)) } else { cl };
                    for (sample_ref, ch, (c1, c2)) in [(&mut l[i], 0usize, cl), (&mut r[i], 1usize, cr)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let (lp1, _, hp1) = self.svf[ch][0].tick(x, c1);
                        let (lp2, _, hp2) = self.svf[ch][1].tick(lp1 + hp1, c2);
                        let wet = lp2 + hp2;
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    gl += dgl;
                    gh += dgh;
                    grl += dgrl;
                    grh += dgrh;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                }
                for ch in 0..2 {
                    self.svf[ch][0].flush();
                    self.svf[ch][1].flush();
                }
            }

            FilterType::Comb2 => {
                // Dual interfering fractional Hermite comb filters (`dual_offset_st`, `morph` blend).
                let ratio = |st: f32| {
                    let s = if st.is_finite() { st.clamp(-48.0, 48.0) } else { 0.0 };
                    fast_exp2(s * (1.0 / 12.0))
                };
                let (q0, q1) = (ratio(p.dual_offset_st[0]), ratio(p.dual_offset_st[1]));
                let delay = |hz: f32| {
                    let f = if hz.is_finite() { hz.clamp(20.0, 12_000.0) } else { 1000.0 };
                    (sr / f).clamp(2.0, (COMB_BUF_LEN - 4) as f32)
                };
                let (d1_0, d1_1) = (delay(p.cutoff_hz[0]), delay(p.cutoff_hz[1]));
                let (d2_0, d2_1) = (delay(p.cutoff_hz[0] * q0), delay(p.cutoff_hz[1] * q1));
                let (dd1, dd2) = ((d1_1 - d1_0) * inv_n, (d2_1 - d2_0) * inv_n);
                let (dr1_0, ddr1) = if stereo {
                    let (a, b) = (delay(p.cutoff_r_hz[0]), delay(p.cutoff_r_hz[1]));
                    (a, (b - a) * inv_n)
                } else {
                    (d1_0, dd1)
                };
                let (dr2_0, ddr2) = if stereo {
                    let (a, b) = (delay(p.cutoff_r_hz[0] * q0), delay(p.cutoff_r_hz[1] * q1));
                    (a, (b - a) * inv_n)
                } else {
                    (d2_0, dd2)
                };
                let damp = self.comb_damp;
                self.comb_dirty = true;
                self.comb2_dirty = true;
                let (mut dl1, mut dr1, mut dl2, mut dr2) = (d1_0, dr1_0, d2_0, dr2_0);
                let (mut res, mut drv, mut mix, mut m) = (res0, d0, mix0, morph0);
                for i in 0..n {
                    let fb = res * 0.92;
                    let wp1 = self.comb_pos;
                    let wp2 = self.comb2_pos;
                    let taps = |wp: usize, del: f32| {
                        let int_d = (del as usize).clamp(2, COMB_BUF_LEN - 3);
                        let frac = (del - int_d as f32).clamp(0.0, 1.0);
                        (
                            wp.wrapping_sub(int_d - 1) & COMB_MASK,
                            wp.wrapping_sub(int_d) & COMB_MASK,
                            wp.wrapping_sub(int_d + 1) & COMB_MASK,
                            wp.wrapping_sub(int_d + 2) & COMB_MASK,
                            frac,
                        )
                    };
                    let t1l = taps(wp1, dl1);
                    let t1r = if stereo { taps(wp1, dr1) } else { t1l };
                    let t2l = taps(wp2, dl2);
                    let t2r = if stereo { taps(wp2, dr2) } else { t2l };
                    for (sample_ref, ch, (a0, a1, a2, a3, fa), (b0, b1, b2, b3, fb_f)) in
                        [(&mut l[i], 0usize, t1l, t2l), (&mut r[i], 1usize, t1r, t2r)]
                    {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let buf1 = &mut self.comb_buf[ch];
                        let del_v1 = hermite(buf1[a0], buf1[a1], buf1[a2], buf1[a3], fa);
                        self.comb_lp[ch] += damp * (del_v1 - self.comb_lp[ch]);
                        let w1 = 2.0 * fast_tanh(0.5 * (x + fb * self.comb_lp[ch]));
                        buf1[wp1] = if w1.is_finite() { w1 } else { 0.0 };

                        let buf2 = &mut self.comb2_buf[ch];
                        let del_v2 = hermite(buf2[b0], buf2[b1], buf2[b2], buf2[b3], fb_f);
                        self.comb2_lp[ch] += damp * (del_v2 - self.comb2_lp[ch]);
                        let w2 = 2.0 * fast_tanh(0.5 * (x - fb * self.comb2_lp[ch]));
                        buf2[wp2] = if w2.is_finite() { w2 } else { 0.0 };

                        let wet = w1 + (w2 - w1) * m;
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    self.comb_pos = (wp1 + 1) & COMB_MASK;
                    self.comb2_pos = (wp2 + 1) & COMB_MASK;
                    dl1 += dd1;
                    dr1 += ddr1;
                    dl2 += dd2;
                    dr2 += ddr2;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                }
                self.comb_lp = self.comb_lp.map(|v| if v.is_finite() { flush_tiny(v) } else { 0.0 });
                self.comb2_lp = self.comb2_lp.map(|v| if v.is_finite() { flush_tiny(v) } else { 0.0 });
            }

            FilterType::DistComb | FilterType::Scream | FilterType::FlangerPos | FilterType::FlangerNeg => {
                let is_flanger = matches!(p.kind, FilterType::FlangerPos | FilterType::FlangerNeg);
                let sign = if p.kind == FilterType::FlangerNeg { -1.0f32 } else { 1.0f32 };
                let delay = |hz: f32| {
                    let clamped = if hz.is_finite() { hz.clamp(20.0, 12_000.0) } else { 1000.0 };
                    let f = if is_flanger { clamped * 2.0 } else { clamped };
                    (sr / f).clamp(2.0, (COMB_BUF_LEN - 4) as f32)
                };
                let (del0, del1) = (delay(p.cutoff_hz[0]), delay(p.cutoff_hz[1]));
                let ddel = (del1 - del0) * inv_n;
                let (delr0, ddelr) = if stereo {
                    let (a, b) = (delay(p.cutoff_r_hz[0]), delay(p.cutoff_r_hz[1]));
                    (a, (b - a) * inv_n)
                } else {
                    (del0, ddel)
                };
                let (g0, _, dg) = ramp_g(p.cutoff_hz, sr, inv_n);
                let (gr0, _, dgr) = if stereo { ramp_g(p.cutoff_r_hz, sr, inv_n) } else { (g0, 0.0, dg) };
                let damp = self.comb_damp;
                self.comb_dirty = true;
                let mode = match p.kind {
                    FilterType::DistComb => 0u8,
                    FilterType::Scream => 1u8,
                    _ => 2u8,
                };
                let fb_scale = if mode == 1 { 0.95f32 } else { 0.94f32 };
                // Hoist sqrt/div outside sample loop via control-rate linear ramp of 1/sqrt(1 + 3*m).
                let inv_sq0 = 1.0 / (1.0 + morph0 * 3.0).sqrt();
                let dinv_sq = (1.0 / (1.0 + morph1 * 3.0).sqrt() - inv_sq0) * inv_n;
                let (mut del, mut delr, mut g, mut gr, mut res, mut drv, mut mix, mut m, mut inv_sq) =
                    (del0, delr0, g0, gr0, res0, d0, mix0, morph0, inv_sq0);
                for i in 0..n {
                    let fb = sign * res * fb_scale;
                    let wp = self.comb_pos;
                    let taps = |del: f32| {
                        let int_d = (del as usize).clamp(2, COMB_BUF_LEN - 3);
                        let frac = (del - int_d as f32).clamp(0.0, 1.0);
                        (
                            wp.wrapping_sub(int_d - 1) & COMB_MASK,
                            wp.wrapping_sub(int_d) & COMB_MASK,
                            wp.wrapping_sub(int_d + 1) & COMB_MASK,
                            wp.wrapping_sub(int_d + 2) & COMB_MASK,
                            frac,
                        )
                    };
                    let tl = taps(del);
                    let tr = if stereo { taps(delr) } else { tl };
                    let cl = SvfCoefs::new(g, 0.7);
                    let cr = if stereo { SvfCoefs::new(gr, 0.7) } else { cl };
                    for (sample_ref, ch, (i0, i1, i2, i3, frac), c) in
                        [(&mut l[i], 0usize, tl, cl), (&mut r[i], 1usize, tr, cr)]
                    {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let buf = &mut self.comb_buf[ch];
                        let delayed = hermite(buf[i0], buf[i1], buf[i2], buf[i3], frac);
                        self.comb_lp[ch] += damp * (delayed - self.comb_lp[ch]);
                        let wet = if mode == 0 {
                            let d_fb = 1.0 + m * 3.0;
                            fast_tanh((x + fb * self.comb_lp[ch]) * d_fb) * inv_sq
                        } else if mode == 1 {
                            let (lp, bp, _) = self.svf[ch][0].tick(x + fb * self.comb_lp[ch], c);
                            let scream_sat = 1.0 + m * 2.5;
                            fast_tanh((lp + bp * (0.4 + res * 0.8)) * scream_sat)
                        } else {
                            2.0 * fast_tanh(0.5 * (x + fb * self.comb_lp[ch]))
                        };
                        let wet = if wet.is_finite() { wet } else { 0.0 };
                        buf[wp] = wet;
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    self.comb_pos = (wp + 1) & COMB_MASK;
                    del += ddel;
                    delr += ddelr;
                    g += dg;
                    gr += dgr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                    inv_sq += dinv_sq;
                }
                self.comb_lp = self.comb_lp.map(|v| if v.is_finite() { flush_tiny(v) } else { 0.0 });
                self.svf[0][0].flush();
                self.svf[1][0].flush();
            }

            FilterType::RingMod => {
                // Quadrature rotation computed at control rate (zero per-sample sin() or division).
                let fc = |hz: f32| if hz.is_finite() { hz.clamp(16.0, sr * 0.48) } else { 440.0 };
                let fl_mid = 0.5 * (fc(p.cutoff_hz[0]) + fc(p.cutoff_hz[1]));
                let fr_mid = if stereo { 0.5 * (fc(p.cutoff_r_hz[0]) + fc(p.cutoff_r_hz[1])) } else { fl_mid };
                let (sl_step, cl_step) = (TAU * fl_mid * recip_sr).sin_cos();
                let (sr_step, cr_step) = if stereo { (TAU * fr_mid * recip_sr).sin_cos() } else { (sl_step, cl_step) };
                let (mut sl_q, mut cl_q) = (TAU * self.ring_phase[0]).sin_cos();
                let (mut sr_q, mut cr_q) = if stereo { (TAU * self.ring_phase[1]).sin_cos() } else { (sl_q, cl_q) };
                self.ring_phase[0] = (self.ring_phase[0] + fl_mid * n as f32 * recip_sr).rem_euclid(1.0);
                self.ring_phase[1] = if stereo {
                    (self.ring_phase[1] + fr_mid * n as f32 * recip_sr).rem_euclid(1.0)
                } else {
                    self.ring_phase[0]
                };
                let (mut res, mut drv, mut mix, mut m) = (res0, d0, mix0, morph0);
                for i in 0..n {
                    let next_l_s = sl_q * cl_step + cl_q * sl_step;
                    let next_l_c = cl_q * cl_step - sl_q * sl_step;
                    let next_r_s = sr_q * cr_step + cr_q * sr_step;
                    let next_r_c = cr_q * cr_step - sr_q * sr_step;
                    if L {
                        let dry = l[i];
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let sq = fast_tanh(sl_q * (1.0 + m * 6.0));
                        let carrier = sl_q + (sq - sl_q) * m;
                        let wet = x * carrier * (1.0 + res * 0.5);
                        l[i] = dry + (wet - dry) * mix;
                    }
                    if R {
                        let dry = r[i];
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let sin_r = if stereo { sr_q } else { sl_q };
                        let sq = fast_tanh(sin_r * (1.0 + m * 6.0));
                        let carrier = sin_r + (sq - sin_r) * m;
                        let wet = x * carrier * (1.0 + res * 0.5);
                        r[i] = dry + (wet - dry) * mix;
                    }
                    sl_q = next_l_s;
                    cl_q = next_l_c;
                    sr_q = next_r_s;
                    cr_q = next_r_c;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                }
            }

            FilterType::Sampled | FilterType::SampledMinus => {
                let is_minus = p.kind == FilterType::SampledMinus;
                let fc = |hz: f32| if hz.is_finite() { hz.clamp(20.0, sr) } else { 4000.0 };
                let (fl0, fl1) = (fc(p.cutoff_hz[0]) * recip_sr, fc(p.cutoff_hz[1]) * recip_sr);
                let (fr0, fr1) = if stereo {
                    (fc(p.cutoff_r_hz[0]) * recip_sr, fc(p.cutoff_r_hz[1]) * recip_sr)
                } else {
                    (fl0, fl1)
                };
                let (dfl, dfr) = ((fl1 - fl0) * inv_n, (fr1 - fr0) * inv_n);
                let steps0 = 256.0 * fast_exp2(-morph0 * 6.0);
                let dsteps = (256.0 * fast_exp2(-morph1 * 6.0) - steps0) * inv_n;
                let (mut inc_l, mut inc_r, mut res, mut drv, mut mix, mut m, mut steps) =
                    (fl0, fr0, res0, d0, mix0, morph0, steps0);
                for i in 0..n {
                    for (sample_ref, ch, inc_raw) in [(&mut l[i], 0usize, inc_l), (&mut r[i], 1usize, inc_r)] {
                        if skipped::<L, R>(ch) {
                            continue;
                        }
                        let dry = *sample_ref;
                        let x = if drive_active { fast_tanh(dry * drv) } else { dry };
                        let inc = inc_raw.clamp(1e-4, 1.0);
                        self.sh_phase[ch] += inc;
                        if self.sh_phase[ch] >= 1.0 {
                            self.sh_phase[ch] -= 1.0;
                            let h = if m > 0.02 { (x * steps).round() / steps } else { x };
                            self.sh_hold[ch] = if h.is_finite() { h } else { 0.0 };
                        }
                        let held = self.sh_hold[ch] * (1.0 + res * 0.25);
                        let wet = if is_minus { held - x } else { held };
                        *sample_ref = dry + (wet - dry) * mix;
                    }
                    inc_l += dfl;
                    inc_r += dfr;
                    res += dres;
                    drv += dd;
                    mix += dmix;
                    m += dmorph;
                    steps += dsteps;
                }
            }
        }

        if active_clean {
            if L {
                for x in l.iter_mut() {
                    *x *= CLEAN_OUT;
                }
            }
            if R {
                for x in r.iter_mut() {
                    *x *= CLEAN_OUT;
                }
            }
        }
        if clean_switching {
            self.clear_for_kind(p.kind);
            self.last_clean = Some(p.clean);
            self.clean_fade_in = true;
        } else {
            self.last_clean = Some(active_clean);
        }

        if p.level_db[0].abs() > 1e-4 || p.level_db[1].abs() > 1e-4 {
            let l0 = if p.level_db[0].is_finite() { p.level_db[0].clamp(-24.0, 24.0) } else { 0.0 };
            let l1 = if p.level_db[1].is_finite() { p.level_db[1].clamp(-24.0, 24.0) } else { 0.0 };
            let g0 = db_to_gain(l0);
            let g1 = db_to_gain(l1);
            let dg = (g1 - g0) * inv_n;
            let mut g = g0;
            for i in 0..n {
                if L {
                    l[i] *= g;
                }
                if R {
                    r[i] *= g;
                }
                g += dg;
            }
        }
    }
}

/// One channel of the diode ladder: trapezoidal integrator states, the coupling gains of the last
/// sample (`sat(d)/d`, 1 = linear) and the feedback high-pass state.
#[derive(Clone, Copy, Debug)]
struct DiodeState {
    s: [f32; 4],
    sig: [f32; 4],
    hp: f32,
}

impl Default for DiodeState {
    fn default() -> Self {
        Self { s: [0.0; 4], sig: [1.0; 4], hp: 0.0 }
    }
}

/// Gains `σ = sat(x)/x` (`x = d/2`) of the four diode-pair currents for stage differences `d`:
/// `sat(x) = x·(27 + x²)/(27 + 9x²)` up to `|x| = 4.5`, constant beyond, so `σ` is 1 for small
/// `d`, continuous, and `σ·d` never grows again (the current is limited). `|x|` is clamped to
/// 1000 so the products below cannot overflow; the four denominators share one division.
#[inline(always)]
fn diode_sat_gain(d: [f32; 4]) -> [f32; 4] {
    let mut num = [0.0f32; 4];
    let mut den = [0.0f32; 4];
    for j in 0..4 {
        let x = (0.5 * d[j]).clamp(-1000.0, 1000.0);
        let c = x.clamp(-4.5, 4.5);
        let c2 = c * c;
        num[j] = (27.0 + c2) * 4.5;
        den[j] = (27.0 + 9.0 * c2) * x.abs().max(4.5);
    }
    // Batch inversion: prefix products, one reciprocal, unwind.
    let p01 = den[0] * den[1];
    let p012 = p01 * den[2];
    let inv = 1.0 / (p012 * den[3]);
    let i3 = inv * p012;
    let q = inv * den[3];
    let i2 = q * p01;
    let q = q * den[2];
    let i1 = q * den[0];
    let i0 = q * den[1];
    [num[0] * i0, num[1] * i1, num[2] * i2, num[3] * i3]
}

/// Per-sample factorization of the diode ladder's `I - G·A_σ` (tridiagonal): row `j` has rate
/// `g_j`, coupling gains `σ_j` (to `y_{j-1}`, the input for row 0) and `σ_{j+1}` (to `y_{j+1}`).
/// Holds reciprocal pivots, forward multipliers and the response `w` to a unit input on stage 0.
#[derive(Clone, Copy, Debug)]
struct DiodeCoefs {
    /// Sub-diagonal magnitude `g_j·σ_j`, rows 1..4 (index `j - 1`).
    lo: [f32; 3],
    /// `1 / pivot` per row.
    inv_m: [f32; 4],
    /// Super-diagonal after elimination (`c'_i`), rows 0..3.
    cp: [f32; 3],
    /// Solution for right-hand side `g_0·σ_0·e1` (how `y` moves per unit of `u`).
    w: [f32; 4],
}

impl DiodeCoefs {
    /// `g`: TPT gain of each stage; `sig`: coupling gains in `(0, 1]`.
    #[inline(always)]
    fn new(g: [f32; 4], sig: [f32; 4]) -> Self {
        let lo = [g[1] * sig[1], g[2] * sig[2], g[3] * sig[3]];
        let hi = [g[0] * sig[1], g[1] * sig[2], g[2] * sig[3]];
        let mut inv_m = [0.0f32; 4];
        let mut cp = [0.0f32; 3];
        inv_m[0] = 1.0 / (1.0 + g[0] * sig[0] + hi[0]);
        cp[0] = -hi[0] * inv_m[0];
        inv_m[1] = 1.0 / (1.0 + lo[0] + hi[1] + lo[0] * cp[0]);
        cp[1] = -hi[1] * inv_m[1];
        inv_m[2] = 1.0 / (1.0 + lo[1] + hi[2] + lo[1] * cp[1]);
        cp[2] = -hi[2] * inv_m[2];
        inv_m[3] = 1.0 / (1.0 + lo[2] + lo[2] * cp[2]);
        let mut c = Self { lo, inv_m, cp, w: [0.0; 4] };
        c.w = c.solve([g[0] * sig[0], 0.0, 0.0, 0.0]);
        c
    }

    /// Solve `(I - G·A_σ)·y = d` (Thomas algorithm with the stored factorization).
    #[inline(always)]
    fn solve(&self, d: [f32; 4]) -> [f32; 4] {
        let mut dp = [0.0f32; 4];
        dp[0] = d[0] * self.inv_m[0];
        dp[1] = (d[1] + self.lo[0] * dp[0]) * self.inv_m[1];
        dp[2] = (d[2] + self.lo[1] * dp[1]) * self.inv_m[2];
        dp[3] = (d[3] + self.lo[2] * dp[2]) * self.inv_m[3];
        let y3 = dp[3];
        let y2 = dp[2] - self.cp[2] * y3;
        let y1 = dp[1] - self.cp[1] * y2;
        let y0 = dp[0] - self.cp[0] * y1;
        [y0, y1, y2, y3]
    }
}

/// Moog ladder coefficients: stage input gain `p` (scaled to unity DC gain per stage), pole
/// feedback `k`, resonance `rez` (total loop gain).
#[derive(Clone, Copy, Debug, Default)]
struct MoogCoefs {
    p: f32,
    k: f32,
    rez: f32,
}

impl MoogCoefs {
    /// Coefficients for cutoff `fc` (Hz, already tuned and clamped), resonance `q` (`0..0.995`).
    fn new(fc: f32, q: f32, sr: f32) -> Self {
        let c = 2.0 * fc / sr;
        let p = c * (1.8 - 0.8 * c);
        let k = 2.0 * (c * PI * 0.5).sin() - 1.0;
        let t1 = (1.0 - p) * 1.386_249;
        let t2 = 12.0 + t1 * t1;
        let rez = q * (t2 + 6.0 * t1) / (t2 - 6.0 * t1);
        // Each stage `s = (x + x')·p − k·s` has DC gain g = 2p / (1 + k). Feed it (1 + k) / 2
        // instead, so every stage passes DC at unity (same pole, so the tuning holds) and the
        // saturators see the real signal level; the loop gain g⁴ moves into `rez`.
        let g = 2.0 * p / (1.0 + k);
        let g2 = g * g;
        Self { p: 0.5 * (1.0 + k), k, rez: rez * g2 * g2 }
    }

    /// Per-sample step from `self` to `to` over a block (`inv_n` = 1 / block length).
    fn step_to(self, to: Self, inv_n: f32) -> Self {
        Self { p: (to.p - self.p) * inv_n, k: (to.k - self.k) * inv_n, rez: (to.rez - self.rez) * inv_n }
    }

    #[inline(always)]
    fn add(&mut self, d: Self) {
        self.p += d.p;
        self.k += d.k;
        self.rez += d.rez;
    }
}

/// One channel of the Moog ladder: four saturating one-pole stages with a one-sample feedback
/// path. Coefficient formulas adapted from fundsp's `Moog` node (MIT/Apache-2.0, see
/// docs/LICENSES.md).
#[derive(Clone, Copy, Debug, Default)]
struct MoogLadder {
    s: [f32; 4],
    /// `sat` of each stage state, as of the last sample.
    ts: [f32; 4],
    /// Previous saturated stage inputs (input pair, ts0, ts1, ts2).
    px: [f32; 4],
}

/// Fixed +3 dB output trim of the Moog type: keeps patches made with the earlier ladder (+2…+4.7 dB
/// passband gain) near their old level.
const MOOG_TRIM: f32 = 1.412_538;

/// Transistor-pair saturation of the ladder: a tanh-like cubic soft clip, `3·(v − v³/3)` with
/// `v = u/3` clamped to ±1 (unity slope at small signals, limit ±2, slope in `[0, 1]`, no division).
#[inline(always)]
fn moog_sat(u: f32) -> f32 {
    let v = (u * (1.0 / 3.0)).clamp(-1.0, 1.0);
    3.0 * v - v * v * v
}

impl MoogLadder {
    /// Analog-style ladder step (after Huovilainen's model of the transistor ladder, written from
    /// the paper): every stage moves by `h·(mean(sat(in), sat(in')) − sat(state))`, and the input
    /// differential pair saturates `x − rez·s3`. Small signals see exactly the linear ladder
    /// (same poles, same tuning); loud ones bend the cutoff and compress the resonance like the
    /// hardware, while each stage still passes DC at unity.
    #[inline(always)]
    fn tick(&mut self, input: f32, c: MoogCoefs) -> f32 {
        let h = 2.0 * c.p;
        let mut u = moog_sat(input - c.rez * self.s[3]);
        for i in 0..4 {
            let s = self.s[i] + h * (0.5 * (u + self.px[i]) - self.ts[i]);
            self.px[i] = u;
            self.s[i] = s;
            u = moog_sat(s);
            self.ts[i] = u;
        }
        self.ts[3]
    }

    fn flush(&mut self) {
        for v in self.s.iter_mut().chain(self.px.iter_mut()).chain(self.ts.iter_mut()) {
            *v = if v.is_finite() { flush_tiny(*v) } else { 0.0 };
        }
    }
}

/// The ladder self-oscillates ~0.7 semitones below its nominal cutoff (more towards Nyquist).
/// Scale the cutoff so the resonance peak, and self-oscillation, sit on the asked frequency:
/// ratio fitted to measurements at res 0.995 (within 2 cents up to `c = 0.4`, extrapolated above),
/// `c = 2·fc / sr`.
#[inline(always)]
fn moog_tune(fc: f32, sr: f32) -> f32 {
    let c = (2.0 * fc / sr).min(0.4);
    fc / (0.961_307 + c * (-0.016_262 + c * (-0.701_859 + c * 1.514_813)))
}

/// Whether channel `ch` (0 = left, 1 = right) is left out of a `run::<L, R>` pass.
#[inline(always)]
fn skipped<const L: bool, const R: bool>(ch: usize) -> bool {
    (ch == 0 && !L) || (ch == 1 && !R)
}

/// TPT `g` at block start and end plus its per-sample step (`inv_n` = 1 / block length).
#[inline]
fn ramp_g(cut: [f32; 2], sr: f32, inv_n: f32) -> (f32, f32, f32) {
    let g0 = tpt_g(cut[0], sr);
    let g1 = tpt_g(cut[1], sr);
    (g0, g1, (g1 - g0) * inv_n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const SR: f32 = 48_000.0;

    fn sine_gain(kind: FilterType, cutoff: f32, res: f32, test_hz: f32) -> f32 {
        sine_gain_amp(kind, cutoff, res, test_hz, 1.0)
    }

    /// Like `sine_gain` for a sine of peak `amp` (gain relative to `amp`).
    fn sine_gain_amp(kind: FilterType, cutoff: f32, res: f32, test_hz: f32, amp: f32) -> f32 {
        sine_gain_eq(kind, cutoff, res, test_hz, amp, 0.0)
    }

    fn sine_gain_eq(kind: FilterType, cutoff: f32, res: f32, test_hz: f32, amp: f32, gain_db: f32) -> f32 {
        sine_gain_full(kind, cutoff, res, test_hz, amp, gain_db, 0.0)
    }

    fn sine_gain_full(kind: FilterType, cutoff: f32, res: f32, test_hz: f32, amp: f32, gain_db: f32, off: f32) -> f32 {
        let mut f = StereoFilter::new(SR);
        let n = 4096;
        let mut l: Vec<f32> = (0..n).map(|i| amp * (TAU * test_hz * i as f32 / SR).sin()).collect();
        let mut r = l.clone();
        let params = FilterParams {
            kind,
            cutoff_hz: [cutoff; 2],
            cutoff_r_hz: [cutoff; 2],
            res: [res; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [gain_db; 2],
            dual_offset_st: [off; 2],
            ..FilterParams::default()
        };
        let mut i = 0;
        while i < n {
            let k = (n - i).min(32);
            f.process(&mut l[i..i + k], &mut r[i..i + k], &params);
            i += k;
        }
        let tail = &l[2048..];
        let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
        rms * std::f32::consts::SQRT_2 / amp
    }

    #[test]
    fn lp_hp_bp_notch_and_ladder_shapes_match_theory() {
        // Ladder LP 24 dB/oct at 1 kHz: passes 200 Hz, strongly attenuates 4 kHz (~-24 dB/oct -> -48 dB at 4 kHz).
        assert!(sine_gain(FilterType::LadderLp, 1000.0, 0.0, 200.0) > 0.85);
        assert!(sine_gain(FilterType::LadderLp, 1000.0, 0.0, 4000.0) < 0.03);

        // SVF LP 24 steeper than SVF LP 12 two octaves above cutoff.
        let lp12 = sine_gain(FilterType::SvfLp12, 1000.0, 0.1, 4000.0);
        let lp24 = sine_gain(FilterType::SvfLp24, 1000.0, 0.1, 4000.0);
        assert!(lp12 < 0.12 && lp24 < lp12 * 0.25, "lp12={lp12} lp24={lp24}");

        // SVF HP 12 & 24: attenuate 200 Hz, pass 4 kHz.
        assert!(sine_gain(FilterType::SvfHp12, 1000.0, 0.0, 200.0) < 0.1);
        assert!(sine_gain(FilterType::SvfHp12, 1000.0, 0.0, 4000.0) > 0.9);
        assert!(sine_gain(FilterType::SvfHp24, 1000.0, 0.0, 200.0) < 0.02);

        // SVF BP 12 peaks at cutoff and rejects far-away frequencies.
        let bp_c = sine_gain(FilterType::SvfBp12, 1000.0, 0.6, 1000.0);
        let bp_lo = sine_gain(FilterType::SvfBp12, 1000.0, 0.6, 120.0);
        assert!(bp_c > bp_lo * 5.0, "bp_c={bp_c} bp_lo={bp_lo}");

        // SVF Notch rejects cutoff and passes sides.
        assert!(sine_gain(FilterType::SvfNotch, 1000.0, 0.6, 1000.0) < 0.05);
        assert!(sine_gain(FilterType::SvfNotch, 1000.0, 0.6, 200.0) > 0.9);
    }

    #[test]
    fn comb_formant_and_phaser_produce_expected_resonances() {
        // CombPos at 400 Hz resonates at 400 Hz and cancels at 200 Hz (half-period).
        let c_peak = sine_gain(FilterType::CombPos, 400.0, 0.8, 400.0);
        let c_dip = sine_gain(FilterType::CombPos, 400.0, 0.8, 200.0);
        assert!(c_peak > c_dip * 2.5, "comb+ peak={c_peak} dip={c_dip}");

        // CombNeg at 400 Hz boosts 200 Hz (odd half-harmonic) over 400 Hz.
        let cn_odd = sine_gain(FilterType::CombNeg, 400.0, 0.8, 200.0);
        let cn_even = sine_gain(FilterType::CombNeg, 400.0, 0.8, 400.0);
        assert!(cn_odd > cn_even * 2.5, "comb- odd={cn_odd} even={cn_even}");

        // Formant vowel A (cutoff = 20 Hz -> morph 0) boosts ~730 Hz vs 200 Hz.
        let f_a = sine_gain(FilterType::Formant, 20.0, 0.5, 730.0);
        let f_lo = sine_gain(FilterType::Formant, 20.0, 0.5, 180.0);
        assert!(f_a > f_lo * 2.5, "formant A={f_a} lo={f_lo}");

        // Phaser creates a deep notch right around its center frequency.
        let ph_cut = sine_gain(FilterType::Phaser, 1000.0, 0.6, 1000.0);
        let ph_pass = sine_gain(FilterType::Phaser, 1000.0, 0.6, 120.0);
        assert!(ph_pass > ph_cut * 3.0, "phaser pass={ph_pass} cut={ph_cut}");
    }

    #[test]
    fn all_filter_types_stay_bounded_under_extreme_cutoff_modulation() {
        for kind in all_kinds() {
            let mut f = StereoFilter::new(SR);
            let mut l = [0.0f32; 32];
            let mut r = [0.0f32; 32];
            let mut max_abs = 0.0f32;
            for blk in 0..200u32 {
                for i in 0..32 {
                    let t = (blk * 32 + i as u32) as f32 / SR;
                    l[i] = (TAU * 220.0 * t).sin();
                    r[i] = (TAU * 330.0 * t).cos();
                }
                // Slam cutoff 20 Hz <-> 20 kHz every block at 99.5% resonance + 24 dB drive!
                let (c0, c1) = if blk % 2 == 0 { (20.0, 20_000.0) } else { (20_000.0, 20.0) };
                let params = FilterParams {
                    kind,
                    cutoff_hz: [c0, c1],
                    cutoff_r_hz: [c0, c1],
                    res: [0.995, 0.995],
                    drive_db: [24.0, 24.0],
                    mix: [1.0, 1.0],
                    fat: [(blk % 2) as f32, 1.0],
                    gain_db: [0.0; 2],
                    dual_offset_st: [0.0; 2],
                    ..FilterParams::default()
                };
                f.process(&mut l, &mut r, &params);
                for &v in l.iter().chain(&r) {
                    assert!(v.is_finite(), "{kind:?} produced non-finite value {v} on block {blk}");
                    max_abs = max_abs.max(v.abs());
                }
            }
            assert!(max_abs < 20.0, "{kind:?} blew up under extreme modulation: max={max_abs}");
        }
    }

    #[test]
    fn single_channel_matches_the_stereo_run_bit_for_bit() {
        for kind in all_kinds() {
            for os in [false, true] {
                for spread in [false, true] {
                    let p = FilterParams {
                        kind,
                        cutoff_hz: [700.0, 1400.0],
                        cutoff_r_hz: if spread { [1100.0, 2600.0] } else { [700.0, 1400.0] },
                        res: [0.6, 0.8],
                        drive_db: [6.0, 9.0],
                        mix: [0.9, 1.0],
                        fat: [0.3, 0.6],
                        gain_db: [0.0; 2],
                        dual_offset_st: [0.0; 2],
                        ..FilterParams::default()
                    };
                    let input = |i: usize, c: f32| (TAU * (110.0 + c) * i as f32 / SR).sin() * 0.8;
                    let (mut both, mut left, mut right) =
                        (StereoFilter::new(SR), StereoFilter::new(SR), StereoFilter::new(SR));
                    for b in 0..24 {
                        let blk = |c: f32| -> Vec<f32> { (0..32).map(|i| input(b * 32 + i, c)).collect() };
                        let (mut bl, mut br) = (blk(0.0), blk(37.0));
                        both.process_os(&mut bl, &mut br, &p, os);
                        let (mut ll, mut lr) = (blk(0.0), blk(37.0));
                        left.process_os_ch(&mut ll, &mut lr, &p, os, Channels::Left);
                        let (mut rl, mut rr) = (blk(0.0), blk(37.0));
                        right.process_os_ch(&mut rl, &mut rr, &p, os, Channels::Right);
                        let same = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
                        assert!(same(&ll, &bl), "{kind:?} os={os} spread={spread}: left differs");
                        assert!(same(&rr, &br), "{kind:?} os={os} spread={spread}: right differs");
                        assert!(same(&lr, &blk(37.0)) && same(&rl, &blk(0.0)), "{kind:?}: skipped channel touched");
                    }
                }
            }
        }
    }

    #[test]
    fn dual_pairs_shape_the_band_between_the_cutoffs() {
        let dual = |pair: u32| FilterType::from_index(17).with_pair(pair);
        let g = |pair: u32, hz: f32, off: f32| sine_gain_full(dual(pair), 2000.0, 0.0, hz, 1.0, 0.0, off);
        // LH: low-pass at 2 kHz into a high-pass two octaves lower = band 500 Hz … 2 kHz.
        assert!(g(0, 1000.0, -24.0) > 0.5, "LH mid {}", g(0, 1000.0, -24.0));
        assert!(g(0, 60.0, -24.0) < 0.03, "LH low {}", g(0, 60.0, -24.0));
        assert!(g(0, 16_000.0, -24.0) < 0.1, "LH high {}", g(0, 16_000.0, -24.0));
        // LH with cutoff 2 above cutoff 1 leaves almost nothing.
        assert!(g(0, 2000.0, 24.0) < 0.1);
        // NN at offset 0: a deep notch at the cutoff, flat far away.
        assert!(g(11, 2000.0, 0.0) < 0.02, "NN notch {}", g(11, 2000.0, 0.0));
        assert!(g(11, 100.0, 0.0) > 0.9);
        // HB: high-pass at 2 kHz into a band at 8 kHz: the band sits on stage 2's cutoff.
        assert!(g(4, 8000.0, 24.0) > g(4, 2000.0, 24.0) * 1.5);
        // The pair index picks distinct responses.
        let resp: Vec<f32> = (0..12).map(|p| g(p, 700.0, 12.0)).collect();
        for a in 0..12 {
            for b in a + 1..12 {
                assert!((resp[a] - resp[b]).abs() > 1e-4 || a == b, "pairs {a}/{b} identical");
            }
        }
    }

    #[test]
    fn dual_resonance_stays_near_a_single_svf_when_the_peaks_line_up() {
        let single = sine_gain_amp(FilterType::SvfLp12, 1000.0, 0.95, 1000.0, 0.05);
        for pair in 0..12 {
            let kind = FilterType::from_index(17).with_pair(pair);
            let g = sine_gain_full(kind, 1000.0, 0.95, 1000.0, 0.05, 0.0, 0.0);
            assert!(g < single * 2.2, "pair {pair}: {g} vs single SVF {single}");
        }
    }

    #[test]
    fn dual_pair_change_keeps_the_filter_state() {
        // Same states for every pair: switching LH -> LB mid-note must not restart from silence.
        let mut f = StereoFilter::new(SR);
        let mk = |pair: u32| FilterParams {
            kind: FilterType::from_index(17).with_pair(pair),
            cutoff_hz: [800.0; 2],
            cutoff_r_hz: [800.0; 2],
            res: [0.5; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [-12.0; 2],
            ..FilterParams::default()
        };
        for blk in 0..64 {
            let mut l: Vec<f32> = (0..32).map(|i| (TAU * 500.0 * (blk * 32 + i) as f32 / SR).sin()).collect();
            let mut r = l.clone();
            f.process(&mut l, &mut r, &mk(0));
        }
        let before = f.svf[0][1];
        f.process(&mut [0.0; 1], &mut [0.0; 1], &mk(1));
        assert!(before.ic1eq.abs() + before.ic2eq.abs() > 1e-3);
        assert!(f.svf[0][1].ic1eq.abs() + f.svf[0][1].ic2eq.abs() > 1e-4, "state cleared on pair change");
    }

    #[test]
    fn dual_stays_bounded_under_offset_and_cutoff_modulation() {
        for pair in 0..12 {
            let mut f = StereoFilter::new(SR);
            let kind = FilterType::from_index(17).with_pair(pair);
            let mut peak = 0.0f32;
            for blk in 0..1500usize {
                let t = blk as f32 / 1500.0;
                let off = [-48.0 + 96.0 * t, -48.0 + 96.0 * (t + 1.0 / 1500.0)];
                let cut = if blk % 2 == 0 { [20.0, 20_000.0] } else { [20_000.0, 20.0] };
                let p = FilterParams {
                    kind,
                    cutoff_hz: cut,
                    cutoff_r_hz: [cut[1], cut[0]],
                    res: [0.995; 2],
                    drive_db: [0.0; 2],
                    mix: [1.0; 2],
                    fat: [0.0; 2],
                    gain_db: [0.0; 2],
                    dual_offset_st: off,
                    ..FilterParams::default()
                };
                let mut l: Vec<f32> = (0..32).map(|i| 0.3 * (TAU * 220.0 * (blk * 32 + i) as f32 / SR).sin()).collect();
                let mut r = l.clone();
                f.process(&mut l, &mut r, &p);
                for v in l.iter().chain(&r) {
                    assert!(v.is_finite(), "pair {pair}: non-finite");
                    peak = peak.max(v.abs());
                }
            }
            assert!(peak < 50.0, "pair {pair}: peak {peak}");
        }
    }

    /// Every registry type plus every slope variant.
    fn all_kinds() -> Vec<FilterType> {
        let mut v = Vec::new();
        for idx in 0..18u32 {
            for slope in 0..5u32 {
                for pair in 0..12u32 {
                    let k = FilterType::from_index(idx).with_slope(FilterSlope::from_index(slope)).with_pair(pair);
                    if !v.contains(&k) {
                        v.push(k);
                    }
                }
            }
        }
        assert_eq!(v.len(), 39);
        v
    }

    #[test]
    fn slopes_fall_off_at_their_rate() {
        // Gain two and three octaves above (LP) or below (HP) the cutoff, resonance 0.
        let db = |g: f32| 20.0 * g.max(1e-9).log10();
        for (base, above) in [(FilterType::LadderLp, true), (FilterType::SvfLp12, true), (FilterType::SvfHp12, false)] {
            for (slope, want) in [(1u32, 6.0f32), (2, 12.0), (3, 18.0), (4, 24.0)] {
                let kind = base.with_slope(FilterSlope::from_index(slope));
                let (f2, f3) = if above { (4000.0, 8000.0) } else { (250.0, 125.0) };
                let per_oct = db(sine_gain(kind, 1000.0, 0.0, f2)) - db(sine_gain(kind, 1000.0, 0.0, f3));
                assert!((per_oct - want).abs() < 3.0, "{kind:?}: {per_oct:.1} dB/oct, want {want}");
                // Passband stays near unity.
                let pass = db(sine_gain(kind, 1000.0, 0.0, if above { 60.0 } else { 16_000.0 }));
                assert!(pass.abs() < 1.5, "{kind:?}: passband {pass:.1} dB");
            }
        }
        // Native is the type itself.
        assert_eq!(FilterType::SvfLp24.with_slope(FilterSlope::Native), FilterType::SvfLp24);
        assert_eq!(FilterType::CombPos.with_slope(FilterSlope::Db6), FilterType::CombPos);
        // 24 dB band-pass has steeper skirts than 12 dB.
        let bp12 = sine_gain(FilterType::SvfBp12, 1000.0, 0.3, 4000.0);
        let bp24 = sine_gain(FilterType::SvfBp24, 1000.0, 0.3, 4000.0);
        assert!(bp24 < bp12 * 0.5, "bp12 {bp12} bp24 {bp24}");
    }

    #[test]
    fn slope_variants_keep_their_level_at_the_cutoff() {
        let db = |g: f32| 20.0 * g.max(1e-9).log10();
        // Resonant ladder taps ring about as loud as the full 4-pole ladder.
        let full = db(sine_gain(FilterType::LadderLp, 1000.0, 0.85, 1000.0));
        for kind in [FilterType::LadderLp6, FilterType::LadderLp12, FilterType::LadderLp18] {
            let d = db(sine_gain(kind, 1000.0, 0.85, 1000.0)) - full;
            assert!(d.abs() < 3.0, "{kind:?}: {d:.1} dB vs LadderLp at resonance");
        }
        // 18 dB LP/HP sit near -6 dB at the cutoff with no resonance, like 12/24.
        for kind in [FilterType::SvfLp18, FilterType::SvfHp18] {
            let d = db(sine_gain(kind, 1000.0, 0.0, 1000.0));
            assert!((-8.0..-4.0).contains(&d), "{kind:?}: {d:.1} dB at the cutoff");
        }
        // Peak 24 is flat at the centre with no resonance, like Peak 12.
        let d = db(sine_gain(FilterType::SvfPeak24, 1000.0, 0.0, 1000.0));
        assert!(d.abs() < 1.5, "SvfPeak24: {d:.1} dB at the centre");
    }

    /// Steady-state output of a sine through `kind` with the given resonance and FAT.
    fn run_fat(kind: FilterType, res: f32, fat: f32, hz: f32, amp: f32) -> Vec<f32> {
        run_fat_at(kind, res, fat, hz, hz, amp)
    }

    /// Same, with the sine at `sig_hz` and the cutoff at `hz`.
    fn run_fat_at(kind: FilterType, res: f32, fat: f32, hz: f32, sig_hz: f32, amp: f32) -> Vec<f32> {
        let mut f = StereoFilter::new(SR);
        let n = 8192;
        let mut l: Vec<f32> = (0..n).map(|i| (TAU * sig_hz * i as f32 / SR).sin() * amp).collect();
        let mut r = l.clone();
        let p = FilterParams {
            kind,
            cutoff_hz: [hz; 2],
            cutoff_r_hz: [hz; 2],
            res: [res; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [fat; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [0.0; 2],
            ..FilterParams::default()
        };
        for (cl, cr) in l.chunks_mut(32).zip(r.chunks_mut(32)) {
            f.process(cl, cr, &p);
        }
        l.split_off(4096)
    }

    #[test]
    fn fat_tames_resonance_and_adds_harmonics() {
        // Whole cycles in the 4096-sample analysis window (no leakage in the harmonic measure).
        const HZ: f32 = SR * 44.0 / 4096.0;
        let peak = |v: &[f32]| v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        // Energy left after removing the best-fit fundamental = harmonics.
        let residual = |v: &[f32], hz: f32| {
            let (mut c, mut s2, mut e) = (0.0f64, 0.0f64, 0.0f64);
            for (i, &x) in v.iter().enumerate() {
                let ph = std::f64::consts::TAU * hz as f64 * (i + 4096) as f64 / SR as f64;
                c += x as f64 * ph.cos();
                s2 += x as f64 * ph.sin();
                e += x as f64 * x as f64;
            }
            let n = v.len() as f64;
            let (c, s2, e) = (2.0 * c / n, 2.0 * s2 / n, e / n);
            ((e - 0.5 * (c * c + s2 * s2)).max(0.0) / e.max(1e-12)) as f32
        };
        let db = |a: f32, b: f32| 20.0 * (a / b).log10();
        // The resonant peak comes down, by a lot for the SVFs but never collapses.
        for (kind, lo, hi) in [
            (FilterType::LadderLp, -6.0, -0.5),
            (FilterType::SvfLp12, -14.0, -3.0),
            (FilterType::SvfLp24, -14.0, -3.0),
            (FilterType::SvfHp18, -14.0, -3.0),
            (FilterType::SvfBp24, -14.0, -3.0),
        ] {
            let plain = run_fat(kind, 0.9, 0.0, HZ, 0.8);
            let fat = run_fat(kind, 0.9, 1.0, HZ, 0.8);
            assert!(fat.iter().all(|x| x.is_finite()));
            let d = db(peak(&fat), peak(&plain));
            assert!((lo..hi).contains(&d), "{kind:?}: FAT moves the peak by {d:.1} dB");
        }
        // Harmonics reach the output of a high-pass (a low-pass would filter them away again).
        let (plain, fat) =
            (run_fat(FilterType::SvfHp12, 0.7, 0.0, HZ, 0.8), run_fat(FilterType::SvfHp12, 0.7, 1.0, HZ, 0.8));
        let (hp, hf) = (residual(&plain, HZ), residual(&fat, HZ));
        assert!(hf > hp * 4.0 && hf > 1e-4, "harmonics {hp} -> {hf}");
        // Loud bass under a resonant ladder keeps its level (no boost from the bass compensation).
        let bass = |fat: f32| peak(&run_fat_at(FilterType::LadderLp, 0.9, fat, 1000.0, 125.0, 0.8));
        let d = db(bass(1.0), bass(0.0));
        assert!(d.abs() < 1.5, "ladder bass moves {d:.1} dB with FAT");
        // Quiet signals pass almost untouched.
        let (a, b) =
            (run_fat(FilterType::SvfLp12, 0.0, 0.0, 200.0, 0.05), run_fat(FilterType::SvfLp12, 0.0, 1.0, 200.0, 0.05));
        assert!((peak(&a) - peak(&b)).abs() < peak(&a) * 0.05);
    }

    #[test]
    fn slope_switch_within_a_ladder_keeps_the_tail() {
        let mut f = StereoFilter::new(SR);
        let mut p = FilterParams {
            kind: FilterType::LadderLp,
            cutoff_hz: [800.0; 2],
            cutoff_r_hz: [800.0; 2],
            res: [0.9; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [0.0; 2],
            ..FilterParams::default()
        };
        let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
        l[0] = 1.0;
        r[0] = 1.0;
        f.process(&mut l, &mut r, &p);
        p.kind = FilterType::LadderLp12;
        let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
        f.process(&mut l, &mut r, &p);
        assert!(l.iter().any(|x| x.abs() > 1e-4), "ladder tail was cleared on a slope switch");
    }

    #[test]
    fn acid_diode_peaks_on_its_cutoff_rings_without_self_oscillating_and_differs_from_the_ladder() {
        let db = |g: f32| 20.0 * g.max(1e-9).log10();
        assert_eq!(FilterType::from_index(13), FilterType::AcidDiode);
        let gain = |res: f32, hz: f32| db(sine_gain(FilterType::AcidDiode, 1000.0, res, hz));
        let small = |kind: FilterType, res: f32, hz: f32| db(sine_gain_amp(kind, 1000.0, res, hz, 0.05));
        // Passband at res 0: unity at DC, but the chain's lowest pole sits at ~0.12x the stage
        // cutoff, so 50 Hz is already ~1 dB down; 4 poles far above the cutoff.
        let pass = gain(0.0, 50.0);
        assert!((-7.0..-4.0).contains(&pass), "passband {pass:.1} dB (-5 dB output trim)");
        let per_oct = gain(0.0, 4000.0) - gain(0.0, 8000.0);
        assert!((per_oct - 24.0).abs() < 4.0, "{per_oct:.1} dB/oct");
        // At high resonance the (small-signal) peak sits on the cutoff within a semitone; loud
        // input squashes it through the per-stage saturation.
        let acid = |hz: f32| small(FilterType::AcidDiode, 0.95, hz);
        let peak_hz =
            (0..=30).map(|i| 800.0 * 2f32.powf(i as f32 / 96.0)).max_by(|a, b| acid(*a).total_cmp(&acid(*b))).unwrap();
        assert!((peak_hz / 1000.0).log2().abs() < 1.0 / 12.0, "peak at {peak_hz:.0} Hz");
        // Measures different from the transistor ladder: at res 0 the coupled stages roll off
        // well below the cutoff (darker, 303-like). The peak is not lower any more: the bass
        // make-up keeps the passband level, so the resonance stands ~17 dB above it.
        let ladder = |res: f32, hz: f32| db(sine_gain(FilterType::LadderLp, 1000.0, res, hz));
        let knee = ladder(0.0, 1000.0) - gain(0.0, 1000.0);
        let peak = small(FilterType::LadderLp, 0.9, 1000.0) - small(FilterType::AcidDiode, 0.9, 1000.0);
        eprintln!("acid vs ladder: {knee:.1} dB darker at the cutoff, peak {peak:.1} dB lower (negative = higher)");
        assert!(knee > 6.0, "acid not darker than the ladder at res 0 ({knee:.1} dB)");
        assert!(peak.is_finite(), "peak difference {peak}");
        // A kick at max resonance rings and then dies away (no self-oscillation).
        let mut f = StereoFilter::new(SR);
        let p = FilterParams {
            kind: FilterType::AcidDiode,
            cutoff_hz: [440.0; 2],
            cutoff_r_hz: [440.0; 2],
            res: [1.0; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [0.0; 2],
            ..FilterParams::default()
        };
        let mut early = 0.0f32;
        let mut late = 0.0f32;
        for blk in 0..3000 {
            let mut l = [0.0f32; 32];
            if blk == 0 {
                l[0] = 1.0;
            }
            let mut r = l;
            f.process(&mut l, &mut r, &p);
            let pk = l.iter().fold(0.0f32, |a, v| a.max(v.abs()));
            if (10..40).contains(&blk) {
                early = early.max(pk);
            }
            if blk >= 2900 {
                late = late.max(pk);
            }
        }
        eprintln!("acid ring: early {early:.4}, late {late:.2e}");
        assert!(early > 0.01, "no ringing ({early})");
        assert!(late < early * 1e-3, "keeps oscillating: early {early}, late {late}");
    }

    /// Peak of a full-scale 110 Hz saw (after the first 0.2 s) through the filter.
    fn saw_peak(kind: FilterType, cutoff: f32, res: f32) -> f32 {
        let mut f = StereoFilter::new(SR);
        let n = 24_000;
        let mut l: Vec<f32> = (0..n).map(|i| 2.0 * (110.0 * i as f32 / SR).fract() - 1.0).collect();
        let mut r = l.clone();
        let params = FilterParams {
            kind,
            cutoff_hz: [cutoff; 2],
            cutoff_r_hz: [cutoff; 2],
            res: [res; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [0.0; 2],
            ..FilterParams::default()
        };
        let mut i = 0;
        while i < n {
            let k = (n - i).min(32);
            f.process(&mut l[i..i + k], &mut r[i..i + k], &params);
            i += k;
        }
        l[10_000..].iter().fold(0.0f32, |a, v| a.max(v.abs()))
    }

    #[test]
    fn acid_diode_saw_level_stays_close_to_the_old_acid() {
        // Old (pre-#59 rebuild) peaks for the same saw: res 0.5: 0.66/0.75/0.79, res 0.9: 0.66/0.87/0.94.
        for res in [0.5f32, 0.9] {
            for cutoff in [300.0f32, 1000.0, 3000.0] {
                let pk = saw_peak(FilterType::AcidDiode, cutoff, res);
                eprintln!("acid saw peak res {res} cutoff {cutoff:.0}: {pk:.3}");
            }
        }
        let pk = saw_peak(FilterType::AcidDiode, 1000.0, 0.9);
        assert!((0.6..1.3).contains(&pk), "saw peak {pk:.2} at res 0.9 / 1 kHz");
    }

    #[test]
    fn acid_diode_resonance_peak_tracks_the_cutoff() {
        let amp = 0.001;
        for sr in [SR, 44_100.0] {
            for cutoff in [250.0f32, 1000.0, 4000.0, 10_000.0, 15_000.0] {
                let gain = |hz: f32| {
                    let mut f = StereoFilter::new(sr);
                    let n = 4096;
                    let mut l: Vec<f32> = (0..n).map(|i| amp * (TAU * hz * i as f32 / sr).sin()).collect();
                    let mut r = l.clone();
                    let params = FilterParams {
                        kind: FilterType::AcidDiode,
                        cutoff_hz: [cutoff; 2],
                        cutoff_r_hz: [cutoff; 2],
                        res: [0.95; 2],
                        drive_db: [0.0; 2],
                        mix: [1.0; 2],
                        fat: [0.0; 2],
                        gain_db: [0.0; 2],
                        dual_offset_st: [0.0; 2],
                        ..FilterParams::default()
                    };
                    let mut i = 0;
                    while i < n {
                        let k = (n - i).min(32);
                        f.process(&mut l[i..i + k], &mut r[i..i + k], &params);
                        i += k;
                    }
                    l[2048..].iter().fold(0.0f32, |a, v| a.max(v.abs()))
                };
                let peak_hz = (-24..=24)
                    .map(|i| cutoff * 2f32.powf(i as f32 / 96.0))
                    .max_by(|a, b| gain(*a).total_cmp(&gain(*b)))
                    .unwrap();
                let semis = 12.0 * (peak_hz / cutoff).log2();
                eprintln!("acid peak at {sr:.0} Hz cutoff {cutoff:.0} Hz: {peak_hz:.0} Hz ({semis:+.2} st)");
                assert!(semis.abs() < 1.0, "peak {semis:+.2} st off the {cutoff} Hz cutoff at {sr} Hz");
            }
        }
    }

    #[test]
    fn acid_diode_saturates_per_stage_but_is_linear_for_small_signals() {
        let db = |g: f32| 20.0 * g.max(1e-9).log10();
        let at = |amp: f32| db(sine_gain_amp(FilterType::AcidDiode, 1000.0, 0.9, 1000.0, amp));
        let (lin, small, loud) = (at(0.001), at(0.0316), at(1.0));
        eprintln!("acid res 0.9 peak: linear {lin:.2} dB, -30 dBFS {small:.2} dB, 0 dBFS {loud:.2} dB");
        assert!((small - lin).abs() < 0.5, "-30 dBFS differs from linear by {:.2} dB", small - lin);
        assert!(small - loud >= 3.0, "0 dBFS peak only {:.2} dB below -30 dBFS", small - loud);
    }

    #[test]
    fn acid_diode_keeps_its_bass_with_resonance() {
        let db = |g: f32| 20.0 * g.max(1e-9).log10();
        let at = |res: f32| db(sine_gain_amp(FilterType::AcidDiode, 1000.0, res, 50.0, 0.01));
        let (dry, res) = (at(0.0), at(0.9));
        eprintln!("acid 50 Hz gain: res 0 {dry:.2} dB, res 0.9 {res:.2} dB");
        assert!((res - dry).abs() < 3.0, "50 Hz moves {:.2} dB with resonance", res - dry);
        // Subsonic content must not be boosted by the make-up (no feedback below the feedback
        // high-pass corner): DC is the same at res 0.995 as at res 0.
        let dc = |res: f32| {
            let mut f = StereoFilter::new(SR);
            let p = FilterParams {
                kind: FilterType::AcidDiode,
                cutoff_hz: [1000.0; 2],
                cutoff_r_hz: [1000.0; 2],
                res: [res; 2],
                drive_db: [0.0; 2],
                mix: [1.0; 2],
                fat: [0.0; 2],
                gain_db: [0.0; 2],
                dual_offset_st: [0.0; 2],
                ..FilterParams::default()
            };
            let mut last = 0.0;
            for _ in 0..(2 * SR as usize / 32) {
                let (mut l, mut r) = ([0.01f32; 32], [0.01f32; 32]);
                f.process(&mut l, &mut r, &p);
                last = l[31];
            }
            db(last / 0.01)
        };
        let (dc0, dc1) = (dc(0.0), dc(0.995));
        eprintln!("acid DC gain: res 0 {dc0:.2} dB, res 0.995 {dc1:.2} dB");
        assert!((dc1 - dc0).abs() < 1.0, "DC moves {:.2} dB with resonance", dc1 - dc0);
    }

    #[test]
    fn acid_diode_recovers_from_a_loud_burst() {
        let mut f = StereoFilter::new(SR);
        let p = FilterParams {
            kind: FilterType::AcidDiode,
            cutoff_hz: [1000.0; 2],
            cutoff_r_hz: [1000.0; 2],
            res: [0.995; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [0.0; 2],
            ..FilterParams::default()
        };
        let burst = (0.5 * SR) as usize;
        let total = (1.75 * SR) as usize;
        let mut tail = Vec::new();
        let mut i = 0;
        while i < total {
            let mut l: Vec<f32> = (0..32)
                .map(|j| if i + j < burst { 10.0 * (2.0 * (110.0 * (i + j) as f32 / SR).fract() - 1.0) } else { 0.0 })
                .collect();
            let mut r = l.clone();
            f.process(&mut l, &mut r, &p);
            if i >= burst + SR as usize {
                tail.extend_from_slice(&l);
            }
            i += 32;
        }
        let mean = tail.iter().sum::<f32>() / tail.len() as f32;
        let peak = tail.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        eprintln!("acid after +20 dBFS burst, 1 s later: mean {mean:.2e}, peak {peak:.2e}");
        assert!(mean.abs() < 1e-3 && peak < 1e-3, "tail mean {mean:.2e} peak {peak:.2e}");
    }

    #[test]
    fn moog_is_a_24db_lowpass_that_self_oscillates_in_tune() {
        let db = |g: f32| 20.0 * g.max(1e-9).log10();
        assert_eq!(FilterType::from_index(12), FilterType::Moog);
        assert_eq!(FilterType::Moog.with_slope(FilterSlope::Db6), FilterType::Moog);
        // Passband at res 0: +3 dB (`MOOG_TRIM`) at every level (unity-gain saturating stages); ~24 dB/oct
        // above the cutoff.
        let pass = db(sine_gain(FilterType::Moog, 1000.0, 0.0, 100.0));
        assert!((2.0..4.0).contains(&pass), "passband {pass:.1} dB (+3 dB trim)");
        let per_oct =
            db(sine_gain(FilterType::Moog, 1000.0, 0.0, 4000.0)) - db(sine_gain(FilterType::Moog, 1000.0, 0.0, 8000.0));
        assert!((per_oct - 24.0).abs() < 4.0, "{per_oct:.1} dB/oct");
        // Classic Moog: the passband drops as resonance rises (measured below self-oscillation,
        // which starts around res 0.8).
        let pass_res = db(sine_gain(FilterType::Moog, 1000.0, 0.5, 100.0));
        assert!(pass_res < pass - 3.0, "passband at res 0.5: {pass_res:.1} dB");
        // Self-oscillation at 0.995 after a kick sits within 5 cents of the cutoff (`moog_tune`),
        // at 44.1 / 48 / 96 kHz and through the 2x oversampled path.
        for (sr, os) in [(SR, false), (44_100.0, false), (96_000.0, false), (SR, true)] {
            for cut in [55.0f32, 110.0, 220.0, 440.0, 880.0, 1760.0, 3520.0, 7040.0] {
                let mut f = StereoFilter::new(sr);
                let p = FilterParams {
                    kind: FilterType::Moog,
                    cutoff_hz: [cut; 2],
                    cutoff_r_hz: [cut; 2],
                    res: [0.995; 2],
                    drive_db: [0.0; 2],
                    mix: [1.0; 2],
                    fat: [0.0; 2],
                    gain_db: [0.0; 2],
                    dual_offset_st: [0.0; 2],
                    ..FilterParams::default()
                };
                let n = sr as usize;
                let mut out = Vec::with_capacity(n + 32);
                let mut i = 0;
                while i < n {
                    let mut l = [0.0f32; 32];
                    if i == 0 {
                        l[0] = 1.0;
                    }
                    let mut r = l;
                    f.process_os(&mut l, &mut r, &p, os);
                    out.extend_from_slice(&l);
                    i += 32;
                }
                let tail = &out[n / 2..];
                let peak = tail.iter().fold(0.0f32, |a, v| a.max(v.abs()));
                assert!(peak > 0.05, "cut {cut}: no self-oscillation (peak {peak})");
                let ups: Vec<f32> = tail
                    .windows(2)
                    .enumerate()
                    .filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0)
                    .map(|(k, w)| k as f32 + w[0] / (w[0] - w[1]))
                    .collect();
                let hz = (ups.len() - 1) as f32 * sr / (ups[ups.len() - 1] - ups[0]);
                let cents = 1200.0 * (hz / cut).log2();
                eprintln!("moog self-osc {sr} Hz os {os}: cut {cut} Hz -> {hz:.2} Hz ({cents:+.1} ct)");
                assert!(cents.abs() < 5.0, "{sr} Hz os {os}, cut {cut}: oscillates at {hz:.1} Hz ({cents:+.1} ct)");
            }
        }
    }

    fn db(x: f32) -> f32 {
        20.0 * x.log10()
    }

    #[test]
    fn shelves_and_bell_hit_their_gains_and_are_unity_at_0_db() {
        use FilterType::{Bell, HighShelf, LowShelf};
        for kind in [LowShelf, HighShelf, Bell] {
            // 0 dB: every correction term vanishes, so the output is the input, sample for sample.
            let mut f = StereoFilter::new(SR);
            let x: Vec<f32> = (0..256).map(|i| (i as f32 * 0.37).sin() * 0.8).collect();
            let (mut l, mut r) = (x.clone(), x.clone());
            let p = FilterParams {
                kind,
                cutoff_hz: [1000.0; 2],
                cutoff_r_hz: [1000.0; 2],
                res: [0.3; 2],
                drive_db: [0.0; 2],
                mix: [1.0; 2],
                fat: [0.0; 2],
                gain_db: [0.0; 2],
                dual_offset_st: [0.0; 2],
                ..FilterParams::default()
            };
            for (cl, cr) in l.chunks_mut(32).zip(r.chunks_mut(32)) {
                f.process(cl, cr, &p);
            }
            assert_eq!(l, x, "{kind:?} at 0 dB");
        }
        for gain in [-12.0f32, 12.0] {
            // Low shelf: full gain far below the cutoff, unity far above.
            assert!((db(sine_gain_eq(LowShelf, 1000.0, 0.0, 46.875, 0.25, gain)) - gain).abs() < 0.5);
            assert!(db(sine_gain_eq(LowShelf, 1000.0, 0.0, 15_000.0, 0.25, gain)).abs() < 0.5);
            // High shelf: the mirror image.
            assert!((db(sine_gain_eq(HighShelf, 1000.0, 0.0, 15_000.0, 0.25, gain)) - gain).abs() < 0.7);
            assert!(db(sine_gain_eq(HighShelf, 1000.0, 0.0, 46.875, 0.25, gain)).abs() < 0.5);
            // Bell: full gain at the centre, unity far away (test tones fit the window exactly).
            assert!((db(sine_gain_eq(Bell, 1000.0, 0.3, 1000.0, 0.25, gain)) - gain).abs() < 0.5);
            assert!(db(sine_gain_eq(Bell, 1000.0, 0.3, 46.875, 0.25, gain)).abs() < 0.5);
        }
    }

    #[test]
    fn shelf_gain_sweeps_are_continuous_and_stable_under_cutoff_modulation() {
        use FilterType::{Bell, HighShelf, LowShelf};
        for kind in [LowShelf, HighShelf, Bell] {
            let mut f = StereoFilter::new(SR);
            let mut prev = 0.0f32;
            let mut max_step = 0.0f32;
            for blk in 0..1500usize {
                let t = blk as f32 / 1500.0;
                // Gain sweeps -24 → +24 dB; cutoff jumps over the whole range every block.
                let g = [-24.0 + 48.0 * t, -24.0 + 48.0 * (t + 1.0 / 1500.0)];
                let cut = if blk % 2 == 0 { [20.0, 20_000.0] } else { [20_000.0, 20.0] };
                let p = FilterParams {
                    kind,
                    cutoff_hz: cut,
                    cutoff_r_hz: cut,
                    res: [0.99; 2],
                    drive_db: [0.0; 2],
                    mix: [1.0; 2],
                    fat: [0.0; 2],
                    gain_db: g,
                    dual_offset_st: [0.0; 2],
                    ..FilterParams::default()
                };
                let mut l: Vec<f32> = (0..32).map(|i| 0.3 * (TAU * 220.0 * (blk * 32 + i) as f32 / SR).sin()).collect();
                let mut r = l.clone();
                f.process(&mut l, &mut r, &p);
                for &v in &l {
                    assert!(v.is_finite() && v.abs() < 50.0, "{kind:?} blew up: {v}");
                }
            }
            // Fixed cutoff: a slow gain sweep has no jumps.
            let mut f = StereoFilter::new(SR);
            for blk in 0..1500usize {
                let t = blk as f32 / 1500.0;
                let g = [-24.0 + 48.0 * t, -24.0 + 48.0 * (t + 1.0 / 1500.0)];
                let p = FilterParams {
                    kind,
                    cutoff_hz: [300.0; 2],
                    cutoff_r_hz: [300.0; 2],
                    res: [0.3; 2],
                    drive_db: [0.0; 2],
                    mix: [1.0; 2],
                    fat: [0.0; 2],
                    gain_db: g,
                    dual_offset_st: [0.0; 2],
                    ..FilterParams::default()
                };
                let mut l: Vec<f32> = (0..32).map(|i| 0.1 * (TAU * 100.0 * (blk * 32 + i) as f32 / SR).sin()).collect();
                let mut r = l.clone();
                f.process(&mut l, &mut r, &p);
                for &v in &l {
                    if blk > 0 {
                        max_step = max_step.max((v - prev).abs());
                    }
                    prev = v;
                }
            }
            // 100 Hz at ≤ +24 dB (×16 · 0.1) moves ≤ 0.021 per sample.
            assert!(max_step < 0.03, "{kind:?}: largest step {max_step}");
        }
    }

    #[test]
    fn extended_filters_clean_mode_and_level_stay_bounded_and_distinct() {
        for ext_idx in 1..=23u32 {
            let ext = FilterExtType::from_index(ext_idx);
            let kind = ext.resolve(FilterType::LadderLp);
            let mut f = StereoFilter::new(SR);
            let p = FilterParams {
                kind,
                cutoff_hz: [650.0, 2400.0],
                cutoff_r_hz: [700.0, 2600.0],
                res: [0.75, 0.85],
                drive_db: [6.0; 2],
                mix: [1.0; 2],
                fat: [0.2; 2],
                gain_db: [0.0; 2],
                dual_offset_st: [7.0; 2],
                morph: [0.2, 0.8],
                clean: false,
                level_db: [0.0; 2],
                stage_sat: [0.0; 2],
            };
            let mut peak = 0.0f32;
            for blk in 0..32usize {
                let mut l: Vec<f32> = (0..32).map(|i| 0.4 * (TAU * 130.0 * (blk * 32 + i) as f32 / SR).sin()).collect();
                let mut r = l.clone();
                f.process_os(&mut l, &mut r, &p, true);
                for &v in l.iter().chain(&r) {
                    assert!(v.is_finite() && v.abs() < 25.0, "{kind:?} blew up: {v}");
                    peak = peak.max(v.abs());
                }
            }
            assert!(peak > 1e-3, "{kind:?} produced silence");
        }

        // Clean mode keeps a hot input linear on LadderLp vs non-clean saturation.
        let run_clean = |clean: bool| -> f32 {
            let mut f = StereoFilter::new(SR);
            let p = FilterParams {
                kind: FilterType::LadderLp,
                cutoff_hz: [2000.0; 2],
                cutoff_r_hz: [2000.0; 2],
                res: [0.0; 2],
                drive_db: [0.0; 2],
                mix: [1.0; 2],
                clean,
                level_db: [-6.0; 2],
                ..FilterParams::default()
            };
            let mut l: Vec<f32> = (0..256).map(|i| 0.9 * (TAU * 200.0 * i as f32 / SR).sin()).collect();
            let mut r = l.clone();
            f.process(&mut l, &mut r, &p);
            l[200..].iter().fold(0.0f32, |m, &v| m.max(v.abs()))
        };
        let p_normal = run_clean(false);
        let p_clean = run_clean(true);
        assert!(p_clean > p_normal * 0.95 && p_clean < 0.6, "clean={p_clean}, normal={p_normal}");

        // MgDirty zero-input must emit exact silence (zero DC offset) across morph values.
        let mut f_dirty = StereoFilter::new(SR);
        let p_dirty = FilterParams {
            kind: FilterType::MgDirty,
            cutoff_hz: [800.0; 2],
            cutoff_r_hz: [800.0; 2],
            res: [0.85; 2],
            morph: [1.0; 2],
            mix: [1.0; 2],
            ..FilterParams::default()
        };
        for _ in 0..16 {
            let (mut l, mut r) = (vec![0.0f32; 32], vec![0.0f32; 32]);
            f_dirty.process(&mut l, &mut r, &p_dirty);
            assert!(l.iter().chain(&r).all(|v| v.abs() < 1e-7), "MgDirty emitted DC at silence");
        }

        // Extended models 1..=23 survive extreme cutoff modulation, L/R channel parity, and clean toggle without clicks.
        for ext_idx in 1..=23u32 {
            let kind = FilterExtType::from_index(ext_idx).resolve(FilterType::LadderLp);
            let mut f = StereoFilter::new(SR);
            let mut pl = StereoFilter::new(SR);
            let mut pr = StereoFilter::new(SR);
            for blk in 0..24usize {
                let mut l: Vec<f32> =
                    (0..32).map(|i| 0.35 * (TAU * 150.0 * (blk * 32 + i) as f32 / SR).sin()).collect();
                let mut r = l.clone();
                let (mut l_only, mut r_dummy) = (l.clone(), vec![0.0f32; 32]);
                let (mut l_dummy, mut r_only) = (vec![0.0f32; 32], r.clone());
                let p = FilterParams {
                    kind,
                    cutoff_hz: [40.0, 18_000.0],
                    cutoff_r_hz: [40.0, 18_000.0],
                    res: [0.85; 2],
                    morph: [0.1, 0.9],
                    clean: blk >= 12,
                    ..FilterParams::default()
                };
                f.process(&mut l, &mut r, &p);
                pl.process_os_ch(&mut l_only, &mut r_dummy, &p, false, Channels::Left);
                pr.process_os_ch(&mut l_dummy, &mut r_only, &p, false, Channels::Right);
                assert_eq!(l, l_only, "{kind:?} Left channel mismatch");
                assert_eq!(r, r_only, "{kind:?} Right channel mismatch");
                assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 32.0));
            }
        }
    }
    /// Ladder run with explicit stage saturation, drive and resonance; returns the settled tail.
    fn run_stage(sat: f32, res: f32, drive_db: f32, hz: f32, sig_hz: f32, amp: f32) -> Vec<f32> {
        let mut f = StereoFilter::new(SR);
        let n = 8192;
        let mut l: Vec<f32> = (0..n).map(|i| (TAU * sig_hz * i as f32 / SR).sin() * amp).collect();
        let mut r = l.clone();
        let p = FilterParams {
            kind: FilterType::LadderLp,
            cutoff_hz: [hz; 2],
            cutoff_r_hz: [hz; 2],
            res: [res; 2],
            drive_db: [drive_db; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [0.0; 2],
            stage_sat: [sat; 2],
            ..FilterParams::default()
        };
        for (cl, cr) in l.chunks_mut(32).zip(r.chunks_mut(32)) {
            f.process(cl, cr, &p);
        }
        l.split_off(4096)
    }

    #[test]
    fn stage_saturation_is_off_by_default_and_tames_loud_signals() {
        let peak = |v: &[f32]| v.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let off = run_stage(0.0, 0.3, 0.0, 1000.0, 300.0, 0.9);
        let plain = run_fat_at(FilterType::LadderLp, 0.3, 0.0, 1000.0, 300.0, 0.9);
        assert_eq!(off, plain, "stage_sat 0 must be bit-identical");
        // Loud input into a driven ladder compresses; a quiet one barely changes.
        let loud_off = peak(&run_stage(0.0, 0.3, 12.0, 1000.0, 300.0, 0.9));
        let loud_on = peak(&run_stage(1.0, 0.3, 12.0, 1000.0, 300.0, 0.9));
        assert!(loud_on < loud_off * 0.9, "loud: {loud_on} vs {loud_off}");
        let quiet_off = peak(&run_stage(0.0, 0.3, 0.0, 1000.0, 300.0, 0.01));
        let quiet_on = peak(&run_stage(1.0, 0.3, 0.0, 1000.0, 300.0, 0.01));
        assert!((quiet_on / quiet_off - 1.0).abs() < 0.02, "quiet: {quiet_on} vs {quiet_off}");
    }

    #[test]
    fn stage_saturation_is_stable_under_cutoff_jumps_at_max_resonance() {
        let mut f = StereoFilter::new(SR);
        for blk in 0..1500usize {
            let cut = if blk % 2 == 0 { [20.0, 20_000.0] } else { [20_000.0, 20.0] };
            let p = FilterParams {
                kind: FilterType::LadderLp,
                cutoff_hz: cut,
                cutoff_r_hz: cut,
                res: [1.0; 2],
                drive_db: [24.0; 2],
                mix: [1.0; 2],
                fat: [0.0; 2],
                gain_db: [0.0; 2],
                dual_offset_st: [0.0; 2],
                stage_sat: [1.0; 2],
                ..FilterParams::default()
            };
            let mut l: Vec<f32> = (0..32).map(|i| 0.8 * (TAU * 220.0 * (blk * 32 + i) as f32 / SR).sin()).collect();
            let mut r = l.clone();
            f.process(&mut l, &mut r, &p);
            for &v in &l {
                assert!(v.is_finite() && v.abs() < 50.0, "blew up: {v}");
            }
        }
    }

    #[test]
    fn stage_saturation_keeps_self_oscillation_pitch() {
        // Kick a max-resonance ladder with an impulse and count zero crossings of the ring.
        let mut f = StereoFilter::new(SR);
        let hz = 500.0;
        let p = FilterParams {
            kind: FilterType::LadderLp,
            cutoff_hz: [hz; 2],
            cutoff_r_hz: [hz; 2],
            res: [1.0; 2],
            drive_db: [0.0; 2],
            mix: [1.0; 2],
            fat: [0.0; 2],
            gain_db: [0.0; 2],
            dual_offset_st: [0.0; 2],
            stage_sat: [1.0; 2],
            ..FilterParams::default()
        };
        let mut out = Vec::new();
        for blk in 0..400usize {
            let mut l = vec![0.0f32; 32];
            if blk == 0 {
                l[0] = 1.0;
            }
            let mut r = l.clone();
            f.process(&mut l, &mut r, &p);
            out.extend_from_slice(&l);
        }
        assert!(out.iter().all(|x| x.is_finite()));
        let tail = &out[out.len() / 2..];
        assert!(tail.iter().fold(0.0f32, |m, x| m.max(x.abs())) > 1e-3, "ladder must keep ringing");
        let crossings = tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        let measured = crossings as f32 * SR / tail.len() as f32;
        let cents = 1200.0 * (measured / hz).log2().abs();
        assert!(cents < 50.0, "self-oscillation at {measured:.1} Hz ({cents:.1} ct off)");
    }
}

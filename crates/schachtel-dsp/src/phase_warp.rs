//! Real-time phase-domain wavetable warp modes (M5c): two chainable warp slots per wavetable
//! oscillator running inside the phase→table lookup with mipmap band-limiting from the warp's
//! effective frequency slope.
//!
//! All functions are branch-light, allocation-free, `Copy`, and identity (`u -> u`) when
//! `mode == Off` or `amount == 0.0`.

/// Number of control points in the drawable [`PhaseWarpMode::Remap`] phase LUT (`0..=16`).
pub const REMAP_POINTS: usize = 17;

/// Phase-domain wavetable warp mode (`oscN_warp{1,2}_mode` registry enum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PhaseWarpMode {
    /// Bypass: bit-identical to unwarped lookup.
    #[default]
    Off = 0,
    /// Hard-sync style phase multiplication (`1×..8×` wrapped to `[0, 1)`).
    Sync = 1,
    /// Asymmetric phase bend toward cycle end (`u^k`, `k >= 1`).
    BendPlus = 2,
    /// Asymmetric phase bend toward cycle start (`1 - (1 - u)^k`).
    BendMinus = 3,
    /// Symmetric phase bend around cycle center (`0.5`).
    BendBi = 4,
    /// Phase mirror / triangle fold (`1×..4×`).
    Mirror = 5,
    /// Pulse-width phase compression/expansion around split point `d`.
    Pwm = 6,
    /// Phase quantization (sample-and-hold staircasing of the wavetable frame).
    Quantize = 7,
    /// Polarity flip of the trailing portion of the cycle (with short anti-click ramp).
    Flip = 8,
    /// Drawable 17-point phase remap curve blended by `amount`.
    Remap = 9,
}

impl PhaseWarpMode {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Sync,
            2 => Self::BendPlus,
            3 => Self::BendMinus,
            4 => Self::BendBi,
            5 => Self::Mirror,
            6 => Self::Pwm,
            7 => Self::Quantize,
            8 => Self::Flip,
            9 => Self::Remap,
            _ => Self::Off,
        }
    }
}

/// Extended phase-warp mode (`oscN_warp{1,2}_ext` registry enum). Anything but [`Classic`]
/// replaces the slot's legacy [`PhaseWarpMode`].
///
/// [`Classic`]: PhaseWarpExt::Classic
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PhaseWarpExt {
    /// Use the legacy `warp{n}_mode`.
    #[default]
    Classic,
    /// Phase distortion from the oscillator's own wave: `u' = frac(u + a·0.25·T(u))`.
    PdSelf,
    /// `u' = u + a·u(1-u)`.
    AsymPlus,
    /// `u' = u - a·u(1-u)`.
    AsymMinus,
    /// `u' = u + 2a·u(1-u)(1-2u)`.
    AsymBi,
    /// `clamp(g·x, -1, 1)`, drive gain `g = 1 + 15a` (`1..=16`).
    HardClip,
    /// Rational soft clip, `g = 1 + 15a`, renormalized to peak 1.
    SoftClip,
    /// Asymmetric rational diode clip, `g = 1 + 15a`, renormalized (produces DC).
    Diode,
    /// Biased rational clip (`g = 1 + 15a`, bias `0.3a`) with static bias removed, renormalized (produces DC).
    Tube,
    /// `sin(π/2 · g·x)` fold, drive gain `g = 1 + 7a` (`1..=8`).
    SineFold,
    /// Triangle fold of `g·x` into `[-1, 1]`, drive gain `g = 1 + 7a` (`1..=8`).
    LinearFold,
    /// Blend toward full-wave rectification (`x + a·(|x| - x)`, produces DC).
    Rectify,
    /// Blend toward `x·|x|`.
    ZeroSquare,
    /// Sample-and-hold, `1..=32` samples at the engine sample rate (rate-dependent lo-fi hold).
    Downsample,
    /// Key-tracked one-pole low pass per unison lane.
    LowPass,
    /// Key-tracked one-pole high pass per unison lane (`|y| <= 1` steady-state sinusoid; `< 2` on step transients).
    HighPass,
    /// Driven by another signal (registry index 16..=33; 34..=40 are the PD sources set by `warp*_pdsrc`, see [`PhaseWarpExt::mod_driven`]). The voice
    /// applies it (phase offset or gain around the oscillator); the wavetable kernel treats it as identity.
    ModDriven(u8),
}

impl PhaseWarpExt {
    /// From registry choice index (0 = Classic, 16..=33 = modulator-driven).
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::PdSelf,
            2 => Self::AsymPlus,
            3 => Self::AsymMinus,
            4 => Self::AsymBi,
            5 => Self::HardClip,
            6 => Self::SoftClip,
            7 => Self::Diode,
            8 => Self::Tube,
            9 => Self::SineFold,
            10 => Self::LinearFold,
            11 => Self::Rectify,
            12 => Self::ZeroSquare,
            13 => Self::Downsample,
            14 => Self::LowPass,
            15 => Self::HighPass,
            16..=40 => Self::ModDriven(i as u8),
            _ => Self::Classic,
        }
    }
}

impl PhaseWarpExt {
    /// What a modulator-driven mode does and which signal drives it; `None` for every other mode.
    #[inline]
    pub const fn mod_driven(self) -> Option<(ModWarpKind, ModWarpSrc)> {
        const fn src(k: u8) -> ModWarpSrc {
            match k {
                0 => ModWarpSrc::Sub,
                1 => ModWarpSrc::Noise,
                k => ModWarpSrc::Osc(k - 2),
            }
        }
        let Self::ModDriven(i) = self else { return None };
        Some(match i {
            16..=20 => (ModWarpKind::Pm, src(i - 16)),
            21..=23 => (ModWarpKind::Tz, ModWarpSrc::Osc(i - 21)),
            24..=28 => (ModWarpKind::Am, src(i - 24)),
            29..=33 => (ModWarpKind::Rm, src(i - 29)),
            34..=36 => (ModWarpKind::Pd, ModWarpSrc::Osc(i - 34)),
            37 => (ModWarpKind::Pd, ModWarpSrc::Sub),
            38 => (ModWarpKind::Pd, ModWarpSrc::Noise),
            _ => (ModWarpKind::Pd, ModWarpSrc::Flt(i - 39)),
        })
    }
}

/// Effect of a modulator-driven warp (`a` = slot amount in `[0, 1]`, `m` = modulator sample).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModWarpKind {
    /// "FM": phase modulation, offset `a·I·m` radians (`I` = the FM route index).
    Pm,
    /// "TZ FM": linear through-zero FM, instantaneous frequency `f·(1 + a·I·m)` (may run backwards).
    Tz,
    /// Phase distortion from another signal: phase offset `a·0.25·m` cycles (like [`PhaseWarpExt::PdSelf`]
    /// with `m` in place of the own wave; independent of the FM index).
    Pd,
    /// Unipolar amplitude modulation, gain [`am_gain`].
    Am,
    /// Ring modulation, gain [`rm_gain`].
    Rm,
}

/// Signal driving a modulator-driven warp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModWarpSrc {
    Sub,
    Noise,
    /// Oscillator `0..=2` (its mono output before level and pan).
    Osc(u8),
    /// Output of filter `0..=1` (mono, delayed by one control block).
    Flt(u8),
}

/// Phase offset in radians of a [`ModWarpKind::Pd`] warp at amount 1 and modulator 1: a quarter cycle.
pub const PD_RADIANS: f32 = std::f32::consts::FRAC_PI_2;

impl PhaseWarpExt {
    /// The PD ext mode with its source `pdsrc` (`oscN_warpM_pdsrc` index): the registry ext index
    /// (`1` = own wave) or the internal `34..=40` index of a PD driven by another signal.
    #[inline]
    pub const fn pd_index(ext: u32, pdsrc: u32) -> u32 {
        match (ext, pdsrc) {
            (1, 1..=7) => 33 + pdsrc,
            _ => ext,
        }
    }
}

/// AM warp gain `1 - a·(1 - m)/2` for amount `a` in `[0, 1]`, modulator clamped to `[-1, 1]`: gain in `[1 - a, 1]`.
#[inline]
pub fn am_gain(a: f32, m: f32) -> f32 {
    1.0 - a * 0.5 * (1.0 - m.clamp(-1.0, 1.0))
}

/// RM warp gain `1 - a + a·m` for amount `a` in `[0, 1]`, modulator clamped to `[-1, 1]`: gain in `[-1, 1]`.
#[inline]
pub fn rm_gain(a: f32, m: f32) -> f32 {
    1.0 - a + a * m.clamp(-1.0, 1.0)
}

/// One phase-warp slot (`mode` + `amount` in `[0, 1]`, plus the extended mode that overrides `mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhaseWarpSlot {
    pub mode: PhaseWarpMode,
    pub amount: f32,
    /// Extended mode; anything but `Classic` replaces `mode`.
    pub ext: PhaseWarpExt,
}

impl PhaseWarpSlot {
    /// True when this slot has a non-zero effect.
    #[inline]
    pub fn is_active(self) -> bool {
        if self.ext != PhaseWarpExt::Classic {
            return PreparedExt::new(self).is_active();
        }
        self.mode != PhaseWarpMode::Off && self.amount > 1e-6
    }
}

/// Default 17-point S-curve / wavefold phase remap LUT (`u in [0, 1] -> [0, 1]`).
pub fn default_remap_lut() -> [f32; REMAP_POINTS] {
    let mut lut = [0.0f32; REMAP_POINTS];
    for (i, out) in lut.iter_mut().enumerate() {
        let u = i as f32 / (REMAP_POINTS - 1) as f32;
        // Smooth S-curve fold: compresses extremes, steepens center.
        let s = u * u * (3.0 - 2.0 * u);
        *out = (0.5 * s + 0.5 * (u * 2.0).sin().abs()).clamp(0.0, 1.0);
    }
    lut[0] = 0.0;
    lut[REMAP_POINTS - 1] = 1.0;
    lut
}

/// One phase-warp slot with its amount-dependent constants computed once per block, so the
/// per-sample path does no `powf` or constant math. Identity when the slot is inactive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PreparedWarp {
    mode: PhaseWarpMode,
    /// Clamped amount `[0, 1]`.
    a: f32,
    /// Mode constant: Sync ratio, Bend exponent, Mirror multiplier, PWM split, Quantize steps or
    /// Flip edge.
    c: f32,
}

impl PreparedWarp {
    /// Precompute `slot`'s per-block constants (control rate).
    #[inline]
    pub fn new(slot: PhaseWarpSlot) -> Self {
        let a = slot.amount.clamp(0.0, 1.0);
        if slot.mode == PhaseWarpMode::Off || a <= 1e-6 || slot.ext != PhaseWarpExt::Classic {
            return Self::default();
        }
        let c = match slot.mode {
            PhaseWarpMode::Off | PhaseWarpMode::Remap => 0.0,
            PhaseWarpMode::Sync => 1.0 + 7.0 * a,
            PhaseWarpMode::BendPlus | PhaseWarpMode::BendMinus | PhaseWarpMode::BendBi => 1.0 + 5.0 * a,
            PhaseWarpMode::Mirror => 1.0 + 3.0 * a,
            // Split point moves from 0.5 down to 0.05 as amount goes 0 -> 1.
            PhaseWarpMode::Pwm => (0.5 - 0.45 * a).max(0.05),
            // 256 steps down to 2 steps, smoothly blended with unquantized phase.
            PhaseWarpMode::Quantize => (256.0 * (2.0f32).powf(-7.0 * a)).max(2.0),
            PhaseWarpMode::Flip => 1.0 - a,
        };
        Self { mode: slot.mode, a, c }
    }

    /// True when this slot changes the phase or sign (same test as [`PhaseWarpSlot::is_active`]).
    #[inline]
    pub fn is_active(self) -> bool {
        self.mode != PhaseWarpMode::Off
    }

    /// Apply this slot to normalized phase `u` in `[0, 1)`.
    /// Returns `(warped_u in [0, 1), amplitude_sign_mul)`.
    #[inline(always)]
    pub fn apply(self, u: f32, remap_lut: &[f32; REMAP_POINTS]) -> (f32, f32) {
        let (a, c) = (self.a, self.c);
        match self.mode {
            PhaseWarpMode::Off => (u, 1.0),
            PhaseWarpMode::Sync => {
                let p = u * c;
                (p - p.floor(), 1.0)
            }
            PhaseWarpMode::BendPlus => (u.clamp(0.0, 1.0).powf(c).min(0.999_999), 1.0),
            PhaseWarpMode::BendMinus => ((1.0 - (1.0 - u.clamp(0.0, 1.0)).powf(c)).clamp(0.0, 0.999_999), 1.0),
            PhaseWarpMode::BendBi => {
                let w = if u < 0.5 { 0.5 * (2.0 * u).powf(c) } else { 1.0 - 0.5 * (2.0 * (1.0 - u)).powf(c) };
                (w.clamp(0.0, 0.999_999), 1.0)
            }
            PhaseWarpMode::Mirror => {
                let p = u * c;
                let seg = p.floor() as i32;
                let f = p - seg as f32;
                let w = if seg & 1 == 1 { 1.0 - f } else { f };
                (w.clamp(0.0, 0.999_999), 1.0)
            }
            PhaseWarpMode::Pwm => {
                let d = c;
                let w = if u < d { 0.5 * (u / d) } else { 0.5 + 0.5 * ((u - d) / (1.0 - d)) };
                (w.clamp(0.0, 0.999_999), 1.0)
            }
            PhaseWarpMode::Quantize => {
                let q = (u * c).floor() / c;
                let w = u + (q - u) * a;
                (w.clamp(0.0, 0.999_999), 1.0)
            }
            PhaseWarpMode::Flip => {
                // Invert polarity over the trailing `a` fraction of the cycle, with a 1% linear
                // crossfade at the flip boundary to avoid harsh DC/aliasing spikes.
                let edge = c;
                let width = 0.01;
                let sign = if u <= edge {
                    1.0
                } else if u < edge + width {
                    1.0 - 2.0 * ((u - edge) / width)
                } else {
                    -1.0
                };
                (u, sign)
            }
            PhaseWarpMode::Remap => {
                let pos = (u * (REMAP_POINTS - 1) as f32).clamp(0.0, (REMAP_POINTS - 1) as f32);
                let i0 = (pos.floor() as usize).min(REMAP_POINTS - 2);
                let f = pos - i0 as f32;
                let mapped = remap_lut[i0] + (remap_lut[i0 + 1] - remap_lut[i0]) * f;
                let w = u + (mapped - u) * a;
                (w.clamp(0.0, 0.999_999), 1.0)
            }
        }
    }
}

/// [`PreparedWarp::apply`] over many phases `u` in `[0, 1)`, multiplying each amplitude sign into
/// `sign`. The mode is picked once, so each loop holds only that mode's math.
#[inline]
pub fn apply_block(w: PreparedWarp, u: &mut [f32], sign: &mut [f32], remap_lut: &[f32; REMAP_POINTS]) {
    macro_rules! run {
        ($mode:ident) => {{
            let w = PreparedWarp { mode: PhaseWarpMode::$mode, ..w };
            for (u, sign) in u.iter_mut().zip(sign) {
                let (wu, s) = w.apply(*u, remap_lut);
                *u = wu;
                *sign *= s;
            }
        }};
    }
    match w.mode {
        PhaseWarpMode::Off => {}
        PhaseWarpMode::Sync => run!(Sync),
        PhaseWarpMode::BendPlus => run!(BendPlus),
        PhaseWarpMode::BendMinus => run!(BendMinus),
        PhaseWarpMode::BendBi => run!(BendBi),
        PhaseWarpMode::Mirror => run!(Mirror),
        PhaseWarpMode::Pwm => run!(Pwm),
        PhaseWarpMode::Quantize => run!(Quantize),
        PhaseWarpMode::Flip => run!(Flip),
        PhaseWarpMode::Remap => run!(Remap),
    }
}

/// Apply one phase-warp slot to normalized phase `u` in `[0, 1)`.
/// Returns `(warped_u in [0, 1), amplitude_sign_mul)`. Prepares the slot on every call; per-sample
/// loops use [`PreparedWarp`] instead.
#[inline(always)]
pub fn apply_slot(u: f32, slot: PhaseWarpSlot, remap_lut: &[f32; REMAP_POINTS]) -> (f32, f32) {
    PreparedWarp::new(slot).apply(u, remap_lut)
}

/// Apply two chained prepared warp slots (`w[0]` → `w[1]`) to normalized phase `u` in `[0, 1)`.
/// Returns `(warped_u in [0, 1), amplitude_sign_mul)`.
#[inline(always)]
pub fn apply_phase_warp(u: f32, w: [PreparedWarp; 2], remap_lut: &[f32; REMAP_POINTS]) -> (f32, f32) {
    let (u1, s1) = w[0].apply(u, remap_lut);
    let (u2, s2) = w[1].apply(u1, remap_lut);
    (u2, s1 * s2)
}

/// Peak frequency multiplier (`>= 1.0`) of one warp slot, used to select a band-limited mipmap
/// level from the warped oscillator's effective instantaneous frequency.
#[inline]
pub fn slot_freq_scale(slot: PhaseWarpSlot) -> f32 {
    let a = slot.amount.clamp(0.0, 1.0);
    if slot.ext != PhaseWarpExt::Classic {
        return ext_freq_scale(slot.ext, a);
    }
    if slot.mode == PhaseWarpMode::Off || a <= 1e-6 {
        return 1.0;
    }
    match slot.mode {
        PhaseWarpMode::Off => 1.0,
        PhaseWarpMode::Sync => 1.0 + 7.0 * a,
        PhaseWarpMode::BendPlus | PhaseWarpMode::BendMinus | PhaseWarpMode::BendBi => 1.0 + 5.0 * a,
        PhaseWarpMode::Mirror => 1.0 + 3.0 * a,
        PhaseWarpMode::Pwm => {
            let d = (0.5 - 0.45 * a).max(0.05);
            0.5 / d
        }
        PhaseWarpMode::Quantize => 1.0 + 4.0 * a,
        PhaseWarpMode::Flip => 1.0 + 3.0 * a,
        PhaseWarpMode::Remap => 1.0 + 3.0 * a,
    }
}

/// Peak frequency multiplier (`>= 1.0`) of an extended mode at amount `a` in `[0, 1]`.
#[inline]
fn ext_freq_scale(ext: PhaseWarpExt, a: f32) -> f32 {
    if a <= 1e-6 {
        return 1.0;
    }
    match ext {
        PhaseWarpExt::PdSelf => 1.0 + 3.0 * a,
        PhaseWarpExt::AsymPlus | PhaseWarpExt::AsymMinus => 1.0 + a,
        PhaseWarpExt::AsymBi => 1.0 + 2.0 * a,
        PhaseWarpExt::HardClip
        | PhaseWarpExt::SoftClip
        | PhaseWarpExt::Diode
        | PhaseWarpExt::Tube
        | PhaseWarpExt::SineFold
        | PhaseWarpExt::LinearFold => 1.0 + 7.0 * a,
        PhaseWarpExt::Rectify | PhaseWarpExt::ZeroSquare => 1.0 + 2.0 * a,
        PhaseWarpExt::Classic
        | PhaseWarpExt::Downsample
        | PhaseWarpExt::LowPass
        | PhaseWarpExt::HighPass
        | PhaseWarpExt::ModDriven(_) => 1.0,
    }
}

/// Phase stage of a prepared extended mode (runs before the table tap).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExtPhase {
    /// No phase change (the legacy slot, if any, applies).
    #[default]
    None,
    /// Cubic `u + c1·u(1-u) + c2·u(1-u)(1-2u)`.
    Cubic,
    /// Phase distortion from the table itself.
    PdSelf,
}

/// Amplitude stage of a prepared extended mode (runs on each unison lane after the table tap).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExtAmp {
    /// Pass-through.
    #[default]
    None,
    /// `clamp(g·x, -1, 1)`.
    HardClip,
    /// Renormalized `z/(1+|z|)`.
    SoftClip,
    /// Renormalized asymmetric rational clip.
    Diode,
    /// Renormalized biased rational clip.
    Tube,
    /// Sine fold.
    SineFold,
    /// Triangle fold.
    LinearFold,
    /// Rectifier blend.
    Rectify,
    /// `x·|x|` blend.
    ZeroSquare,
    /// Sample-and-hold, `1..=32` samples at engine sample rate (stateful).
    Downsample,
    /// One-pole low pass (stateful).
    LowPass,
    /// One-pole high pass (stateful; `|y| <= 1` steady-state sinusoid, `< 2` on step transients).
    HighPass,
}

/// `z / (1 + |z|)`, a bounded rational soft saturator in `(-1, 1)`.
#[inline(always)]
fn rational(z: f32) -> f32 {
    z / (1.0 + z.abs())
}

/// Diode curve: soft on positive, softer (half slope) on negative input.
#[inline(always)]
fn diode(z: f32) -> f32 {
    if z >= 0.0 {
        z / (1.0 + z)
    } else {
        0.5 * z / (1.0 - 0.5 * z)
    }
}

/// `sin(π/2 · z)` by a parabolic approximation (error < 0.2 %, peaks exactly ±1), for any finite `z`.
#[inline(always)]
fn sine_fold(z: f32) -> f32 {
    // Wrap `t = z/2` into [-1, 1); then sin(π t) ≈ y + 0.225·(y|y| - y) with y = 4t(1 - |t|).
    let t = 0.5 * z;
    let t = t - 2.0 * ((t + 1.0) * 0.5).floor();
    let y = 4.0 * t * (1.0 - t.abs());
    y + 0.225 * (y * y.abs() - y)
}

/// Triangle fold of `z` into `[-1, 1]` (`0 -> 0`, `1 -> 1`, `2 -> 0`, `3 -> -1`, period 4).
#[inline(always)]
fn linear_fold(z: f32) -> f32 {
    let v = 0.25 * z - 0.25;
    4.0 * (v - v.floor() - 0.5).abs() - 1.0
}

/// An extended slot with its amount-dependent constants computed once per block. Identity when
/// the slot is inactive (`Classic`, amount 0, or a modulator-driven mode until 2A-1b).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreparedExt {
    phase: ExtPhase,
    amp: ExtAmp,
    /// Clamped amount `[0, 1]`.
    a: f32,
    /// Near-zero dry/wet crossfade `min(1, a / 0.05)` so non-identity shapers enter smoothly.
    wet: f32,
    /// Cubic phase coefficients.
    c1: f32,
    c2: f32,
    /// Amp stage: drive gain.
    g: f32,
    /// Tube bias.
    b: f32,
    /// Output renormalization.
    norm: f32,
    /// Downsample hold length in samples.
    hold: u32,
    /// Filter cutoff as a multiple of the lane frequency.
    fc_mul: f32,
}

impl Default for PreparedExt {
    fn default() -> Self {
        Self {
            phase: ExtPhase::None,
            amp: ExtAmp::None,
            a: 0.0,
            wet: 0.0,
            c1: 0.0,
            c2: 0.0,
            g: 1.0,
            b: 0.0,
            norm: 1.0,
            hold: 1,
            fc_mul: 1.0,
        }
    }
}

impl PreparedExt {
    /// Precompute `slot`'s extended-mode constants (control rate).
    pub fn new(slot: PhaseWarpSlot) -> Self {
        let a = slot.amount.clamp(0.0, 1.0);
        if a <= 1e-6 {
            return Self::default();
        }
        let mut e = Self { a, wet: (a * 20.0).min(1.0), ..Self::default() };
        let drive = 1.0 + 15.0 * a;
        match slot.ext {
            PhaseWarpExt::Classic | PhaseWarpExt::ModDriven(_) => return Self::default(),
            PhaseWarpExt::PdSelf => e.phase = ExtPhase::PdSelf,
            PhaseWarpExt::AsymPlus => {
                e.phase = ExtPhase::Cubic;
                e.c1 = a;
            }
            PhaseWarpExt::AsymMinus => {
                e.phase = ExtPhase::Cubic;
                e.c1 = -a;
            }
            PhaseWarpExt::AsymBi => {
                e.phase = ExtPhase::Cubic;
                e.c2 = 2.0 * a;
            }
            PhaseWarpExt::HardClip => {
                e.amp = ExtAmp::HardClip;
                e.g = drive;
            }
            PhaseWarpExt::SoftClip => {
                e.amp = ExtAmp::SoftClip;
                e.g = drive;
                e.norm = 1.0 / rational(drive);
            }
            PhaseWarpExt::Diode => {
                e.amp = ExtAmp::Diode;
                e.g = drive;
                e.norm = 1.0 / diode(drive);
            }
            PhaseWarpExt::Tube => {
                e.amp = ExtAmp::Tube;
                e.g = drive;
                e.b = 0.3 * a;
                let rb = rational(e.b);
                let pos = (rational(drive + e.b) - rb).abs();
                let neg = (rational(e.b - drive) - rb).abs();
                e.norm = 1.0 / pos.max(neg);
            }
            PhaseWarpExt::SineFold => {
                e.amp = ExtAmp::SineFold;
                e.g = 1.0 + 7.0 * a;
            }
            PhaseWarpExt::LinearFold => {
                e.amp = ExtAmp::LinearFold;
                e.g = 1.0 + 7.0 * a;
            }
            PhaseWarpExt::Rectify => e.amp = ExtAmp::Rectify,
            PhaseWarpExt::ZeroSquare => e.amp = ExtAmp::ZeroSquare,
            PhaseWarpExt::Downsample => {
                e.amp = ExtAmp::Downsample;
                e.hold = 1 + (a * 31.0) as u32;
            }
            PhaseWarpExt::LowPass => {
                e.amp = ExtAmp::LowPass;
                e.fc_mul = crate::math::fast_exp2(8.0 * (1.0 - a));
            }
            PhaseWarpExt::HighPass => {
                e.amp = ExtAmp::HighPass;
                e.fc_mul = crate::math::fast_exp2(8.0 * a - 1.0);
            }
        }
        e
    }

    /// True when this slot changes the phase or the amplitude.
    #[inline]
    pub fn is_active(self) -> bool {
        self.phase != ExtPhase::None || self.amp != ExtAmp::None
    }

    /// Phase stage kind.
    #[inline]
    pub fn phase_kind(self) -> ExtPhase {
        self.phase
    }

    /// Amplitude stage kind.
    #[inline]
    pub fn amp_kind(self) -> ExtAmp {
        self.amp
    }

    /// Near-zero dry/wet crossfade in `[0, 1]` (`min(1, a / 0.05)`).
    #[inline]
    pub fn wet(self) -> f32 {
        self.wet
    }

    /// True when this mode introduces DC offset that the synth's osc DC blocker should remove.
    #[inline]
    pub fn has_dc(self) -> bool {
        matches!(self.amp, ExtAmp::Diode | ExtAmp::Tube | ExtAmp::Rectify)
    }

    /// True for the stateful amp stages (Downsample, Low Pass, High Pass).
    #[inline]
    pub fn is_stateful(self) -> bool {
        matches!(self.amp, ExtAmp::Downsample | ExtAmp::LowPass | ExtAmp::HighPass)
    }

    /// Drive gain (`1..=16` for clip/tube/diode, `1..=8` for wavefolds).
    #[inline]
    pub fn drive(self) -> f32 {
        self.g
    }

    /// Downsample hold length in samples (`1..=32`).
    #[inline]
    pub fn hold_len(self) -> u32 {
        self.hold
    }

    /// One-pole coefficient `k` in `(0, 1)` of the filter stages for a lane at `lane_hz` (control rate).
    #[inline]
    pub fn filter_coef(self, lane_hz: f32, sample_rate: f32) -> f32 {
        let fc = (lane_hz * self.fc_mul).clamp(1.0, 0.45 * sample_rate);
        1.0 - crate::math::fast_exp2(-std::f32::consts::TAU * fc / sample_rate * std::f32::consts::LOG2_E)
    }

    /// Cubic phase stage: `u` in `[0, 1)` to `[0, 1)` (monotone for amounts in `[0, 1]`).
    #[inline(always)]
    pub fn warp_cubic(self, u: f32) -> f32 {
        let q = u * (1.0 - u);
        (u + self.c1 * q + self.c2 * q * (1.0 - 2.0 * u)).clamp(0.0, 0.999_999)
    }

    /// Phase-distortion stage; `t` is the table value at `u` (`[-1, 1]`).
    #[inline(always)]
    pub fn warp_pd(self, u: f32, t: f32) -> f32 {
        let x = u + self.a * 0.25 * t;
        (x - x.floor()).clamp(0.0, 0.999_999)
    }

    /// Memoryless amp stage (the stateful stages pass `x` through here; see the engine kernel).
    /// Non-identity shapers crossfade from `x` over `a in [0, 0.05]` via `self.wet`.
    #[inline(always)]
    pub fn amp_pure(self, x: f32) -> f32 {
        let blend = |y: f32| if self.wet < 1.0 { x + self.wet * (y - x) } else { y };
        match self.amp {
            ExtAmp::HardClip => (self.g * x).clamp(-1.0, 1.0),
            ExtAmp::SoftClip => blend(rational(self.g * x) * self.norm),
            ExtAmp::Diode => blend(diode(self.g * x) * self.norm),
            ExtAmp::Tube => blend((rational(self.g * x + self.b) - rational(self.b)) * self.norm),
            ExtAmp::SineFold => blend(sine_fold(self.g * x)),
            ExtAmp::LinearFold => linear_fold(self.g * x),
            ExtAmp::Rectify => x + self.a * (x.abs() - x),
            ExtAmp::ZeroSquare => x + self.a * (x * x.abs() - x),
            ExtAmp::None | ExtAmp::Downsample | ExtAmp::LowPass | ExtAmp::HighPass => x,
        }
    }
}

/// First antiderivative of `clamp(z, -1, 1)` for 1st-order ADAA:
/// `0.5 * z^2` for `|z| <= 1`, `|z| - 0.5` for `|z| > 1`.
#[inline(always)]
pub fn hard_clip_ad(z: f32) -> f32 {
    let az = z.abs();
    if az <= 1.0 {
        0.5 * z * z
    } else {
        az - 0.5
    }
}

/// Combined effective frequency scale for two chained warp slots.
#[inline]
pub fn effective_freq_scale(slot1: PhaseWarpSlot, slot2: PhaseWarpSlot) -> f32 {
    (slot_freq_scale(slot1) * slot_freq_scale(slot2)).min(32.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn mod_driven_map_covers_16_to_33() {
        use ModWarpKind::*;
        use ModWarpSrc::*;
        let m = |i| PhaseWarpExt::from_index(i).mod_driven();
        assert_eq!(m(15), None);
        assert_eq!(m(0), None);
        assert_eq!(m(16), Some((Pm, Sub)));
        assert_eq!(m(17), Some((Pm, Noise)));
        assert_eq!(m(20), Some((Pm, Osc(2))));
        assert_eq!(m(21), Some((Tz, Osc(0))));
        assert_eq!(m(23), Some((Tz, Osc(2))));
        assert_eq!(m(24), Some((Am, Sub)));
        assert_eq!(m(26), Some((Am, Osc(0))));
        assert_eq!(m(29), Some((Rm, Sub)));
        assert_eq!(m(30), Some((Rm, Noise)));
        assert_eq!(m(33), Some((Rm, Osc(2))));
    }

    #[test]
    fn am_rm_gains_are_identity_at_zero_and_bounded() {
        for i in 0..=40 {
            let m = -2.0 + i as f32 * 0.1;
            assert_eq!(am_gain(0.0, m), 1.0);
            assert_eq!(rm_gain(0.0, m), 1.0);
            for a in [0.25f32, 0.5, 1.0] {
                let g = am_gain(a, m);
                assert!((1.0 - a - 1e-6..=1.0 + 1e-6).contains(&g));
                assert!(rm_gain(a, m).abs() <= 1.0 + 1e-6);
            }
        }
        assert_eq!(rm_gain(1.0, 0.3), 0.3);
        assert_eq!(am_gain(1.0, -1.0), 0.0);
    }

    use super::*;

    #[test]
    fn zero_amount_and_off_are_exact_identity() {
        let lut = default_remap_lut();
        for mode_idx in 0..=9 {
            let mode = PhaseWarpMode::from_index(mode_idx);
            let slot = PhaseWarpSlot { mode, amount: 0.0, ..Default::default() };
            assert_eq!(slot_freq_scale(slot), 1.0);
            for i in 0..16 {
                let u = i as f32 / 16.0;
                assert_eq!(apply_slot(u, slot, &lut), (u, 1.0));
            }
        }
    }

    #[test]
    fn prepared_chain_matches_chained_slots() {
        let lut = default_remap_lut();
        for m1 in 0..=9 {
            for m2 in 0..=9 {
                for a in [0.0, 1e-7, 0.13, 0.5, 0.87, 1.0] {
                    let s1 = PhaseWarpSlot { mode: PhaseWarpMode::from_index(m1), amount: a, ..Default::default() };
                    let s2 =
                        PhaseWarpSlot { mode: PhaseWarpMode::from_index(m2), amount: 1.0 - a, ..Default::default() };
                    let w = [PreparedWarp::new(s1), PreparedWarp::new(s2)];
                    assert_eq!(w[0].is_active(), s1.is_active());
                    for i in 0..97 {
                        let u = i as f32 / 97.0;
                        let (u1, g1) = apply_slot(u, s1, &lut);
                        let (u2, g2) = apply_slot(u1, s2, &lut);
                        assert_eq!(apply_phase_warp(u, w, &lut), (u2, g1 * g2), "{m1} {m2} {a} {u}");
                    }
                }
            }
        }
    }

    #[test]
    fn apply_block_matches_apply() {
        let lut = default_remap_lut();
        for mode in 0..10 {
            let w = PreparedWarp::new(PhaseWarpSlot {
                mode: PhaseWarpMode::from_index(mode),
                amount: 0.7,
                ..Default::default()
            });
            let mut u: [f32; 64] = core::array::from_fn(|i| i as f32 / 64.0);
            let mut sign = [-1.0f32; 64];
            apply_block(w, &mut u, &mut sign, &lut);
            for (i, (&u, &sign)) in u.iter().zip(&sign).enumerate() {
                let (want, s) = w.apply(i as f32 / 64.0, &lut);
                assert_eq!((u, sign), (want, -s), "mode {mode} sample {i}");
            }
        }
    }

    #[test]
    fn all_warp_modes_stay_in_unit_range_and_scale_freq() {
        let lut = default_remap_lut();
        for mode_idx in 1..=9 {
            let mode = PhaseWarpMode::from_index(mode_idx);
            let slot = PhaseWarpSlot { mode, amount: 0.65, ..Default::default() };
            assert!(slot_freq_scale(slot) > 1.0, "{mode:?} must scale effective frequency");
            for i in 0..64 {
                let u = i as f32 / 64.0;
                let (w, s) = apply_slot(u, slot, &lut);
                assert!(w.is_finite() && (0.0..1.0).contains(&w), "{mode:?} u={u} -> w={w}");
                assert!(s.is_finite() && (-1.0..=1.0).contains(&s), "{mode:?} u={u} -> s={s}");
            }
        }
    }
    fn ext_slot(i: u32, amount: f32) -> PhaseWarpSlot {
        PhaseWarpSlot { mode: PhaseWarpMode::Sync, amount, ext: PhaseWarpExt::from_index(i) }
    }

    #[test]
    fn ext_modes_at_amount_zero_are_exact_identity() {
        let lut = default_remap_lut();
        for i in 0..=33 {
            let slot = ext_slot(i, 0.0);
            let e = PreparedExt::new(slot);
            assert!(!e.is_active() && !slot.is_active(), "ext {i}");
            assert_eq!(slot_freq_scale(slot), 1.0);
            assert_eq!(PreparedWarp::new(slot).apply(0.3, &lut), (0.3, 1.0));
            for k in -20..=20 {
                let x = k as f32 / 20.0;
                assert_eq!(e.amp_pure(x), x, "ext {i} x {x}");
            }
            for k in 0..32 {
                let u = k as f32 / 32.0;
                assert_eq!(e.warp_cubic(u).to_bits(), u.to_bits());
            }
        }
    }

    #[test]
    fn ext_overrides_the_legacy_mode_and_modulated_modes_are_identity() {
        let lut = default_remap_lut();
        for i in 1..=33 {
            let slot = ext_slot(i, 0.7);
            assert_eq!(PreparedWarp::new(slot).apply(0.3, &lut), (0.3, 1.0), "legacy ignored for ext {i}");
        }
        for i in 16..=33 {
            let slot = ext_slot(i, 0.7);
            assert!(!PreparedExt::new(slot).is_active() && !slot.is_active());
            assert_eq!(slot_freq_scale(slot), 1.0);
        }
        assert_eq!(PhaseWarpExt::from_index(0), PhaseWarpExt::Classic);
        assert_eq!(PhaseWarpExt::from_index(41), PhaseWarpExt::Classic);
        for i in 1..=15 {
            assert!(slot_freq_scale(ext_slot(i, 1.0)) >= 1.0);
            assert!(ext_slot(i, 0.5).is_active());
        }
    }

    #[test]
    fn ext_phase_stages_stay_in_unit_range_and_asym_is_monotone() {
        for i in [1u32, 2, 3, 4] {
            for a in [0.01f32, 0.5, 1.0] {
                let e = PreparedExt::new(ext_slot(i, a));
                let mut prev = -1.0f32;
                for k in 0..2000 {
                    let u = k as f32 / 2000.0;
                    let w = if i == 1 {
                        e.warp_pd(u, ((k % 7) as f32 / 3.0) - 1.0)
                    } else {
                        let w = e.warp_cubic(u);
                        assert!(w >= prev, "ext {i} a {a} u {u}: {w} < {prev}");
                        prev = w;
                        w
                    };
                    assert!((0.0..1.0).contains(&w), "ext {i} a {a} u {u} -> {w}");
                }
                if i != 1 {
                    assert_eq!(e.warp_cubic(0.0), 0.0);
                    assert!(e.warp_cubic(0.999_999) > 0.99);
                }
            }
        }
    }

    #[test]
    fn ext_amp_stages_are_finite_and_bounded() {
        for i in 5..=13 {
            for a in [0.01f32, 0.5, 1.0] {
                let e = PreparedExt::new(ext_slot(i, a));
                for k in -1000..=1000 {
                    let x = k as f32 / 1000.0;
                    let y = e.amp_pure(x);
                    assert!(y.is_finite() && y.abs() <= 1.0 + 1e-5, "ext {i} a {a} x {x} -> {y}");
                }
            }
        }
        // Full-scale input peaks at 1 for the renormalized shapers.
        for i in [6u32, 7] {
            let e = PreparedExt::new(ext_slot(i, 0.8));
            assert!((e.amp_pure(1.0) - 1.0).abs() < 1e-5, "ext {i}");
        }
    }

    #[test]
    fn fold_helpers_hit_their_landmarks() {
        for (z, y) in [(0.0, 0.0), (1.0, 1.0), (2.0, 0.0), (3.0, -1.0), (4.0, 0.0), (-1.0, -1.0), (1.5, 0.5)] {
            assert!((linear_fold(z) - y).abs() < 1e-5, "linear_fold({z}) = {}", linear_fold(z));
        }
        for k in -400..=400 {
            let z = k as f32 * 0.02;
            let want = (std::f32::consts::FRAC_PI_2 * z).sin();
            assert!((sine_fold(z) - want).abs() < 0.002, "sine_fold({z})");
        }
    }

    #[test]
    fn ext_amount_near_zero_is_continuous() {
        for i in 5..=12 {
            let e = PreparedExt::new(ext_slot(i, 1e-4));
            assert!((e.wet() - 0.002).abs() < 1e-5);
            for k in -100..=100 {
                let x = k as f32 / 100.0;
                let y = e.amp_pure(x);
                assert!((y - x).abs() < 5e-3, "ext {i} jump at small amount: x={x} y={y}");
            }
        }
    }

    #[test]
    fn has_dc_flags_asymmetric_and_rectifying_modes() {
        for i in 0..=33 {
            let e = PreparedExt::new(ext_slot(i, 0.5));
            let want = matches!(i, 7 | 8 | 11);
            assert_eq!(e.has_dc(), want, "ext {i}");
        }
    }
}

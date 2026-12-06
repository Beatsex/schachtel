//! Stereo distortion with 6 modes (Tube, SoftClip, HardClip, Diode, Fold, Bitcrush), 6 more
//! shapes (#64: Diode 2, Lin Fold, Zero-Square, Asym, Rectify, Overdrive), DC bias, and an
//! optional morphing SVF (LP → BP → HP) before or after the shaper. Continuous shapers use
//! 1st-order Antiderivative Antialiasing (ADAA) at 2× oversampling.

use std::f32::consts::{FRAC_PI_2, TAU};

use crate::oversample::{Decimator2x, Upsampler2x};

/// Distortion waveshaper mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DistMode {
    /// Asymmetric warm tube saturation.
    #[default]
    Tube = 0,
    /// Symmetric `tanh` soft clipping (ADAA).
    SoftClip = 1,
    /// Hard clipping at ±1 (ADAA).
    HardClip = 2,
    /// Asymmetric diode rectifier-bias saturation (ADAA).
    Diode = 3,
    /// Sine wavefolder (ADAA).
    Fold = 4,
    /// Sample-rate & bit-depth reduction.
    Bitcrush = 5,
}

impl DistMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::SoftClip,
            2 => Self::HardClip,
            3 => Self::Diode,
            4 => Self::Fold,
            5 => Self::Bitcrush,
            _ => Self::Tube,
        }
    }
}

/// Extra waveshapes (#64). `Classic` keeps [`DistMode`]; any other shape replaces it (the mode
/// list is frozen, so new shapes live in their own parameter).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DistShape {
    /// Use [`DistMode`].
    #[default]
    Classic = 0,
    /// Exponential diode: hard knee on the positive side, half-level negative side.
    Diode2 = 1,
    /// Triangle (linear) wavefolder.
    LinFold = 2,
    /// Signed square: dead-zone-like crossover around zero, clips at ±1.
    ZeroSquare = 3,
    /// Asymmetric `tanh`: the negative side saturates later and higher.
    Asym = 4,
    /// Full-wave rectifier (`tanh|x|`): octave-up, DC removed.
    Rectify = 5,
    /// Cubic soft clip (pedal-style overdrive).
    Overdrive = 6,
}

impl DistShape {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Diode2,
            2 => Self::LinFold,
            3 => Self::ZeroSquare,
            4 => Self::Asym,
            5 => Self::Rectify,
            6 => Self::Overdrive,
            _ => Self::Classic,
        }
    }
}

/// Where the distortion's filter sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DistFilterPos {
    /// No filter (no CPU).
    #[default]
    Off,
    /// Before the drive.
    Pre,
    /// After the shaper (and the tone lowpass).
    Post,
}

impl DistFilterPos {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Pre,
            2 => Self::Post,
            _ => Self::Off,
        }
    }
}

/// Control parameters for [`Distortion`].
#[derive(Clone, Copy, Debug)]
pub struct DistParams {
    /// Waveshaper mode.
    pub mode: DistMode,
    /// Input drive in dB (`0..36`).
    pub drive_db: f32,
    /// Post-shaper lowpass cutoff in Hz (`200..16000`).
    pub tone_hz: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
    /// Extra shape; anything but `Classic` overrides `mode`.
    pub shape: DistShape,
    /// DC bias added before the shaper (`-1..1`, asymmetry; the offset is removed after).
    pub bias: f32,
    /// Filter position.
    pub filter: DistFilterPos,
    /// Filter morph `0..1`: LP → BP → HP.
    pub filter_morph: f32,
    /// Filter cutoff in Hz (`20..20_000`), keytrack already applied.
    pub filter_hz: f32,
    /// Filter resonance (`0..1`).
    pub filter_res: f32,
}

impl Default for DistParams {
    fn default() -> Self {
        Self {
            mode: DistMode::Tube,
            drive_db: 12.0,
            tone_hz: 12_000.0,
            mix: 1.0,
            shape: DistShape::Classic,
            bias: 0.0,
            filter: DistFilterPos::Off,
            filter_morph: 0.0,
            filter_hz: 1000.0,
            filter_res: 0.2,
        }
    }
}

/// Longest stretch processed at once (stack buffers for the pre/post filter).
const CHUNK: usize = 64;

/// Cutoff glide of the distortion filter (keytrack jumps), seconds.
const FLT_TAU_S: f32 = 0.006;

/// Stereo TPT state-variable filter with an LP → BP → HP morph (coefficients once per block).
#[derive(Clone, Copy, Debug, Default)]
struct MorphSvf {
    ic1: [f32; 2],
    ic2: [f32; 2],
    /// Smoothed cutoff, log2(Hz); `None` until the first block after a reset.
    cut_log2: Option<f32>,
}

impl MorphSvf {
    fn reset(&mut self) {
        *self = Self::default();
    }

    /// Process both channels in place; `n` = block length (for the cutoff glide).
    fn process(&mut self, l: &mut [f32], r: &mut [f32], sr: f32, p: &DistParams) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let target = p.filter_hz.clamp(20.0, 20_000.0).log2();
        let c = self.cut_log2.get_or_insert(target);
        *c += (target - *c) * (1.0 - (-(n as f32) / (FLT_TAU_S * sr)).exp());
        let fc = c.exp2().min(0.45 * sr);
        let g = (core::f32::consts::PI * fc / sr).tan();
        let k = 2.0 - 1.9 * p.filter_res.clamp(0.0, 1.0); // Q 0.5 … 10
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let m = p.filter_morph.clamp(0.0, 1.0);
        // Morph weights: 0 = LP, 0.5 = BP (scaled by k for unity peak), 1 = HP.
        let (wl, wb, wh) = if m < 0.5 {
            let t = 2.0 * m;
            (1.0 - t, t * k, 0.0)
        } else {
            let t = 2.0 * m - 1.0;
            (0.0, (1.0 - t) * k, t)
        };
        for (ch, buf) in [l, r].into_iter().enumerate() {
            let (mut ic1, mut ic2) = (self.ic1[ch], self.ic2[ch]);
            for x in buf.iter_mut().take(n) {
                let v3 = *x - ic2;
                let v1 = a1 * ic1 + a2 * v3;
                let v2 = ic2 + a2 * ic1 + a3 * v3;
                ic1 = 2.0 * v1 - ic1;
                ic2 = 2.0 * v2 - ic2;
                let hp = *x - k * v1 - v2;
                *x = wl * v2 + wb * v1 + wh * hp;
            }
            self.ic1[ch] = if ic1.is_finite() && ic1.abs() > 1e-20 { ic1 } else { 0.0 };
            self.ic2[ch] = if ic2.is_finite() && ic2.abs() > 1e-20 { ic2 } else { 0.0 };
        }
    }
}

/// The shaper actually run: a [`DistMode`] or a [`DistShape`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shaper {
    Tube,
    Soft,
    Hard,
    Diode,
    Fold,
    Diode2,
    LinFold,
    ZeroSquare,
    Asym,
    Rectify,
    Overdrive,
}

impl Shaper {
    fn of(mode: DistMode, shape: DistShape) -> Self {
        match shape {
            DistShape::Diode2 => Self::Diode2,
            DistShape::LinFold => Self::LinFold,
            DistShape::ZeroSquare => Self::ZeroSquare,
            DistShape::Asym => Self::Asym,
            DistShape::Rectify => Self::Rectify,
            DistShape::Overdrive => Self::Overdrive,
            DistShape::Classic => match mode {
                DistMode::Tube => Self::Tube,
                DistMode::SoftClip => Self::Soft,
                DistMode::HardClip | DistMode::Bitcrush => Self::Hard,
                DistMode::Diode => Self::Diode,
                DistMode::Fold => Self::Fold,
            },
        }
    }

    /// Shapes whose output carries DC (removed by the 15 Hz blocker).
    fn has_dc(self) -> bool {
        matches!(self, Self::Tube | Self::Diode | Self::Diode2 | Self::Asym | Self::Rectify)
    }
}

/// Stereo distortion module with 2× polyphase halfband oversampling + 1st-order ADAA and
/// post-shaper tone filter.
#[derive(Clone, Copy, Debug)]
pub struct Distortion {
    sr: f32,
    up: [Upsampler2x; 2],
    down: [Decimator2x; 2],
    prev_x: [f32; 2],
    prev_ad: [f32; 2],
    lp_z: [f32; 2],
    dc_x: [f32; 2],
    dc_y: [f32; 2],
    crush_phase: f32,
    crush_hold: [f32; 2],
    svf: MorphSvf,
    /// Filter position of the last block (a change clears the filter).
    last_filter: DistFilterPos,
    /// Shaper of the last block; `None` after a reset or Bitcrush (ADAA history then reseeds).
    last_shaper: Option<Shaper>,
    /// Bias at the end of the last chunk (start of the next ramp).
    last_bias: f32,
    /// DC blocker running (stays on after it is no longer needed until its offset has decayed).
    dc_on: bool,
}

impl Default for Distortion {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Distortion {
    /// Create a new distortion instance at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0),
            up: [Upsampler2x::default(); 2],
            down: [Decimator2x::default(); 2],
            prev_x: [0.0; 2],
            prev_ad: [0.0; 2],
            lp_z: [0.0; 2],
            dc_x: [0.0; 2],
            dc_y: [0.0; 2],
            crush_phase: 0.0,
            crush_hold: [0.0; 2],
            svf: MorphSvf::default(),
            last_filter: DistFilterPos::Off,
            last_shaper: None,
            last_bias: 0.0,
            dc_on: false,
        }
    }

    /// Prepare for a new sample rate.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Clear filter, oversampler, and ADAA history.
    pub fn reset(&mut self) {
        self.up = [Upsampler2x::default(); 2];
        self.down = [Decimator2x::default(); 2];
        self.prev_x = [0.0; 2];
        self.prev_ad = [0.0; 2];
        self.lp_z = [0.0; 2];
        self.dc_x = [0.0; 2];
        self.dc_y = [0.0; 2];
        self.crush_phase = 0.0;
        self.crush_hold = [0.0; 2];
        self.svf.reset();
        self.last_shaper = None;
        self.last_bias = 0.0;
        self.dc_on = false;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: DistParams) {
        let n = l.len().min(r.len());
        let mut pos = 0;
        while pos < n {
            let end = (pos + CHUNK).min(n);
            self.process_chunk(&mut l[pos..end], &mut r[pos..end], &p);
            pos = end;
        }
    }

    /// One chunk of at most [`CHUNK`] samples.
    fn process_chunk(&mut self, l: &mut [f32], r: &mut [f32], p: &DistParams) {
        let p = *p;
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        if p.filter != self.last_filter {
            self.svf.reset();
            self.last_filter = p.filter;
        }
        // Pre filter: run on a copy so the dry signal stays unfiltered.
        let n = l.len().min(r.len());
        let mut pre = [[0.0f32; CHUNK]; 2];
        let pre_on = p.filter == DistFilterPos::Pre;
        if pre_on {
            pre[0][..n].copy_from_slice(&l[..n]);
            pre[1][..n].copy_from_slice(&r[..n]);
            let [pl, pr] = &mut pre;
            self.svf.process(&mut pl[..n], &mut pr[..n], self.sr, &p);
        }
        let post_on = p.filter == DistFilterPos::Post;
        let bias = p.bias.clamp(-1.0, 1.0);
        let dry = 1.0 - mix;
        let drive = 10.0f32.powf(p.drive_db.clamp(0.0, 36.0) / 20.0);
        // Gentle output trim so extreme drive doesn't clip far above unity.
        let trim = 1.0 / (1.0 + 0.12 * (drive - 1.0).max(0.0)).sqrt();
        let fc = p.tone_hz.clamp(200.0, (0.45 * self.sr).min(18_000.0));
        let lp_a = 1.0 - (-TAU * fc / self.sr).exp();
        let dc_r = 1.0 - (TAU * 15.0 / self.sr).min(0.05);

        if p.mode == DistMode::Bitcrush && p.shape == DistShape::Classic {
            self.last_shaper = None;
            let norm = (p.drive_db / 36.0).clamp(0.0, 1.0);
            let sr_div = 1.0 + norm * norm * 31.0; // 1×..32× sample-rate reduction
            let bits = 16.0 - norm * 12.5; // 16..3.5 bits
            let levels = 2.0f32.powf(bits - 1.0);
            let inv_levels = 1.0 / levels;
            let inc = 1.0 / sr_div;
            let mut wet = [[0.0f32; CHUNK]; 2];
            for (i, (sl, sr_s)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                let dry_l = *sl;
                let dry_r = *sr_s;
                let (in_l, in_r) = if pre_on { (pre[0][i], pre[1][i]) } else { (dry_l, dry_r) };
                self.crush_phase += inc;
                if self.crush_phase >= 1.0 {
                    self.crush_phase -= 1.0;
                    self.crush_hold[0] = (in_l.clamp(-1.0, 1.0) * levels).round() * inv_levels;
                    self.crush_hold[1] = (in_r.clamp(-1.0, 1.0) * levels).round() * inv_levels;
                }
                self.lp_z[0] += lp_a * (self.crush_hold[0] - self.lp_z[0]);
                self.lp_z[1] += lp_a * (self.crush_hold[1] - self.lp_z[1]);
                if post_on {
                    wet[0][i] = self.lp_z[0];
                    wet[1][i] = self.lp_z[1];
                } else {
                    *sl = dry * dry_l + mix * self.lp_z[0];
                    *sr_s = dry * dry_r + mix * self.lp_z[1];
                }
            }
            if post_on {
                self.mix_post(l, r, &mut wet, dry, mix, &p);
            }
            self.flush_denormals();
            return;
        }

        let shaper = Shaper::of(p.mode, p.shape);
        if self.last_shaper != Some(shaper) {
            // New shape: its antiderivative at the old input, so the first ADAA step stays bounded.
            for ch in 0..2 {
                self.prev_ad[ch] = antideriv(shaper, self.prev_x[ch]);
            }
            self.last_shaper = Some(shaper);
        }
        let needs_dc = shaper.has_dc() || bias != 0.0 || self.last_bias != 0.0;
        self.dc_on |= needs_dc;
        let mut dc_offset = 0.0f32;
        let (b0, db) = (self.last_bias, (bias - self.last_bias) / n.max(1) as f32);
        self.last_bias = bias;
        let mut wet = [[0.0f32; CHUNK]; 2];
        for (i, (sl, sr_s)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
            let bias = b0 + db * (i + 1) as f32;
            let dry_s = [*sl, *sr_s];
            let in_s = if pre_on { [pre[0][i], pre[1][i]] } else { dry_s };
            let mut out = [0.0f32; 2];
            for ch in 0..2 {
                // 2× polyphase halfband upsample -> 1st-order ADAA waveshaper -> 2× decimate.
                let os_in = self.up[ch].process_sample(in_s[ch]);
                let mut os_out = [0.0f32; 2];
                for k in 0..2 {
                    let x = (os_in[k] * drive + bias).clamp(-64.0, 64.0);
                    let ad = antideriv(shaper, x);
                    let dx = x - self.prev_x[ch];
                    // Relative threshold: F grows with |x|, so its rounding error does too.
                    os_out[k] = if dx.abs() > 1e-3 * x.abs().max(1.0) {
                        (ad - self.prev_ad[ch]) / dx
                    } else {
                        eval_shaper(shaper, 0.5 * (x + self.prev_x[ch]))
                    };
                    self.prev_x[ch] = x;
                    self.prev_ad[ch] = ad;
                }
                let y_raw = self.down[ch].process_sample(os_out[0], os_out[1]);

                let mut y = y_raw * trim;
                if self.dc_on {
                    let hp = y - self.dc_x[ch] + dc_r * self.dc_y[ch];
                    self.dc_x[ch] = y;
                    self.dc_y[ch] = hp;
                    dc_offset = dc_offset.max((y - hp).abs());
                    y = hp;
                } else {
                    // Idle blocker follows the signal, so switching it on starts without a jump.
                    self.dc_x[ch] = y;
                    self.dc_y[ch] = y;
                }
                self.lp_z[ch] += lp_a * (y - self.lp_z[ch]);
                out[ch] = dry * dry_s[ch] + mix * self.lp_z[ch];
                if post_on {
                    wet[ch][i] = self.lp_z[ch];
                }
            }
            if !post_on {
                *sl = out[0];
                *sr_s = out[1];
            }
        }
        if post_on {
            self.mix_post(l, r, &mut wet, dry, mix, &p);
        }
        if !needs_dc && dc_offset < 1e-5 {
            self.dc_on = false;
        }
        self.up[0].flush_denormals();
        self.up[1].flush_denormals();
        self.down[0].flush_denormals();
        self.down[1].flush_denormals();
        self.flush_denormals();
    }

    /// Post filter on the wet signal, then dry/wet mix into `l`/`r`.
    fn mix_post(
        &mut self,
        l: &mut [f32],
        r: &mut [f32],
        wet: &mut [[f32; CHUNK]; 2],
        dry: f32,
        mix: f32,
        p: &DistParams,
    ) {
        let n = l.len().min(r.len());
        let [wl, wr] = wet;
        self.svf.process(&mut wl[..n], &mut wr[..n], self.sr, p);
        for i in 0..n {
            l[i] = dry * l[i] + mix * wl[i];
            r[i] = dry * r[i] + mix * wr[i];
        }
    }

    #[inline]
    fn flush_denormals(&mut self) {
        for v in self.lp_z.iter_mut().chain(self.dc_y.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

#[inline]
fn eval_shaper(sh: Shaper, x: f32) -> f32 {
    match sh {
        Shaper::Tube => (x + 0.25).tanh() - 0.25f32.tanh(),
        Shaper::Soft => x.tanh(),
        Shaper::Hard => x.clamp(-1.0, 1.0),
        Shaper::Diode => {
            if x >= 0.0 {
                (1.6 * x).tanh()
            } else {
                0.55 * (0.7 * x).tanh()
            }
        }
        Shaper::Fold => (x * FRAC_PI_2).sin(),
        Shaper::Diode2 => {
            if x >= 0.0 {
                -(-x).exp_m1()
            } else {
                0.5 * (2.0 * x).exp_m1()
            }
        }
        Shaper::LinFold => 1.0 - (fold4(x + 1.0) - 2.0).abs(),
        Shaper::ZeroSquare => x.signum() * (x * x).min(1.0),
        Shaper::Asym => {
            if x >= 0.0 {
                x.tanh()
            } else {
                2.0 * (0.5 * x).tanh()
            }
        }
        Shaper::Rectify => x.abs().tanh(),
        Shaper::Overdrive => {
            if x.abs() <= 1.0 {
                1.5 * x - 0.5 * x * x * x
            } else {
                x.signum()
            }
        }
    }
}

/// First antiderivative `F1(x) = ∫ f(t) dt` for 1st-order ADAA.
#[inline]
fn antideriv(sh: Shaper, x: f32) -> f32 {
    match sh {
        Shaper::Tube => ln_cosh(x + 0.25) - 0.25f32.tanh() * x,
        Shaper::Soft => ln_cosh(x),
        Shaper::Hard => {
            if x.abs() <= 1.0 {
                0.5 * x * x
            } else {
                x.abs() - 0.5
            }
        }
        Shaper::Diode => {
            if x >= 0.0 {
                ln_cosh(1.6 * x) / 1.6
            } else {
                (0.55 / 0.7) * ln_cosh(0.7 * x)
            }
        }
        Shaper::Fold => -(x * FRAC_PI_2).cos() / FRAC_PI_2,
        Shaper::Diode2 => {
            if x >= 0.0 {
                x + (-x).exp_m1()
            } else {
                0.25 * (2.0 * x).exp_m1() - 0.5 * x
            }
        }
        Shaper::LinFold => {
            // Periodic (period 4, zero mean): integrate one period of the triangle.
            let u = fold4(x + 1.0);
            if u <= 2.0 {
                0.5 * u * u - u
            } else {
                3.0 * (u - 2.0) - 0.5 * u * u + 2.0
            }
        }
        Shaper::ZeroSquare => {
            let a = x.abs();
            if a <= 1.0 {
                a * a * a / 3.0
            } else {
                a - 2.0 / 3.0
            }
        }
        Shaper::Asym => {
            if x >= 0.0 {
                ln_cosh(x)
            } else {
                4.0 * ln_cosh(0.5 * x)
            }
        }
        Shaper::Rectify => x.signum() * ln_cosh(x),
        Shaper::Overdrive => {
            let a = x.abs();
            if a <= 1.0 {
                0.75 * x * x - 0.125 * x * x * x * x
            } else {
                a - 0.375
            }
        }
    }
}

/// `u` wrapped into `0..4` (cheaper than `rem_euclid`).
#[inline]
fn fold4(u: f32) -> f32 {
    u - 4.0 * (u * 0.25).floor()
}

/// Overflow-safe `ln(cosh(x))` (Taylor term near 0, where the general form cancels).
#[inline]
fn ln_cosh(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 1e-2 {
        return 0.5 * x * x;
    }
    ax + (-2.0 * ax).exp().ln_1p() - core::f32::consts::LN_2
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Shaper; 11] = [
        Shaper::Tube,
        Shaper::Soft,
        Shaper::Hard,
        Shaper::Diode,
        Shaper::Fold,
        Shaper::Diode2,
        Shaper::LinFold,
        Shaper::ZeroSquare,
        Shaper::Asym,
        Shaper::Rectify,
        Shaper::Overdrive,
    ];

    #[test]
    fn every_antiderivative_matches_its_shaper() {
        // ADAA needs F' = f everywhere (and F continuous): check with central differences.
        for sh in ALL {
            let mut x = -9.0f32;
            while x < 9.0 {
                let h = 1e-3;
                let d = (antideriv(sh, x + h) as f64 - antideriv(sh, x - h) as f64) / (2.0 * h as f64);
                let f = eval_shaper(sh, x) as f64;
                assert!((d - f).abs() < 2e-2, "{sh:?} at {x}: F' {d} vs f {f}");
                x += 0.0137;
            }
        }
    }

    fn render(p: DistParams, hz: f32) -> Vec<f32> {
        let sr = 48_000.0;
        let mut d = Distortion::new(sr);
        let x: Vec<f32> = (0..24_000).map(|i| 0.5 * (core::f32::consts::TAU * hz * i as f32 / sr).sin()).collect();
        let mut out = Vec::new();
        for c in x.chunks(37) {
            let (mut l, mut r) = (c.to_vec(), c.to_vec());
            d.process(&mut l, &mut r, p);
            assert_eq!(l, r);
            out.extend_from_slice(&l);
        }
        out[12_000..].to_vec()
    }

    #[test]
    fn new_shapes_and_bias_stay_bounded_and_dc_free() {
        for i in 1..7 {
            for bias in [0.0, 0.7, -0.7] {
                let p = DistParams { shape: DistShape::from_index(i), bias, drive_db: 24.0, ..Default::default() };
                let y = render(p, 110.0);
                let peak = y.iter().fold(0.0f32, |a, v| a.max(v.abs()));
                let mean = y.iter().sum::<f32>() / y.len() as f32;
                assert!(y.iter().all(|v| v.is_finite()) && peak < 4.0, "shape {i} bias {bias}: peak {peak}");
                assert!(mean.abs() < 0.02, "shape {i} bias {bias}: DC {mean}");
            }
        }
    }

    fn rms(y: &[f32]) -> f32 {
        (y.iter().map(|v| v * v).sum::<f32>() / y.len() as f32).sqrt()
    }

    #[test]
    fn pre_and_post_filter_shape_the_sound() {
        let base = DistParams { drive_db: 0.0, shape: DistShape::Overdrive, filter_hz: 500.0, ..Default::default() };
        let off = rms(&render(base, 4000.0));
        let post_lp = rms(&render(DistParams { filter: DistFilterPos::Post, ..base }, 4000.0));
        let post_hp = rms(&render(DistParams { filter: DistFilterPos::Post, filter_morph: 1.0, ..base }, 4000.0));
        let pre_lp = rms(&render(DistParams { filter: DistFilterPos::Pre, ..base }, 4000.0));
        assert!(post_lp < off * 0.1, "post LP: {post_lp} vs {off}");
        assert!(post_hp > off * 0.8, "post HP passes 4 kHz: {post_hp} vs {off}");
        assert!(pre_lp < off * 0.1, "pre LP: {pre_lp} vs {off}");
    }

    #[test]
    fn classic_with_filter_off_is_unchanged_by_the_new_fields() {
        // Defaults (Classic, bias 0, filter off) must equal an explicit old-style parameter set.
        let p = DistParams { mode: DistMode::Diode, drive_db: 18.0, ..Default::default() };
        let q = DistParams { filter_morph: 0.7, filter_hz: 3000.0, filter_res: 0.9, ..p };
        assert_eq!(render(p, 220.0), render(q, 220.0));
    }

    #[test]
    fn shape_and_bias_changes_never_spike() {
        let sr = 48_000.0;
        let mut d = Distortion::new(sr);
        let mut peak = 0.0f32;
        let mut max_step = 0.0f32;
        let mut prev = 0.0f32;
        for blk in 0..400usize {
            // Heavy drive on Hard, then every shape in turn, Bitcrush in between, bias swept through 0.
            let shape = DistShape::from_index((blk / 40) as u32 % 7);
            let mode = if blk % 80 == 60 { DistMode::Bitcrush } else { DistMode::HardClip };
            let bias = ((blk as f32) * 0.05).sin() * 0.5;
            let p = DistParams { mode, shape, bias, drive_db: 36.0, mix: 1.0, tone_hz: 16_000.0, ..Default::default() };
            let mut l: Vec<f32> =
                (0..32).map(|i| 0.9 * (core::f32::consts::TAU * 55.0 * (blk * 32 + i) as f32 / sr).sin()).collect();
            let mut r = l.clone();
            d.process(&mut l, &mut r, p);
            for &v in &l {
                assert!(v.is_finite());
                peak = peak.max(v.abs());
                if blk > 4 {
                    max_step = max_step.max((v - prev).abs());
                }
                prev = v;
            }
        }
        assert!(peak < 4.0, "peak {peak}");
        assert!(max_step < 3.0, "largest step {max_step}");
    }
}

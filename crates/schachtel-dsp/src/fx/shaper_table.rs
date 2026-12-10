//! 2x polyphase half-band oversampled 1st-order ADAA Shaper Table FX.
//!
//! Evaluates multi-frame 2048-point waveshaping transfer tables with exact piecewise-quadratic
//! antiderivatives (`f64`), frame morphing, Clamp/Wrap edge modes, and optional DC blocking.

use std::sync::{Arc, OnceLock};

use crate::math::{db_to_gain, flush_tiny};
use crate::oversample::{Decimator2x, Upsampler2x};
use crate::smooth::LinearSmoother;

/// Number of transfer samples per table frame.
pub const SHAPER_TABLE_LEN: usize = 2048;
/// Number of morphable frames per built-in shaper bank.
pub const SHAPER_FRAMES: usize = 8;

/// Built-in multi-frame waveshaper table banks for [`ShaperTable`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ShaperTablePreset {
    #[default]
    SoftSat = 0,
    HardClip = 1,
    SineFold = 2,
    TriFold = 3,
    Rectify = 4,
    BitStep = 5,
    Chebyshev = 6,
    AsymTube = 7,
}

impl ShaperTablePreset {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::HardClip,
            2 => Self::SineFold,
            3 => Self::TriFold,
            4 => Self::Rectify,
            5 => Self::BitStep,
            6 => Self::Chebyshev,
            7 => Self::AsymTube,
            _ => Self::SoftSat,
        }
    }
}

/// Behavior when driven samples exceed `[-1, 1]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ShaperEdgeMode {
    /// Saturate at table endpoints (`x < -1` -> `y[0]`, `x > 1` -> `y[last]`).
    #[default]
    Clamp = 0,
    /// Wrap periodically modulo `[-1, 1]` with continuous ADAA integral across wraps.
    Wrap = 1,
}

impl ShaperEdgeMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Wrap,
            _ => Self::Clamp,
        }
    }
}

/// Control parameters for [`ShaperTable`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShaperTableParams {
    /// Built-in transfer table bank.
    pub preset: ShaperTablePreset,
    /// Frame morph position (`0.0..=1.0`).
    pub frame: f32,
    /// Input drive gain in dB (`0.0..=36.0`).
    pub drive_db: f32,
    /// Pre-shaper DC bias offset (`-1.0..=1.0`).
    pub bias: f32,
    /// Out-of-bounds table behavior (`Clamp` or `Wrap`).
    pub edge: ShaperEdgeMode,
    /// Engage ~15 Hz post-shaper DC blocker.
    pub dc_block: bool,
    /// Dry/wet mix (`0.0..=1.0`).
    pub mix: f32,
}

impl Default for ShaperTableParams {
    fn default() -> Self {
        Self {
            preset: ShaperTablePreset::SoftSat,
            frame: 0.0,
            drive_db: 6.0,
            bias: 0.0,
            edge: ShaperEdgeMode::Clamp,
            dc_block: true,
            mix: 1.0,
        }
    }
}

#[derive(Clone, Debug)]
struct BakedFrame {
    y: [f64; SHAPER_TABLE_LEN],
    slope: [f64; SHAPER_TABLE_LEN],
    f2: [f64; SHAPER_TABLE_LEN],
}

impl BakedFrame {
    fn from_fn(mut f: impl FnMut(f64) -> f64) -> Self {
        let mut y = [0.0f64; SHAPER_TABLE_LEN];
        let mut slope = [0.0f64; SHAPER_TABLE_LEN];
        let mut f2 = [0.0f64; SHAPER_TABLE_LEN];
        let denom = (SHAPER_TABLE_LEN - 1) as f64;
        for (i, out) in y.iter_mut().enumerate() {
            let x = 2.0 * (i as f64 / denom) - 1.0;
            *out = f(x).clamp(-2.0, 2.0);
        }
        let mut acc = 0.0f64;
        for i in 0..(SHAPER_TABLE_LEN - 1) {
            slope[i] = y[i + 1] - y[i];
            f2[i] = acc;
            acc += y[i] + 0.5 * slope[i];
        }
        f2[SHAPER_TABLE_LEN - 1] = acc;
        Self { y, slope, f2 }
    }

    #[inline(always)]
    fn eval_y(&self, u: f64, edge: ShaperEdgeMode) -> f64 {
        let max_u = (SHAPER_TABLE_LEN - 1) as f64;
        let uw = match edge {
            ShaperEdgeMode::Clamp => {
                if u <= 0.0 {
                    return self.y[0];
                }
                if u >= max_u {
                    return self.y[SHAPER_TABLE_LEN - 1];
                }
                u
            }
            ShaperEdgeMode::Wrap => u.rem_euclid(max_u),
        };
        let i = (uw as usize).min(SHAPER_TABLE_LEN - 2);
        let frac = uw - i as f64;
        self.y[i] + self.slope[i] * frac
    }

    #[inline(always)]
    fn eval_antideriv(&self, u: f64, edge: ShaperEdgeMode) -> f64 {
        let max_u = (SHAPER_TABLE_LEN - 1) as f64;
        match edge {
            ShaperEdgeMode::Clamp => {
                if u <= 0.0 {
                    return u * self.y[0];
                }
                if u >= max_u {
                    return self.f2[SHAPER_TABLE_LEN - 1] + (u - max_u) * self.y[SHAPER_TABLE_LEN - 1];
                }
                let i = (u as usize).min(SHAPER_TABLE_LEN - 2);
                let frac = u - i as f64;
                self.f2[i] + (self.y[i] + 0.5 * frac * self.slope[i]) * frac
            }
            ShaperEdgeMode::Wrap => {
                let cycle = (u / max_u).floor();
                let rem = u - cycle * max_u;
                let i = (rem as usize).min(SHAPER_TABLE_LEN - 2);
                let frac = rem - i as f64;
                let local = self.f2[i] + (self.y[i] + 0.5 * frac * self.slope[i]) * frac;
                cycle * self.f2[SHAPER_TABLE_LEN - 1] + local
            }
        }
    }

    #[inline(always)]
    fn adaa(&self, u: f64, prev_u: f64, edge: ShaperEdgeMode) -> f64 {
        let du = u - prev_u;
        if du.abs() > 1.0e-5 {
            (self.eval_antideriv(u, edge) - self.eval_antideriv(prev_u, edge)) / du
        } else {
            self.eval_y(0.5 * (u + prev_u), edge)
        }
    }
}

fn build_banks() -> Arc<Vec<Vec<BakedFrame>>> {
    let presets = 8;
    let mut banks = Vec::with_capacity(presets);
    for p in 0..presets {
        let mut frames = Vec::with_capacity(SHAPER_FRAMES);
        for f in 0..SHAPER_FRAMES {
            let t = f as f64 / (SHAPER_FRAMES - 1) as f64;
            let bf = BakedFrame::from_fn(|x| match p {
                // SoftSat: progressive tanh / rational saturation
                0 => {
                    let g = 1.0 + 9.0 * t;
                    (g * x).tanh() / g.tanh()
                }
                // HardClip: hard clip -> crisp knee -> folded edge
                1 => {
                    let g = 1.0 + 7.0 * t;
                    (g * x).clamp(-1.0, 1.0)
                }
                // SineFold: 1..6 half-cycles of sine folder
                2 => ((1.0 + 5.0 * t) * std::f64::consts::FRAC_PI_2 * x).sin(),
                // TriFold: periodic triangle wavefolder
                3 => {
                    let z = (1.0 + 6.0 * t) * x;
                    let v = 0.25 * z - 0.25;
                    4.0 * (v - v.floor() - 0.5).abs() - 1.0
                }
                // Rectify: linear -> asymmetric -> full-wave rectifier
                4 => x + t * (x.abs() - x),
                // BitStep: smooth -> stepped staircase 64 -> 4 levels
                5 => {
                    let steps = 64.0 * (1.0 - t) + 3.0 * t;
                    let q = (x * steps).round() / steps;
                    (x * (1.0 - 0.7 * t) + q * (0.7 * t + 0.3 * t)).clamp(-1.0, 1.0)
                }
                // Chebyshev harmonic blend T3..T7
                6 => {
                    let x2 = x * x;
                    let t3 = 4.0 * x2 * x - 3.0 * x;
                    let t5 = 16.0 * x2 * x2 * x - 20.0 * x2 * x + 5.0 * x;
                    let raw = (1.0 - t) * x + t * (0.65 * t3 + 0.35 * t5);
                    raw.clamp(-1.0, 1.0)
                }
                // AsymTube: asymmetric biased soft curve
                _ => {
                    let b = 0.15 + 0.45 * t;
                    let g = 1.5 + 4.5 * t;
                    let r = |z: f64| z / (1.0 + z.abs());
                    let c = r(b);
                    let pos = (r(g + b) - c).abs();
                    let neg = (r(-g + b) - c).abs();
                    (r(g * x + b) - c) / pos.max(neg).max(1e-6)
                }
            });
            frames.push(bf);
        }
        banks.push(frames);
    }
    Arc::new(banks)
}

static SHARED_BANKS: OnceLock<Arc<Vec<Vec<BakedFrame>>>> = OnceLock::new();

/// Stereo 2x oversampled 1st-order ADAA Shaper Table effect (zero audio-thread allocation).
pub struct ShaperTable {
    sr: f32,
    banks: Arc<Vec<Vec<BakedFrame>>>,
    up: [Upsampler2x; 2],
    down: [Decimator2x; 2],
    prev_u: [f64; 2],
    dc_x: [f64; 2],
    dc_y: [f64; 2],
    last_preset: Option<ShaperTablePreset>,
    last_edge: ShaperEdgeMode,
    drive_sm: LinearSmoother,
    bias_sm: LinearSmoother,
    frame_sm: LinearSmoother,
    mix_sm: LinearSmoother,
}

impl ShaperTable {
    /// Create a new shaper table module at `sample_rate` Hz (pre-bakes shared banks once).
    pub fn new(sample_rate: f32) -> Self {
        let def = ShaperTableParams::default();
        let banks = Arc::clone(SHARED_BANKS.get_or_init(build_banks));
        Self {
            sr: sample_rate.max(1.0),
            banks,
            up: [Upsampler2x::default(); 2],
            down: [Decimator2x::default(); 2],
            prev_u: [1023.5; 2],
            dc_x: [0.0; 2],
            dc_y: [0.0; 2],
            last_preset: None,
            last_edge: ShaperEdgeMode::Clamp,
            drive_sm: LinearSmoother::new(db_to_gain(def.drive_db)),
            bias_sm: LinearSmoother::new(def.bias),
            frame_sm: LinearSmoother::new(def.frame),
            mix_sm: LinearSmoother::new(def.mix),
        }
    }

    /// Update sample rate and clear filter/ADAA state.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Reset oversamplers, ADAA history, and DC blocker.
    pub fn reset(&mut self) {
        self.up = [Upsampler2x::default(); 2];
        self.down = [Decimator2x::default(); 2];
        self.prev_u = [1023.5; 2];
        self.dc_x = [0.0; 2];
        self.dc_y = [0.0; 2];
        self.last_preset = None;
    }

    /// Process stereo audio in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: ShaperTableParams) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let ramp = (0.006 * self.sr).round().max(1.0) as u32;
        let drive_db = if p.drive_db.is_finite() { p.drive_db.clamp(0.0, 36.0) } else { 6.0 };
        let bias = if p.bias.is_finite() { p.bias.clamp(-1.0, 1.0) } else { 0.0 };
        let frame = if p.frame.is_finite() { p.frame.clamp(0.0, 1.0) } else { 0.0 };
        let mix = if p.mix.is_finite() { p.mix.clamp(0.0, 1.0) } else { 1.0 };

        self.drive_sm.set_target(db_to_gain(drive_db), ramp);
        self.bias_sm.set_target(bias, ramp);
        self.frame_sm.set_target(frame, ramp);
        self.mix_sm.set_target(mix, ramp);

        let (dr0, dr1) = self.drive_sm.advance(n as u32);
        let (bi0, bi1) = self.bias_sm.advance(n as u32);
        let (fr0, fr1) = self.frame_sm.advance(n as u32);
        let (mx0, mx1) = self.mix_sm.advance(n as u32);

        let bank = &self.banks[p.preset as usize];
        let switched = self.last_preset != Some(p.preset) || self.last_edge != p.edge;
        self.last_preset = Some(p.preset);
        self.last_edge = p.edge;

        let f_mid = 0.5 * (fr0 + fr1) * (SHAPER_FRAMES - 1) as f32;
        let fi = (f_mid as usize).min(SHAPER_FRAMES - 2);
        let f_frac = (f_mid - fi as f32) as f64;
        let fa = &bank[fi];
        let fb = &bank[fi + 1];

        let dc_r = (-std::f64::consts::TAU * 15.0 / self.sr as f64).exp();
        let inv_n = 1.0 / n as f32;
        let (ddr, dbi, dmx) = ((dr1 - dr0) * inv_n, (bi1 - bi0) * inv_n, (mx1 - mx0) * inv_n);
        let (mut dr, mut bi, mut mx) = (dr0, bi0, mx0);

        const HALF_MAX: f64 = (SHAPER_TABLE_LEN - 1) as f64 * 0.5;
        for (i, (sl, sr_s)) in l.iter_mut().zip(r.iter_mut()).take(n).enumerate() {
            let dry = [if sl.is_finite() { *sl } else { 0.0 }, if sr_s.is_finite() { *sr_s } else { 0.0 }];
            let mut out = [0.0f32; 2];
            for ch in 0..2 {
                let os_in = self.up[ch].process_sample(dry[ch]);
                let mut os_out = [0.0f32; 2];
                for (k, &s_in) in os_in.iter().enumerate() {
                    let z = ((s_in * dr + bi) as f64).clamp(-32.0, 32.0);
                    let u = (z + 1.0) * HALF_MAX;
                    if switched && i == 0 && k == 0 {
                        self.prev_u[ch] = u;
                    }
                    let ya = fa.adaa(u, self.prev_u[ch], p.edge);
                    let y = if f_frac > 1e-6 {
                        let yb = fb.adaa(u, self.prev_u[ch], p.edge);
                        ya + f_frac * (yb - ya)
                    } else {
                        ya
                    };
                    self.prev_u[ch] = u;
                    os_out[k] = y as f32;
                }
                let mut wet = self.down[ch].process_sample(os_out[0], os_out[1]) as f64;
                if p.dc_block {
                    let hp = wet - self.dc_x[ch] + dc_r * self.dc_y[ch];
                    self.dc_x[ch] = wet;
                    self.dc_y[ch] = hp;
                    wet = hp;
                } else {
                    self.dc_x[ch] = wet;
                    self.dc_y[ch] = wet;
                }
                out[ch] = dry[ch] + mx * (wet as f32 - dry[ch]);
            }
            *sl = out[0];
            *sr_s = out[1];
            dr += ddr;
            bi += dbi;
            mx += dmx;
        }

        for ch in 0..2 {
            self.up[ch].flush_denormals();
            self.down[ch].flush_denormals();
            self.dc_x[ch] = flush_tiny(self.dc_x[ch] as f32) as f64;
            self.dc_y[ch] = flush_tiny(self.dc_y[ch] as f32) as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::alias_ratio_db;
    use std::f32::consts::TAU;

    #[test]
    fn wrap_vs_clamp_differ_and_dc_block_removes_bias_offset() {
        let sr = 48_000.0;
        let run = |preset, edge, dc_block| {
            let mut st = ShaperTable::new(sr);
            let p = ShaperTableParams { preset, frame: 0.7, drive_db: 18.0, bias: 0.3, edge, dc_block, mix: 1.0 };
            let mut l = vec![0.0f32; 24_000];
            let mut r = vec![0.0f32; 24_000];
            for i in 0..l.len() {
                let x = 0.5 * (TAU * 330.0 * i as f32 / sr).sin();
                l[i] = x;
                r[i] = x;
            }
            for blk in (0..l.len()).step_by(32) {
                st.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
            }
            l
        };

        let clamp_out = run(ShaperTablePreset::SoftSat, ShaperEdgeMode::Clamp, true);
        let wrap_out = run(ShaperTablePreset::SoftSat, ShaperEdgeMode::Wrap, true);
        let rms_diff = (clamp_out.iter().zip(&wrap_out).map(|(a, b)| (a - b) * (a - b)).sum::<f32>()
            / clamp_out.len() as f32)
            .sqrt();
        assert!(rms_diff > 0.02, "clamp vs wrap should differ cleanly: rms={rms_diff}");

        let rect_dc = run(ShaperTablePreset::Rectify, ShaperEdgeMode::Clamp, true);
        let mean_tail = rect_dc[12_000..].iter().sum::<f32>() / 12_000.0;
        assert!(mean_tail.abs() < 2e-3, "DC block should clean rectify mean: {mean_tail}");
    }

    #[test]
    fn oversampled_adaa_hard_clip_suppresses_aliasing_and_survives_nan() {
        let sr = 48_000.0;
        let mut st = ShaperTable::new(sr);
        let p = ShaperTableParams {
            preset: ShaperTablePreset::HardClip,
            frame: 0.8,
            drive_db: 18.0,
            bias: 0.0,
            edge: ShaperEdgeMode::Clamp,
            dc_block: true,
            mix: 1.0,
        };
        let n = 4800 + (1 << 15);
        let f0 = 2000.0f32;
        let mut l = (0..n).map(|i| 0.5 * (TAU * f0 * i as f32 / sr).sin()).collect::<Vec<_>>();
        let mut r = l.clone();
        for blk in (0..n).step_by(32) {
            st.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
        }
        let alias = alias_ratio_db(&l[4800..], f0 as f64, sr as f64);
        assert!(alias < -45.0, "ShaperTable ADAA alias too high: {alias} dB");

        l[0] = f32::NAN;
        r[0] = f32::NEG_INFINITY;
        st.process(&mut l[..32], &mut r[..32], p);
        assert!(l[..32].iter().chain(&r[..32]).all(|v| v.is_finite()));
    }
}

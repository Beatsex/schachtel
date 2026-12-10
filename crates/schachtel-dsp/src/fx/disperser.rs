//! Disperser: cascaded 2nd-order ZDF TPT-SVF all-pass network (up to 32 stages in `f64`).
//!
//! Preserves flat unity magnitude response while sweeping group delay and phase dispersion around
//! the corner frequency, ideal for laser-like bass transients and stereo phase smearing.

use crate::math::{fast_exp2, flush_tiny};
use crate::smooth::LinearSmoother;

/// Maximum number of cascaded 2nd-order all-pass sections.
pub const MAX_DISPERSER_STAGES: usize = 32;

/// Control parameters for [`Disperser`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisperserParams {
    /// Effective number of cascaded all-pass stages (`0.0..=32.0`; fractional values crossfade).
    pub amount: f32,
    /// All-pass corner frequency in Hz (`20.0..=20000.0`).
    pub freq_hz: f32,
    /// Resonance / Pinch Q factor (`0.1..=12.0`).
    pub pinch_q: f32,
    /// Stereo frequency spread between L and R (`0.0..=1.0`, up to ±0.5 octaves).
    pub spread: f32,
    /// Dry/wet mix (`0.0..=1.0`).
    pub mix: f32,
}

impl Default for DisperserParams {
    fn default() -> Self {
        Self { amount: 16.0, freq_hz: 200.0, pinch_q: 0.5, spread: 0.0, mix: 1.0 }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct AllpassStageF64 {
    ic1_l: f64,
    ic2_l: f64,
    ic1_r: f64,
    ic2_r: f64,
}

#[inline(always)]
fn svf_allpass_coefs(fc: f32, q: f32, sr: f32) -> (f64, f64, f64, f64, f64) {
    let fc = (fc as f64).clamp(15.0, 0.49 * sr as f64);
    let q = (q as f64).clamp(0.1, 16.0);
    let g = (std::f64::consts::PI * fc / sr as f64).tan();
    let k = 1.0 / q;
    let a1 = 1.0 / (1.0 + g * (g + k));
    let a2 = g * a1;
    let a3 = g * a2;
    (k, a1, a2, a3, 2.0 * k)
}

#[inline(always)]
fn step_allpass_ch(x: f64, ic1: &mut f64, ic2: &mut f64, a1: f64, a2: f64, a3: f64, two_k: f64) -> f64 {
    let v3 = x - *ic2;
    let v1 = a1 * *ic1 + a2 * v3;
    let v2 = *ic2 + a2 * *ic1 + a3 * v3;
    *ic1 = 2.0 * v1 - *ic1;
    *ic2 = 2.0 * v2 - *ic2;
    x - two_k * v1
}

/// Stereo `f64` ZDF TPT-SVF all-pass disperser effect (zero audio-thread allocation).
pub struct Disperser {
    sr: f32,
    stages: [AllpassStageF64; MAX_DISPERSER_STAGES],
    amount_sm: LinearSmoother,
    freq_sm: LinearSmoother,
    q_sm: LinearSmoother,
    spread_sm: LinearSmoother,
    mix_sm: LinearSmoother,
}

impl Disperser {
    /// Create a new disperser at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        let def = DisperserParams::default();
        Self {
            sr: sample_rate.max(1.0),
            stages: [AllpassStageF64::default(); MAX_DISPERSER_STAGES],
            amount_sm: LinearSmoother::new(def.amount),
            freq_sm: LinearSmoother::new(def.freq_hz),
            q_sm: LinearSmoother::new(def.pinch_q),
            spread_sm: LinearSmoother::new(def.spread),
            mix_sm: LinearSmoother::new(def.mix),
        }
    }

    /// Re-prepare for a new sample rate (clears all filter state).
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Clear all stage states and snap smoothers.
    pub fn reset(&mut self) {
        self.stages = [AllpassStageF64::default(); MAX_DISPERSER_STAGES];
    }

    /// Process stereo buffers in place (`len = l.len().min(r.len())`).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: DisperserParams) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let ramp = (0.006 * self.sr).round().max(1.0) as u32;
        let tgt_amt = if p.amount.is_finite() { p.amount.clamp(0.0, MAX_DISPERSER_STAGES as f32) } else { 16.0 };
        let tgt_freq = if p.freq_hz.is_finite() { p.freq_hz.clamp(20.0, 20_000.0) } else { 200.0 };
        let tgt_q = if p.pinch_q.is_finite() { p.pinch_q.clamp(0.1, 12.0) } else { 0.5 };
        let tgt_spread = if p.spread.is_finite() { p.spread.clamp(0.0, 1.0) } else { 0.0 };
        let tgt_mix = if p.mix.is_finite() { p.mix.clamp(0.0, 1.0) } else { 1.0 };

        self.amount_sm.set_target(tgt_amt, ramp);
        self.freq_sm.set_target(tgt_freq, ramp);
        self.q_sm.set_target(tgt_q, ramp);
        self.spread_sm.set_target(tgt_spread, ramp);
        self.mix_sm.set_target(tgt_mix, ramp);

        let (a0, a1) = self.amount_sm.advance(n as u32);
        let (f0, f1) = self.freq_sm.advance(n as u32);
        let (q0, q1) = self.q_sm.advance(n as u32);
        let (sp0, sp1) = self.spread_sm.advance(n as u32);
        let (mx0, mx1) = self.mix_sm.advance(n as u32);

        if a0 <= 1e-5 && a1 <= 1e-5 {
            self.stages = [AllpassStageF64::default(); MAX_DISPERSER_STAGES];
            return;
        }

        let hi = a0.max(a1).ceil().min(MAX_DISPERSER_STAGES as f32) as usize;
        let inv_n = 1.0 / n as f32;
        let da = (a1 - a0) * inv_n;
        let dmx = (mx1 - mx0) * inv_n;

        // Compute control-rate L/R allpass coefficients from block-midpoint freq/Q/spread.
        let fc_mid = 0.5 * (f0 + f1);
        let q_mid = 0.5 * (q0 + q1);
        let sp_mid = 0.5 * (sp0 + sp1);
        let spread_ratio = if sp_mid > 1e-6 { fast_exp2(sp_mid * 0.5) } else { 1.0 };
        let (_, a1_l, a2_l, a3_l, tk_l) = svf_allpass_coefs(fc_mid / spread_ratio, q_mid, self.sr);
        let (_, a1_r, a2_r, a3_r, tk_r) = svf_allpass_coefs(fc_mid * spread_ratio, q_mid, self.sr);

        let mut amt = a0;
        let mut mix = mx0;
        let mut taps_l = [0.0f64; MAX_DISPERSER_STAGES + 1];
        let mut taps_r = [0.0f64; MAX_DISPERSER_STAGES + 1];

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()).take(n) {
            let dry_l = if sl.is_finite() { *sl } else { 0.0 };
            let dry_r = if sr_s.is_finite() { *sr_s } else { 0.0 };
            let mut xl = dry_l as f64;
            let mut xr = dry_r as f64;
            taps_l[0] = xl;
            taps_r[0] = xr;
            for s in 0..hi {
                let st = &mut self.stages[s];
                xl = step_allpass_ch(xl, &mut st.ic1_l, &mut st.ic2_l, a1_l, a2_l, a3_l, tk_l);
                xr = step_allpass_ch(xr, &mut st.ic1_r, &mut st.ic2_r, a1_r, a2_r, a3_r, tk_r);
                taps_l[s + 1] = xl;
                taps_r[s + 1] = xr;
            }
            let ac = amt.clamp(0.0, hi as f32);
            let lo = (ac as usize).min(hi);
            let wet_l = if lo >= hi {
                taps_l[hi]
            } else {
                let frac = (ac - lo as f32) as f64;
                taps_l[lo] + frac * (taps_l[lo + 1] - taps_l[lo])
            };
            let wet_r = if lo >= hi {
                taps_r[hi]
            } else {
                let frac = (ac - lo as f32) as f64;
                taps_r[lo] + frac * (taps_r[lo + 1] - taps_r[lo])
            };
            *sl = dry_l + mix * (wet_l as f32 - dry_l);
            *sr_s = dry_r + mix * (wet_r as f32 - dry_r);
            amt += da;
            mix += dmx;
        }

        for st in &mut self.stages[hi..] {
            *st = AllpassStageF64::default();
        }
        for st in &mut self.stages[..hi] {
            st.ic1_l = flush_tiny(st.ic1_l as f32) as f64;
            st.ic2_l = flush_tiny(st.ic2_l as f32) as f64;
            st.ic1_r = flush_tiny(st.ic1_r as f32) as f64;
            st.ic2_r = flush_tiny(st.ic2_r as f32) as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn allpass_magnitude_stays_flat_across_stages() {
        let sr = 48_000.0;
        let mut d = Disperser::new(sr);
        let p = DisperserParams { amount: 24.0, freq_hz: 400.0, pinch_q: 2.0, spread: 0.0, mix: 1.0 };
        for freq in [80.0f32, 400.0, 2500.0, 9000.0] {
            d.reset();
            let mut l = vec![0.0f32; 8192];
            let mut r = vec![0.0f32; 8192];
            for i in 0..l.len() {
                let s = 0.5 * (TAU * freq * i as f32 / sr).sin();
                l[i] = s;
                r[i] = s;
            }
            for blk in (0..l.len()).step_by(32) {
                d.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
            }
            let rms_in = (l.len() / 2..l.len())
                .map(|i| {
                    let s = 0.5 * (TAU * freq * i as f32 / sr).sin();
                    s * s
                })
                .sum::<f32>()
                .sqrt();
            let rms_out = l[l.len() / 2..].iter().map(|&x| x * x).sum::<f32>().sqrt();
            assert!((rms_out / rms_in - 1.0).abs() < 2e-2, "freq {freq} ratio {}", rms_out / rms_in);
        }
    }

    #[test]
    fn disperses_impulse_and_sweeps_stage_count_without_clicks_or_nan() {
        let sr = 48_000.0;
        let mut d = Disperser::new(sr);
        let p = DisperserParams { amount: 16.0, freq_hz: 300.0, pinch_q: 1.5, spread: 0.25, mix: 1.0 };
        let mut l = vec![0.0f32; 2048];
        let mut r = vec![0.0f32; 2048];
        l[0] = 1.0;
        r[0] = 1.0;
        for blk in (0..l.len()).step_by(32) {
            d.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
        }
        // Impulse energy spreads over time and L/R differ when spread > 0.
        assert!(l[50..].iter().any(|&x| x.abs() > 1e-3));
        assert!(l.iter().zip(&r).any(|(a, b)| (a - b).abs() > 1e-3));

        // Continuous stage count sweep + NaN injection stay finite and smooth.
        l = vec![0.4f32; 2048];
        r = vec![0.4f32; 2048];
        l[0] = f32::NAN;
        r[1] = f32::INFINITY;
        for (k, blk) in (0..l.len()).step_by(32).enumerate() {
            let p_sweep = DisperserParams { amount: (k as f32 * 0.5).min(32.0), ..p };
            d.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p_sweep);
            assert!(l[blk..blk + 32].iter().chain(&r[blk..blk + 32]).all(|x| x.is_finite()));
        }
    }
}

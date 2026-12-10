//! Stereo Transient Shaper: differential fast/slow RMS envelope detector driving attack boost/cut,
//! post-transient recovery pump, sustain shaping, and an optional C¹ rational soft clipper at 0.9.

use crate::math::{fast_exp2, flush_tiny};
use crate::smooth::LinearSmoother;

const ENV_FLOOR: f32 = 1.0e-5;
const LOG2_10_DIV_20: f32 = std::f32::consts::LOG2_10 / 20.0;

/// Control parameters for [`TransientShaper`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransientShaperParams {
    /// Attack transient boost/cut (`-1.0..=1.0`, ±18 dB).
    pub attack: f32,
    /// Post-transient recovery dip/pump (`-1.0..=1.0`, up to -18 dB recovery shaping).
    pub pump: f32,
    /// Sustain tail boost/cut (`-1.0..=1.0`, ±18 dB).
    pub sustain: f32,
    /// Envelope detector release speed multiplier (`0.25..=4.0`).
    pub speed: f32,
    /// Engage asymptotic C¹ rational soft clipper above `0.9` (`-0.9 dBFS`).
    pub clip: bool,
    /// Dry/wet mix (`0.0..=1.0`).
    pub mix: f32,
}

impl Default for TransientShaperParams {
    fn default() -> Self {
        Self { attack: 0.0, pump: 0.0, sustain: 0.0, speed: 1.0, clip: false, mix: 1.0 }
    }
}

#[inline(always)]
fn rational_clip_09(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.9 {
        return x;
    }
    let z = (a - 0.9) * 10.0;
    let k = z * (z + 1.0);
    x.signum() * (0.9 + 0.1 * k / (k + 1.0))
}

/// Differential RMS Transient Shaper (zero audio-thread allocation).
pub struct TransientShaper {
    sr: f32,
    c_fast: f32,
    c_slow: f32,
    fast_sq: f32,
    slow_sq: f32,
    t_env: f32,
    s_env: f32,
    atk_sm: LinearSmoother,
    pump_sm: LinearSmoother,
    sus_sm: LinearSmoother,
    mix_sm: LinearSmoother,
}

impl TransientShaper {
    /// Create a new transient shaper at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sr: 1.0,
            c_fast: 0.0,
            c_slow: 0.0,
            fast_sq: ENV_FLOOR,
            slow_sq: ENV_FLOOR,
            t_env: 0.0,
            s_env: 0.0,
            atk_sm: LinearSmoother::new(0.0),
            pump_sm: LinearSmoother::new(0.0),
            sus_sm: LinearSmoother::new(0.0),
            mix_sm: LinearSmoother::new(1.0),
        };
        s.prepare(sample_rate);
        s
    }

    /// Update time constants for `sample_rate` Hz and reset followers.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.c_fast = 1.0 - (-1.0 / (0.001 * self.sr)).exp();
        self.c_slow = 1.0 - (-1.0 / (0.005 * self.sr)).exp();
        self.reset();
    }

    /// Clear detector envelope state.
    pub fn reset(&mut self) {
        self.fast_sq = ENV_FLOOR;
        self.slow_sq = ENV_FLOOR;
        self.t_env = 0.0;
        self.s_env = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: TransientShaperParams) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let ramp = (0.006 * self.sr).round().max(1.0) as u32;
        let tgt_atk = if p.attack.is_finite() { p.attack.clamp(-1.0, 1.0) } else { 0.0 };
        let tgt_pump = if p.pump.is_finite() { p.pump.clamp(-1.0, 1.0) } else { 0.0 };
        let tgt_sus = if p.sustain.is_finite() { p.sustain.clamp(-1.0, 1.0) } else { 0.0 };
        let tgt_mix = if p.mix.is_finite() { p.mix.clamp(0.0, 1.0) } else { 1.0 };
        let speed = if p.speed.is_finite() { p.speed.clamp(0.25, 4.0) } else { 1.0 };

        self.atk_sm.set_target(tgt_atk, ramp);
        self.pump_sm.set_target(tgt_pump, ramp);
        self.sus_sm.set_target(tgt_sus, ramp);
        self.mix_sm.set_target(tgt_mix, ramp);

        let (a0, a1) = self.atk_sm.advance(n as u32);
        let (pm0, pm1) = self.pump_sm.advance(n as u32);
        let (su0, su1) = self.sus_sm.advance(n as u32);
        let (mx0, mx1) = self.mix_sm.advance(n as u32);

        let r_trans = 1.0 - (-speed / (0.025 * self.sr)).exp();
        let r_sus = 1.0 - (-speed / (0.100 * self.sr)).exp();

        let inv_n = 1.0 / n as f32;
        let (da, dpm, dsu, dmx) = ((a1 - a0) * inv_n, (pm1 - pm0) * inv_n, (su1 - su0) * inv_n, (mx1 - mx0) * inv_n);
        let (mut atk, mut pump, mut sus, mut mix) = (a0, pm0, su0, mx0);

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()).take(n) {
            let xl = if sl.is_finite() { *sl } else { 0.0 };
            let xr = if sr_s.is_finite() { *sr_s } else { 0.0 };
            let peak = xl.abs().max(xr.abs());
            let p2 = (peak * peak).max(ENV_FLOOR);

            self.fast_sq += self.c_fast * (p2 - self.fast_sq);
            self.slow_sq += self.c_slow * (p2 - self.slow_sq);

            let u = ((self.fast_sq / self.slow_sq).sqrt() * 1.5 - 2.0).clamp(0.0, 1.0);
            let t_raw = u * u * (3.0 - 2.0 * u);

            if t_raw >= self.t_env {
                self.t_env = t_raw;
            } else {
                self.t_env += r_trans * (t_raw - self.t_env);
            }
            if self.t_env >= self.s_env {
                self.s_env = self.t_env;
            } else {
                self.s_env += r_sus * (self.t_env - self.s_env);
            }

            let sus_mask = 1.0 - self.s_env;
            let pump_mask = (self.s_env - self.t_env).max(0.0);
            let gain_db = (18.0 * (atk * self.t_env - pump * pump_mask + sus * sus_mask)).clamp(-36.0, 36.0);
            let g = fast_exp2(gain_db * LOG2_10_DIV_20);

            let mut wl = xl * g;
            let mut wr = xr * g;
            if p.clip {
                wl = rational_clip_09(wl);
                wr = rational_clip_09(wr);
            }
            *sl = xl + mix * (wl - xl);
            *sr_s = xr + mix * (wr - xr);

            atk += da;
            pump += dpm;
            sus += dsu;
            mix += dmx;
        }

        self.fast_sq = self.fast_sq.max(ENV_FLOOR);
        self.slow_sq = self.slow_sq.max(ENV_FLOOR);
        self.t_env = flush_tiny(self.t_env);
        self.s_env = flush_tiny(self.s_env);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attack_boosts_transient_and_sustain_cuts_tail() {
        let sr = 48_000.0;
        let make_burst = || {
            let mut l = vec![0.12f32; 9600];
            for (i, s) in l.iter_mut().enumerate().skip(1000).take(120) {
                *s = if i % 4 < 2 { 0.4 } else { -0.4 };
            }
            l
        };

        let mut ts_atk = TransientShaper::new(sr);
        let mut l_atk = make_burst();
        let mut r_atk = l_atk.clone();
        let p_atk = TransientShaperParams { attack: 1.0, ..Default::default() };
        for blk in (0..l_atk.len()).step_by(32) {
            ts_atk.process(&mut l_atk[blk..blk + 32], &mut r_atk[blk..blk + 32], p_atk);
        }
        let burst_peak = l_atk[1000..1120].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(burst_peak > 0.65, "expected boosted transient, peak={burst_peak}");

        let mut ts_sus = TransientShaper::new(sr);
        let mut l_sus = vec![0.3f32; 9600];
        let mut r_sus = l_sus.clone();
        let p_sus = TransientShaperParams { sustain: -1.0, ..Default::default() };
        for blk in (0..l_sus.len()).step_by(32) {
            ts_sus.process(&mut l_sus[blk..blk + 32], &mut r_sus[blk..blk + 32], p_sus);
        }
        assert!(l_sus[9500].abs() < 0.06, "sustain cut should attenuate tail: {}", l_sus[9500]);
    }

    #[test]
    fn clip_bounds_hot_signal_strictly_below_one() {
        let mut ts = TransientShaper::new(48_000.0);
        let p = TransientShaperParams { attack: 1.0, clip: true, ..Default::default() };
        let mut l = vec![4.0f32; 512];
        let mut r = vec![-6.0f32; 512];
        l[0] = f32::NAN;
        for blk in (0..512).step_by(32) {
            ts.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
        }
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 1.0));
    }
}

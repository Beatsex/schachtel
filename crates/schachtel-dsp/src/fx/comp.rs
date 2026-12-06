//! Single-band compressor with a lookahead true-peak limiter mode (FX rack, #62).
//!
//! While the module sits in a rack's 10 slots it always delays its signal by the limiter's
//! lookahead ([`Compressor::latency`], 1.5 ms), whether it is off, compressing or limiting, so
//! the latency reported to the host only changes when the rack order changes. Off, Compress and
//! Limit crossfade over 3 ms.
//!
//! - **Compress:** feed-forward, peak detector per control block on the undelayed input (so it
//!   sees 1.5 ms ahead), soft knee (6 dB), attack / release on the gain reduction in dB, make-up
//!   after. One `log10`, `exp` and `powf` per block; the gain ramps linearly per sample.
//! - **Limit:** brickwall at the threshold (the ceiling); make-up drives the input. Per sample:
//!   a true-peak estimate (the sample plus three Hermite points between it and the one before),
//!   the gain it needs, a sliding minimum over `la + 1` samples, a box filter of length `la`
//!   (fully down when the peak leaves the delay line) and a release that only lets the gain
//!   rise. The driven signal is what gets delayed, so a make-up jump can't overshoot. A ceiling
//!   lowered mid-lookahead applies from the next analysed sample (the host smooths it).

use crate::math::{db_to_gain, flush_tiny};

/// Limiter lookahead in seconds (fixed, so the reported latency doesn't move with a knob).
pub const LIMIT_LOOKAHEAD_S: f32 = 0.0015;
/// Capacity of the lookahead buffers (1.5 ms up to ~340 kHz).
const LA_MAX: usize = 512;
/// Soft-knee width of the compressor in dB.
const KNEE_DB: f32 = 6.0;
/// Crossfade between Off / Compress / Limit in seconds.
const XFADE_S: f32 = 0.003;

/// Control parameters for [`Compressor`].
#[derive(Clone, Copy, Debug)]
pub struct CompParams {
    /// `false` = compressor, `true` = lookahead true-peak limiter.
    pub limit: bool,
    /// Threshold in dBFS (`-60..0`); the ceiling in limiter mode.
    pub thresh_db: f32,
    /// Ratio (`1..20`, compressor only).
    pub ratio: f32,
    /// Attack time in seconds (`0.0001..0.1`, compressor only).
    pub attack_s: f32,
    /// Release time in seconds (`0.01..1`).
    pub release_s: f32,
    /// Make-up gain in dB (`0..36`): after the compressor, into the limiter.
    pub gain_db: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for CompParams {
    fn default() -> Self {
        Self { limit: false, thresh_db: -18.0, ratio: 4.0, attack_s: 0.005, release_s: 0.15, gain_db: 0.0, mix: 1.0 }
    }
}

/// Single-band compressor / true-peak limiter, all buffers preallocated.
#[derive(Clone, Debug)]
pub struct Compressor {
    sr: f32,
    // --- compressor ---
    /// Smoothed gain reduction in dB (<= 0).
    gr_db: f32,
    /// Linear gain at the end of the last block (start of the next ramp).
    gain: f32,
    /// Crossfade weights of the Compress and Limit paths (0 = off).
    w_comp: f32,
    w_lim: f32,
    // --- limiter ---
    la: usize,
    /// Delay lines: the raw input (dry and compressor path) and the driven input (limiter).
    delay: Box<[[f32; LA_MAX]; 2]>,
    delay_drv: Box<[[f32; LA_MAX]; 2]>,
    dpos: usize,
    /// Last two input samples per channel (oldest first) for the true-peak interpolation.
    hist: [[f32; 2]; 2],
    /// Sliding-minimum deque over the last `la` target gains: values and their sample index.
    q_val: Box<[f32; LA_MAX]>,
    q_idx: Box<[u32; LA_MAX]>,
    q_head: usize,
    q_len: usize,
    t: u32,
    /// Box filter over the held minimum.
    box_buf: Box<[f32; LA_MAX]>,
    box_pos: usize,
    box_sum: f64,
    lim_gain: f32,
}

impl Default for Compressor {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Compressor {
    /// Allocate a compressor for `sr` Hz (off the audio thread).
    pub fn new(sr: f32) -> Self {
        let mut c = Self {
            sr: 48_000.0,
            gr_db: 0.0,
            gain: 1.0,
            w_comp: 0.0,
            w_lim: 0.0,
            la: 1,
            delay: Box::new([[0.0; LA_MAX]; 2]),
            delay_drv: Box::new([[0.0; LA_MAX]; 2]),
            dpos: 0,
            hist: [[0.0; 2]; 2],
            q_val: Box::new([1.0; LA_MAX]),
            q_idx: Box::new([0; LA_MAX]),
            q_head: 0,
            q_len: 0,
            t: 0,
            box_buf: Box::new([1.0; LA_MAX]),
            box_pos: 0,
            box_sum: 0.0,
            lim_gain: 1.0,
        };
        c.prepare(sr);
        c
    }

    /// Lookahead in samples for `sr` (the module's latency).
    pub fn lookahead_samples(sr: f32) -> usize {
        ((LIMIT_LOOKAHEAD_S * sr).round() as usize).clamp(1, LA_MAX - 2)
    }

    /// Latency in samples while the module sits in a rack (in every state).
    pub fn latency(&self) -> usize {
        self.la
    }

    /// Update the sample rate and clear all state.
    pub fn prepare(&mut self, sr: f32) {
        self.sr = sr.max(8_000.0);
        self.la = Self::lookahead_samples(self.sr);
        self.reset();
    }

    /// Clear all state (delay lines included).
    pub fn reset(&mut self) {
        self.gr_db = 0.0;
        self.gain = 1.0;
        self.w_comp = 0.0;
        self.w_lim = 0.0;
        self.delay[0].fill(0.0);
        self.delay[1].fill(0.0);
        self.delay_drv[0].fill(0.0);
        self.delay_drv[1].fill(0.0);
        self.dpos = 0;
        self.hist = [[0.0; 2]; 2];
        self.q_head = 0;
        self.q_len = 0;
        self.t = 0;
        self.box_buf.fill(1.0);
        self.box_pos = 0;
        self.box_sum = self.la as f64;
        self.lim_gain = 1.0;
    }

    /// Process one control block in place. `on` = the module's on switch; when off the block is
    /// only delayed (after a crossfade from the last state).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: CompParams, on: bool) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let (l, r) = (&mut l[..n], &mut r[..n]);
        let mix = p.mix.clamp(0.0, 1.0);
        let (tc, tl) = match (on, p.limit) {
            (false, _) => (0.0, 0.0),
            (true, false) => (1.0, 0.0),
            (true, true) => (0.0, 1.0),
        };
        let xstep = 1.0 / (XFADE_S * self.sr);

        // Compressor gain for this block, from the undelayed input (1.5 ms of lookahead).
        let peak = l.iter().chain(r.iter()).fold(0.0f32, |a, &x| a.max(x.abs()));
        let level_db = if peak.is_finite() { 20.0 * peak.max(1e-9).log10() } else { 0.0 };
        let thresh = p.thresh_db.clamp(-60.0, 0.0);
        let slope = 1.0 / p.ratio.clamp(1.0, 20.0) - 1.0;
        let over = level_db - thresh;
        let target = if over <= -0.5 * KNEE_DB {
            0.0
        } else if over >= 0.5 * KNEE_DB {
            slope * over
        } else {
            let x = over + 0.5 * KNEE_DB;
            slope * x * x / (2.0 * KNEE_DB)
        };
        let time = if target < self.gr_db { p.attack_s.clamp(1e-4, 0.1) } else { p.release_s.clamp(0.01, 1.0) };
        let a = (-(n as f32) / (time * self.sr)).exp();
        self.gr_db = flush_tiny(target + (self.gr_db - target) * a);
        let g1 = db_to_gain(self.gr_db + p.gain_db.clamp(0.0, 36.0));
        let dg = (g1 - self.gain) / n as f32;
        let mut gc = self.gain;
        self.gain = g1;

        // Limiter settings.
        let la = self.la;
        let ceil = db_to_gain(thresh);
        let drive = db_to_gain(p.gain_db.clamp(0.0, 36.0));
        let rel = (-1.0 / (p.release_s.clamp(0.01, 1.0) * self.sr)).exp();
        let inv_la = 1.0 / la as f64;

        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            gc += dg;
            self.w_comp += (tc - self.w_comp).clamp(-xstep, xstep);
            self.w_lim += (tl - self.w_lim).clamp(-xstep, xstep);
            let raw = [if x.is_finite() { *x } else { 0.0 }, if y.is_finite() { *y } else { 0.0 }];
            let drv = [(raw[0] * drive).clamp(-1e6, 1e6), (raw[1] * drive).clamp(-1e6, 1e6)];
            // True-peak estimate of the newest interval for both channels.
            let mut tp = 0.0f32;
            for (h, &v) in self.hist.iter_mut().zip(drv.iter()) {
                tp = tp.max(true_peak(h[0], h[1], v));
                *h = [h[1], v];
            }
            let target = if tp > ceil { ceil / tp } else { 1.0 };
            // Sliding minimum over the last `la + 1` targets (monotonic deque): every box window
            // that ends on the sample leaving the delay line then holds that sample's target.
            // Expire first, so the deque never holds more than `la + 1` entries.
            let t = self.t;
            if self.q_len > 0 && t.wrapping_sub(self.q_idx[self.q_head]) > la as u32 {
                self.q_head = (self.q_head + 1) % LA_MAX;
                self.q_len -= 1;
            }
            while self.q_len > 0 {
                let back = (self.q_head + self.q_len - 1) % LA_MAX;
                if self.q_val[back] >= target {
                    self.q_len -= 1;
                } else {
                    break;
                }
            }
            let back = (self.q_head + self.q_len) % LA_MAX;
            self.q_val[back] = target;
            self.q_idx[back] = t;
            self.q_len += 1;
            self.t = t.wrapping_add(1);
            let held = self.q_val[self.q_head];
            // Box filter of the held minimum: fully down by the time the peak leaves the delay.
            self.box_sum += held as f64 - self.box_buf[self.box_pos] as f64;
            self.box_buf[self.box_pos] = held;
            self.box_pos = if self.box_pos + 1 == la { 0 } else { self.box_pos + 1 };
            let boxed = ((self.box_sum * inv_la) as f32).min(1.0);
            // Release: follow a falling gain at once, rise slowly, never above `boxed`.
            let up = boxed + (self.lim_gain - boxed) * rel;
            self.lim_gain = if boxed < self.lim_gain { boxed } else { up.min(boxed) };
            // Delay lines: write the input, read the sample from `la` ago.
            let rd = (self.dpos + LA_MAX - la) % LA_MAX;
            let d = [self.delay[0][rd], self.delay[1][rd]];
            let dd = [self.delay_drv[0][rd], self.delay_drv[1][rd]];
            for ch in 0..2 {
                self.delay[ch][self.dpos] = raw[ch];
                self.delay_drv[ch][self.dpos] = drv[ch];
            }
            self.dpos = (self.dpos + 1) % LA_MAX;
            let out = |ch: usize| {
                let wet_c = d[ch] * gc - d[ch];
                let wet_l = dd[ch] * self.lim_gain - d[ch];
                d[ch] + mix * (self.w_comp * wet_c + self.w_lim * wet_l)
            };
            *x = out(0);
            *y = out(1);
        }
        self.lim_gain = flush_tiny(self.lim_gain);
        // Resynchronize the running sum now and then (f64 drift is tiny, but free to remove).
        if self.box_pos == 0 {
            self.box_sum = self.box_buf[..la].iter().map(|&v| v as f64).sum();
        }
    }
}

/// Peak of `|s3|` and three cubic Hermite points between `s2` and `s3` (`s1..s3` oldest first).
#[inline(always)]
fn true_peak(s1: f32, s2: f32, s3: f32) -> f32 {
    // Catmull-Rom would need the sample after s3 (one more of latency); the slope at s3 is taken
    // one-sided (s3 - s2), which is enough to catch inter-sample overs.
    let m2 = 0.5 * (s3 - s1);
    let m3 = s3 - s2;
    let mut p = s3.abs();
    for t in [0.25f32, 0.5, 0.75] {
        let t2 = t * t;
        let t3 = t2 * t;
        let v =
            (2.0 * t3 - 3.0 * t2 + 1.0) * s2 + (t3 - 2.0 * t2 + t) * m2 + (-2.0 * t3 + 3.0 * t2) * s3 + (t3 - t2) * m3;
        p = p.max(v.abs());
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const SR: f32 = 48_000.0;

    fn run(c: &mut Compressor, x: &[f32], p: CompParams) -> Vec<f32> {
        let mut out = Vec::with_capacity(x.len());
        for chunk in x.chunks(32) {
            let mut l = chunk.to_vec();
            let mut r = chunk.to_vec();
            c.process(&mut l, &mut r, p, true);
            out.extend_from_slice(&l);
        }
        out
    }

    fn sine(hz: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| amp * (TAU * hz * i as f32 / SR).sin()).collect()
    }

    #[test]
    fn compressor_reduces_by_the_ratio_above_the_threshold() {
        let mut c = Compressor::new(SR);
        let p = CompParams { thresh_db: -20.0, ratio: 4.0, ..Default::default() };
        // 0 dBFS sine: 20 dB over -> 15 dB of reduction -> about -15 dB peak.
        let out = run(&mut c, &sine(200.0, 1.0, 48_000), p);
        let peak = out[24_000..].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        let db = 20.0 * peak.log10();
        assert!((db + 15.0).abs() < 1.5, "peak {db:.1} dB");
        // Below the knee: untouched, only delayed by the lookahead.
        let mut c = Compressor::new(SR);
        let quiet = sine(200.0, 0.01, 4800);
        let out = run(&mut c, &quiet, p);
        let la = c.latency();
        assert!((la..quiet.len()).all(|i| (out[i] - quiet[i - la]).abs() < 1e-6));
    }

    #[test]
    fn limiter_holds_the_ceiling_with_a_fixed_latency() {
        let mut c = Compressor::new(SR);
        let p = CompParams { limit: true, thresh_db: -1.0, gain_db: 18.0, ..Default::default() };
        let la = c.latency();
        assert_eq!(la, 72);
        // A loud sine plus sudden spikes: no output sample above the ceiling.
        let mut x = sine(997.0, 0.5, 48_000);
        for i in (1000..48_000).step_by(4321) {
            x[i] = 1.0;
        }
        let out = run(&mut c, &x, p);
        let ceil = db_to_gain(-1.0) * 1.0001;
        let peak = out.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        assert!(peak <= ceil, "peak {peak} over the ceiling {ceil}");
        assert!(out.iter().all(|v| v.is_finite()));
        // Quiet input passes through unchanged, delayed by exactly `la` samples.
        let mut c = Compressor::new(SR);
        let q = sine(440.0, 0.01, 4800);
        let p = CompParams { limit: true, thresh_db: -1.0, gain_db: 0.0, ..Default::default() };
        let out = run(&mut c, &q, p);
        for i in la..q.len() {
            assert!((out[i] - q[i - la]).abs() < 1e-6, "sample {i}");
        }
    }

    #[test]
    fn mix_zero_is_dry_and_nan_input_never_sticks() {
        let mut c = Compressor::new(SR);
        let x = sine(300.0, 0.9, 4800);
        let p = CompParams { thresh_db: -30.0, ratio: 10.0, mix: 0.0, ..Default::default() };
        let la = c.latency();
        assert_eq!(run(&mut c, &x, p)[la..], x[..x.len() - la]);
        for limit in [false, true] {
            let mut c = Compressor::new(SR);
            let p = CompParams { limit, ..Default::default() };
            let mut bad = x.clone();
            bad[100] = f32::NAN;
            bad[200] = f32::INFINITY;
            let out = run(&mut c, &bad, p);
            assert!(out[1000..].iter().all(|v| v.is_finite()), "limit {limit}");
        }
    }

    #[test]
    fn makeup_jump_never_overshoots_the_ceiling() {
        let mut c = Compressor::new(SR);
        let x = sine(1234.0, 0.5, 9600);
        let mut peak = 0.0f32;
        for (b, chunk) in x.chunks(32).enumerate() {
            let gain_db = if b < 100 { 0.0 } else { 36.0 };
            let p = CompParams { limit: true, thresh_db: -3.0, gain_db, ..Default::default() };
            let mut l = chunk.to_vec();
            let mut r = chunk.to_vec();
            c.process(&mut l, &mut r, p, true);
            peak = l.iter().chain(r.iter()).fold(peak, |a, v| a.max(v.abs()));
        }
        assert!(peak <= db_to_gain(-3.0) * 1.0001, "peak {peak}");
    }

    #[test]
    fn off_compress_and_limit_switch_without_clicks_or_latency_jumps() {
        // A slow sine through every state change: off is a pure delay, and the largest
        // sample-to-sample step stays near the sine's own.
        let mut c = Compressor::new(SR);
        let x = sine(110.0, 0.5, 48_000);
        let la = c.latency();
        let mut out = Vec::new();
        for (b, chunk) in x.chunks(32).enumerate() {
            let (on, limit) = match (b / 200) % 4 {
                0 => (false, false),
                1 => (true, false),
                2 => (true, true),
                _ => (false, true),
            };
            let p = CompParams { limit, thresh_db: -12.0, ratio: 8.0, gain_db: 6.0, ..Default::default() };
            let mut l = chunk.to_vec();
            let mut r = chunk.to_vec();
            c.process(&mut l, &mut r, p, on);
            out.extend_from_slice(&l);
        }
        assert!((la..6400).all(|i| (out[i] - x[i - la]).abs() < 1e-6), "off is not a pure delay");
        let own = 0.5 * std::f32::consts::TAU * 110.0 / SR;
        let step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step < 3.0 * own, "step {step} vs sine {own}");
    }
}

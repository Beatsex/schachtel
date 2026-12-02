//! Dedicated Hyper / Dimension stereo unison & ambience expander (Q2).
//!
//! Two serial stages, both preallocated and zero-allocation in `process`:
//! 1. **Hyper:** 1–7 detuned short-delay voices with golden-ratio distributed LFO phases,
//!    pan-spread across stereo, RMS-normalized.
//! 2. **Dimension:** 4-tap short-delay stereo expander with complementary L/R polarity
//!    (`+ - + -` vs `- + - +`) so the added width sums to zero in mono (zero comb filtering).

use std::f32::consts::TAU;

use crate::math::flush_tiny;

const BUF_LEN: usize = 4096;
const BUF_MASK: usize = BUF_LEN - 1;
const MAX_HYPER_VOICES: usize = 7;

/// Control parameters for [`HyperDimension`].
#[derive(Clone, Copy, Debug)]
pub struct HyperDimParams {
    /// Hyper LFO rate in Hz (`0.05..10.0`).
    pub rate_hz: f32,
    /// Hyper modulation depth / detune (`0..1`).
    pub detune: f32,
    /// Number of Hyper unison voices (`1..=7`).
    pub voices: u8,
    /// Hyper dry/wet mix (`0..1`).
    pub hyper_mix: f32,
    /// Dimension expander room size (`0..1`, maps to 4..32 ms).
    pub dim_size: f32,
    /// Dimension expander wet mix (`0..1`).
    pub dim_mix: f32,
}

impl Default for HyperDimParams {
    fn default() -> Self {
        Self { rate_hz: 1.2, detune: 0.35, voices: 4, hyper_mix: 0.45, dim_size: 0.45, dim_mix: 0.35 }
    }
}

/// Preallocated stereo Hyper / Dimension FX module.
pub struct HyperDimension {
    sr: f32,
    buf_l: Box<[f32; BUF_LEN]>,
    buf_r: Box<[f32; BUF_LEN]>,
    dim_buf: Box<[f32; BUF_LEN]>,
    pos: usize,
    phases: [f32; MAX_HYPER_VOICES],
}

impl Default for HyperDimension {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl HyperDimension {
    /// Allocate delay buffers for `sample_rate` Hz (off the audio thread).
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sr: sample_rate.max(8_000.0),
            buf_l: Box::new([0.0; BUF_LEN]),
            buf_r: Box::new([0.0; BUF_LEN]),
            dim_buf: Box::new([0.0; BUF_LEN]),
            pos: 0,
            phases: [0.0; MAX_HYPER_VOICES],
        };
        s.reset();
        s
    }

    /// Update sample rate and clear delay lines.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(8_000.0);
        self.reset();
    }

    /// Clear delay lines and re-seed golden-ratio LFO phases.
    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.dim_buf.fill(0.0);
        self.pos = 0;
        // Golden-ratio phase spacing ensures even chorus density without periodic beating.
        for (i, ph) in self.phases.iter_mut().enumerate() {
            *ph = (i as f32 * 0.618_034).fract();
        }
    }

    #[inline(always)]
    fn read_linear(buf: &[f32; BUF_LEN], pos: usize, delay_samples: f32) -> f32 {
        let d = delay_samples.clamp(1.0, (BUF_LEN - 2) as f32);
        let di = d as usize;
        let frac = d - di as f32;
        let i0 = pos.wrapping_sub(di) & BUF_MASK;
        let i1 = i0.wrapping_sub(1) & BUF_MASK;
        buf[i0] + (buf[i1] - buf[i0]) * frac
    }

    /// Process stereo buffers in place (zero allocation).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: HyperDimParams) {
        let h_mix = p.hyper_mix.clamp(0.0, 1.0);
        let d_mix = p.dim_mix.clamp(0.0, 1.0);
        if h_mix <= 1e-6 && d_mix <= 1e-6 {
            return;
        }
        let sr = self.sr;
        let voices = (p.voices as usize).clamp(1, MAX_HYPER_VOICES);
        let base_rate = p.rate_hz.clamp(0.05, 10.0) / sr;
        let detune = p.detune.clamp(0.0, 1.0);
        let inv_sqrt_v = 1.0 / (voices as f32).sqrt();

        // Prime-ratio base delays (ms) and per-voice rate spreads for up to 7 Hyper voices.
        const BASE_MS: [f32; MAX_HYPER_VOICES] = [4.3, 6.7, 9.1, 11.9, 14.3, 17.1, 19.7];
        const RATE_MUL: [f32; MAX_HYPER_VOICES] = [0.87, 1.13, 0.94, 1.07, 0.81, 1.19, 1.00];
        // Pan positions across [-1, +1] for stereo spread.
        const PAN: [f32; MAX_HYPER_VOICES] = [-0.85, 0.85, -0.50, 0.50, -0.20, 0.20, 0.0];

        // 4-tap Dimension delays scaled by dim_size (4..32 ms).
        let dim_scale = 0.004 + p.dim_size.clamp(0.0, 1.0) * 0.028;
        let dim_taps = [dim_scale * 0.41 * sr, dim_scale * 0.67 * sr, dim_scale * 0.83 * sr, dim_scale * 1.00 * sr];

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let in_l = *sl;
            let in_r = *sr_s;
            let pos = self.pos;
            self.buf_l[pos] = in_l;
            self.buf_r[pos] = in_r;

            // --- Stage 1: Hyper unison delay voices ---
            let (mut hy_l, mut hy_r) = (in_l, in_r);
            if h_mix > 1e-6 {
                let mut sum_l = 0.0f32;
                let mut sum_r = 0.0f32;
                let depth_s = detune * 0.0055 * sr; // up to ±5.5 ms pitch-mod sweep
                for v in 0..voices {
                    let ph = self.phases[v];
                    let lfo = (ph * TAU).sin();
                    let next_ph = ph + base_rate * RATE_MUL[v];
                    self.phases[v] = if next_ph >= 1.0 { next_ph - 1.0 } else { next_ph };

                    let d_samp = (BASE_MS[v] * 0.001 * sr + lfo * depth_s).max(1.0);
                    let tap_l = Self::read_linear(&self.buf_l, pos, d_samp);
                    let tap_r = Self::read_linear(&self.buf_r, pos, d_samp + 1.3);
                    let mono_v = 0.5 * (tap_l + tap_r);
                    let pan = PAN[v];
                    let gl = (0.5 * (1.0 - pan)).sqrt();
                    let gr = (0.5 * (1.0 + pan)).sqrt();
                    sum_l += mono_v * gl;
                    sum_r += mono_v * gr;
                }
                sum_l *= inv_sqrt_v;
                sum_r *= inv_sqrt_v;
                hy_l = in_l * (1.0 - h_mix) + sum_l * h_mix;
                hy_r = in_r * (1.0 - h_mix) + sum_r * h_mix;
            }

            // --- Stage 2: Dimension 4-tap mono-compatible stereo expander ---
            let mono_in = 0.5 * (hy_l + hy_r);
            self.dim_buf[pos] = mono_in;
            let (out_l, out_r) = if d_mix > 1e-6 {
                let t0 = Self::read_linear(&self.dim_buf, pos, dim_taps[0]);
                let t1 = Self::read_linear(&self.dim_buf, pos, dim_taps[1]);
                let t2 = Self::read_linear(&self.dim_buf, pos, dim_taps[2]);
                let t3 = Self::read_linear(&self.dim_buf, pos, dim_taps[3]);
                // Complementary side signal: +side on L, -side on R -> cancels identically in L+R mono sum.
                let side = 0.25 * (t0 - t1 + t2 - t3) * d_mix;
                (hy_l + side, hy_r - side)
            } else {
                (hy_l, hy_r)
            };

            *sl = flush_tiny(out_l);
            *sr_s = flush_tiny(out_r);
            self.pos = (pos + 1) & BUF_MASK;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimension_stage_widens_stereo_and_preserves_exact_mono_sum() {
        let mut fx = HyperDimension::new(48_000.0);
        let n = 4096;
        let orig: Vec<f32> = (0..n).map(|i| (TAU * 220.0 * i as f32 / 48_000.0).sin() * 0.5).collect();
        let mut l = orig.clone();
        let mut r = orig.clone();
        fx.process(
            &mut l,
            &mut r,
            HyperDimParams { hyper_mix: 0.0, dim_size: 0.6, dim_mix: 0.75, ..Default::default() },
        );
        let mut side_energy = 0.0f64;
        let mut max_mono_err = 0.0f32;
        for i in 1024..n {
            side_energy += ((l[i] - r[i]) as f64).powi(2);
            let mono = 0.5 * (l[i] + r[i]);
            max_mono_err = max_mono_err.max((mono - orig[i]).abs());
        }
        assert!(side_energy > 1.0, "Dimension should create stereo width");
        assert!(max_mono_err < 1e-5, "Dimension must cancel cleanly in mono sum (err={max_mono_err})");
    }

    #[test]
    fn hyper_7_voices_stays_bounded_and_finite() {
        let mut fx = HyperDimension::new(48_000.0);
        let n = 4096;
        let mut l: Vec<f32> = (0..n).map(|i| (TAU * 440.0 * i as f32 / 48_000.0).sin() * 0.6).collect();
        let mut r = l.clone();
        fx.process(
            &mut l,
            &mut r,
            HyperDimParams { rate_hz: 2.5, detune: 0.8, voices: 7, hyper_mix: 0.8, dim_size: 0.5, dim_mix: 0.4 },
        );
        let peak = l.iter().chain(r.iter()).fold(0.0f32, |a, &x| {
            assert!(x.is_finite());
            a.max(x.abs())
        });
        assert!(peak > 0.1 && peak < 2.0, "peak={peak}");
    }
}

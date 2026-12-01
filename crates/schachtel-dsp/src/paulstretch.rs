//! Clean-room PaulStretch DSP core (public-domain algorithm: Paul window -> real FFT -> keep
//! magnitudes -> spectral chain -> randomize phases -> real IFFT -> Paul window -> 50% OLA).
//!
//! Designed to run on a worker thread (all large FFT buffers live in [`PaulStretchPlan`]), never
//! on the audio thread. Deterministic per-voice phase RNG via [`XorShift32`].

use std::f32::consts::{SQRT_2, TAU};
use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::rng::XorShift32;

/// Number of supported power-of-two window sizes (`2^12` .. `2^18`).
pub const STRETCH_WINDOW_COUNT: usize = 7;

/// Maximum PaulStretch window size (`2^18 = 262 144` samples).
pub const MAX_STRETCH_WINDOW: usize = 1 << 18;

/// Supported PaulStretch FFT window sizes (`2^12` .. `2^18`). Order matches `oscN_st_win`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StretchWindow {
    /// 4 096 samples (`2^12`).
    W4096 = 0,
    /// 8 192 samples (`2^13`).
    W8192 = 1,
    /// 16 384 samples (`2^14`).
    W16384 = 2,
    /// 32 768 samples (`2^15`).
    W32768 = 3,
    /// 65 536 samples (`2^16`, default).
    #[default]
    W65536 = 4,
    /// 131 072 samples (`2^17`).
    W131072 = 5,
    /// 262 144 samples (`2^18`).
    W262144 = 6,
}

impl StretchWindow {
    /// From registry choice index (`0..=6`, clamped).
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            0 => StretchWindow::W4096,
            1 => StretchWindow::W8192,
            2 => StretchWindow::W16384,
            3 => StretchWindow::W32768,
            4 => StretchWindow::W65536,
            5 => StretchWindow::W131072,
            _ => StretchWindow::W262144,
        }
    }

    /// Registry index (`0..=6`).
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Window length `W` in samples.
    #[inline]
    pub const fn len(self) -> usize {
        1 << (12 + self as usize)
    }

    /// Always false (window length is at least 4096).
    #[inline]
    pub const fn is_empty(self) -> bool {
        false
    }

    /// Synthesis hop length (`W / 2`, 50% overlap).
    #[inline]
    pub const fn hop(self) -> usize {
        self.len() / 2
    }

    /// Non-negative spectrum bin count (`W / 2 + 1`).
    #[inline]
    pub const fn bins(self) -> usize {
        self.len() / 2 + 1
    }
}

/// Spectral chain parameters applied per voice between magnitude analysis and phase randomization.
#[derive(Clone, Copy, Debug)]
pub struct PaulChainParams {
    /// Pitch ratio (`2^((note - root) / 12)`, clamped to `0.0625..=16.0`).
    pub pitch_ratio: f32,
    /// Linear frequency shift in Hz (`-500..=500`).
    pub freq_shift_hz: f32,
    /// Note fundamental frequency in Hz (used by the Harmonics stage).
    pub note_hz: f32,
    /// Sample rate in Hz.
    pub sample_rate: f32,
    /// Harmonics emphasis (`0..=1`; `0` = off).
    pub harmonics: f32,
    /// Sub-octave (-1 oct) spectral mix (`0..=1`).
    pub oct_sub: f32,
    /// Upper-octave (+1 oct) spectral mix (`0..=1`).
    pub oct_hi: f32,
    /// Magnitude spread / bin-domain smoothing (`0..=1`).
    pub spread: f32,
    /// Tonal (+1) vs Noise (-1) separation (`-1..=1`; `0` = neutral).
    pub tonal: f32,
    /// 24 dB/oct spectral highpass cutoff in Hz (`20..=20000`; `<= 20.5` = off).
    pub lo_cut_hz: f32,
    /// 24 dB/oct spectral lowpass cutoff in Hz (`20..=20000`; `>= 19950` = off).
    pub hi_cut_hz: f32,
    /// Spectral magnitude compressor (`0..=1`; `0` = off).
    pub comp: f32,
}

impl Default for PaulChainParams {
    fn default() -> Self {
        Self {
            pitch_ratio: 1.0,
            freq_shift_hz: 0.0,
            note_hz: 261.6256,
            sample_rate: 48_000.0,
            harmonics: 0.0,
            oct_sub: 0.0,
            oct_hi: 0.0,
            spread: 0.0,
            tonal: 0.0,
            lo_cut_hz: 20.0,
            hi_cut_hz: 20_000.0,
            comp: 0.0,
        }
    }
}

/// Build the classic Paul window `w[n] = (1 - (2n/(W-1) - 1)^2)^1.25` and return `(window, norm)`
/// where `norm = 1 / (W * sqrt(2) * mean(w^2))` gives unit RMS gain across random-phase 50% OLA.
pub fn make_paul_window(len: usize) -> (Vec<f32>, f32) {
    let mut w = vec![0.0f32; len];
    let denom = (len.saturating_sub(1)).max(1) as f64;
    let mut sum_sq = 0.0f64;
    for (i, dst) in w.iter_mut().enumerate() {
        let x = 2.0 * (i as f64) / denom - 1.0;
        let base = (1.0 - x * x).max(0.0);
        let v = base.powf(1.25);
        *dst = v as f32;
        sum_sq += v * v;
    }
    let mean_sq = (sum_sq / (len.max(1) as f64)).max(1e-12) as f32;
    let norm = 1.0 / ((len as f32) * SQRT_2 * mean_sq);
    (w, norm)
}

/// Preallocated FFT plan, Paul window and scratch buffers for one [`StretchWindow`] size.
pub struct PaulStretchPlan {
    window_kind: StretchWindow,
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    window: Vec<f32>,
    norm: f32,
    time_buf: Vec<f32>,
    spec_buf: Vec<Complex<f32>>,
    r2c_scratch: Vec<Complex<f32>>,
    c2r_scratch: Vec<Complex<f32>>,
    prefix_buf: Vec<f64>,
    aux_mag: Vec<f32>,
}

impl PaulStretchPlan {
    /// Allocate FFT plans, Paul window and scratch buffers for `window_kind`.
    pub fn new(window_kind: StretchWindow) -> Self {
        let len = window_kind.len();
        let bins = window_kind.bins();
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(len);
        let c2r = planner.plan_fft_inverse(len);
        let r2c_scratch = r2c.make_scratch_vec();
        let c2r_scratch = c2r.make_scratch_vec();
        let (window, norm) = make_paul_window(len);
        Self {
            window_kind,
            r2c,
            c2r,
            window,
            norm,
            time_buf: vec![0.0; len],
            spec_buf: vec![Complex::new(0.0, 0.0); bins],
            r2c_scratch,
            c2r_scratch,
            prefix_buf: vec![0.0; bins + 1],
            aux_mag: vec![0.0; bins],
        }
    }

    /// Window kind this plan serves.
    #[inline]
    pub const fn window_kind(&self) -> StretchWindow {
        self.window_kind
    }

    /// Window length `W` in samples.
    #[inline]
    pub const fn len(&self) -> usize {
        self.window_kind.len()
    }

    /// Always false (window length is at least 4096).
    #[inline]
    pub const fn is_empty(&self) -> bool {
        false
    }

    /// Analyze a `W`-sample time-domain slice into `bins` (`W/2 + 1`) magnitudes.
    pub fn analyze(&mut self, input: &[f32], mag_out: &mut [f32]) {
        let len = self.len();
        let bins = self.window_kind.bins();
        debug_assert_eq!(input.len(), len);
        debug_assert_eq!(mag_out.len(), bins);

        for ((dst, &x), &w) in self.time_buf.iter_mut().zip(input.iter()).zip(self.window.iter()) {
            *dst = x * w;
        }
        let _ = self.r2c.process_with_scratch(&mut self.time_buf, &mut self.spec_buf, &mut self.r2c_scratch);
        for (dst, c) in mag_out.iter_mut().zip(self.spec_buf.iter()) {
            *dst = (c.re * c.re + c.im * c.im).sqrt();
        }
        // Suppress DC and Nyquist to prevent low-frequency rumble from random-phase DC.
        mag_out[0] = 0.0;
        if let Some(last) = mag_out.last_mut() {
            *last = 0.0;
        }
    }

    /// Apply per-note pitch resampling and the spectral chain stages from `src_mag` into `dst_mag`.
    pub fn process_chain(&mut self, src_mag: &[f32], dst_mag: &mut [f32], p: &PaulChainParams) {
        let bins = self.window_kind.bins();
        let len = self.len() as f32;
        debug_assert_eq!(src_mag.len(), bins);
        debug_assert_eq!(dst_mag.len(), bins);

        let ratio = p.pitch_ratio.clamp(0.0625, 16.0);
        let sr = p.sample_rate.max(8_000.0);
        let shift_bins = p.freq_shift_hz.clamp(-500.0, 500.0) * len / sr;
        let max_src = (bins - 2) as f32;

        // 1. Per-note spectral pitch resampling + linear frequency shift.
        dst_mag[0] = 0.0;
        dst_mag[bins - 1] = 0.0;
        if (ratio - 1.0).abs() < 1e-5 && shift_bins.abs() < 1e-4 {
            dst_mag[1..bins - 1].copy_from_slice(&src_mag[1..bins - 1]);
        } else {
            let inv_ratio = 1.0 / ratio;
            for (k, dst) in dst_mag.iter_mut().enumerate().take(bins - 1).skip(1) {
                let s = (k as f32 - shift_bins) * inv_ratio;
                if s >= 1.0 && s < max_src {
                    let i0 = s as usize;
                    let frac = s - i0 as f32;
                    *dst = src_mag[i0] + (src_mag[i0 + 1] - src_mag[i0]) * frac;
                } else {
                    *dst = 0.0;
                }
            }
        }

        // 2. Octave mix (-1 oct and +1 oct).
        let oct_sub = p.oct_sub.clamp(0.0, 1.0);
        let oct_hi = p.oct_hi.clamp(0.0, 1.0);
        if oct_sub > 1e-4 || oct_hi > 1e-4 {
            self.aux_mag.copy_from_slice(dst_mag);
            let sub_g = 0.5 * oct_sub;
            let hi_g = 0.5 * oct_hi;
            let norm = 1.0 / (1.0 + sub_g * sub_g + hi_g * hi_g).sqrt();
            for (k, dst) in dst_mag.iter_mut().enumerate().take(bins - 1).skip(1) {
                let mut v = self.aux_mag[k];
                let k2 = k * 2;
                if sub_g > 0.0 && k2 < bins - 1 {
                    v += sub_g * self.aux_mag[k2];
                }
                if hi_g > 0.0 {
                    let kh = k / 2;
                    if kh >= 1 {
                        v += hi_g * self.aux_mag[kh];
                    }
                }
                *dst = v * norm;
            }
        }

        // 3. Harmonics emphasis around note fundamental.
        let harm = p.harmonics.clamp(0.0, 1.0);
        if harm > 1e-4 {
            let f0_bin = (p.note_hz.max(16.0) * len / sr).max(1.0);
            let inv_f0 = 1.0 / f0_bin;
            let inv_bw = 1.0 / (0.12 * f0_bin).max(1.0);
            let dry = 1.0 - harm;
            let wet = harm * 1.65;
            for (k, dst) in dst_mag.iter_mut().enumerate().take(bins - 1).skip(1) {
                let m = ((k as f32) * inv_f0).round().max(1.0);
                let d = ((k as f32) - m * f0_bin) * inv_bw;
                let g = (-d * d).exp();
                *dst *= dry + wet * g;
            }
        }

        // 4. Spread (O(N) 2-pass prefix-sum box smoothing across bins).
        let spread = p.spread.clamp(0.0, 1.0);
        if spread > 1e-4 {
            let scale = (len / 16_384.0).max(0.5);
            let radius = ((spread * spread * 48.0 * scale).round() as usize).clamp(1, (bins / 8).max(1));
            box_smooth_bins(dst_mag, &mut self.prefix_buf, radius);
            box_smooth_bins(dst_mag, &mut self.prefix_buf, radius);
        }

        // 5. Tonal <-> Noise separation via O(N) local mean floor.
        let tonal = p.tonal.clamp(-1.0, 1.0);
        if tonal.abs() > 1e-4 {
            let radius = ((16.0 * (len / 16_384.0).max(0.5)).round() as usize).clamp(4, 128);
            build_prefix(dst_mag, &mut self.prefix_buf);
            let mut e_in = 0.0f64;
            let mut e_out = 0.0f64;
            for (k, dst) in dst_mag.iter_mut().enumerate().take(bins - 1).skip(1) {
                let lo = k.saturating_sub(radius).max(1);
                let hi = (k + radius).min(bins - 2);
                let mean = ((self.prefix_buf[hi + 1] - self.prefix_buf[lo]) / ((hi - lo + 1) as f64)) as f32;
                let v = *dst;
                e_in += (v as f64) * (v as f64);
                let out = if tonal > 0.0 {
                    // Emphasize peaks standing above the local spectral floor.
                    let peak = (v - mean).max(0.0);
                    v * (1.0 - tonal) + peak * (2.2 * tonal)
                } else {
                    // Suppress peaks and retain the diffuse noise floor.
                    let amt = -tonal;
                    let floor = v.min(mean);
                    v * (1.0 - amt) + floor * amt
                };
                *dst = out;
                e_out += (out as f64) * (out as f64);
            }
            if e_out > 1e-18 && e_in > 1e-18 {
                let makeup = ((e_in / e_out).sqrt() as f32).clamp(0.25, 4.0);
                for dst in dst_mag.iter_mut().take(bins - 1).skip(1) {
                    *dst *= makeup;
                }
            }
        }

        // 6. 24 dB/oct Butterworth spectral highpass & lowpass cuts.
        let lo_on = p.lo_cut_hz > 20.5;
        let hi_on = p.hi_cut_hz < 19_950.0;
        if lo_on || hi_on {
            let hz_per_bin = sr / len;
            let lo_hz = p.lo_cut_hz.clamp(20.0, 20_000.0);
            let inv_hi_hz = 1.0 / p.hi_cut_hz.clamp(20.0, 20_000.0);
            for (k, dst) in dst_mag.iter_mut().enumerate().take(bins - 1).skip(1) {
                let f = (k as f32) * hz_per_bin;
                let mut g = 1.0f32;
                if lo_on {
                    let r = lo_hz / f.max(1e-3);
                    let r2 = r * r;
                    let r4 = r2 * r2;
                    g *= 1.0 / (1.0 + r4 * r4).sqrt();
                }
                if hi_on {
                    let r = f * inv_hi_hz;
                    let r2 = r * r;
                    let r4 = r2 * r2;
                    g *= 1.0 / (1.0 + r4 * r4).sqrt();
                }
                *dst *= g;
            }
        }

        // 7. Spectral compressor (sqrt-blend magnitude compression with RMS makeup).
        let comp = p.comp.clamp(0.0, 1.0);
        if comp > 1e-4 {
            let mut e_in = 0.0f64;
            for &v in dst_mag.iter().take(bins - 1).skip(1) {
                e_in += (v as f64) * (v as f64);
            }
            if e_in > 1e-18 {
                let ref_rms = ((e_in / ((bins - 2) as f64)).sqrt() as f32).max(1e-9);
                let mut e_out = 0.0f64;
                let dry = 1.0 - comp;
                for dst in dst_mag.iter_mut().take(bins - 1).skip(1) {
                    let v = *dst;
                    let c = (v * ref_rms).sqrt();
                    let out = v * dry + c * comp;
                    *dst = out;
                    e_out += (out as f64) * (out as f64);
                }
                if e_out > 1e-18 {
                    let makeup = ((e_in / e_out).sqrt() as f32).clamp(0.25, 4.0);
                    for dst in dst_mag.iter_mut().take(bins - 1).skip(1) {
                        *dst *= makeup;
                    }
                }
            }
        }
    }

    /// Synthesize one `W`-sample windowed time-domain channel from `mag` with deterministic random
    /// phases from `rng`. Output is ready for 50% overlap-add with unit RMS gain.
    pub fn synthesize_channel(&mut self, mag: &[f32], rng: &mut XorShift32, out: &mut [f32]) {
        let len = self.len();
        let bins = self.window_kind.bins();
        debug_assert_eq!(mag.len(), bins);
        debug_assert_eq!(out.len(), len);

        self.spec_buf[0] = Complex::new(0.0, 0.0);
        self.spec_buf[bins - 1] = Complex::new(0.0, 0.0);
        for (dst, &m) in self.spec_buf.iter_mut().zip(mag.iter()).take(bins - 1).skip(1) {
            if m > 0.0 {
                let phase = rng.next_unipolar() * TAU;
                let (s, c) = phase.sin_cos();
                *dst = Complex::new(m * c, m * s);
            } else {
                *dst = Complex::new(0.0, 0.0);
            }
        }

        let _ = self.c2r.process_with_scratch(&mut self.spec_buf, &mut self.time_buf, &mut self.c2r_scratch);
        let norm = self.norm;
        for ((dst, &x), &w) in out.iter_mut().zip(self.time_buf.iter()).zip(self.window.iter()) {
            *dst = x * w * norm;
        }
    }
}

#[inline]
fn build_prefix(src: &[f32], prefix: &mut [f64]) {
    let mut acc = 0.0f64;
    prefix[0] = 0.0;
    for (i, &v) in src.iter().enumerate() {
        acc += v as f64;
        prefix[i + 1] = acc;
    }
}

fn box_smooth_bins(mag: &mut [f32], prefix: &mut [f64], radius: usize) {
    let bins = mag.len();
    if bins <= 3 || radius == 0 {
        return;
    }
    build_prefix(mag, prefix);
    for (k, dst) in mag.iter_mut().enumerate().take(bins - 1).skip(1) {
        let lo = k.saturating_sub(radius).max(1);
        let hi = (k + radius).min(bins - 2);
        *dst = ((prefix[hi + 1] - prefix[lo]) / ((hi - lo + 1) as f64)) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paul_window_endpoints_and_symmetry() {
        let (w, norm) = make_paul_window(4096);
        assert!(w[0].abs() < 1e-6);
        assert!(w[4095].abs() < 1e-6);
        assert!((w[2048] - 1.0).abs() < 1e-3);
        assert!(norm.is_finite() && norm > 0.0);
        for i in 0..2048 {
            assert!((w[i] - w[4095 - i]).abs() < 1e-5);
        }
    }

    #[test]
    fn stretched_sine_preserves_frequency_and_rms_energy() {
        let sr = 48_000.0f32;
        let freq = 440.0f32;
        let win = StretchWindow::W4096;
        let wlen = win.len();
        let hop = win.hop();
        let mut plan = PaulStretchPlan::new(win);

        // Input sine wave of amplitude 0.8 (RMS = 0.8 / sqrt(2) ~= 0.5657).
        let amp = 0.8f32;
        let input: Vec<f32> = (0..wlen).map(|i| amp * (TAU * freq * (i as f32) / sr).sin()).collect();
        let in_rms = (input.iter().map(|&x| x * x).sum::<f32>() / (wlen as f32)).sqrt();

        let mut src_mag = vec![0.0f32; win.bins()];
        let mut dst_mag = vec![0.0f32; win.bins()];
        plan.analyze(&input, &mut src_mag);
        plan.process_chain(&src_mag, &mut dst_mag, &PaulChainParams { sample_rate: sr, ..Default::default() });

        // Overlap-add 16 hops into a continuous stretched stream.
        let mut rng = XorShift32::new(42);
        let mut frame = vec![0.0f32; wlen];
        let mut prev_half = vec![0.0f32; hop];
        let mut out = Vec::with_capacity(16 * hop);
        for h in 0..16 {
            plan.synthesize_channel(&dst_mag, &mut rng, &mut frame);
            if h > 0 {
                for i in 0..hop {
                    out.push(prev_half[i] + frame[i]);
                }
            }
            prev_half.copy_from_slice(&frame[hop..]);
        }

        // Measure steady-state RMS and spectral peak.
        let out_rms = (out.iter().map(|&x| x * x).sum::<f32>() / (out.len() as f32)).sqrt();
        let db_diff = 20.0 * (out_rms / in_rms).log10();
        assert!(db_diff.abs() < 1.2, "RMS drift too large: {db_diff:.2} dB (in={in_rms:.4}, out={out_rms:.4})");

        let mut check_mag = vec![0.0f32; win.bins()];
        plan.analyze(&out[hop..hop + wlen], &mut check_mag);
        let (peak_bin, _) = check_mag.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap();
        let peak_hz = (peak_bin as f32) * sr / (wlen as f32);
        assert!((peak_hz - freq).abs() < 25.0, "expected spectral peak near {freq} Hz, got {peak_hz:.1} Hz");
    }

    #[test]
    fn pitch_ratio_moves_spectral_peak_by_octave() {
        let sr = 48_000.0f32;
        let freq = 440.0f32;
        let win = StretchWindow::W4096;
        let mut plan = PaulStretchPlan::new(win);
        let input: Vec<f32> = (0..win.len()).map(|i| (TAU * freq * (i as f32) / sr).sin()).collect();
        let mut src_mag = vec![0.0f32; win.bins()];
        let mut dst_mag = vec![0.0f32; win.bins()];
        plan.analyze(&input, &mut src_mag);

        let params = PaulChainParams { pitch_ratio: 2.0, sample_rate: sr, ..Default::default() };
        plan.process_chain(&src_mag, &mut dst_mag, &params);
        let (peak_bin, _) = dst_mag.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap();
        let peak_hz = (peak_bin as f32) * sr / (win.len() as f32);
        assert!((peak_hz - freq * 2.0).abs() < 25.0, "expected octave peak near 880 Hz, got {peak_hz:.1} Hz");
    }

    #[test]
    fn spectral_chain_stages_shape_spectrum_without_nan() {
        let sr = 48_000.0f32;
        let win = StretchWindow::W4096;
        let mut plan = PaulStretchPlan::new(win);
        let input: Vec<f32> = (0..win.len())
            .map(|i| {
                let t = (i as f32) / sr;
                0.5 * (TAU * 220.0 * t).sin() + 0.3 * (TAU * 1500.0 * t).sin() + 0.2 * (TAU * 6000.0 * t).sin()
            })
            .collect();
        let mut src_mag = vec![0.0f32; win.bins()];
        let mut dst_mag = vec![0.0f32; win.bins()];
        plan.analyze(&input, &mut src_mag);

        let params = PaulChainParams {
            pitch_ratio: 1.0,
            freq_shift_hz: 25.0,
            note_hz: 220.0,
            sample_rate: sr,
            harmonics: 0.6,
            oct_sub: 0.5,
            oct_hi: 0.5,
            spread: 0.4,
            tonal: 0.5,
            lo_cut_hz: 120.0,
            hi_cut_hz: 3000.0,
            comp: 0.5,
        };
        plan.process_chain(&src_mag, &mut dst_mag, &params);
        assert!(dst_mag.iter().all(|x| x.is_finite() && *x >= 0.0));
        // High-cut at 3 kHz should strongly attenuate 6 kHz energy.
        let bin_6k = ((6000.0 * (win.len() as f32) / sr).round() as usize).min(win.bins() - 2);
        assert!(dst_mag[bin_6k] < src_mag[bin_6k] * 0.25);
    }
}

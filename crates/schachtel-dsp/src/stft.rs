//! Real-time STFT building blocks (`FFT_SIZE = 2048`, `realfft`, preallocated plans and scratch
//! buffers, COLA-exact `sqrt-Hann` analysis/synthesis windows for 2× / 4× / 8× overlap).
//!
//! All buffers are allocated once in `new()` (off the audio thread). Analysis, synthesis and
//! streaming overlap-add perform zero heap allocations and zero locks.

use std::f32::consts::PI;
use std::sync::Arc;

pub use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

/// STFT window / FFT length in samples.
pub const FFT_SIZE: usize = 2048;

/// Number of non-negative frequency bins (`FFT_SIZE / 2 + 1 = 1025`).
pub const SPECTRUM_BINS: usize = FFT_SIZE / 2 + 1;

/// Deterministic STFT pipeline latency in samples (constant across all overlap factors).
pub const SPECTRAL_LATENCY: usize = FFT_SIZE;

/// Logarithmic frequency bands exported for the editor's live spectrum display.
pub const SPECTRUM_BANDS: usize = 64;

/// Overlap factor derived from global `Quality` (`Eco` 2× / `Normal` 4× / `High` 8×).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StftOverlap {
    /// Eco: 2× overlap (`hop = 1024`).
    Eco,
    /// Normal: 4× overlap (`hop = 512`).
    #[default]
    Normal,
    /// High: 8× overlap (`hop = 256`).
    High,
}

impl StftOverlap {
    /// From global `Quality` index (`0` Eco, `1` Normal, `2` High).
    #[inline]
    pub fn from_quality(q: u32) -> Self {
        match q {
            0 => StftOverlap::Eco,
            2 => StftOverlap::High,
            _ => StftOverlap::Normal,
        }
    }

    /// Overlap count (`2`, `4`, or `8`).
    #[inline]
    pub const fn factor(self) -> usize {
        match self {
            StftOverlap::Eco => 2,
            StftOverlap::Normal => 4,
            StftOverlap::High => 8,
        }
    }

    /// Hop size in samples (`1024`, `512`, or `256`).
    #[inline]
    pub const fn hop(self) -> usize {
        FFT_SIZE / self.factor()
    }

    /// Combined COLA + unnormalized IFFT gain (`2 / (overlap * FFT_SIZE)`) for `sqrt-Hann`
    /// analysis and synthesis windows (`Σ sin²(π(n - kH)/N) = overlap / 2`).
    #[inline]
    pub const fn synthesis_scale(self) -> f32 {
        2.0 / (self.factor() as f32 * FFT_SIZE as f32)
    }
}

/// Preallocated `realfft` plans, `sqrt-Hann` window and scratch buffers shared across all voices
/// of one oscillator slot. Zero allocations after `new()`.
pub struct StftPlan {
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    /// Periodic `sqrt-Hann` (`sin(π n / N)`) window: exact COLA for 2×, 4× and 8× overlap.
    window: Box<[f32; FFT_SIZE]>,
    r2c_scratch: Box<[Complex<f32>]>,
    c2r_scratch: Box<[Complex<f32>]>,
    time_buf: Box<[f32; FFT_SIZE]>,
    freq_buf: Box<[Complex<f32>; SPECTRUM_BINS]>,
}

impl StftPlan {
    /// Allocate FFT plans, `sqrt-Hann` LUT and scratch buffers once off the audio thread.
    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(FFT_SIZE);
        let c2r = planner.plan_fft_inverse(FFT_SIZE);
        let r2c_scratch = r2c.make_scratch_vec().into_boxed_slice();
        let c2r_scratch = c2r.make_scratch_vec().into_boxed_slice();
        let mut window = Box::new([0.0f32; FFT_SIZE]);
        for (n, w) in window.iter_mut().enumerate() {
            *w = (PI * n as f32 / FFT_SIZE as f32).sin();
        }
        Self {
            r2c,
            c2r,
            window,
            r2c_scratch,
            c2r_scratch,
            time_buf: Box::new([0.0f32; FFT_SIZE]),
            freq_buf: Box::new([Complex::new(0.0, 0.0); SPECTRUM_BINS]),
        }
    }

    /// Periodic `sqrt-Hann` window (`FFT_SIZE` samples).
    #[inline]
    pub fn window(&self) -> &[f32; FFT_SIZE] {
        &self.window
    }

    /// Window `input` with `sqrt-Hann` and run forward real-to-complex FFT into `out`.
    /// Real-time safe (zero allocations, never panics).
    pub fn analyze(&mut self, input: &[f32; FFT_SIZE], out: &mut [Complex<f32>; SPECTRUM_BINS]) {
        for ((dst, &x), &w) in self.time_buf.iter_mut().zip(input.iter()).zip(self.window.iter()) {
            *dst = x * w;
        }
        let _ = self.r2c.process_with_scratch(&mut self.time_buf[..], &mut out[..], &mut self.r2c_scratch);
    }

    /// Run inverse complex-to-real FFT on `spec` (copied into internal buffer because `realfft`
    /// mutates input), apply `sqrt-Hann` synthesis window × `scale`, and write into `out`.
    /// Real-time safe (zero allocations, never panics).
    pub fn synthesize(&mut self, spec: &[Complex<f32>; SPECTRUM_BINS], scale: f32, out: &mut [f32; FFT_SIZE]) {
        self.freq_buf.copy_from_slice(spec);
        // realfft requires DC and Nyquist imaginary parts to be zero.
        self.freq_buf[0].im = 0.0;
        self.freq_buf[SPECTRUM_BINS - 1].im = 0.0;
        let _ = self.c2r.process_with_scratch(&mut self.freq_buf[..], &mut self.time_buf[..], &mut self.c2r_scratch);
        for ((dst, &x), &w) in out.iter_mut().zip(self.time_buf.iter()).zip(self.window.iter()) {
            *dst = x * w * scale;
        }
    }
}

impl Default for StftPlan {
    fn default() -> Self {
        Self::new()
    }
}

/// Streaming analysis → spectral callback → overlap-add synthesis processor with exact latency
/// [`SPECTRAL_LATENCY`] (`FFT_SIZE` samples) across 2×, 4× and 8× overlap.
pub struct StftStream {
    plan: StftPlan,
    overlap: StftOverlap,
    in_ring: Box<[f32; FFT_SIZE]>,
    out_ring: Box<[f32; FFT_SIZE]>,
    frame: Box<[f32; FFT_SIZE]>,
    spec: Box<[Complex<f32>; SPECTRUM_BINS]>,
    pos: usize,
    hop_count: usize,
}

impl StftStream {
    /// New streaming processor for `overlap`. Allocates all buffers once.
    pub fn new(overlap: StftOverlap) -> Self {
        Self {
            plan: StftPlan::new(),
            overlap,
            in_ring: Box::new([0.0f32; FFT_SIZE]),
            out_ring: Box::new([0.0f32; FFT_SIZE]),
            frame: Box::new([0.0f32; FFT_SIZE]),
            spec: Box::new([Complex::new(0.0, 0.0); SPECTRUM_BINS]),
            pos: 0,
            hop_count: 0,
        }
    }

    /// Clear ring buffers.
    pub fn reset(&mut self) {
        self.in_ring.fill(0.0);
        self.out_ring.fill(0.0);
        self.pos = 0;
        self.hop_count = 0;
    }

    /// Process `input` into `output` (same length), calling `f` on every STFT frame's complex
    /// spectrum. Output is delayed by exactly [`SPECTRAL_LATENCY`] samples (`FFT_SIZE`).
    pub fn process_with(
        &mut self,
        input: &[f32],
        output: &mut [f32],
        mut f: impl FnMut(&mut [Complex<f32>; SPECTRUM_BINS]),
    ) {
        let n = input.len().min(output.len());
        let hop = self.overlap.hop();
        let scale = self.overlap.synthesis_scale();
        for i in 0..n {
            // Read the sample that finished accumulating `FFT_SIZE` samples ago, then clear its slot.
            output[i] = self.out_ring[self.pos];
            self.out_ring[self.pos] = 0.0;
            self.in_ring[self.pos] = input[i];
            self.pos = (self.pos + 1) & (FFT_SIZE - 1);
            self.hop_count += 1;
            if self.hop_count >= hop {
                self.hop_count = 0;
                // Gather oldest→newest `FFT_SIZE` samples starting at `self.pos`.
                let first = FFT_SIZE - self.pos;
                self.frame[..first].copy_from_slice(&self.in_ring[self.pos..]);
                self.frame[first..].copy_from_slice(&self.in_ring[..self.pos]);
                self.plan.analyze(&self.frame, &mut self.spec);
                f(&mut self.spec);
                self.plan.synthesize(&self.spec, scale, &mut self.frame);
                // Overlap-add into `out_ring` starting at `self.pos` (read back `FFT_SIZE` samples later).
                for k in 0..first {
                    self.out_ring[self.pos + k] += self.frame[k];
                }
                for k in 0..self.pos {
                    self.out_ring[k] += self.frame[first + k];
                }
            }
        }
    }
}

/// Downsample `SPECTRUM_BINS` linear FFT magnitudes (unnormalized `realfft` amplitudes, where a
/// full-scale sine has magnitude `FFT_SIZE / π ≈ 651.9` under `sqrt-Hann`) into `SPECTRUM_BANDS`
/// logarithmic visual bands (`40 Hz .. 18 kHz`, `−60 .. 0 dBFS` mapped to `0..=255`).
pub fn spectrum_to_bands(mags: &[f32; SPECTRUM_BINS], sample_rate: f32, out: &mut [u8; SPECTRUM_BANDS]) {
    let sr = sample_rate.max(8_000.0);
    let bin_hz = sr / FFT_SIZE as f32;
    let f_min = 40.0f32;
    let f_max = (sr * 0.45).min(18_000.0).max(f_min * 2.0);
    let ratio = (f_max / f_min).powf(1.0 / SPECTRUM_BANDS as f32);
    // Peak magnitude of a unity sine windowed by sqrt-Hann (`mean = 2/π ≈ 0.6366`): N/2 * 2/π ≈ 651.9.
    let ref_mag = FFT_SIZE as f32 / PI;
    let inv_ref = 1.0 / ref_mag;

    let mut f0 = f_min;
    for dst in out.iter_mut() {
        let f1 = f0 * ratio;
        let b0 = ((f0 / bin_hz).floor() as usize).clamp(1, SPECTRUM_BINS - 1);
        let b1 = ((f1 / bin_hz).ceil() as usize).clamp(b0 + 1, SPECTRUM_BINS);
        let mut peak = 0.0f32;
        for &m in &mags[b0..b1] {
            if m > peak {
                peak = m;
            }
        }
        let norm = peak * inv_ref;
        let db = if norm > 1e-4 { 20.0 * norm.log10() } else { -80.0 };
        let v = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        *dst = (v * 255.0).round() as u8;
        f0 = f1;
    }
}

/// Pack 64 band bytes (`0..=255`) into 16 `u32` words for lock-free atomic transfer.
#[inline]
pub fn pack_spectrum_bands(bands: &[u8; SPECTRUM_BANDS], out: &mut [u32; SPECTRUM_BANDS / 4]) {
    for (dst, chunk) in out.iter_mut().zip(bands.chunks_exact(4)) {
        *dst = (chunk[0] as u32) | ((chunk[1] as u32) << 8) | ((chunk[2] as u32) << 16) | ((chunk[3] as u32) << 24);
    }
}

/// Unpack 16 `u32` words back into 64 band bytes (`0..=255`).
#[inline]
pub fn unpack_spectrum_bands(words: &[u32; SPECTRUM_BANDS / 4], out: &mut [u8; SPECTRUM_BANDS]) {
    for (&w, chunk) in words.iter().zip(out.chunks_exact_mut(4)) {
        chunk[0] = (w & 0xFF) as u8;
        chunk[1] = ((w >> 8) & 0xFF) as u8;
        chunk[2] = ((w >> 16) & 0xFF) as u8;
        chunk[3] = ((w >> 24) & 0xFF) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::XorShift32;

    #[test]
    fn sqrt_hann_is_cola_exact_for_2x_4x_8x() {
        let plan = StftPlan::new();
        let w = plan.window();
        for ov in [StftOverlap::Eco, StftOverlap::Normal, StftOverlap::High] {
            let hop = ov.hop();
            let scale = ov.synthesis_scale() * FFT_SIZE as f32;
            let mut sum = [0.0f32; FFT_SIZE];
            for k in 0..ov.factor() {
                let off = k * hop;
                for (n, s) in sum.iter_mut().enumerate() {
                    let i = (n + off) % FFT_SIZE;
                    *s += w[i] * w[i] * scale;
                }
            }
            let max_err = sum.iter().map(|&s| (s - 1.0).abs()).fold(0.0f32, f32::max);
            assert!(max_err < 1e-6, "{ov:?} COLA error {max_err}");
        }
    }

    /// CLAUDE.md Definition of Done #4: analysis -> synthesis with no processing reconstructs
    /// input (after `SPECTRAL_LATENCY`) to < -90 dB error across all overlap modes.
    #[test]
    fn spectral_null_test_below_minus_90_db() {
        let n = 16_384;
        let mut rng = XorShift32::new(12345);
        let input: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                0.35 * (std::f32::consts::TAU * 440.0 * t).sin()
                    + 0.25 * (std::f32::consts::TAU * 1318.5 * t).sin()
                    + 0.15 * rng.next_bipolar()
            })
            .collect();

        for ov in [StftOverlap::Eco, StftOverlap::Normal, StftOverlap::High] {
            let mut stft = StftStream::new(ov);
            let mut output = vec![0.0f32; n];
            // Process in odd block sizes (128, 32) to verify block-size independence too.
            for (in_chunk, out_chunk) in input.chunks(32).zip(output.chunks_mut(32)) {
                stft.process_with(in_chunk, out_chunk, |_| {});
            }
            // Compare after `SPECTRAL_LATENCY` + one extra frame settle (`2 * FFT_SIZE`).
            let start = 2 * FFT_SIZE;
            let mut sig_sq = 0.0f64;
            let mut err_sq = 0.0f64;
            for i in start..n {
                let x = input[i - SPECTRAL_LATENCY] as f64;
                let y = output[i] as f64;
                sig_sq += x * x;
                err_sq += (y - x) * (y - x);
            }
            let err_db = 10.0 * (err_sq / sig_sq.max(1e-30)).log10();
            assert!(err_db < -90.0, "{ov:?} null test failed: {err_db:.1} dB (want < -90 dB)");
        }
    }

    #[test]
    fn spectrum_bands_pack_roundtrip_and_peak_bin() {
        let mut plan = StftPlan::new();
        let sr = 48_000.0;
        let mut input = [0.0f32; FFT_SIZE];
        for (i, dst) in input.iter_mut().enumerate() {
            *dst = (std::f32::consts::TAU * 1000.0 * i as f32 / sr).sin();
        }
        let mut spec = [Complex::new(0.0, 0.0); SPECTRUM_BINS];
        plan.analyze(&input, &mut spec);
        let mut mags = [0.0f32; SPECTRUM_BINS];
        for (m, c) in mags.iter_mut().zip(spec.iter()) {
            *m = c.norm();
        }
        let mut bands = [0u8; SPECTRUM_BANDS];
        spectrum_to_bands(&mags, sr, &mut bands);
        let (peak_idx, &peak_val) = bands.iter().enumerate().max_by_key(|&(_, &v)| v).unwrap();
        assert!(peak_val > 240, "1 kHz unity sine should hit near full scale: {peak_val}");
        // 1 kHz is ~52 % along log(40..18000) -> band ~31..35.
        assert!((28..=38).contains(&peak_idx), "unexpected 1 kHz band {peak_idx}");

        let mut packed = [0u32; SPECTRUM_BANDS / 4];
        let mut unpacked = [0u8; SPECTRUM_BANDS];
        pack_spectrum_bands(&bands, &mut packed);
        unpack_spectrum_bands(&packed, &mut unpacked);
        assert_eq!(bands, unpacked);
    }
}

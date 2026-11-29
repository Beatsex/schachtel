//! Small FFT helpers shared by table building and tests (never called on the audio thread).

use realfft::num_complex::Complex;
use realfft::RealFftPlanner;

/// Magnitude spectrum (|X[k]|, k = 0..=n/2) of `x` with a Hann window. Allocates; off-thread only.
pub fn hann_magnitudes(x: &[f32]) -> Vec<f32> {
    let n = x.len();
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n);
    let mut input: Vec<f32> = x
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos();
            v * w
        })
        .collect();
    let mut out = vec![Complex::new(0.0f32, 0.0); n / 2 + 1];
    // Lengths match the plan by construction, so this cannot fail.
    let _ = fft.process(&mut input, &mut out);
    out.iter().map(|c| c.norm()).collect()
}

/// Magnitude spectrum with a 4-term Blackman-Harris window (sidelobes ≈ -92 dB), for aliasing
/// measurements. Allocates; off-thread only.
pub fn bh_magnitudes(x: &[f32]) -> Vec<f32> {
    let n = x.len();
    let mut planner = RealFftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(n);
    let tau = std::f64::consts::TAU;
    let mut input: Vec<f64> = x
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let a = tau * i as f64 / n as f64;
            let w = 0.35875 - 0.48829 * a.cos() + 0.14128 * (2.0 * a).cos() - 0.01168 * (3.0 * a).cos();
            v as f64 * w
        })
        .collect();
    let mut out = vec![Complex::new(0.0f64, 0.0); n / 2 + 1];
    let _ = fft.process(&mut input, &mut out);
    out.iter().map(|c| c.norm() as f32).collect()
}

/// Ratio in dB of non-harmonic to harmonic energy for a periodic signal with fundamental
/// `freq` (Hz) at `sample_rate`. Bins within ±5 of a harmonic count as harmonic.
pub fn alias_ratio_db(x: &[f32], freq: f64, sample_rate: f64) -> f32 {
    let m = bh_magnitudes(x);
    let bin_hz = sample_rate / x.len() as f64;
    let (mut harm, mut alias) = (0.0f64, 0.0f64);
    for (k, v) in m.iter().enumerate().skip(6) {
        let f = k as f64 * bin_hz;
        let h = (f / freq).round();
        let p = (*v as f64).powi(2);
        if h >= 1.0 && (f - h * freq).abs() <= 5.0 * bin_hz {
            harm += p;
        } else {
            alias += p;
        }
    }
    (10.0 * (alias.max(1e-30) / harm).log10()) as f32
}

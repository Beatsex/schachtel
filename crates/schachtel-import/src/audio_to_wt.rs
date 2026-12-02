//! Pitch-tracked Audio -> Wavetable converter (Q3).
//!
//! Converts any mono audio sample (vocals, bass one-shots, acoustic instruments, field recordings)
//! into a phase-aligned, DC-free, 2048-sample-per-frame wavetable using normalized autocorrelation
//! pitch estimation and positive-going zero-crossing alignment.

use schachtel_dsp::wavetable::FRAME_SIZE;

use crate::wavetable::resample_frame_to_2048;

/// Result of pitch-tracked audio-to-wavetable extraction.
#[derive(Clone, Debug)]
pub struct ExtractedWavetable {
    /// Detected fundamental frequency in Hz.
    pub detected_hz: f32,
    /// Detected fundamental period in samples.
    pub period_samples: usize,
    /// Phase-aligned, DC-removed, peak-normalized 2048-sample frames.
    pub frames: Vec<[f32; FRAME_SIZE]>,
}

/// Estimate the fundamental period (in samples) of `samples` via normalized autocorrelation
/// over `[40 Hz, 2000 Hz]`. Returns `None` if the signal is silent or too short.
pub fn estimate_period_samples(samples: &[f32], sample_rate: f32) -> Option<usize> {
    let sr = sample_rate.max(8_000.0);
    let min_lag = ((sr / 2_000.0).round() as usize).max(16);
    let max_lag = ((sr / 40.0).round() as usize).min(samples.len() / 2);
    if max_lag <= min_lag || samples.len() < min_lag * 3 {
        return None;
    }

    // Analyze a window from the loudest region of the sample (up to 4096 samples).
    let win_len = (max_lag * 2).min(samples.len()).min(4096);
    let start = samples.len().saturating_sub(win_len) / 3;
    let win = &samples[start..start + win_len];

    let energy: f64 = win.iter().map(|&x| (x as f64) * (x as f64)).sum();
    if energy < 1e-8 {
        return None;
    }

    let search_max = max_lag.min(win_len / 2);
    let mut best_lag = min_lag;
    let mut best_corr = -1.0f64;

    for lag in min_lag..=search_max {
        let len = win_len - lag;
        let mut num = 0.0f64;
        let mut e0 = 0.0f64;
        let mut e1 = 0.0f64;
        for i in 0..len {
            let a = win[i] as f64;
            let b = win[i + lag] as f64;
            num += a * b;
            e0 += a * a;
            e1 += b * b;
        }
        let denom = (e0 * e1).sqrt();
        if denom > 1e-12 {
            let corr = num / denom;
            if corr > best_corr {
                best_corr = corr;
                best_lag = lag;
            }
        }
    }

    // Prefer the shortest strong harmonic sub-multiple if it correlates almost as well (> 95% of peak)
    // to avoid octave-down locking.
    for div in [2usize, 3, 4] {
        let sub = best_lag / div;
        if sub >= min_lag {
            let len = win_len - sub;
            let mut num = 0.0f64;
            let mut e0 = 0.0f64;
            let mut e1 = 0.0f64;
            for i in 0..len {
                let a = win[i] as f64;
                let b = win[i + sub] as f64;
                num += a * b;
                e0 += a * a;
                e1 += b * b;
            }
            let denom = (e0 * e1).sqrt();
            if denom > 1e-12 && (num / denom) >= best_corr * 0.96 {
                best_lag = sub;
                break;
            }
        }
    }

    Some(best_lag)
}

/// Convert mono audio `samples` at `sample_rate` Hz into up to `max_frames` (clamped to `1..=256`)
/// phase-aligned, DC-free 2048-sample wavetable frames.
pub fn audio_to_wavetable(samples: &[f32], sample_rate: f32, max_frames: usize) -> Option<ExtractedWavetable> {
    let period = estimate_period_samples(samples, sample_rate)?;
    let n_frames = max_frames.clamp(1, 256).min((samples.len() / period).max(1));
    let span = samples.len().saturating_sub(period + 1);
    let mut frames = Vec::with_capacity(n_frames);

    for f in 0..n_frames {
        let base = if n_frames > 1 { f * span / (n_frames - 1) } else { 0 };
        // Snap to nearest positive-going zero crossing within one period for phase coherence.
        let mut start = base;
        let search_end = (base + period).min(samples.len().saturating_sub(period + 1));
        for i in base..search_end {
            if samples[i] <= 0.0 && samples[i + 1] > 0.0 {
                start = i;
                break;
            }
        }
        let end = (start + period).min(samples.len());
        if end - start < 8 {
            continue;
        }
        let mut resampled = resample_frame_to_2048(&samples[start..end]);
        // Remove DC offset and normalize frame peak safely.
        let mean = resampled.iter().copied().sum::<f32>() / FRAME_SIZE as f32;
        let mut peak = 0.0f32;
        for v in &mut resampled {
            *v -= mean;
            peak = peak.max(v.abs());
        }
        if peak > 1e-4 {
            let inv = 0.98 / peak;
            for v in &mut resampled {
                *v *= inv;
            }
        }
        frames.push(resampled);
    }

    if frames.is_empty() {
        return None;
    }
    Some(ExtractedWavetable { detected_hz: sample_rate / period as f32, period_samples: period, frames })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn pitch_tracked_110hz_sample_extracts_aligned_wavetable() {
        let sr = 48_000.0f32;
        let hz = 110.0f32;
        let n = 48_000usize;
        let audio: Vec<f32> = (0..n)
            .map(|i| {
                let ph = TAU * hz * i as f32 / sr;
                0.7 * ph.sin() + 0.25 * (2.0 * ph).sin()
            })
            .collect();
        let wt = audio_to_wavetable(&audio, sr, 32).expect("extraction succeeds");
        let cents_err = 1200.0 * (wt.detected_hz / hz).log2().abs();
        assert!(cents_err < 5.0, "detected {} Hz (err {:.2} cents)", wt.detected_hz, cents_err);
        assert_eq!(wt.frames.len(), 32);
        for f in &wt.frames {
            let mean: f32 = f.iter().copied().sum::<f32>() / FRAME_SIZE as f32;
            assert!(mean.abs() < 1e-4, "frame DC offset {mean}");
        }
    }
}

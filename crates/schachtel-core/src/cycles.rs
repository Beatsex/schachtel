//! Cutting plain audio into wavetable frames (off the audio thread): Serum-style sidecar text files
//! that name the samples per cycle, and a "pitch average" fallback that finds one period for the
//! whole file and cuts it into cycles of that length (see `docs/formats/serum-wavetables.md`).

use std::path::Path;

use schachtel_dsp::interp::hermite;
use schachtel_dsp::wavetable::{FRAME_SIZE, MAX_FRAMES};

/// Samples per cycle from a sidecar file: `<stem>.txt` next to `path`, else `FolderInfo.txt` in the
/// same folder. Line 1 must read `[N]` with N in 32..=9999; other lines are ignored.
pub fn sidecar_frame_size(path: &Path) -> Option<usize> {
    let own = path.with_extension("txt");
    let folder = path.parent().map(|d| d.join("FolderInfo.txt"));
    [Some(own), folder].into_iter().flatten().find_map(|p| parse_sidecar(&std::fs::read_to_string(p).ok()?))
}

fn parse_sidecar(text: &str) -> Option<usize> {
    let line = text.lines().next()?.trim();
    let n: usize = line.strip_prefix('[')?.strip_suffix(']')?.trim().parse().ok()?;
    (32..=9999).contains(&n).then_some(n)
}

/// Normalized autocorrelation of `w` at `lag`.
fn corr(w: &[f32], lag: usize) -> f64 {
    let (mut num, mut e0, mut e1) = (0.0f64, 0.0f64, 0.0f64);
    for (a, b) in w.iter().zip(&w[lag..]) {
        let (a, b) = (*a as f64, *b as f64);
        num += a * b;
        e0 += a * a;
        e1 += b * b;
    }
    let d = (e0 * e1).sqrt();
    if d > 1e-12 {
        num / d
    } else {
        0.0
    }
}

/// Fundamental period in samples (fractional) of `samples`, by normalized autocorrelation over
/// 20–2000 Hz on a window a third of the way into the file. `None` if silent, too short or not
/// periodic enough (best correlation below 0.5).
pub fn estimate_period(samples: &[f32], sample_rate: f32) -> Option<f64> {
    let sr = sample_rate.max(8_000.0);
    let min_lag = ((sr / 2_000.0).round() as usize).max(16);
    let max_lag = ((sr / 20.0).round() as usize).min(samples.len() / 2);
    if max_lag <= min_lag + 1 || samples.len() < min_lag * 3 {
        return None;
    }
    let win_len = (max_lag * 2).min(samples.len()).min(8192);
    let start = samples.len().saturating_sub(win_len) / 3;
    let win = &samples[start..start + win_len];
    if win.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() < 1e-8 {
        return None;
    }
    let search_max = max_lag.min(win_len / 2);
    let (mut best_lag, mut best) = (min_lag, -1.0f64);
    for lag in min_lag..=search_max {
        let c = corr(win, lag);
        if c > best {
            (best_lag, best) = (lag, c);
        }
    }
    if best < 0.5 {
        return None;
    }
    // Prefer a sub-multiple that correlates almost as well, so we don't lock an octave low.
    for div in [2usize, 3, 4] {
        let sub = best_lag / div;
        if sub >= min_lag && corr(win, sub) >= best * 0.96 {
            best_lag = sub;
            break;
        }
    }
    // Parabolic interpolation around the peak for a fractional period.
    if best_lag > min_lag && best_lag < search_max {
        let (a, b, c) = (corr(win, best_lag - 1), corr(win, best_lag), corr(win, best_lag + 1));
        let den = a - 2.0 * b + c;
        if den < 0.0 {
            return Some(best_lag as f64 + (0.5 * (a - c) / den).clamp(-0.5, 0.5));
        }
    }
    Some(best_lag as f64)
}

/// One cycle of `src` from fractional `start`, `len` samples long, resampled to [`FRAME_SIZE`]
/// with cubic Hermite (indices clamped at the ends).
fn cut_cycle(src: &[f32], start: f64, len: f64) -> [f32; FRAME_SIZE] {
    let last = src.len() as isize - 1;
    let at = |i: isize| src[i.clamp(0, last) as usize];
    let mut out = [0.0f32; FRAME_SIZE];
    for (i, o) in out.iter_mut().enumerate() {
        let pos = start + i as f64 * len / FRAME_SIZE as f64;
        let k = pos.floor() as isize;
        *o = hermite(at(k - 1), at(k), at(k + 1), at(k + 2), (pos - pos.floor()) as f32);
    }
    out
}

/// "Pitch average": find one period for the whole file and cut it into cycles of that length,
/// starting at the first rising zero crossing. With more than 256 cycles, 256 are picked evenly
/// across the file. Returns the frames back to back and the period in samples.
pub fn pitch_average_frames(mono: &[f32], sample_rate: f32) -> Option<(Vec<f32>, f64)> {
    let period = estimate_period(mono, sample_rate)?;
    let first = (0..mono.len().saturating_sub(1)).find(|&i| mono[i] <= 0.0 && mono[i + 1] > 0.0).unwrap_or(0);
    // Fractional crossing point, so every cycle starts at the same phase.
    let (a, b) = (mono[first] as f64, mono.get(first + 1).copied().unwrap_or(0.0) as f64);
    let start = first as f64 + if b > a { -a / (b - a) } else { 0.0 };
    let cycles = ((mono.len() as f64 - start - 2.0) / period).floor() as usize;
    if cycles == 0 {
        return None;
    }
    let n = cycles.min(MAX_FRAMES);
    let mut flat = Vec::with_capacity(n * FRAME_SIZE);
    for f in 0..n {
        let c = if n == cycles { f } else { f * (cycles - 1) / (n - 1).max(1) };
        flat.extend_from_slice(&cut_cycle(mono, start + c as f64 * period, period));
    }
    Some((flat, period))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn sidecar_line_one_names_the_cycle_length() {
        assert_eq!(parse_sidecar("[1349]\n[no interp]\n"), Some(1349));
        assert_eq!(parse_sidecar(" [ 600 ] "), Some(600));
        assert_eq!(parse_sidecar("[16]"), None);
        assert_eq!(parse_sidecar("1349"), None);
        assert_eq!(parse_sidecar(""), None);
    }

    #[test]
    fn period_is_found_to_a_fraction_of_a_sample() {
        let sr = 44_100.0;
        let hz = 32.68; // 1349.4 samples per cycle
        let s: Vec<f32> = (0..20_000).map(|i| (TAU * hz * i as f32 / sr).sin() * 0.8).collect();
        let p = estimate_period(&s, sr).unwrap();
        assert!((p - sr as f64 / hz as f64).abs() < 0.2, "period {p}");
        assert!(estimate_period(&vec![0.0; 20_000], sr).is_none());
    }

    #[test]
    fn pitch_average_cuts_phase_aligned_cycles() {
        let sr = 48_000.0;
        let hz = 110.0;
        let s: Vec<f32> = (0..48_000)
            .map(|i| {
                let ph = TAU * hz * i as f32 / sr;
                0.6 * ph.sin() + 0.3 * (2.0 * ph).sin()
            })
            .collect();
        let (flat, period) = pitch_average_frames(&s, sr).unwrap();
        assert!((period - 48_000.0 / 110.0).abs() < 0.3, "period {period}");
        assert_eq!(flat.len() % FRAME_SIZE, 0);
        let n = flat.len() / FRAME_SIZE;
        assert!(n > 100 && n <= MAX_FRAMES, "{n} frames");
        // A steady tone gives (almost) the same cycle in the first and last frame.
        let (first, last) = (&flat[..FRAME_SIZE], &flat[(n - 1) * FRAME_SIZE..]);
        let err = first.iter().zip(last).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err < 0.05, "first vs last frame differ by {err}");
        assert!(first[0].abs() < 0.02, "cycle starts at a zero crossing ({})", first[0]);
    }
}

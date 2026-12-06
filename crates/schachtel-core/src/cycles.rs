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
    let read = |pos: f64| {
        let k = pos.floor() as isize;
        hermite(at(k - 1), at(k), at(k + 1), at(k + 2), (pos - pos.floor()) as f32)
    };
    if len > FRAME_SIZE as f64 {
        // Longer than a frame: read the cycle at (about) its own rate, then shrink it through the
        // spectrum so nothing above the frame's Nyquist folds back.
        let m = len.round().max(1.0) as usize;
        let cycle: Vec<f32> = (0..m).map(|i| read(start + i as f64 * len / m as f64)).collect();
        return crate::wav::resample_frame_to_2048(&cycle);
    }
    let mut out = [0.0f32; FRAME_SIZE];
    for (i, o) in out.iter_mut().enumerate() {
        *o = read(start + i as f64 * len / FRAME_SIZE as f64);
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

/// The steepest rising zero crossing within `radius` samples of `pos`, as a fractional position.
/// Steepest (not nearest) so a waveform with several crossings per cycle snaps to the same
/// feature in every cycle.
fn steepest_rising_zero(mono: &[f32], pos: f64, radius: f64) -> Option<f64> {
    if mono.len() < 2 {
        return None;
    }
    let lo = (pos - radius).max(0.0) as usize;
    let hi = ((pos + radius) as usize).min(mono.len().saturating_sub(2));
    let mut best: Option<(f64, f64)> = None;
    for i in lo..=hi {
        let (a, b) = (mono[i] as f64, mono[i + 1] as f64);
        if a <= 0.0 && b > 0.0 {
            let at = i as f64 + if b > a { -a / (b - a) } else { 0.0 };
            if best.is_none_or(|(_, slope)| b - a > slope) {
                best = Some((at, b - a));
            }
        }
    }
    best.map(|(at, _)| at)
}

/// Local period near `center`: autocorrelation over a window of about three periods, lags within
/// 0.7–1.4 × `guess` and 0.5–2 × the file's `global` period (follows bends and vibrato without
/// jumping an octave or drifting off on a fade). Falls back to `global` where the signal isn't
/// periodic enough.
fn local_period(mono: &[f32], center: f64, guess: f64, global: f64) -> f64 {
    let min_lag = (guess * 0.7).max(global * 0.5).floor().max(8.0) as usize;
    let max_lag = (guess * 1.4).min(global * 2.0).ceil() as usize;
    let win_len = (max_lag * 3).min(mono.len());
    if max_lag <= min_lag || win_len <= max_lag + 2 {
        return global;
    }
    let start = (center as isize - win_len as isize / 2).clamp(0, (mono.len() - win_len) as isize) as usize;
    let win = &mono[start..start + win_len];
    let search_max = max_lag.min(win_len - 2);
    let (mut best_lag, mut best) = (min_lag, -1.0f64);
    for lag in min_lag..=search_max {
        let c = corr(win, lag);
        if c > best {
            (best_lag, best) = (lag, c);
        }
    }
    if best < 0.3 {
        return global;
    }
    if best_lag > min_lag && best_lag < search_max {
        let (a, b, c) = (corr(win, best_lag - 1), corr(win, best_lag), corr(win, best_lag + 1));
        let den = a - 2.0 * b + c;
        if den < 0.0 {
            return best_lag as f64 + (0.5 * (a - c) / den).clamp(-0.5, 0.5);
        }
    }
    best_lag as f64
}

/// Rotate a frame so its fundamental starts like a sine (phase 0), so frames cut at arbitrary
/// points line up and morph without phase sweeps. When the fundamental is weak (filtered bass,
/// formant-heavy vocals) its phase is noise, so the strongest of harmonics 1–4 sets the rotation.
fn align_fundamental(frame: &mut [f32; FRAME_SIZE]) {
    let bin = |k: usize| {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, &x) in frame.iter().enumerate() {
            let ph = std::f64::consts::TAU * (k * i) as f64 / FRAME_SIZE as f64;
            re += x as f64 * ph.cos();
            im -= x as f64 * ph.sin();
        }
        (re, im)
    };
    // Parseval: Σx² = (2/N)·Σ|X_k|² over k ≥ 1 for a DC-free frame.
    let energy: f64 = frame.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() * FRAME_SIZE as f64 / 2.0;
    let bins: Vec<(usize, f64, f64)> = (1..=4)
        .map(|k| {
            let (re, im) = bin(k);
            (k, re, im)
        })
        .collect();
    let (k, re, im) = if bins[0].1.hypot(bins[0].2).powi(2) >= 0.01 * energy {
        bins[0]
    } else {
        bins.iter().copied().fold(bins[0], |b, c| if c.1.hypot(c.2) > b.1.hypot(b.2) { c } else { b })
    };
    if re.hypot(im) < 1e-9 {
        return;
    }
    // x[n] ≈ A·cos(kωn + φ); x[n + s] starts like a sine when kωs + φ = −π/2 (one of k
    // equivalent rotations; the smallest is taken).
    let phi = im.atan2(re);
    let shift =
        ((-phi - std::f64::consts::FRAC_PI_2) / std::f64::consts::TAU * FRAME_SIZE as f64 / k as f64).round() as isize;
    let s = shift.rem_euclid(FRAME_SIZE as isize) as usize;
    frame.rotate_left(s);
}

/// "Pitch follow" / "zero snap": track the period through the file and cut one local cycle per
/// frame, spread evenly over the file (at most 256). `snap` starts every cycle at the steepest
/// rising zero crossing; otherwise each frame is phase-aligned on its fundamental. Returns the
/// frames back to back.
pub fn pitch_follow_frames(mono: &[f32], sample_rate: f32, snap: bool) -> Option<Vec<f32>> {
    let global = estimate_period(mono, sample_rate)?;
    let cycles = ((mono.len() as f64 - 2.0) / global).floor() as usize;
    if cycles < 4 {
        return None;
    }
    let n = (cycles - 3).min(MAX_FRAMES);
    // Frames start one period in and end one period early, so every snap window and cut lies
    // inside the file.
    let span = (mono.len() as f64 - 3.0 * global - 2.0).max(0.0);
    let mut flat = Vec::with_capacity(n * FRAME_SIZE);
    let mut period = global;
    for f in 0..n {
        let pos = global + if n > 1 { span * f as f64 / (n - 1) as f64 } else { 0.0 };
        period = local_period(mono, pos + period * 0.5, period, global);
        let start = if snap { steepest_rising_zero(mono, pos, period * 0.5 + 1.0).unwrap_or(pos) } else { pos };
        let mut frame = cut_cycle(mono, start, period);
        if !snap {
            align_fundamental(&mut frame);
        }
        flat.extend_from_slice(&frame);
    }
    Some(flat)
}

/// Spectral import: `n` Hann-windowed snippets of `size` samples (256–2048) spread over the file
/// (at most 256); FFT bin k of a snippet becomes harmonic k of its frame. Frames are scaled
/// together so the loudest one peaks at 0.9. `None` for a silent or too short file.
pub fn fft_frames(mono: &[f32], size: usize) -> Option<Vec<f32>> {
    use realfft::num_complex::Complex;
    use realfft::RealFftPlanner;
    let size = size.clamp(256, FRAME_SIZE).next_power_of_two();
    if mono.len() < size {
        return None;
    }
    let n = (mono.len() / size).clamp(1, MAX_FRAMES);
    let hop = if n > 1 { (mono.len() - size) as f64 / (n - 1) as f64 } else { 0.0 };
    let mut planner = RealFftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(size);
    let inv = planner.plan_fft_inverse(FRAME_SIZE);
    let window: Vec<f32> =
        (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect();
    let mut input = vec![0.0f32; size];
    let mut spec = vec![Complex::new(0.0f32, 0.0); size / 2 + 1];
    let mut out_spec = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
    let mut flat = Vec::with_capacity(n * FRAME_SIZE);
    for f in 0..n {
        let start = (f as f64 * hop).round() as usize;
        for ((d, s), w) in input.iter_mut().zip(&mono[start..start + size]).zip(&window) {
            *d = s * w;
        }
        fwd.process(&mut input, &mut spec).ok()?;
        out_spec.iter_mut().for_each(|c| *c = Complex::new(0.0, 0.0));
        let top = (size / 2 - 1).min(FRAME_SIZE / 2 - 1);
        out_spec[1..=top].copy_from_slice(&spec[1..=top]);
        let mut frame = vec![0.0f32; FRAME_SIZE];
        inv.process(&mut out_spec, &mut frame).ok()?;
        flat.extend_from_slice(&frame);
    }
    // Silence (or dither) below about −100 dBFS RMS is not a spectrum to normalize.
    let rms = (mono.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / mono.len() as f64).sqrt();
    let peak = flat.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if rms < 1e-5 || !peak.is_finite() || peak <= 1e-9 {
        return None;
    }
    let g = 0.9 / peak;
    flat.iter_mut().for_each(|v| *v *= g);
    Some(flat)
}

/// Fixed split into cycles of `frame_size` samples (16..=65536), each resampled to 2048 (at most
/// 256; a partial last cycle is dropped).
pub fn fixed_frames(mono: &[f32], frame_size: usize) -> Option<Vec<f32>> {
    if !(16..=65_536).contains(&frame_size) || mono.len() < frame_size {
        return None;
    }
    let n = (mono.len() / frame_size).min(MAX_FRAMES);
    let mut flat = Vec::with_capacity(n * FRAME_SIZE);
    for f in mono.chunks_exact(frame_size).take(n) {
        flat.extend_from_slice(&crate::wav::resample_frame_to_2048(f));
    }
    Some(flat)
}

/// One frame from a short file: the whole file as one cycle when it is at most 8192 samples,
/// else its first cycle by pitch analysis.
pub fn single_cycle_frame(mono: &[f32], sample_rate: f32) -> Option<[f32; FRAME_SIZE]> {
    if (4..=8192).contains(&mono.len()) {
        return Some(crate::wav::resample_frame_to_2048(mono));
    }
    let (flat, _) = pitch_average_frames(mono, sample_rate)?;
    let mut out = [0.0f32; FRAME_SIZE];
    out.copy_from_slice(&flat[..FRAME_SIZE]);
    Some(out)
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

    fn vibrato_tone(sr: f32, secs: f32) -> Vec<f32> {
        // 110 Hz ± 3 % vibrato at 5 Hz, saw-ish (3 harmonics).
        let mut ph = 0.0f32;
        (0..(sr * secs) as usize)
            .map(|i| {
                let hz = 110.0 * (1.0 + 0.03 * (TAU * 5.0 * i as f32 / sr).sin());
                ph = (ph + TAU * hz / sr) % TAU;
                0.5 * ph.sin() + 0.25 * (2.0 * ph).sin() + 0.12 * (3.0 * ph).sin()
            })
            .collect()
    }

    /// Correlation of two frames (1 = identical shape).
    fn frame_corr(a: &[f32], b: &[f32]) -> f32 {
        let (mut ab, mut aa, mut bb) = (0.0f32, 0.0f32, 0.0f32);
        for (x, y) in a.iter().zip(b) {
            ab += x * y;
            aa += x * x;
            bb += y * y;
        }
        ab / (aa * bb).sqrt().max(1e-12)
    }

    #[test]
    fn pitch_follow_tracks_vibrato_and_keeps_frames_aligned() {
        let sr = 48_000.0;
        let s = vibrato_tone(sr, 2.0);
        for snap in [false, true] {
            let flat = pitch_follow_frames(&s, sr, snap).unwrap();
            let n = flat.len() / FRAME_SIZE;
            assert!(n > 100 && n <= MAX_FRAMES, "{n} frames");
            // Every frame holds one cycle of the same shape: neighbours correlate strongly.
            let worst = (1..n)
                .map(|f| {
                    frame_corr(&flat[(f - 1) * FRAME_SIZE..f * FRAME_SIZE], &flat[f * FRAME_SIZE..(f + 1) * FRAME_SIZE])
                })
                .fold(1.0f32, f32::min);
            assert!(worst > 0.95, "snap {snap}: neighbouring frames correlate only {worst}");
        }
        // Pitch average with a fixed period drifts through the vibrato: some frame pairs break.
        let (avg, _) = pitch_average_frames(&s, sr).unwrap();
        let na = avg.len() / FRAME_SIZE;
        let first_last = frame_corr(&avg[..FRAME_SIZE], &avg[(na / 2) * FRAME_SIZE..(na / 2 + 1) * FRAME_SIZE]);
        let follow = pitch_follow_frames(&s, sr, false).unwrap();
        let nf = follow.len() / FRAME_SIZE;
        let ff = frame_corr(&follow[..FRAME_SIZE], &follow[(nf / 2) * FRAME_SIZE..(nf / 2 + 1) * FRAME_SIZE]);
        assert!(ff > first_last, "follow {ff} should beat average {first_last}");
    }

    #[test]
    fn fft_import_keeps_the_spectrum_shape() {
        let sr = 48_000.0;
        // Harmonic k of a frame = FFT bin k: a sine exactly on bin 8 of a 1024 FFT lands on harmonic 8.
        let hz = 8.0 * sr / 1024.0;
        let s: Vec<f32> = (0..48_000).map(|i| (TAU * hz * i as f32 / sr).sin()).collect();
        let flat = fft_frames(&s, 1024).unwrap();
        assert_eq!(flat.len() % FRAME_SIZE, 0);
        let frame = &flat[..FRAME_SIZE];
        let mag = |k: usize| {
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (i, x) in frame.iter().enumerate() {
                let ph = TAU * (k * i) as f32 / FRAME_SIZE as f32;
                re += x * ph.cos();
                im += x * ph.sin();
            }
            re.hypot(im)
        };
        let (h8, h3, h20) = (mag(8), mag(3), mag(20));
        assert!(h8 > 20.0 * h3 && h8 > 20.0 * h20, "harmonic 8 {h8} vs 3 {h3}, 20 {h20}");
        let peak = flat.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.9).abs() < 1e-3, "peak {peak}");
        assert!(fft_frames(&vec![0.0; 10_000], 512).is_none());
        assert!(fft_frames(&s[..100], 512).is_none());
    }

    #[test]
    fn fixed_and_single_cycle_frames() {
        let cycle: Vec<f32> = (0..600).map(|i| (TAU * i as f32 / 600.0).sin()).collect();
        let s: Vec<f32> = cycle.iter().cycle().take(600 * 10 + 50).copied().collect();
        let flat = fixed_frames(&s, 600).unwrap();
        assert_eq!(flat.len(), 10 * FRAME_SIZE);
        assert!(fixed_frames(&s, 8).is_none());
        let one = single_cycle_frame(&cycle, 48_000.0).unwrap();
        assert!((one[FRAME_SIZE / 4] - 1.0).abs() < 1e-3);
    }
}

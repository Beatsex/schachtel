//! Band-limited wavetables: frames of 2048 samples, one mipmap per octave built by FFT at load
//! time, guard samples so the interpolators never need a wrap branch.

use realfft::num_complex::Complex;
use realfft::RealFftPlanner;

/// Samples per frame.
pub const FRAME_SIZE: usize = 2048;
/// Maximum frames per table.
pub const MAX_FRAMES: usize = 256;
/// Guard samples before the frame (x[N-1]).
pub const GUARD_PRE: usize = 1;
/// Stored samples per frame: x[N-1], x[0..N], x[0], x[1].
pub const FRAME_STRIDE: usize = FRAME_SIZE + 3;
/// Mipmap levels; level `l` keeps harmonics `1..=max_harmonic(l)`.
pub const NUM_LEVELS: usize = 11;

/// One stored frame with guard samples. Index `i` (0..FRAME_SIZE) reads `frame[i..i + 4]` for
/// x[i-1], x[i], x[i+1], x[i+2].
pub type Frame = [f32; FRAME_STRIDE];

/// Highest harmonic kept at mipmap level `level` (level 0 = 1023, then 512, 256, … 1).
pub const fn max_harmonic(level: usize) -> usize {
    if level == 0 {
        FRAME_SIZE / 2 - 1
    } else {
        (FRAME_SIZE / 2) >> level
    }
}

/// Error building a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableError {
    /// No frames, or more than [`MAX_FRAMES`].
    BadFrameCount(usize),
    /// Input length is not a multiple of the frame size.
    BadLength(usize),
    /// Every sample is zero (or not finite).
    Silent,
}

impl std::fmt::Display for TableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TableError::BadFrameCount(n) => write!(f, "wavetable needs 1..={MAX_FRAMES} frames, got {n}"),
            TableError::BadLength(n) => write!(f, "{n} samples is not a multiple of {FRAME_SIZE}"),
            TableError::Silent => write!(f, "wavetable is silent or contains NaN/Inf"),
        }
    }
}

impl std::error::Error for TableError {}

/// Immutable, band-limited wavetable shared read-only between osc slots (`Arc<Wavetable>`).
pub struct Wavetable {
    name: String,
    num_frames: usize,
    /// `NUM_LEVELS * num_frames` frames, level-major.
    frames: Vec<Frame>,
}

impl std::fmt::Debug for Wavetable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wavetable").field("name", &self.name).field("num_frames", &self.num_frames).finish()
    }
}

impl Wavetable {
    /// Build from concatenated single-cycle frames (`samples.len()` = frames × 2048). Removes DC,
    /// builds per-octave mipmaps and normalizes the table to a peak of 1. Allocates; off-thread only.
    pub fn from_samples(name: impl Into<String>, samples: &[f32]) -> Result<Self, TableError> {
        if !samples.len().is_multiple_of(FRAME_SIZE) {
            return Err(TableError::BadLength(samples.len()));
        }
        let n_frames = samples.len() / FRAME_SIZE;
        if n_frames == 0 || n_frames > MAX_FRAMES {
            return Err(TableError::BadFrameCount(n_frames));
        }
        if samples.iter().any(|v| !v.is_finite()) {
            return Err(TableError::Silent);
        }
        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(FRAME_SIZE);
        let mut scratch = vec![0.0f32; FRAME_SIZE];
        let mut spectra = Vec::with_capacity(n_frames);
        for frame in samples.as_chunks::<FRAME_SIZE>().0 {
            scratch.copy_from_slice(frame);
            let mut spec = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
            let _ = fwd.process(&mut scratch, &mut spec);
            spectra.push(spec);
        }
        Self::from_spectra(name, spectra)
    }

    /// Build from per-frame spectra in realfft's unnormalized convention (`FRAME_SIZE/2 + 1` bins;
    /// a sine of amplitude `a` at harmonic `k` is `X[k] = -i·a·N/2`).
    pub fn from_spectra(name: impl Into<String>, mut spectra: Vec<Vec<Complex<f32>>>) -> Result<Self, TableError> {
        let n_frames = spectra.len();
        if n_frames == 0 || n_frames > MAX_FRAMES {
            return Err(TableError::BadFrameCount(n_frames));
        }
        let mut planner = RealFftPlanner::<f32>::new();
        let inv = planner.plan_fft_inverse(FRAME_SIZE);
        let mut frames = vec![[0.0f32; FRAME_STRIDE]; NUM_LEVELS * n_frames];
        let mut spec = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        let mut time = vec![0.0f32; FRAME_SIZE];
        let scale = 1.0 / FRAME_SIZE as f32;
        for (fi, s) in spectra.iter_mut().enumerate() {
            s.resize(FRAME_SIZE / 2 + 1, Complex::new(0.0, 0.0));
            for level in 0..NUM_LEVELS {
                let h = max_harmonic(level);
                spec.copy_from_slice(s);
                spec[0] = Complex::new(0.0, 0.0);
                for bin in spec.iter_mut().skip(h + 1) {
                    *bin = Complex::new(0.0, 0.0);
                }
                let _ = inv.process(&mut spec, &mut time);
                let dst = &mut frames[level * n_frames + fi];
                for (d, t) in dst[GUARD_PRE..GUARD_PRE + FRAME_SIZE].iter_mut().zip(&time) {
                    *d = t * scale;
                }
            }
        }
        // Normalize to the level-0 peak.
        let peak = frames[..n_frames]
            .iter()
            .flat_map(|f| f[GUARD_PRE..GUARD_PRE + FRAME_SIZE].iter())
            .fold(0.0f32, |m, v| m.max(v.abs()));
        if !(peak > 1.0e-9 && peak.is_finite()) {
            return Err(TableError::Silent);
        }
        let g = 1.0 / peak;
        for f in frames.iter_mut() {
            for v in f[GUARD_PRE..GUARD_PRE + FRAME_SIZE].iter_mut() {
                *v *= g;
            }
            f[0] = f[FRAME_SIZE];
            f[FRAME_SIZE + 1] = f[1];
            f[FRAME_SIZE + 2] = f[2];
        }
        Ok(Self { name: name.into(), num_frames: n_frames, frames })
    }

    /// Table name (file stem or built-in name).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Number of frames (1..=256).
    pub fn num_frames(&self) -> usize {
        self.num_frames
    }

    /// Frame `frame` at mipmap `level` (both clamped into range).
    #[inline]
    pub fn frame(&self, level: usize, frame: usize) -> &Frame {
        &self.frames[self.frame_index(level, frame)]
    }

    /// Index into [`frames`](Self::frames) of mipmap `level`, frame `frame` (both clamped).
    #[inline]
    pub fn frame_index(&self, level: usize, frame: usize) -> usize {
        level.min(NUM_LEVELS - 1) * self.num_frames + frame.min(self.num_frames - 1)
    }

    /// All frames, level-major (see [`frame_index`](Self::frame_index)).
    #[inline]
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    /// Mipmap level for a fundamental `freq_hz` at `sample_rate`: the richest level whose highest
    /// harmonic stays below Nyquist. Control rate.
    #[inline]
    pub fn level_for(freq_hz: f32, sample_rate: f32) -> usize {
        let nyq = 0.5 * sample_rate;
        let f = freq_hz.abs().max(1.0e-3);
        let mut level = 0;
        while level < NUM_LEVELS - 1 && max_harmonic(level) as f32 * f > nyq {
            level += 1;
        }
        level
    }
}

/// Built-in "Basic Shapes" table: 64 frames morphing sine → saw → square, band-limited by
/// construction (built from harmonic amplitudes).
pub fn basic_shapes() -> Wavetable {
    const FRAMES: usize = 64;
    let n = FRAME_SIZE as f32;
    let mut spectra = Vec::with_capacity(FRAMES);
    for fi in 0..FRAMES {
        let x = fi as f32 / (FRAMES - 1) as f32 * 2.0; // 0..2
        let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        for (k, bin) in s.iter_mut().enumerate().take(FRAME_SIZE / 2).skip(1) {
            let kf = k as f32;
            let sine = if k == 1 { 1.0 } else { 0.0 };
            let saw = 2.0 / std::f32::consts::PI / kf * if k % 2 == 1 { 1.0 } else { -1.0 };
            let square = if k % 2 == 1 { 4.0 / std::f32::consts::PI / kf } else { 0.0 };
            let a = if x <= 1.0 { sine + (saw - sine) * x } else { saw + (square - saw) * (x - 1.0) };
            *bin = Complex::new(0.0, -a * n * 0.5);
        }
        spectra.push(s);
    }
    // Spectra are valid by construction.
    match Wavetable::from_spectra("Basic Shapes", spectra) {
        Ok(t) => t,
        Err(_) => unreachable!("basic shapes table is valid by construction"),
    }
}

/// Built-in single-frame sine table (used by the sub oscillator).
pub fn sine_table() -> Wavetable {
    let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
    s[1] = Complex::new(0.0, -(FRAME_SIZE as f32) * 0.5);
    match Wavetable::from_spectra("Sine", vec![s]) {
        Ok(t) => t,
        Err(_) => unreachable!("sine table is valid by construction"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::hann_magnitudes;

    #[test]
    fn guards_wrap() {
        let t = basic_shapes();
        for l in [0, 5, 10] {
            let f = t.frame(l, 40);
            assert_eq!(f[0], f[FRAME_SIZE]);
            assert_eq!(f[FRAME_SIZE + 1], f[1]);
            assert_eq!(f[FRAME_SIZE + 2], f[2]);
        }
    }

    #[test]
    fn frame0_is_sine_and_table_peaks_at_one() {
        let t = basic_shapes();
        let f = t.frame(0, 0);
        // The whole table is normalized to peak 1 (the square frame's Gibbs overshoot sets the
        // gain), so the sine frame is a pure sine with a slightly lower amplitude.
        let amp = f[1 + FRAME_SIZE / 4];
        assert!(amp > 0.8 && amp <= 1.0, "amp {amp}");
        for i in 0..FRAME_SIZE {
            let s = amp * (2.0 * std::f32::consts::PI * i as f32 / FRAME_SIZE as f32).sin();
            assert!((f[i + 1] - s).abs() < 1e-4, "i={i} {} {s}", f[i + 1]);
        }
        let peak = (0..t.num_frames())
            .flat_map(|fi| t.frame(0, fi)[1..=FRAME_SIZE].to_vec())
            .fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 1.0).abs() < 1e-6);
    }

    #[test]
    fn mip_levels_are_band_limited() {
        let t = basic_shapes();
        // Saw frame: level 5 keeps 32 harmonics.
        let saw = t.frame(5, 31);
        // Repeat the cycle a few times so bins line up with harmonics.
        let x: Vec<f32> = (0..FRAME_SIZE * 4).map(|i| saw[1 + i % FRAME_SIZE]).collect();
        let m = hann_magnitudes(&x);
        let peak = m.iter().cloned().fold(0.0f32, f32::max);
        // Harmonic k sits at bin 4k. Everything above harmonic 33 must be (numerically) empty.
        let above: f32 = m[4 * 34..].iter().cloned().fold(0.0, f32::max);
        assert!(above / peak < 1e-4, "leak {}", above / peak);
    }

    #[test]
    fn level_selection() {
        assert_eq!(Wavetable::level_for(20.0, 48_000.0), 0);
        // MIDI 108 ≈ 4186 Hz: only 4 harmonics fit under 24 kHz.
        let l = Wavetable::level_for(4186.0, 48_000.0);
        assert_eq!(max_harmonic(l), 4);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(matches!(Wavetable::from_samples("x", &[0.0; 100]), Err(TableError::BadLength(100))));
        assert!(matches!(Wavetable::from_samples("x", &[0.0; FRAME_SIZE]), Err(TableError::Silent)));
    }
}

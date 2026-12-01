//! Band-limited wavetables: frames of 2048 samples, one mipmap per octave built by FFT at load
//! time, guard samples so the interpolators never need a wrap branch.

use std::f32::consts::TAU;

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner};

use crate::rng::XorShift32;

/// Samples per frame.
pub const FRAME_SIZE: usize = 2048;
/// Real-FFT spectrum bins per frame (`0..=FRAME_SIZE/2`).
pub const NUM_BINS: usize = FRAME_SIZE / 2 + 1;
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

/// Wavetable spectral warp mode (rebuilt from frame harmonics via IFFT on the worker thread).
/// Order matches `oscN_wt_warp` registry options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SpectralWarpMode {
    /// Bypass: use the unwarped base wavetable directly.
    #[default]
    Off = 0,
    /// Harmonic tilt / spectral filter (`-1..+1` => `-12..+12 dB/oct` across harmonics).
    Tilt = 1,
    /// Odd vs. even harmonic balance (`-1` = odd only, `0` = neutral, `+1` = even only).
    OddEven = 2,
    /// Harmonic stretch / inharmonic partial scaling (`-1..+1`).
    Stretch = 3,
    /// Linear harmonic index shift (`-1..+1` => `±24` harmonics).
    Shift = 4,
    /// Deterministic per-harmonic phase randomization (`|amt|` in `0..1`).
    PhaseRand = 5,
    /// Spectral frame morph: aligns harmonic phases and interpolates magnitudes across frames.
    SpecMorph = 6,
}

impl SpectralWarpMode {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Tilt,
            2 => Self::OddEven,
            3 => Self::Stretch,
            4 => Self::Shift,
            5 => Self::PhaseRand,
            6 => Self::SpecMorph,
            _ => Self::Off,
        }
    }
}

/// Reusable inverse-FFT planner for off-thread wavetable spectral warp builds.
pub struct WarpPlanner {
    inv: std::sync::Arc<dyn ComplexToReal<f32>>,
}

impl Default for WarpPlanner {
    fn default() -> Self {
        Self::new()
    }
}

impl WarpPlanner {
    /// Allocate an inverse FFT plan for [`FRAME_SIZE`]. Call off the audio thread only.
    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        Self { inv: planner.plan_fft_inverse(FRAME_SIZE) }
    }

    /// Build a spectrally warped copy of `base` reusing this planner.
    pub fn build(&self, base: &Wavetable, mode: SpectralWarpMode, amount: f32) -> Wavetable {
        base.build_warped_with_ifft(mode, amount, self.inv.as_ref())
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
    /// Normalized per-frame base harmonic spectra (`num_frames` × `NUM_BINS`), kept so
    /// off-thread spectral warps can rebuild mipmaps directly from harmonics via IFFT.
    spectra: Vec<Vec<Complex<f32>>>,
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
            let mut spec = vec![Complex::new(0.0f32, 0.0); NUM_BINS];
            let _ = fwd.process(&mut scratch, &mut spec);
            spectra.push(spec);
        }
        Self::from_spectra(name, spectra)
    }

    /// Build from per-frame spectra in realfft's unnormalized convention (`NUM_BINS` bins;
    /// a sine of amplitude `a` at harmonic `k` is `X[k] = -i·a·N/2`).
    pub fn from_spectra(name: impl Into<String>, spectra: Vec<Vec<Complex<f32>>>) -> Result<Self, TableError> {
        let mut planner = RealFftPlanner::<f32>::new();
        let inv = planner.plan_fft_inverse(FRAME_SIZE);
        Self::from_spectra_with_ifft(name, spectra, inv.as_ref(), true)
    }

    /// Build from per-frame spectra reusing an existing inverse FFT plan. When `keep_spectra` is
    /// false (for ephemeral warped cache tables), skips storing the harmonic copy to save memory.
    pub fn from_spectra_with_ifft(
        name: impl Into<String>,
        mut spectra: Vec<Vec<Complex<f32>>>,
        inv: &dyn ComplexToReal<f32>,
        keep_spectra: bool,
    ) -> Result<Self, TableError> {
        let n_frames = spectra.len();
        if n_frames == 0 || n_frames > MAX_FRAMES {
            return Err(TableError::BadFrameCount(n_frames));
        }
        let mut frames = vec![[0.0f32; FRAME_STRIDE]; NUM_LEVELS * n_frames];
        let mut spec = vec![Complex::new(0.0f32, 0.0); NUM_BINS];
        let mut time = vec![0.0f32; FRAME_SIZE];
        let mut scratch = inv.make_scratch_vec();
        let scale = 1.0 / FRAME_SIZE as f32;
        for (fi, s) in spectra.iter_mut().enumerate() {
            s.resize(NUM_BINS, Complex::new(0.0, 0.0));
            s[0] = Complex::new(0.0, 0.0);
            s[NUM_BINS - 1] = Complex::new(0.0, 0.0);
            for level in 0..NUM_LEVELS {
                let h = max_harmonic(level);
                spec.copy_from_slice(s);
                for bin in spec.iter_mut().skip(h + 1) {
                    *bin = Complex::new(0.0, 0.0);
                }
                let _ = inv.process_with_scratch(&mut spec, &mut time, &mut scratch);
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
        let stored_spectra = if keep_spectra {
            for s in spectra.iter_mut() {
                for bin in s.iter_mut() {
                    *bin *= g;
                }
            }
            spectra
        } else {
            Vec::new()
        };
        Ok(Self { name: name.into(), num_frames: n_frames, frames, spectra: stored_spectra })
    }

    /// Build a spectrally warped copy of this wavetable from its stored base harmonics via IFFT.
    /// Allocates; call off the audio thread only.
    pub fn build_warped(&self, mode: SpectralWarpMode, amount: f32) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let inv = planner.plan_fft_inverse(FRAME_SIZE);
        self.build_warped_with_ifft(mode, amount, inv.as_ref())
    }

    /// Like [`build_warped`](Self::build_warped), reusing a pre-planned inverse FFT.
    pub fn build_warped_with_ifft(&self, mode: SpectralWarpMode, amount: f32, inv: &dyn ComplexToReal<f32>) -> Self {
        let amt = amount.clamp(-1.0, 1.0);
        if mode == SpectralWarpMode::Off || amt.abs() < 1e-6 || self.spectra.is_empty() {
            return Self {
                name: self.name.clone(),
                num_frames: self.num_frames,
                frames: self.frames.clone(),
                spectra: Vec::new(),
            };
        }
        let n_frames = self.spectra.len();
        let max_k = FRAME_SIZE / 2 - 1;
        let mut out_spectra = Vec::with_capacity(n_frames);

        match mode {
            SpectralWarpMode::Off => unreachable!(),
            SpectralWarpMode::Tilt => {
                // ±12 dB/oct spectral tilt pivoted around harmonic 4.
                let slope = amt * 12.0;
                for src in &self.spectra {
                    let mut dst = vec![Complex::new(0.0f32, 0.0); NUM_BINS];
                    for k in 1..=max_k {
                        let oct = (k as f32 / 4.0).log2();
                        let gain = (2.0f32).powf((slope * oct) / 6.0).clamp(0.0, 16.0);
                        dst[k] = src[k] * gain;
                    }
                    out_spectra.push(dst);
                }
            }
            SpectralWarpMode::OddEven => {
                // -1: attenuate even harmonics to 0; +1: attenuate odd harmonics to 0.
                let odd_gain = if amt > 0.0 { 1.0 - amt } else { 1.0 };
                let even_gain = if amt < 0.0 { 1.0 + amt } else { 1.0 };
                for src in &self.spectra {
                    let mut dst = vec![Complex::new(0.0f32, 0.0); NUM_BINS];
                    for k in 1..=max_k {
                        let g = if k & 1 == 1 { odd_gain } else { even_gain };
                        dst[k] = src[k] * g;
                    }
                    out_spectra.push(dst);
                }
            }
            SpectralWarpMode::Stretch => {
                // Inharmonic partial stretch: harmonic k maps to k_src = 1 + (k - 1) / stretch.
                // amt in [-1, 1] -> stretch in [0.5, 2.0].
                let factor = (2.0f32).powf(amt);
                let inv_factor = 1.0 / factor;
                for src in &self.spectra {
                    let mut dst = vec![Complex::new(0.0f32, 0.0); NUM_BINS];
                    dst[1] = src[1];
                    for (k, out) in dst.iter_mut().enumerate().take(max_k + 1).skip(2) {
                        let pos = 1.0 + (k - 1) as f32 * inv_factor;
                        let lo = pos.floor() as usize;
                        let frac = pos - lo as f32;
                        if lo >= 1 && lo < max_k {
                            let a = src[lo];
                            let b = src[lo + 1];
                            let mag = a.norm() * (1.0 - frac) + b.norm() * frac;
                            let ph = if frac < 0.5 { a.im.atan2(a.re) } else { b.im.atan2(b.re) };
                            let (s, c) = ph.sin_cos();
                            *out = Complex::new(mag * c, mag * s);
                        }
                    }
                    out_spectra.push(dst);
                }
            }
            SpectralWarpMode::Shift => {
                // Linear harmonic shift by ±24 harmonics with fractional linear interpolation.
                let shift = amt * 24.0;
                for src in &self.spectra {
                    let mut dst = vec![Complex::new(0.0f32, 0.0); NUM_BINS];
                    for (k, out) in dst.iter_mut().enumerate().take(max_k + 1).skip(1) {
                        let pos = k as f32 - shift;
                        if pos >= 1.0 && pos < max_k as f32 {
                            let lo = pos.floor() as usize;
                            let frac = pos - lo as f32;
                            let a = src[lo];
                            let b = src[lo + 1];
                            let mag = a.norm() * (1.0 - frac) + b.norm() * frac;
                            let ph = if frac < 0.5 { a.im.atan2(a.re) } else { b.im.atan2(b.re) };
                            let (s, c) = ph.sin_cos();
                            *out = Complex::new(mag * c, mag * s);
                        }
                    }
                    out_spectra.push(dst);
                }
            }
            SpectralWarpMode::PhaseRand => {
                // Deterministic per-harmonic phase randomization, continuous across frames & amt.
                let depth = amt.abs();
                let mut rng = XorShift32::new(0x5EED_CAFE);
                let mut rand_ph = vec![0.0f32; NUM_BINS];
                for ph in rand_ph.iter_mut().take(max_k + 1).skip(1) {
                    *ph = rng.next_unipolar() * TAU;
                }
                for src in &self.spectra {
                    let mut dst = vec![Complex::new(0.0f32, 0.0); NUM_BINS];
                    for k in 1..=max_k {
                        let mag = src[k].norm();
                        if mag > 1e-12 {
                            let orig_ph = src[k].im.atan2(src[k].re);
                            let mut dph = rand_ph[k] - orig_ph;
                            dph -= (dph / TAU).round() * TAU;
                            let ph = orig_ph + depth * dph;
                            let (s, c) = ph.sin_cos();
                            dst[k] = Complex::new(mag * c, mag * s);
                        }
                    }
                    out_spectra.push(dst);
                }
            }
            SpectralWarpMode::SpecMorph => {
                // Spectral frame morph: aligns all harmonic phases to sine-reference (-pi/2)
                // and interpolates magnitudes smoothly with the table's spectral mean / endpoints
                // so frame morphing has zero phase cancellation.
                let depth = amt.abs();
                let first = &self.spectra[0];
                let last = &self.spectra[n_frames - 1];
                let denom = (n_frames.saturating_sub(1)).max(1) as f32;
                for (fi, src) in self.spectra.iter().enumerate() {
                    let t = fi as f32 / denom;
                    let mut dst = vec![Complex::new(0.0f32, 0.0); NUM_BINS];
                    for k in 1..=max_k {
                        let m_src = src[k].norm();
                        let m_end = first[k].norm() * (1.0 - t) + last[k].norm() * t;
                        let mag = m_src * (1.0 - depth * 0.5) + m_end * (depth * 0.5);
                        if mag > 1e-12 {
                            let orig_ph = src[k].im.atan2(src[k].re);
                            let target_ph = -std::f32::consts::FRAC_PI_2;
                            let mut dph = target_ph - orig_ph;
                            dph -= (dph / TAU).round() * TAU;
                            let ph = orig_ph + depth * dph;
                            let (s, c) = ph.sin_cos();
                            dst[k] = Complex::new(mag * c, mag * s);
                        }
                    }
                    out_spectra.push(dst);
                }
            }
        }

        // Fallback to unwarped clone if a warp zeroed out every harmonic (e.g. OddEven=+1 on pure sine).
        match Self::from_spectra_with_ifft(self.name.clone(), out_spectra, inv, false) {
            Ok(wt) => wt,
            Err(_) => Self {
                name: self.name.clone(),
                num_frames: self.num_frames,
                frames: self.frames.clone(),
                spectra: Vec::new(),
            },
        }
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

    #[test]
    fn spectral_warps_produce_valid_band_limited_tables() {
        let base = basic_shapes();
        // Saw frame (index 31) has both odd and even harmonics.
        for mode in [
            SpectralWarpMode::Tilt,
            SpectralWarpMode::OddEven,
            SpectralWarpMode::Stretch,
            SpectralWarpMode::Shift,
            SpectralWarpMode::PhaseRand,
            SpectralWarpMode::SpecMorph,
        ] {
            let zero = base.build_warped(mode, 0.0);
            assert_eq!(zero.frame(0, 31), base.frame(0, 31), "{mode:?} at 0.0 must be identity");

            let warped = base.build_warped(mode, 0.75);
            assert_eq!(warped.num_frames(), base.num_frames());
            let f = warped.frame(0, 31);
            assert!(f.iter().all(|v| v.is_finite()), "{mode:?} produced NaN/Inf");
            let peak = f[1..=FRAME_SIZE].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak > 0.1 && peak <= 1.0001, "{mode:?} peak out of range: {peak}");
        }

        // OddEven = -1.0 must eliminate even harmonics (2, 4, 6...) on the saw frame.
        let odd_only = base.build_warped(SpectralWarpMode::OddEven, -1.0);
        let saw = odd_only.frame(0, 31);
        let x: Vec<f32> = (0..FRAME_SIZE * 4).map(|i| saw[1 + i % FRAME_SIZE]).collect();
        let m = hann_magnitudes(&x);
        assert!(m[4 * 2] < m[4] * 1e-3, "even harmonic 2 should be suppressed: h1={} h2={}", m[4], m[8]);
        assert!(m[4 * 3] > m[4] * 0.1, "odd harmonic 3 should remain: h1={} h3={}", m[4], m[12]);

        // OddEven = +1.0 must eliminate odd harmonics (1, 3, 5...) on the saw frame.
        let even_only = base.build_warped(SpectralWarpMode::OddEven, 1.0);
        let saw_e = even_only.frame(0, 31);
        let xe: Vec<f32> = (0..FRAME_SIZE * 4).map(|i| saw_e[1 + i % FRAME_SIZE]).collect();
        let me = hann_magnitudes(&xe);
        assert!(me[4] < me[8] * 1e-3, "odd harmonic 1 should be suppressed: h1={} h2={}", me[4], me[8]);
    }
}

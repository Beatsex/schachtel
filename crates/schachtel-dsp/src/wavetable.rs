//! Band-limited wavetables: frames of 2048 samples, three mipmap levels per octave built by FFT at load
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
/// Stored samples per full-length (2048) frame: x[N-1], x[0..N], x[0], x[1].
pub const FRAME_STRIDE: usize = FRAME_SIZE + 3;
/// Mipmap levels; level `l` keeps harmonics `1..=max_harmonic(l)`.
pub const NUM_LEVELS: usize = 28;

/// Highest harmonic of each mipmap level: three levels per octave (×0.79 per level), so the top
/// harmonic of the chosen level always sits above 0.79 × Nyquist.
const MAX_HARMONIC: [usize; NUM_LEVELS] = [
    1023, 811, 644, 511, 405, 322, 255, 202, 161, 127, 101, 80, 63, 50, 40, 31, 25, 20, 15, 12, 10, 8, 6, 5, 4, 3, 2, 1,
];

/// Highest harmonic kept at mipmap level `level` (level 0 = 1023, three levels per octave down to 1).
pub const fn max_harmonic(level: usize) -> usize {
    MAX_HARMONIC[level]
}

/// Stored samples per kept harmonic (table oversampling against the Hermite reader's images).
const OVERSAMPLE: usize = 16;

/// Smallest stored cycle length (samples); keeps the linear (Eco) reader's alias floor near -69 dB worst case (-78 dB or better from MIDI 76 up) (Hermite: ≈ -88 dB; 512 would save ~20 % memory for -65 dB).
const MIN_CYCLE: usize = 1024;

const fn compute_len(level: usize) -> usize {
    let want = OVERSAMPLE * MAX_HARMONIC[level];
    let mut n = MIN_CYCLE;
    while n < want && n < FRAME_SIZE {
        n *= 2;
    }
    n
}

const fn compute_tables() -> ([usize; NUM_LEVELS], [usize; NUM_LEVELS + 1]) {
    let mut len = [0; NUM_LEVELS];
    let mut base = [0; NUM_LEVELS + 1];
    let mut l = 0;
    while l < NUM_LEVELS {
        len[l] = compute_len(l);
        base[l + 1] = base[l] + len[l] + 3;
        l += 1;
    }
    (len, base)
}

/// Stored cycle length and start offset (samples per table frame) of every level, computed at
/// compile time so lookups on the audio path are plain array reads.
const LEVEL_TABLES: ([usize; NUM_LEVELS], [usize; NUM_LEVELS + 1]) = compute_tables();

/// Stored cycle length of mipmap `level`: the smallest power of two ≥ 16 × its top harmonic (capped
/// at [`FRAME_SIZE`], at least 1024). Levels above ~128 harmonics keep full length; poorer ones are
/// stored decimated (exact, they are band-limited), which holds the three-levels-per-octave
/// mipmaps to ~1.4× the old one-per-octave memory instead of 2.5×. 16× keeps the Hermite reader's
/// image floor at the old ~-88 dB; 8× would cost ~18 dB at MIDI 108.
#[inline(always)]
pub const fn level_len(level: usize) -> usize {
    LEVEL_TABLES.0[level]
}

/// `log2(FRAME_SIZE / level_len(level))`: the decimation of `level` against the 2048-sample phase.
#[inline(always)]
pub const fn level_shift(level: usize) -> u32 {
    (FRAME_SIZE / LEVEL_TABLES.0[level]).trailing_zeros()
}

/// Samples between the start of two consecutive frames at `level` (cycle plus 3 guard samples).
#[inline(always)]
const fn level_stride(level: usize) -> usize {
    LEVEL_TABLES.0[level] + 3
}

/// Start of mipmap `level` in storage, in samples per table frame (multiply by the frame count).
#[inline(always)]
const fn level_base(level: usize) -> usize {
    LEVEL_TABLES.1[level]
}

/// One stored frame of a mipmap level with guard samples: `cycle_len()` samples plus x[N-1] in
/// front and x[0], x[1] behind (derefs to that slice, so index `i` reads `x[i-1]`).
/// Phases stay in 2048-sample units; [`locate`](Self::locate) maps them onto this level's cycle.
#[derive(Clone, Copy, Debug)]
pub struct FrameRef<'a> {
    data: &'a [f32],
    /// Cycle samples per 2048-sample phase unit (a power of two ≤ 1).
    scale: f64,
    /// `cycle_len() - 1`.
    mask: usize,
}

impl<'a> FrameRef<'a> {
    /// The frame `id` of `samples` (see [`Wavetable::samples`] and [`Wavetable::frame_id`]).
    #[inline(always)]
    pub fn new(samples: &'a [f32], id: FrameId) -> Self {
        let len = FRAME_SIZE >> id.shift;
        Self { data: &samples[id.off..id.off + len + 3], scale: 1.0 / (1u32 << id.shift) as f64, mask: len - 1 }
    }

    /// Stored cycle length in samples (a power of two, 1024..=2048).
    #[inline(always)]
    pub fn cycle_len(&self) -> usize {
        self.mask + 1
    }

    /// Tap index and fraction for phase `p` in 2048-sample units (`0 <= p < 2048`): the index `i`
    /// whose four taps `self[i..i + 4]` are x[i-1], x[i], x[i+1], x[i+2], and the fraction.
    #[inline(always)]
    pub fn locate(&self, p: f64) -> (usize, f32) {
        let x = p * self.scale;
        let xi = x as usize;
        (xi & self.mask, (x - xi as f64) as f32)
    }

    /// Like [`locate`](Self::locate) for a phase already in units of cycles (`0 <= u < 1`).
    #[inline(always)]
    pub fn locate_unit(&self, u: f32) -> (usize, f32) {
        let x = u * (self.mask + 1) as f32;
        let xi = x as usize;
        (xi & self.mask, x - xi as f32)
    }

    /// The four taps `x[i-1], x[i], x[i+1], x[i+2]` for index `i` from [`locate`](Self::locate).
    #[inline(always)]
    pub fn taps(&self, i: usize) -> [f32; 4] {
        let w = &self.data[i..i + 4];
        [w[0], w[1], w[2], w[3]]
    }
}

impl std::ops::Deref for FrameRef<'_> {
    type Target = [f32];
    #[inline(always)]
    fn deref(&self) -> &[f32] {
        self.data
    }
}

/// Where a frame lives in [`Wavetable::samples`]: offset of its first guard sample and decimation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameId {
    off: usize,
    shift: u8,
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
    /// All mipmap frames with guard samples, level-major (see [`FrameId`]).
    frames: Vec<f32>,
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
        let mut frames = vec![0.0f32; level_base(NUM_LEVELS) * n_frames];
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
                let (len, shift) = (level_len(level), level_shift(level));
                let off = level_base(level) * n_frames + fi * level_stride(level);
                // The level is band-limited to len/16 harmonics, so taking every 2^shift-th sample
                // of the 2048-sample cycle decimates it exactly.
                let dst = &mut frames[off + GUARD_PRE..off + GUARD_PRE + len];
                for (d, t) in dst.iter_mut().zip(time.iter().step_by(1 << shift)) {
                    *d = t * scale;
                }
            }
        }
        // Normalize to the level-0 peak.
        let peak = frames[GUARD_PRE..GUARD_PRE + FRAME_SIZE]
            .iter()
            .chain((1..n_frames).flat_map(|fi| frames[fi * level_stride(0) + GUARD_PRE..][..FRAME_SIZE].iter()))
            .fold(0.0f32, |m, v| m.max(v.abs()));
        if !(peak > 1.0e-9 && peak.is_finite()) {
            return Err(TableError::Silent);
        }
        let g = 1.0 / peak;
        for level in 0..NUM_LEVELS {
            let (len, stride) = (level_len(level), level_stride(level));
            let base = level_base(level) * n_frames;
            for f in frames[base..base + stride * n_frames].chunks_exact_mut(stride) {
                for v in f[GUARD_PRE..GUARD_PRE + len].iter_mut() {
                    *v *= g;
                }
                f[0] = f[len];
                f[len + 1] = f[1];
                f[len + 2] = f[2];
            }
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

    /// Stored base harmonic spectrum of `frame` (`NUM_BINS` bins, bin `h` = harmonic `h`), or
    /// `None` for tables built without spectra (warped copies).
    pub fn spectrum(&self, frame: usize) -> Option<&[Complex<f32>]> {
        self.spectra.get(frame).map(|v| v.as_slice())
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
    pub fn frame(&self, level: usize, frame: usize) -> FrameRef<'_> {
        FrameRef::new(&self.frames, self.frame_id(level, frame))
    }

    /// Location of mipmap `level`, frame `frame` (both clamped) in [`samples`](Self::samples).
    #[inline]
    pub fn frame_id(&self, level: usize, frame: usize) -> FrameId {
        let level = level.min(NUM_LEVELS - 1);
        let off = level_base(level) * self.num_frames + frame.min(self.num_frames - 1) * level_stride(level);
        FrameId { off, shift: level_shift(level) as u8 }
    }

    /// All mipmap samples, level-major; read frames with [`FrameRef::new`].
    #[inline]
    pub fn samples(&self) -> &[f32] {
        &self.frames
    }

    /// Bytes of mipmap storage (excluding the base spectra).
    pub fn mip_bytes(&self) -> usize {
        self.frames.len() * std::mem::size_of::<f32>()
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

/// Names of all 32 clean-room built-in wavetables shipped with schachtel.
pub const BUILTIN_NAMES: &[&str] = &[
    // Analog (8)
    "Basic Shapes",
    "Analog Mini",
    "PWM Sweep",
    "Sub BD Sine",
    "Juno Saw",
    "Oberheim Tri-Saw",
    "MS Sync",
    "Warm Square",
    // Bass & Acid (6)
    "Acid Reese",
    "Growl Monster",
    "Neuro Comb",
    "Donk FM Bass",
    "Hoover Detune",
    "Sub Harmonics",
    // Vocal & Formant (6)
    "Formant Vowel",
    "Choir Pad",
    "Talkbox Sweep",
    "Throat Bass",
    "Airy Whisper",
    "Metallic Vocal",
    // Digital & Spectral (6)
    "Digital FM",
    "Glass Bell",
    "Chebyshev Fold",
    "Additive Organ",
    "Bitstep Crush",
    "Phase Dispersed",
    // Botanica & Organic (6)
    "Pluck Karplus",
    "Bowed String",
    "Marimba Harmonics",
    "Wind Reed",
    "Crystal Shimmer",
    "Tape Drift",
];

/// Generate any built-in clean-room wavetable by name (allocates; off the audio thread).
pub fn builtin_by_name(name: &str) -> Option<Wavetable> {
    match name {
        "Basic Shapes" => Some(basic_shapes()),
        "Analog Mini" => Some(analog_mini()),
        "PWM Sweep" => Some(pwm_sweep()),
        "Sub BD Sine" => Some(sub_bd_sine()),
        "Juno Saw" => Some(juno_saw()),
        "Oberheim Tri-Saw" => Some(oberheim_tri_saw()),
        "MS Sync" => Some(ms_sync()),
        "Warm Square" => Some(warm_square()),
        "Acid Reese" => Some(acid_reese()),
        "Growl Monster" => Some(growl_monster()),
        "Neuro Comb" => Some(neuro_comb()),
        "Donk FM Bass" => Some(donk_fm_bass()),
        "Hoover Detune" => Some(hoover_detune()),
        "Sub Harmonics" => Some(sub_harmonics()),
        "Formant Vowel" => Some(formant_vowel()),
        "Choir Pad" => Some(choir_pad()),
        "Talkbox Sweep" => Some(talkbox_sweep()),
        "Throat Bass" => Some(throat_bass()),
        "Airy Whisper" => Some(airy_whisper()),
        "Metallic Vocal" => Some(metallic_vocal()),
        "Digital FM" => Some(digital_fm()),
        "Glass Bell" => Some(glass_bell()),
        "Chebyshev Fold" => Some(chebyshev_fold()),
        "Additive Organ" => Some(additive_organ()),
        "Bitstep Crush" => Some(bitstep_crush()),
        "Phase Dispersed" => Some(phase_dispersed()),
        "Pluck Karplus" => Some(pluck_karplus()),
        "Bowed String" => Some(bowed_string()),
        "Marimba Harmonics" => Some(marimba_harmonics()),
        "Wind Reed" => Some(wind_reed()),
        "Crystal Shimmer" => Some(crystal_shimmer()),
        "Tape Drift" => Some(tape_drift()),
        _ => None,
    }
}

fn from_spectra_infallible(name: &str, spectra: Vec<Vec<Complex<f32>>>) -> Wavetable {
    match Wavetable::from_spectra(name, spectra) {
        Ok(t) => t,
        Err(_) => unreachable!("built-in wavetable '{name}' is valid by construction"),
    }
}

fn from_samples_infallible(name: &str, flat: &[f32]) -> Wavetable {
    match Wavetable::from_samples(name, flat) {
        Ok(t) => t,
        Err(_) => unreachable!("built-in wavetable '{name}' is valid by construction"),
    }
}

fn synth_spectral_table<F>(name: &str, max_h: usize, mut harmonic: F) -> Wavetable
where
    F: FnMut(f32, usize) -> (f32, f32),
{
    const FRAMES: usize = 64;
    let n = FRAME_SIZE as f32;
    let max_k = max_h.min(FRAME_SIZE / 2 - 1);
    let mut spectra = Vec::with_capacity(FRAMES);
    for fi in 0..FRAMES {
        let t = fi as f32 / (FRAMES - 1) as f32;
        let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        for (k, bin) in s.iter_mut().enumerate().take(max_k + 1).skip(1) {
            let (amp, ph) = harmonic(t, k);
            if amp.abs() > 1e-7 {
                *bin = Complex::new(amp * ph.sin() * n * 0.5, -amp * ph.cos() * n * 0.5);
            }
        }
        spectra.push(s);
    }
    from_spectra_infallible(name, spectra)
}

/// Smoothstep of `(x - a) / (b - a)` clamped to 0..1: crossfade weight between two keyframes.
fn ease(x: f32, a: f32, b: f32) -> f32 {
    let u = ((x - a) / (b - a)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// Pulse of duty `d` (0..1): +1 for the last `d` of the cycle (`p` in 0..1), else -1; falls with a saw reset.
fn pulse_wave(p: f32, d: f32) -> f32 {
    if p >= 1.0 - d {
        1.0
    } else {
        -1.0
    }
}

/// Rising ramp -1..1 over one cycle (`p` in 0..1).
fn saw_wave(p: f32) -> f32 {
    2.0 * p - 1.0
}

/// Triangle, rising through zero at p = 0.5.
fn tri_wave(p: f32) -> f32 {
    (2.0 / std::f32::consts::PI) * (std::f32::consts::TAU * (p - 0.5)).sin().asin()
}

/// Builds `frames` frames of [`FRAME_SIZE`] samples: `fill(frame, out)` writes each frame (so per-frame
/// setup such as [`key_segment`] runs once per frame), then every frame is rounded by [`soften_frames`].
fn build_frames(frames: usize, soften: f32, mut fill: impl FnMut(usize, &mut [f32])) -> Vec<f32> {
    let mut flat = vec![0.0f32; frames * FRAME_SIZE];
    for (fi, out) in flat.chunks_exact_mut(FRAME_SIZE).enumerate() {
        fill(fi, out);
    }
    soften_frames(&mut flat, soften);
    flat
}

/// Writes `f(phase)` into every sample of a frame (`phase` in 0..1).
fn fill_phase(out: &mut [f32], f: impl Fn(f32) -> f32) {
    for (i, v) in out.iter_mut().enumerate() {
        *v = f(i as f32 / FRAME_SIZE as f32);
    }
}

/// RMS of a frame after removing its mean.
fn frame_rms(x: &[f32]) -> f32 {
    let mean = x.iter().sum::<f32>() / x.len() as f32;
    (x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / x.len() as f32).sqrt()
}

/// Removes each frame's mean and divides it by `max(1, dc-free peak)`: frames that stay below full scale
/// are untouched, so the gain follows the peak smoothly and the later whole-table peak normalization
/// does not make tables with narrow pulses (dc-free peak up to 1.8) quieter than the others.
fn level_frames(flat: &mut [f32]) {
    for frame in flat.chunks_exact_mut(FRAME_SIZE) {
        let mean = frame.iter().sum::<f32>() / FRAME_SIZE as f32;
        frame.iter_mut().for_each(|v| *v -= mean);
        let peak = frame.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        if peak > 1.0 {
            frame.iter_mut().for_each(|v| *v /= peak);
        }
    }
}

/// Circular one-pole lowpass per frame (`tau` samples): runs the loop twice so the second pass
/// starts from the steady state and the frame stays seamless. The rounding is per harmonic (a fixed
/// corner at a fixed harmonic number of the frame), so it is key-tracked: it rolls off at the same
/// multiple of the played pitch, not at a fixed frequency.
fn soften_frames(flat: &mut [f32], tau: f32) {
    if tau <= 0.0 {
        return;
    }
    let a = (-1.0 / tau).exp();
    for frame in flat.chunks_exact_mut(FRAME_SIZE) {
        let mut y = frame[FRAME_SIZE - 1];
        for pass in 0..2 {
            for v in frame.iter_mut() {
                y = a * y + (1.0 - a) * *v;
                if pass == 1 {
                    *v = y;
                }
            }
        }
    }
}

/// Keyframe index `j` and eased mix `m` for frame `fi` between keyframes at frames `keys`.
fn key_segment(fi: usize, keys: &[usize]) -> (usize, f32) {
    let j = keys.windows(2).position(|w| fi < w[1]).unwrap_or(keys.len() - 2);
    (j, ease(fi as f32, keys[j] as f32, keys[j + 1] as f32))
}

/// Frames of the six Minimoog waveform-switch shapes in [`analog_mini`].
const ANALOG_MINI_KEYS: [usize; 6] = [0, 13, 25, 38, 50, 63];

/// "Analog Mini": Minimoog Model D oscillator waveforms in switch order (triangle, sharktooth,
/// sawtooth, square, wide rectangle ~30 %, narrow rectangle ~12 %). The first three steps crossfade
/// waveforms; the pulse steps interpolate the pulse width. Mild, key-tracked edge rounding.
pub fn analog_mini() -> Wavetable {
    const WIDTHS: [f32; 3] = [0.5, 0.30, 0.12];
    let shapes: [&dyn Fn(f32) -> f32; 4] = [
        &tri_wave,
        // Sharktooth: asymmetric triangle, 75 % rise / 25 % fall.
        &|p| if p < 0.75 { -1.0 + 2.0 * p / 0.75 } else { 1.0 - 2.0 * (p - 0.75) / 0.25 },
        &saw_wave,
        &|p| pulse_wave(p, 0.5),
    ];
    let mut flat = build_frames(64, 1.5, |fi, out| {
        let (j, m) = key_segment(fi, &ANALOG_MINI_KEYS);
        if j < 3 {
            let (a, b) = (shapes[j], shapes[j + 1]);
            fill_phase(out, |p| (1.0 - m) * a(p) + m * b(p));
        } else {
            let d = WIDTHS[j - 3] + (WIDTHS[j - 2] - WIDTHS[j - 3]) * m;
            fill_phase(out, |p| pulse_wave(p, d));
        }
    });
    level_frames(&mut flat);
    from_samples_infallible("Analog Mini", &flat)
}

/// Clean-room "PWM Sweep": 64 frames sweeping duty cycle from 50% square to 5% narrow pulse.
pub fn pwm_sweep() -> Wavetable {
    const FRAMES: usize = 64;
    let n = FRAME_SIZE as f32;
    let mut spectra = Vec::with_capacity(FRAMES);
    for fi in 0..FRAMES {
        let duty = 0.50 - 0.45 * (fi as f32 / (FRAMES - 1) as f32);
        let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        for (k, bin) in s.iter_mut().enumerate().take(256).skip(1) {
            let kf = k as f32;
            let a = (2.0 / (std::f32::consts::PI * kf)) * (std::f32::consts::PI * kf * duty).sin();
            *bin = Complex::new(0.0, -a * n * 0.5);
        }
        spectra.push(s);
    }
    from_spectra_infallible("PWM Sweep", spectra)
}

/// Clean-room "Sub BD Sine": 64 frames morphing pure sine -> warm saturated sub -> punchy bass saw.
pub fn sub_bd_sine() -> Wavetable {
    const FRAMES: usize = 64;
    let n = FRAME_SIZE as f32;
    let mut spectra = Vec::with_capacity(FRAMES);
    for fi in 0..FRAMES {
        let t = fi as f32 / (FRAMES - 1) as f32;
        let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        for (k, bin) in s.iter_mut().enumerate().take(96).skip(1) {
            let kf = k as f32;
            let a = if k == 1 {
                1.0
            } else {
                let slope = 1.1 + (1.0 - t) * 2.4;
                (t * t) / kf.powf(slope)
            };
            *bin = Complex::new(0.0, -a * n * 0.5);
        }
        spectra.push(s);
    }
    from_spectra_infallible("Sub BD Sine", spectra)
}

/// Clean-room "Formant Vowel": 64 frames morphing spectral vowel formants A -> E -> I -> O -> U.
pub fn formant_vowel() -> Wavetable {
    const FRAMES: usize = 64;
    // Formant peak harmonic positions (f1, f2, f3) for A, E, I, O, U.
    const VOWELS: [(f32, f32, f32); 5] = [
        (5.5, 11.0, 22.0), // A
        (4.0, 17.5, 25.0), // E
        (2.5, 21.0, 29.0), // I
        (4.2, 7.5, 21.0),  // O
        (2.8, 6.2, 20.0),  // U
    ];
    let n = FRAME_SIZE as f32;
    let mut spectra = Vec::with_capacity(FRAMES);
    for fi in 0..FRAMES {
        let pos = fi as f32 / (FRAMES - 1) as f32 * 4.0;
        let idx = (pos as usize).min(3);
        let frac = pos - idx as f32;
        let (a1, a2, a3) = VOWELS[idx];
        let (b1, b2, b3) = VOWELS[idx + 1];
        let f1 = a1 + (b1 - a1) * frac;
        let f2 = a2 + (b2 - a2) * frac;
        let f3 = a3 + (b3 - a3) * frac;
        let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        for (k, bin) in s.iter_mut().enumerate().take(128).skip(1) {
            let kf = k as f32;
            let g1 = (-((kf - f1) / 2.2).powi(2)).exp();
            let g2 = 0.75 * (-((kf - f2) / 3.2).powi(2)).exp();
            let g3 = 0.45 * (-((kf - f3) / 4.0).powi(2)).exp();
            let a = (0.18 / kf + g1 + g2 + g3) / (1.0 + kf * 0.06);
            *bin = Complex::new(0.0, -a * n * 0.5);
        }
        spectra.push(s);
    }
    from_spectra_infallible("Formant Vowel", spectra)
}

/// Clean-room "Growl Monster": 64 frames of aggressive vocal-comb spectral bass harmonics.
pub fn growl_monster() -> Wavetable {
    const FRAMES: usize = 64;
    let n = FRAME_SIZE as f32;
    let mut spectra = Vec::with_capacity(FRAMES);
    for fi in 0..FRAMES {
        let t = fi as f32 / (FRAMES - 1) as f32;
        let peak1 = 3.0 + t * 14.0;
        let peak2 = 24.0 - t * 12.0;
        let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        for (k, bin) in s.iter_mut().enumerate().take(160).skip(1) {
            let kf = k as f32;
            let comb = 0.5 + 0.5 * (kf * (0.45 + t * 0.9)).cos();
            let f1 = (-((kf - peak1) / 2.5).powi(2)).exp();
            let f2 = 0.85 * (-((kf - peak2) / 3.5).powi(2)).exp();
            let a = ((if k == 1 { 0.8 } else { 0.0 }) + comb * (f1 + f2) + 0.25 / kf) / (1.0 + kf * 0.03);
            let ph = kf * kf * 0.07 * t;
            *bin = Complex::new(a * ph.sin() * n * 0.5, -a * ph.cos() * n * 0.5);
        }
        spectra.push(s);
    }
    from_spectra_infallible("Growl Monster", spectra)
}

/// Clean-room "Digital FM": 64 frames of 2-op FM sideband sweep (ratio 3:1, index 0 -> 7).
pub fn digital_fm() -> Wavetable {
    const FRAMES: usize = 64;
    let mut flat = Vec::with_capacity(FRAMES * FRAME_SIZE);
    for fi in 0..FRAMES {
        let idx = (fi as f32 / (FRAMES - 1) as f32) * 7.0;
        for si in 0..FRAME_SIZE {
            let ph = (si as f32 / FRAME_SIZE as f32) * std::f32::consts::TAU;
            let v = (ph + idx * (3.0 * ph).sin()).sin();
            flat.push(v);
        }
    }
    match Wavetable::from_samples("Digital FM", &flat) {
        Ok(t) => t,
        Err(_) => unreachable!("digital_fm wavetable is valid by construction"),
    }
}

/// "Acid Reese": TB-303 oscillator shapes then the Reese technique. Frames 0-31: 303 square (the bent
/// saw through a tanh waveshaper thresholded at the saw's value at p = 0.5, ~50 % duty, flattened tops
/// with rounded sloped edges) -> bent 303 saw, so the sweep is seamless. Frames 32-63: two 303 saws summed
/// with a phase offset sweeping 0 -> pi (odd harmonics cancel at the end), RMS-matched to frame 31.
/// Detune beating comes from modulating the position; filter and resonance are left to the filter.
pub fn acid_reese() -> Wavetable {
    const BEND: f32 = 1.5;
    const DRIVE: f32 = 5.0;
    let saw303 = |p: f32| 2.0 * (1.0 - (-BEND * p).exp()) / (1.0 - (-BEND).exp()) - 1.0;
    let mid = saw303(0.5);
    // Each side of the threshold is scaled to +-1 before the tanh, so both flats saturate equally.
    let sq303 = |p: f32| {
        let u = saw303(p) - mid;
        (DRIVE * if u > 0.0 { u / (1.0 - mid) } else { u / (1.0 + mid) }).tanh() / DRIVE.tanh()
    };
    let mut flat = build_frames(64, 1.0, |fi, out| {
        if fi < 32 {
            // 303 square -> 303 saw, so frame 31 (saw) joins the Reese half (offset 0 = one saw).
            let m = fi as f32 / 31.0;
            fill_phase(out, |p| (1.0 - m) * sq303(p) + m * saw303(p));
        } else {
            let phi = (fi - 32) as f32 / 31.0 * 0.5;
            fill_phase(out, |p| saw303(p) + saw303((p + phi).fract()));
        }
    });
    level_frames(&mut flat);
    let target = frame_rms(&flat[31 * FRAME_SIZE..32 * FRAME_SIZE]);
    for frame in flat[32 * FRAME_SIZE..].chunks_exact_mut(FRAME_SIZE) {
        let g = target / frame_rms(frame).max(1e-6);
        frame.iter_mut().for_each(|v| *v *= g);
    }
    level_frames(&mut flat);
    from_samples_infallible("Acid Reese", &flat)
}

/// "Juno Saw": Roland Juno-60/106 DCO waveforms: linear ramp with a short finite reset (0.2 % of the
/// cycle, ~4 samples), crossfading through a saw + pulse mix to a pulse that sweeps 50 % -> 10 % width
/// (PWM). The DCO's sub-square (octave down) cannot fit in one cycle; use schachtel's own sub oscillator.
pub fn juno_saw() -> Wavetable {
    const RESET: f32 = 0.002;
    let dco_saw = |p: f32| {
        if p < 1.0 - RESET {
            -1.0 + 2.0 * p / (1.0 - RESET)
        } else {
            1.0 - 2.0 * (p - (1.0 - RESET)) / RESET
        }
    };
    let mut flat = build_frames(64, 0.75, |fi, out| {
        if fi < 28 {
            let (j, m) = key_segment(fi, &[0, 14, 28]);
            let (a, b): (&dyn Fn(f32) -> f32, &dyn Fn(f32) -> f32) = match j {
                0 => (&dco_saw, &|p| 0.5 * (dco_saw(p) + pulse_wave(p, 0.5))),
                _ => (&|p| 0.5 * (dco_saw(p) + pulse_wave(p, 0.5)), &|p| pulse_wave(p, 0.5)),
            };
            fill_phase(out, |p| (1.0 - m) * a(p) + m * b(p));
        } else {
            let d = 0.5 - 0.4 * (fi - 28) as f32 / 35.0;
            fill_phase(out, |p| pulse_wave(p, d));
        }
    });
    level_frames(&mut flat);
    from_samples_infallible("Juno Saw", &flat)
}

/// "Oberheim Tri-Saw": Oberheim SEM VCO waveforms (saw and variable-width pulse; the SEM has no
/// triangle, the name stays for preset compatibility): saw -> saw + pulse mix -> square -> 10 % pulse.
pub fn oberheim_tri_saw() -> Wavetable {
    let mut flat = build_frames(64, 1.0, |fi, out| {
        if fi < 22 {
            let (j, m) = key_segment(fi, &[0, 11, 22]);
            let (a, b): (&dyn Fn(f32) -> f32, &dyn Fn(f32) -> f32) = match j {
                0 => (&saw_wave, &|p| 0.5 * (saw_wave(p) + pulse_wave(p, 0.5))),
                _ => (&|p| 0.5 * (saw_wave(p) + pulse_wave(p, 0.5)), &|p| pulse_wave(p, 0.5)),
            };
            fill_phase(out, |p| (1.0 - m) * a(p) + m * b(p));
        } else {
            let d = 0.5 - 0.4 * (fi - 22) as f32 / 41.0;
            fill_phase(out, |p| pulse_wave(p, d));
        }
    });
    level_frames(&mut flat);
    from_samples_infallible("Oberheim Tri-Saw", &flat)
}

/// Frames of the first segments of [`ms_sync`]: triangle, saw, 50 % pulse.
const MS_SHAPE_KEYS: [usize; 3] = [0, 5, 10];
/// Last frame of the 50 % -> 10 % PWM segment of [`ms_sync`] (the edge moves ~24 samples per frame).
const MS_PWM_END: usize = 44;
/// Frames of the ring-mod keyframes in [`ms_sync`] (pulse 10 %, then VCO2 ratios 2..5).
const MS_RING_KEYS: [usize; 5] = [MS_PWM_END, 49, 54, 59, 63];

/// "MS Sync": Korg MS-20 VCO1 triangle -> saw -> pulse (50 % -> 10 % width, interpolated width), then
/// ring modulation of a saw by a square at integer ratios 2..5 (ratio 1 would just be a triangle),
/// RMS-matched to the last pulse frame. The MS-20 has no hard sync as far as we know (unverified for
/// every revision); the name stays for preset compatibility. Edges are slightly rounded (key-tracked).
pub fn ms_sync() -> Wavetable {
    let ring = |p: f32, r: f32| saw_wave(p) * pulse_wave((p * r).fract(), 0.5);
    let mut flat = build_frames(64, 2.0, |fi, out| {
        if fi < MS_SHAPE_KEYS[2] {
            let (j, m) = key_segment(fi, &MS_SHAPE_KEYS);
            let (a, b): (&dyn Fn(f32) -> f32, &dyn Fn(f32) -> f32) = match j {
                0 => (&tri_wave, &saw_wave),
                _ => (&saw_wave, &|p| pulse_wave(p, 0.5)),
            };
            fill_phase(out, |p| (1.0 - m) * a(p) + m * b(p));
        } else if fi <= MS_PWM_END {
            let d = 0.5 - 0.4 * (fi - MS_SHAPE_KEYS[2]) as f32 / (MS_PWM_END - MS_SHAPE_KEYS[2]) as f32;
            fill_phase(out, |p| pulse_wave(p, d));
        } else {
            let (j, m) = key_segment(fi, &MS_RING_KEYS);
            let (a, b): (&dyn Fn(f32) -> f32, &dyn Fn(f32) -> f32) = match j {
                0 => (&|p| pulse_wave(p, 0.1), &|p| ring(p, 2.0)),
                1 => (&|p| ring(p, 2.0), &|p| ring(p, 3.0)),
                2 => (&|p| ring(p, 3.0), &|p| ring(p, 4.0)),
                _ => (&|p| ring(p, 4.0), &|p| ring(p, 5.0)),
            };
            fill_phase(out, |p| (1.0 - m) * a(p) + m * b(p));
        }
    });
    level_frames(&mut flat);
    let target = frame_rms(&flat[MS_PWM_END * FRAME_SIZE..(MS_PWM_END + 1) * FRAME_SIZE]);
    for frame in flat[(MS_PWM_END + 1) * FRAME_SIZE..].chunks_exact_mut(FRAME_SIZE) {
        let g = target / frame_rms(frame).max(1e-6);
        frame.iter_mut().for_each(|v| *v *= g);
    }
    level_frames(&mut flat);
    from_samples_infallible("MS Sync", &flat)
}

/// Clean-room "Warm Square": soft-edged hollow square -> asymmetric resonant pulse.
pub fn warm_square() -> Wavetable {
    synth_spectral_table("Warm Square", 180, |t, k| {
        let kf = k as f32;
        let roll = 1.0 / (1.0 + (kf / 22.0).powi(2));
        let odd = if k % 2 == 1 { 4.0 / std::f32::consts::PI / kf } else { 0.0 };
        let even = if k % 2 == 0 { (1.8 / std::f32::consts::PI / kf) * t } else { 0.0 };
        ((odd + even) * roll, 0.0)
    })
}

/// Clean-room "Choir Pad": lush open vocal formants with gentle harmonic phase spread.
pub fn choir_pad() -> Wavetable {
    synth_spectral_table("Choir Pad", 96, |t, k| {
        let kf = k as f32;
        let f1 = 3.0 + t * 3.5;
        let f2 = 9.0 + (1.0 - t) * 7.0;
        let a = (0.35 / kf + (-((kf - f1) / 2.5).powi(2)).exp() + 0.6 * (-((kf - f2) / 3.5).powi(2)).exp())
            / (1.0 + kf * 0.08);
        (a, (kf * 1.7 + t * 2.0).sin() * 0.9)
    })
}

/// Clean-room "Talkbox Sweep": sharp twin-peak talkbox formant sweep.
pub fn talkbox_sweep() -> Wavetable {
    synth_spectral_table("Talkbox Sweep", 140, |t, k| {
        let kf = k as f32;
        let p1 = 4.0 + (t * std::f32::consts::PI).sin() * 9.0;
        let p2 = 14.0 + t * 14.0;
        let g = 1.2 * (-((kf - p1) / 1.6).powi(2)).exp() + 0.9 * (-((kf - p2) / 2.4).powi(2)).exp();
        ((0.25 / kf + g) / (1.0 + kf * 0.04), 0.0)
    })
}

/// Clean-room "Throat Bass": deep fundamental + raspy low-mid throat formants.
pub fn throat_bass() -> Wavetable {
    synth_spectral_table("Throat Bass", 128, |t, k| {
        let kf = k as f32;
        let f1 = 3.5 + t * 5.0;
        let f2 = 11.0 + t * 8.0;
        let sub = if k == 1 {
            1.2
        } else if k == 2 {
            0.55
        } else {
            0.0
        };
        let g = (-((kf - f1) / 1.8).powi(2)).exp() + 0.65 * (-((kf - f2) / 2.5).powi(2)).exp();
        ((sub + g * 0.85) / (1.0 + kf * 0.04), kf * 0.12 * t)
    })
}

/// Clean-room "Airy Whisper": delicate high-harmonic shimmer over soft sine core.
pub fn airy_whisper() -> Wavetable {
    synth_spectral_table("Airy Whisper", 160, |t, k| {
        let kf = k as f32;
        let core = if k == 1 { 1.0 } else { 0.15 / (kf * kf) };
        let air = t * 0.35 * (-((kf - (18.0 + t * 24.0)) / 10.0).powi(2)).exp();
        (core + air, (kf * 2.31).sin() * 2.5)
    })
}

/// Clean-room "Metallic Vocal": inharmonic ring-like vocal peaks.
pub fn metallic_vocal() -> Wavetable {
    synth_spectral_table("Metallic Vocal", 150, |t, k| {
        let kf = k as f32;
        let ring = if k % 3 == 1 || k % 5 == 0 { 1.0 } else { 0.15 };
        let f1 = 5.0 + t * 12.0;
        let a = ring * (0.2 / kf + (-((kf - f1) / 3.0).powi(2)).exp()) / (1.0 + kf * 0.03);
        (a, kf * 0.25 * t)
    })
}

/// Clean-room "Neuro Comb": sweeping comb-notched reese spectrum for neurofunk bass.
pub fn neuro_comb() -> Wavetable {
    synth_spectral_table("Neuro Comb", 200, |t, k| {
        let kf = k as f32;
        let comb = (kf * (0.35 + t * 1.45)).cos().powi(2);
        let a = (0.9 / kf.powf(0.85)) * (0.15 + 0.85 * comb);
        (a, (kf * 0.5 * t).sin() * 1.8)
    })
}

/// Clean-room "Donk FM Bass": hollow 2:1 / 3:1 FM bass sweep (UKG / Hardbass donk).
pub fn donk_fm_bass() -> Wavetable {
    const FRAMES: usize = 64;
    let mut flat = Vec::with_capacity(FRAMES * FRAME_SIZE);
    for fi in 0..FRAMES {
        let idx = (fi as f32 / (FRAMES - 1) as f32) * 4.5;
        for si in 0..FRAME_SIZE {
            let ph = (si as f32 / FRAME_SIZE as f32) * std::f32::consts::TAU;
            let v = (ph + idx * (2.0 * ph).sin() + 0.35 * idx * (3.0 * ph).sin()).sin();
            flat.push(v);
        }
    }
    from_samples_infallible("Donk FM Bass", &flat)
}

/// "Hoover Detune": Roland Alpha Juno "PWM saw": a saw multiplied by a pulse, so the saw is gated off
/// for the rest of the cycle; pulse width sweeps 100 % (plain saw) -> 25 %. Detune and chorus come
/// from schachtel's unison and FX, not from the table.
pub fn hoover_detune() -> Wavetable {
    let mut flat = build_frames(64, 1.0, |fi, out| {
        let pw = 1.0 - 0.75 * fi as f32 / 63.0;
        fill_phase(out, |p| if p < pw { saw_wave(p) } else { 0.0 });
    });
    level_frames(&mut flat);
    from_samples_infallible("Hoover Detune", &flat)
}

/// Clean-room "Sub Harmonics": clean 808/sub fundamental morphing into warm odd/even harmonics.
pub fn sub_harmonics() -> Wavetable {
    synth_spectral_table("Sub Harmonics", 48, |t, k| {
        let a = match k {
            1 => 1.0,
            2 => 0.45 * t,
            3 => 0.38 * t * t,
            4 => 0.22 * t,
            5 => 0.25 * t * t,
            _ => (0.3 * t * t * t) / (k as f32).powi(2),
        };
        (a, 0.0)
    })
}

/// Clean-room "Glass Bell": crystalline FM bell partials.
pub fn glass_bell() -> Wavetable {
    synth_spectral_table("Glass Bell", 140, |t, k| {
        let a = match k {
            1 => 1.0,
            2 => 0.25 * (1.0 - 0.5 * t),
            4 => 0.55 * t,
            7 => 0.72 * (0.3 + 0.7 * t),
            11 => 0.48 * t,
            15 => 0.35 * t * t,
            22 => 0.28 * t * t,
            _ => 0.0,
        };
        (a, (k as f32) * 0.4 * t)
    })
}

/// Clean-room "Chebyshev Fold": wavefolder-style odd Chebyshev harmonic bloom.
pub fn chebyshev_fold() -> Wavetable {
    const FRAMES: usize = 64;
    let mut flat = Vec::with_capacity(FRAMES * FRAME_SIZE);
    for fi in 0..FRAMES {
        let gain = 1.0 + (fi as f32 / (FRAMES - 1) as f32) * 6.5;
        for si in 0..FRAME_SIZE {
            let ph = (si as f32 / FRAME_SIZE as f32) * std::f32::consts::TAU;
            flat.push((gain * ph.sin()).sin());
        }
    }
    from_samples_infallible("Chebyshev Fold", &flat)
}

/// Clean-room "Additive Organ": drawbar organ harmonics (1, 2, 3, 4, 6, 8, 10, 12, 16).
pub fn additive_organ() -> Wavetable {
    synth_spectral_table("Additive Organ", 32, |t, k| {
        let a = match k {
            1 => 1.0,
            2 => 0.85,
            3 => 0.65 * (0.4 + 0.6 * t),
            4 => 0.55 * t,
            6 => 0.42 * t,
            8 => 0.38 * t * t,
            10 => 0.28 * t * t,
            12 => 0.25 * t * t,
            16 => 0.22 * t * t,
            _ => 0.0,
        };
        (a, 0.0)
    })
}

/// Clean-room "Bitstep Crush": stepped DAC staircase morph (smooth sine -> 3-bit crunch).
pub fn bitstep_crush() -> Wavetable {
    const FRAMES: usize = 64;
    let mut flat = Vec::with_capacity(FRAMES * FRAME_SIZE);
    for fi in 0..FRAMES {
        let t = fi as f32 / (FRAMES - 1) as f32;
        let steps = (32.0 - t * 28.0).max(3.0);
        for si in 0..FRAME_SIZE {
            let ph = (si as f32 / FRAME_SIZE as f32) * std::f32::consts::TAU;
            let raw = ph.sin();
            flat.push((raw * steps).round() / steps);
        }
    }
    from_samples_infallible("Bitstep Crush", &flat)
}

/// Clean-room "Phase Dispersed": allpass-dispersed laser/zap saw sweep.
pub fn phase_dispersed() -> Wavetable {
    synth_spectral_table("Phase Dispersed", 200, |t, k| {
        let kf = k as f32;
        (1.8 / kf, kf * kf * 0.14 * t)
    })
}

/// Clean-room "Pluck Karplus": damped plucked-string harmonic decay spectrum.
pub fn pluck_karplus() -> Wavetable {
    synth_spectral_table("Pluck Karplus", 160, |t, k| {
        let kf = k as f32;
        let damp = (-kf * (0.015 + (1.0 - t) * 0.18)).exp();
        let bridge = (kf * 0.42).sin().abs().max(0.2);
        ((1.4 / kf.powf(0.8)) * damp * bridge, 0.0)
    })
}

/// Clean-room "Bowed String": rich sawtooth with violin-body woody resonances.
pub fn bowed_string() -> Wavetable {
    synth_spectral_table("Bowed String", 180, |t, k| {
        let kf = k as f32;
        let body = 1.0 + 0.7 * (-((kf - 3.5) / 1.5).powi(2)).exp() + 0.5 * (-((kf - 10.5) / 3.0).powi(2)).exp();
        let roll = 1.0 / (1.0 + (kf / (14.0 + t * 44.0)).powi(2));
        ((1.8 / kf) * body * roll, 0.0)
    })
}

/// Clean-room "Marimba Harmonics": woody bar partials (1, 4, 10) morphing with mallet hardness.
pub fn marimba_harmonics() -> Wavetable {
    synth_spectral_table("Marimba Harmonics", 64, |t, k| {
        let a = match k {
            1 => 1.0,
            2 => 0.12 * t,
            4 => 0.52 * (0.2 + 0.8 * t),
            10 => 0.28 * t * t,
            19 => 0.14 * t * t,
            _ => 0.0,
        };
        (a, 0.0)
    })
}

/// Clean-room "Wind Reed": clarinet/flute odd-harmonic breath morph.
pub fn wind_reed() -> Wavetable {
    synth_spectral_table("Wind Reed", 96, |t, k| {
        let kf = k as f32;
        let odd_bias = if k % 2 == 1 { 1.0 } else { 0.15 + 0.45 * t };
        let roll = 1.0 / (1.0 + (kf / (5.0 + t * 18.0)).powi(2));
        ((1.6 / kf) * odd_bias * roll, 0.0)
    })
}

/// Clean-room "Crystal Shimmer": octave + fifth sparkling upper-harmonic bloom (Botanica).
pub fn crystal_shimmer() -> Wavetable {
    synth_spectral_table("Crystal Shimmer", 128, |t, k| {
        let a = match k {
            1 => 1.0,
            2 => 0.65,
            3 => 0.50 * (0.3 + 0.7 * t),
            4 => 0.45 * t,
            6 => 0.38 * t,
            8 => 0.34 * t * t,
            12 => 0.28 * t * t,
            16 => 0.24 * t * t,
            24 => 0.18 * t * t,
            _ => 0.0,
        };
        (a, (k as f32) * 0.22 * t)
    })
}

/// Clean-room "Tape Drift": warm lo-fi saturated tri-saw with gentle phase drift.
pub fn tape_drift() -> Wavetable {
    synth_spectral_table("Tape Drift", 120, |t, k| {
        let kf = k as f32;
        let roll = 1.0 / (1.0 + (kf / (10.0 + t * 22.0)).powi(2));
        let a = (1.8 / kf.powf(1.15)) * roll;
        (a, (kf * 0.7 + t * std::f32::consts::PI).sin() * 0.55)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::hann_magnitudes;

    #[test]
    fn guards_wrap() {
        let t = basic_shapes();
        for l in [0, 5, 10, NUM_LEVELS - 1] {
            let f = t.frame(l, 40);
            let n = f.cycle_len();
            assert_eq!(f.len(), n + 3);
            assert_eq!(f[0], f[n]);
            assert_eq!(f[n + 1], f[1]);
            assert_eq!(f[n + 2], f[2]);
        }
    }

    #[test]
    fn level_layout_is_three_per_octave() {
        for l in 1..NUM_LEVELS {
            assert!(max_harmonic(l) < max_harmonic(l - 1), "level {l} must keep fewer harmonics");
            if max_harmonic(l) >= 16 {
                let r = max_harmonic(l) as f64 / max_harmonic(l - 1) as f64;
                assert!((0.77..0.82).contains(&r), "level {l} ratio {r}");
            }
        }
        assert_eq!(max_harmonic(0), FRAME_SIZE / 2 - 1);
        assert_eq!(max_harmonic(NUM_LEVELS - 1), 1);
        for l in 0..NUM_LEVELS {
            let n = level_len(l);
            assert!(n.is_power_of_two() && n <= FRAME_SIZE);
            assert!(
                n >= 16 * max_harmonic(l) || n == FRAME_SIZE,
                "level {l}: {n} samples for {} harmonics",
                max_harmonic(l)
            );
            assert_eq!(n << level_shift(l), FRAME_SIZE);
        }
    }

    #[test]
    fn mip_memory_stays_close_to_the_old_octave_layout() {
        let t = basic_shapes();
        let old = 11 * FRAME_STRIDE * t.num_frames() * 4;
        let naive = NUM_LEVELS * FRAME_STRIDE * t.num_frames() * 4;
        let now = t.mip_bytes();
        eprintln!("mip bytes per 64-frame table: old {old}, full-length 3/oct {naive}, now {now}");
        assert!(now * 10 < old * 19, "{now} vs old {old}");
        assert!(now * 10 < naive * 8, "{now} vs naive {naive}");
    }

    /// Highest harmonic of a note at `f` Hz that the chosen level keeps, over the Nyquist.
    fn kept_top_hz(f: f32, sr: f32) -> f32 {
        max_harmonic(Wavetable::level_for(f, sr)) as f32 * f
    }

    #[test]
    fn highs_reach_18k_for_every_pitch_at_48k() {
        let sr = 48_000.0;
        // Every pitch from C0 to C8 in 1/8-semitone steps: the kept top harmonic stays ≥ 0.79 of
        // Nyquist (≥ 18 kHz at 48 kHz) wherever the level's harmonic count is large enough to
        // resolve it (harmonic spacing finer than the 21 % level step, i.e. f ≤ ~4 kHz).
        let mut note = 0.0f32;
        while note <= 96.0 {
            let f = 16.3516 * 2.0f32.powf(note / 12.0);
            let top = kept_top_hz(f, sr);
            assert!(top <= 0.5 * sr, "f={f}: top {top} above Nyquist");
            // Below ~21 Hz even level 0 (1023 harmonics) cannot reach 18 kHz.
            if f <= 1000.0 && Wavetable::level_for(f, sr) > 0 {
                assert!(top >= 18_000.0, "f={f}: top harmonic only {top} Hz");
            }
            note += 0.125;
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
        // Every level of the saw frame (decimated ones too): nothing above its top harmonic.
        for level in [3, 6, 9, 15, 20] {
            let h = max_harmonic(level);
            let saw = t.frame(level, 31);
            let n = saw.cycle_len();
            // Repeat the cycle a few times so bins line up with harmonics.
            let x: Vec<f32> = (0..n * 4).map(|i| saw[1 + i % n]).collect();
            let m = hann_magnitudes(&x);
            let peak = m.iter().cloned().fold(0.0f32, f32::max);
            // Harmonic k sits at bin 4k; the Hann window leaks one harmonic.
            let above: f32 = m[(4 * (h + 2)).min(m.len())..].iter().cloned().fold(0.0, f32::max);
            assert!(above / peak < 1e-3, "level {level} ({h} harmonics): leak {}", above / peak);
            // And the top harmonic is really there (the saw has 1/k partials).
            if h >= 4 {
                let top = m[4 * h - 1..=4 * h + 1].iter().cloned().fold(0.0, f32::max);
                assert!(top / peak > 0.4 / h as f32, "level {level}: top harmonic missing ({})", top / peak);
            }
        }
    }

    #[test]
    fn level_selection() {
        assert_eq!(Wavetable::level_for(20.0, 48_000.0), 0);
        // MIDI 108 ≈ 4186 Hz: only 5 harmonics fit under 24 kHz.
        let l = Wavetable::level_for(4186.0, 48_000.0);
        assert_eq!(max_harmonic(l), 5);
        // Always the richest level that stays below Nyquist.
        for f in [30.0f32, 55.0, 110.0, 440.0, 1000.0, 3000.0] {
            let l = Wavetable::level_for(f, 48_000.0);
            assert!(max_harmonic(l) as f32 * f <= 24_000.0);
            if l > 0 {
                assert!(max_harmonic(l - 1) as f32 * f > 24_000.0, "f={f}");
            }
        }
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
            assert_eq!(&zero.frame(0, 31)[..], &base.frame(0, 31)[..], "{mode:?} at 0.0 must be identity");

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

    #[test]
    fn all_32_builtin_wavetables_are_valid_and_dc_free() {
        assert_eq!(BUILTIN_NAMES.len(), 32);
        for &name in BUILTIN_NAMES {
            let wt = builtin_by_name(name).unwrap_or_else(|| panic!("missing builtin '{name}'"));
            assert_eq!(wt.num_frames(), 64, "{name}: expected 64 frames");
            for fi in [0, 31, 63] {
                let f = wt.frame(0, fi);
                let mut sum = 0.0f32;
                let mut peak = 0.0f32;
                for &v in &f[1..=FRAME_SIZE] {
                    assert!(v.is_finite(), "{name} frame {fi} has NaN/Inf");
                    sum += v;
                    peak = peak.max(v.abs());
                }
                let dc = sum / FRAME_SIZE as f32;
                assert!(dc.abs() < 1e-3, "{name} frame {fi} DC offset {dc}");
                assert!(peak > 0.2 && peak <= 1.001, "{name} frame {fi} peak {peak}");
            }
        }
    }

    /// Harmonic amplitudes 1..=n of base frame `fi` (index 0 is harmonic 1).
    fn harmonics(t: &Wavetable, fi: usize, n: usize) -> Vec<f32> {
        let spec = t.spectrum(fi).expect("builtin tables keep spectra");
        (1..=n).map(|k| spec[k].norm() / (FRAME_SIZE as f32 / 2.0)).collect()
    }

    #[test]
    fn analog_mini_follows_the_switch_shapes() {
        let t = analog_mini();
        assert_eq!(t.num_frames(), 64);
        let tri = harmonics(&t, ANALOG_MINI_KEYS[0], 12);
        assert!(tri[1] < tri[0] * 1e-3 && tri[3] < tri[0] * 1e-3, "triangle has even harmonics");
        assert!((tri[2] / tri[0] - 1.0 / 9.0).abs() < 0.01, "triangle h3/h1 {}", tri[2] / tri[0]);
        assert!((tri[4] / tri[0] - 1.0 / 25.0).abs() < 0.005, "triangle h5/h1 {}", tri[4] / tri[0]);
        let saw = harmonics(&t, ANALOG_MINI_KEYS[2], 12);
        assert!((saw[1] / saw[0] - 0.5).abs() < 0.03 && (saw[3] / saw[0] - 0.25).abs() < 0.03, "saw {saw:?}");
        let sq = harmonics(&t, ANALOG_MINI_KEYS[3], 12);
        assert!(sq[1] < sq[0] * 0.01, "square h2 not below -40 dB: {}", sq[1] / sq[0]);
        assert!((sq[2] / sq[0] - 1.0 / 3.0).abs() < 0.03);
        let narrow = harmonics(&t, ANALOG_MINI_KEYS[5], 12);
        // 12 % duty: first notch of |sin(pi k d)| / k near k = 1/d = 8.3.
        assert!(narrow[7] < 0.3 * narrow[6] && narrow[7] < narrow[8], "no notch at h8: {narrow:?}");
    }

    #[test]
    fn juno_saw_has_all_harmonics_and_pwm_range() {
        let t = juno_saw();
        // The 0.2 % reset (~4 samples) keeps 1/k up to h32.
        let saw = harmonics(&t, 0, 32);
        for (i, a) in saw.iter().enumerate() {
            let k = (i + 1) as f32;
            assert!((a * k / saw[0] - 1.0).abs() < 0.05, "h{} not ~1/k: {saw:?}", i + 1);
        }
        let sq = harmonics(&t, 28, 8);
        assert!(sq[1] < sq[0] * 0.01, "pulse at 50 % has even harmonics");
        let narrow = harmonics(&t, 63, 16);
        assert!(narrow[1] > narrow[0] * 0.5, "10 % pulse should keep even harmonics: {narrow:?}");
    }

    #[test]
    fn oberheim_has_saw_square_and_narrow_pulse_but_no_triangle() {
        let t = oberheim_tri_saw();
        let saw = harmonics(&t, 0, 8);
        assert!((saw[1] / saw[0] - 0.5).abs() < 0.03, "frame 0 should be a saw (h2/h1 = 1/2): {saw:?}");
        assert!(saw[2] / saw[0] > 0.25, "a triangle would have h3/h1 = 1/9");
        let mix = harmonics(&t, 11, 8);
        assert!(mix[1] > 0.1 * mix[0], "saw + pulse mix keeps even harmonics");
        let sq = harmonics(&t, 22, 8);
        assert!(sq[1] < sq[0] * 0.01 && (sq[2] / sq[0] - 1.0 / 3.0).abs() < 0.03);
        let narrow = harmonics(&t, 63, 16);
        assert!(narrow[1] > narrow[0] * 0.5, "10 % pulse: {narrow:?}");
    }

    #[test]
    fn ms_sync_ring_frames_have_sidebands() {
        let t = ms_sync();
        let tri = harmonics(&t, 0, 8);
        assert!(tri[1] < tri[0] * 1e-3 && tri[2] < tri[0] * 0.15, "frame 0 should be a triangle");
        let saw = harmonics(&t, MS_SHAPE_KEYS[1], 8);
        assert!((saw[1] / saw[0] - 0.5).abs() < 0.03, "saw keyframe should be a saw: {saw:?}");
        // A saw ring-modulated by a square at ratio 5 moves energy to h +- 4 (sidebands): the
        // spectrum is no longer 1/k and has strong components a plain saw lacks.
        let ring = harmonics(&t, 63, 16);
        let saw_n = |k: usize| 1.0 / k as f32;
        let dev = (1..=16).map(|k| (ring[k - 1] / ring[0] - saw_n(k) / saw_n(1)).abs()).fold(0.0f32, f32::max);
        assert!(dev > 0.3, "ring frame still looks like a plain saw: {ring:?}");
        assert!(ring[4] > 0.15 * ring.iter().cloned().fold(0.0, f32::max), "no sideband at h5: {ring:?}");
        // The first ring frame must not repeat frame 0 (ratio 1 would be a triangle) nor drop in level.
        let rms = |fi: usize| frame_rms(&t.frame(0, fi)[1..=FRAME_SIZE]);
        assert!((rms(MS_RING_KEYS[1]) / rms(MS_PWM_END) - 1.0).abs() < 0.1);
    }

    #[test]
    fn hoover_gates_the_saw_progressively() {
        let t = hoover_detune();
        let first = harmonics(&t, 0, 12);
        assert!(first.iter().enumerate().all(|(i, a)| (a * (i + 1) as f32 / first[0] - 1.0).abs() < 0.05), "{first:?}");
        let last = harmonics(&t, 63, 12);
        let dev =
            last.iter().enumerate().map(|(i, a)| (a * (i + 1) as f32 / last[0] - 1.0).abs()).fold(0.0f32, f32::max);
        assert!(dev > 0.3, "gated saw should deviate from 1/k: {last:?}");
    }

    #[test]
    fn acid_reese_offset_pi_cancels_odd_harmonics() {
        let t = acid_reese();
        let last = harmonics(&t, 63, 12);
        for i in [0, 2, 4, 6] {
            assert!(last[i] < last[1] * 1e-3, "odd h{} survives at offset pi: {last:?}", i + 1);
        }
        assert!(last[1] > 0.0);
        let first = harmonics(&t, 32, 6);
        assert!(first[0] > first[1], "offset 0 is a single saw-like shape: {first:?}");
        let square = harmonics(&t, 0, 6);
        assert!(square[1] < 0.15 * square[0] && square[2] > square[1], "303 square is ~50 % duty: {square:?}");
        let d: f32 = (1..=FRAME_SIZE).map(|i| (t.frame(0, 31)[i] - t.frame(0, 32)[i]).abs()).fold(0.0, f32::max);
        assert!(d < 1e-4, "frame 31 -> 32 steps by {d}");
        // Level compensation: the Reese frames keep a similar RMS.
        let rms = |fi: usize| {
            let f = t.frame(0, fi);
            (f[1..=FRAME_SIZE].iter().map(|v| v * v).sum::<f32>() / FRAME_SIZE as f32).sqrt()
        };
        for fi in [32, 40, 48, 56, 63] {
            assert!((rms(fi) / rms(32) - 1.0).abs() < 0.05, "frame {fi} rms {} vs {}", rms(fi), rms(32));
        }
    }

    fn plain_saw_rms() -> f32 {
        let t = hoover_detune();
        frame_rms(&t.frame(0, 0)[1..=FRAME_SIZE])
    }

    #[test]
    fn rebuilt_analog_tables_are_level_matched() {
        let saw = plain_saw_rms();
        for (t, saw_like) in [
            (analog_mini(), true),
            (juno_saw(), true),
            (oberheim_tri_saw(), true),
            (ms_sync(), true),
            (hoover_detune(), true),
            (acid_reese(), false),
        ] {
            let r0 = frame_rms(&t.frame(0, 0)[1..=FRAME_SIZE]);
            if saw_like {
                let db = 20.0 * (r0 / saw).log10();
                assert!(db.abs() < 3.0, "{}: frame 0 is {db} dB from a plain saw", t.name());
            }
            for fi in 0..64 {
                let db = 20.0 * (frame_rms(&t.frame(0, fi)[1..=FRAME_SIZE]) / r0).log10();
                assert!(db.abs() < 6.0, "{}: frame {fi} is {db} dB from frame 0", t.name());
            }
        }
    }

    #[test]
    fn rebuilt_analog_tables_have_no_steps_at_keyframes() {
        let cases: [(Wavetable, &[usize]); 5] = [
            (analog_mini(), &ANALOG_MINI_KEYS),
            (juno_saw(), &[14, 28]),
            (oberheim_tri_saw(), &[11, 22]),
            (ms_sync(), &[5, 10, 44, 49, 54, 59]),
            (acid_reese(), &[31, 32]),
        ];
        for (t, keys) in cases {
            let diff = |fi: usize| {
                let (a, b) = (t.frame(0, fi), t.frame(0, fi + 1));
                (1..=FRAME_SIZE).map(|i| (a[i] - b[i]).abs()).sum::<f32>() / FRAME_SIZE as f32
            };
            let mut all: Vec<f32> = (0..63).map(diff).collect();
            all.sort_by(|a, b| a.total_cmp(b));
            let median = all[all.len() / 2];
            for &k in keys {
                for fi in [k.saturating_sub(1), k] {
                    if fi < 63 {
                        assert!(
                            diff(fi) <= 2.0 * median + 1e-6,
                            "{}: step {} at key {k}, median {median}",
                            t.name(),
                            diff(fi)
                        );
                    }
                }
            }
        }
    }
}

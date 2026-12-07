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

/// Clean-room "Analog Mini": 64 frames morphing Triangle -> Warm Saw -> Fat Square -> Narrow Pulse.
pub fn analog_mini() -> Wavetable {
    const FRAMES: usize = 64;
    let n = FRAME_SIZE as f32;
    let mut spectra = Vec::with_capacity(FRAMES);
    for fi in 0..FRAMES {
        let pos = fi as f32 / (FRAMES - 1) as f32 * 3.0; // 0..3
        let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        for (k, bin) in s.iter_mut().enumerate().take(256).skip(1) {
            let kf = k as f32;
            let roll = 1.0 / (1.0 + (kf / 48.0).powi(2));
            let tri = if k % 2 == 1 {
                8.0 / (std::f32::consts::PI * std::f32::consts::PI * kf * kf)
                    * if (k / 2) % 2 == 0 { 1.0 } else { -1.0 }
            } else {
                0.0
            };
            let saw = (2.0 / std::f32::consts::PI / kf) * roll;
            let sq = if k % 2 == 1 { (4.0 / std::f32::consts::PI / kf) * roll } else { 0.0 };
            let pulse = (2.0 / std::f32::consts::PI / kf) * (std::f32::consts::PI * kf * 0.15).sin() * roll;
            let a = if pos <= 1.0 {
                tri + (saw - tri) * pos
            } else if pos <= 2.0 {
                saw + (sq - saw) * (pos - 1.0)
            } else {
                sq + (pulse - sq) * (pos - 2.0)
            };
            *bin = Complex::new(0.0, -a * n * 0.5);
        }
        spectra.push(s);
    }
    from_spectra_infallible("Analog Mini", spectra)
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

/// Clean-room "Acid Reese": 64 frames of phase-dispersed resonant saw/square bass sweep.
pub fn acid_reese() -> Wavetable {
    const FRAMES: usize = 64;
    let n = FRAME_SIZE as f32;
    let mut spectra = Vec::with_capacity(FRAMES);
    for fi in 0..FRAMES {
        let t = fi as f32 / (FRAMES - 1) as f32;
        let res_k = 4.0 + t * 28.0;
        let mut s = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        for (k, bin) in s.iter_mut().enumerate().take(192).skip(1) {
            let kf = k as f32;
            let base = (2.0 / std::f32::consts::PI / kf) * if k % 2 == 1 { 1.1 } else { 0.65 };
            let peak = 0.7 * (-((kf - res_k) / 2.8).powi(2)).exp();
            let a = base + peak * 0.5;
            let ph = (kf * 0.35 * t).sin() * 1.4;
            *bin = Complex::new(a * ph.sin() * n * 0.5, -a * ph.cos() * n * 0.5);
        }
        spectra.push(s);
    }
    from_spectra_infallible("Acid Reese", spectra)
}

/// Clean-room "Juno Saw": warm DCO sawtooth + sub-square blend with gentle analog rolloff.
pub fn juno_saw() -> Wavetable {
    synth_spectral_table("Juno Saw", 220, |t, k| {
        let kf = k as f32;
        let roll = 1.0 / (1.0 + (kf / (24.0 + t * 80.0)).powi(2));
        let saw = (2.0 / std::f32::consts::PI / kf) * roll;
        let sub_sq = if k % 2 == 1 { (1.5 / std::f32::consts::PI / kf) * t * roll } else { 0.0 };
        (saw + sub_sq, 0.0)
    })
}

/// Clean-room "Oberheim Tri-Saw": smooth triangle -> notched SEM saw -> brassy pulse.
pub fn oberheim_tri_saw() -> Wavetable {
    synth_spectral_table("Oberheim Tri-Saw", 200, |t, k| {
        let kf = k as f32;
        let notch = 1.0 - 0.65 * (-((kf - (3.0 + t * 14.0)) / 2.2).powi(2)).exp();
        let saw = (2.0 / std::f32::consts::PI / kf) * notch;
        let tri = if k % 2 == 1 { 8.0 / (std::f32::consts::PI * std::f32::consts::PI * kf * kf) } else { 0.0 };
        (tri * (1.0 - t) + saw * t, kf * 0.04 * t)
    })
}

/// Clean-room "MS Sync": hard-sync harmonic sweep (slave ratio 1.0 -> 6.0).
pub fn ms_sync() -> Wavetable {
    const FRAMES: usize = 64;
    let mut flat = Vec::with_capacity(FRAMES * FRAME_SIZE);
    for fi in 0..FRAMES {
        let ratio = 1.0 + (fi as f32 / (FRAMES - 1) as f32) * 5.0;
        let mut frame = [0.0f32; FRAME_SIZE];
        let mut mean = 0.0f32;
        for (si, dst) in frame.iter_mut().enumerate() {
            let ph = si as f32 / FRAME_SIZE as f32;
            let sp = (ph * ratio).fract();
            let v = 2.0 * sp - 1.0;
            *dst = v;
            mean += v;
        }
        mean /= FRAME_SIZE as f32;
        for v in &mut frame {
            *v -= mean;
        }
        flat.extend_from_slice(&frame);
    }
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

/// Clean-room "Hoover Detune": dense PWM-like stacked harmonic cluster.
pub fn hoover_detune() -> Wavetable {
    synth_spectral_table("Hoover Detune", 180, |t, k| {
        let kf = k as f32;
        let mod_amp = 0.55 + 0.45 * (kf * (0.8 + t * 1.8)).sin();
        let a = (1.6 / kf.powf(0.9)) * mod_amp;
        (a, kf * 0.33 * (1.0 + t * 3.0))
    })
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
}

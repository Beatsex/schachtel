//! Uniform-partitioned FFT stereo Convolution FX (IR ≤ 4 s, mono, stereo or true-stereo IRs,
//! zero audio-thread allocation).
//!
//! Uses `PART_SIZE = 256` samples (`FFT_SIZE = 512`) overlap-save partitioned convolution.
//! Impulse responses are pre-FFT'd off the audio thread into [`PreparedIr`] and installed
//! without allocating on the audio thread.

use std::f32::consts::TAU;
use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::lfo::SYNC_DIV_BEATS;
use crate::rng::XorShift32;

/// Partition block size in samples (also the convolution latency in samples).
pub const PART_SIZE: usize = 256;
/// FFT length (`2 * PART_SIZE`).
pub const FFT_SIZE: usize = PART_SIZE * 2;
/// Complex spectrum length (`FFT_SIZE / 2 + 1`).
pub const BINS: usize = FFT_SIZE / 2 + 1;
/// Maximum supported IR duration in seconds.
pub const MAX_IR_SECONDS: f32 = 4.0;
/// Maximum number of partitions (4 s @ 48 kHz = 750; allow up to 4 s @ 96 kHz = 1500).
pub const MAX_PARTITIONS: usize = 1536;

/// Built-in IR preset selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum IrPreset {
    /// Tight studio room (~0.45 s).
    #[default]
    Room = 0,
    /// Bright studio plate (~1.4 s).
    Plate = 1,
    /// Warm concert hall (~2.4 s).
    Hall = 2,
    /// Metallic spring tank (~0.9 s).
    Spring = 3,
}

impl IrPreset {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Plate,
            2 => Self::Hall,
            3 => Self::Spring,
            _ => Self::Room,
        }
    }
}

/// Control parameters for [`Convolve`].
#[derive(Clone, Copy, Debug)]
pub struct ConvolveParams {
    /// Built-in IR preset (ignored when a custom IR is installed).
    pub preset: IrPreset,
    /// Post-convolution tone lowpass in Hz (`1000..18000`).
    pub tone_hz: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
    /// Pre-delay before the convolution in seconds (`0..MAX_PREDELAY_S`).
    pub predelay_s: f32,
    /// Sync pre-delay to host tempo when `true`.
    pub pre_sync: bool,
    /// Tempo-sync musical division index into [`SYNC_DIV_BEATS`] when `pre_sync` is `true`.
    pub pre_div: usize,
    /// Host tempo in BPM (`20..300`).
    pub bpm: f32,
    /// IR fade-in time in seconds (`0..1`).
    pub attack_s: f32,
    /// IR fade-out (`0.05..1`): -60 dB after `decay / (1 - decay)` seconds, 1 = no fade.
    pub decay: f32,
    /// How much faster the highs die away along the IR (`0..1`).
    pub damp: f32,
    /// IR gain in dB (`-24..12`).
    pub ir_gain_db: f32,
}

impl Default for ConvolveParams {
    fn default() -> Self {
        Self {
            preset: IrPreset::Room,
            tone_hz: 14_000.0,
            mix: 0.35,
            predelay_s: 0.0,
            pre_sync: false,
            pre_div: 8,
            bpm: 120.0,
            attack_s: 0.0,
            decay: 1.0,
            damp: 0.0,
            ir_gain_db: 0.0,
        }
    }
}

/// Longest pre-delay in seconds.
pub const MAX_PREDELAY_S: f32 = 0.25;

/// Channel layout of a [`PreparedIr`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrLayout {
    /// One IR path, used on both channels (L→L, R→R).
    Mono,
    /// Two paths: L→L and R→R.
    Stereo,
    /// True stereo, four paths in the order LL, LR, RL, RR (input → output).
    TrueStereo,
}

impl IrLayout {
    /// Number of IR paths stored for this layout (1, 2 or 4).
    pub fn paths(self) -> usize {
        match self {
            IrLayout::Mono => 1,
            IrLayout::Stereo => 2,
            IrLayout::TrueStereo => 4,
        }
    }

    /// `(input channel, path)` terms summed into output channel `ch` (0 = L, 1 = R).
    fn terms(self, ch: usize) -> &'static [(usize, usize)] {
        match (self, ch) {
            (IrLayout::Mono, 0) => &[(0, 0)],
            (IrLayout::Mono, _) => &[(1, 0)],
            (IrLayout::Stereo, 0) => &[(0, 0)],
            (IrLayout::Stereo, _) => &[(1, 1)],
            (IrLayout::TrueStereo, 0) => &[(0, 0), (1, 2)],
            (IrLayout::TrueStereo, _) => &[(0, 1), (1, 3)],
        }
    }
}

/// Pre-FFT'd uniform-partitioned impulse response (built off the audio thread). Fields are
/// private so a value can only come from the constructors, whose sizes always agree.
#[derive(Clone)]
pub struct PreparedIr {
    /// Sample rate in Hz the partitions were built for; [`Convolve`] plays the IR only at this rate.
    sample_rate: f32,
    /// Number of active partitions (`1..=MAX_PARTITIONS`).
    num_parts: usize,
    /// Channel layout (number and meaning of the paths in `spec`).
    layout: IrLayout,
    /// Partition spectra, path-major (`paths × num_parts × BINS`), pre-scaled by `1 / FFT_SIZE`.
    spec: Vec<Complex<f32>>,
}

/// Convert an impulse response in place to its minimum-phase equivalent via the real cepstrum
/// (preserves the magnitude spectrum while pulling energy as early as possible). Call off the
/// audio thread.
pub fn minimum_phase(ir: &mut [f32]) {
    let n = ir.len();
    if n < 2 || ir.iter().all(|&x| x == 0.0) {
        return;
    }
    // 2x zero-padding prevents time-aliasing in the cepstrum.
    let m = (n * 2).next_power_of_two().max(64);
    let bins = m / 2 + 1;
    let mut planner = RealFftPlanner::<f32>::new();
    let r2c = planner.plan_fft_forward(m);
    let c2r = planner.plan_fft_inverse(m);
    let mut scratch = vec![Complex::new(0.0, 0.0); r2c.get_scratch_len().max(c2r.get_scratch_len())];
    let mut time = vec![0.0f32; m];
    let mut freq = vec![Complex::new(0.0, 0.0); bins];

    time[..n].copy_from_slice(ir);
    let _ = r2c.process_with_scratch(&mut time, &mut freq, &mut scratch);

    // Log-magnitude spectrum with a -140 dB floor relative to peak so spectral zeros stay finite.
    let peak = freq.iter().map(|c| c.norm()).fold(0.0f32, f32::max);
    if !peak.is_finite() || peak <= 1e-12 {
        return;
    }
    let floor = (peak * 1e-7).max(1e-12);
    for c in &mut freq {
        *c = Complex::new(c.norm().max(floor).ln(), 0.0);
    }

    // Real cepstrum: IFFT(log|H|), then causal folding (1 at DC & Nyquist, 2 on positive quefrencies).
    let _ = c2r.process_with_scratch(&mut freq, &mut time, &mut scratch);
    let inv_m = 1.0 / m as f32;
    time[0] *= inv_m;
    let half = m / 2;
    for x in &mut time[1..half] {
        *x *= 2.0 * inv_m;
    }
    time[half] *= inv_m;
    time[half + 1..].fill(0.0);

    // Minimum-phase spectrum: exp(FFT(folded cepstrum)), then IFFT back to time domain.
    let _ = r2c.process_with_scratch(&mut time, &mut freq, &mut scratch);
    for (k, c) in freq.iter_mut().enumerate() {
        let mag = c.re.clamp(-30.0, 30.0).exp();
        if k == 0 || k == half {
            *c = Complex::new(mag, 0.0);
        } else {
            let (s, cs) = c.im.sin_cos();
            *c = Complex::new(mag * cs, mag * s);
        }
    }
    let _ = c2r.process_with_scratch(&mut freq, &mut time, &mut scratch);
    for (dst, &src) in ir.iter_mut().zip(&time[..n]) {
        *dst = if src.is_finite() { src * inv_m } else { 0.0 };
    }
}

impl PreparedIr {
    /// Prepare a mono impulse response (used on both channels), truncated to [`MAX_IR_SECONDS`].
    /// Call off the audio thread.
    pub fn from_mono(ir: &[f32], sample_rate: f32) -> Self {
        Self::from_paths(&[ir], IrLayout::Mono, sample_rate)
    }

    /// Prepare a stereo impulse response (truncated to [`MAX_IR_SECONDS`] at `sample_rate`).
    /// Call off the audio thread.
    pub fn from_stereo(ir_l: &[f32], ir_r: &[f32], sample_rate: f32) -> Self {
        Self::from_paths(&[ir_l, ir_r], IrLayout::Stereo, sample_rate)
    }

    /// Prepare a true-stereo impulse response from its paths `[LL, LR, RL, RR]` (input → output),
    /// truncated to [`MAX_IR_SECONDS`]. Call off the audio thread.
    pub fn from_true_stereo(paths: [&[f32]; 4], sample_rate: f32) -> Self {
        Self::from_paths(&paths, IrLayout::TrueStereo, sample_rate)
    }

    fn from_paths(paths: &[&[f32]], layout: IrLayout, sample_rate: f32) -> Self {
        debug_assert_eq!(paths.len(), layout.paths());
        let sr = sample_rate.max(1.0);
        let max_len = ((MAX_IR_SECONDS * sr) as usize).min(MAX_PARTITIONS * PART_SIZE);
        let len = paths.iter().map(|p| p.len()).max().unwrap_or(1).clamp(1, max_len);
        let num_parts = len.div_ceil(PART_SIZE).clamp(1, MAX_PARTITIONS);

        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(FFT_SIZE);
        let mut scratch = r2c.make_scratch_vec();
        let mut time_buf = vec![0.0f32; FFT_SIZE];
        let mut freq_buf = vec![Complex::new(0.0, 0.0); BINS];
        let scale = 1.0 / FFT_SIZE as f32;

        let mut spec = vec![Complex::new(0.0, 0.0); paths.len() * num_parts * BINS];
        for (k, ir) in paths.iter().enumerate() {
            for p in 0..num_parts {
                let start = p * PART_SIZE;
                time_buf.fill(0.0);
                if start < ir.len() {
                    let n = (ir.len() - start).min(PART_SIZE);
                    time_buf[..n].copy_from_slice(&ir[start..start + n]);
                }
                let _ = r2c.process_with_scratch(&mut time_buf, &mut freq_buf, &mut scratch);
                let at = (k * num_parts + p) * BINS;
                for (dst, &src) in spec[at..at + BINS].iter_mut().zip(freq_buf.iter()) {
                    *dst = src * scale;
                }
            }
        }
        Self { sample_rate: sr, num_parts, layout, spec }
    }

    /// Sample rate in Hz the partitions were built for.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Number of 256-sample partitions (`1..=MAX_PARTITIONS`).
    pub fn num_parts(&self) -> usize {
        self.num_parts
    }

    /// Channel layout.
    pub fn layout(&self) -> IrLayout {
        self.layout
    }

    /// Partition spectra, path-major (`paths × num_parts × BINS`), pre-scaled by `1 / FFT_SIZE`.
    pub fn spectra(&self) -> &[Complex<f32>] {
        &self.spec
    }

    /// Spectra of path `k` (`num_parts × BINS`).
    fn path(&self, k: usize) -> &[Complex<f32>] {
        &self.spec[k * self.num_parts * BINS..(k + 1) * self.num_parts * BINS]
    }

    /// Synthesize a deterministic studio IR for a built-in [`IrPreset`].
    pub fn built_in(preset: IrPreset, sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let (dur_s, damp, seed) = match preset {
            IrPreset::Room => (0.45, 0.35, 0x1234_5678u32),
            IrPreset::Plate => (1.35, 0.15, 0x2345_6789u32),
            IrPreset::Hall => (2.20, 0.45, 0x3456_789Au32),
            IrPreset::Spring => (0.85, 0.25, 0x4567_89ABu32),
        };
        let n = ((dur_s * sr) as usize).clamp(PART_SIZE, (MAX_IR_SECONDS * sr) as usize);
        let mut ir_l = vec![0.0f32; n];
        let mut ir_r = vec![0.0f32; n];
        let mut rng_l = XorShift32::new(seed);
        let mut rng_r = XorShift32::new(seed ^ 0xA5A5_5A5A);
        let mut lp_l = 0.0f32;
        let mut lp_r = 0.0f32;
        let a = 1.0 - damp;
        let tau = dur_s / 6.91; // -60 dB at dur_s
        for i in 0..n {
            let t = i as f32 / sr;
            let env = (-t / tau).exp();
            let mut nl = rng_l.next_bipolar();
            let mut nr = rng_r.next_bipolar();
            if preset == IrPreset::Spring {
                // Add subtle metallic chirp resonance for spring character.
                let chirp = (TAU * 920.0 * t).sin() * (-t / 0.12).exp();
                nl = 0.7 * nl + 0.3 * chirp;
                nr = 0.7 * nr - 0.3 * chirp;
            }
            lp_l += a * (nl - lp_l);
            lp_r += a * (nr - lp_r);
            ir_l[i] = lp_l * env;
            ir_r[i] = lp_r * env;
        }
        // Normalize RMS energy so wet convolution stays near unity loudness.
        let energy: f32 = ir_l.iter().chain(ir_r.iter()).map(|x| x * x).sum::<f32>() * 0.5;
        let norm = if energy > 1e-8 { 0.85 / energy.sqrt() } else { 1.0 };
        for x in ir_l.iter_mut().chain(ir_r.iter_mut()) {
            *x *= norm;
        }
        Self::from_stereo(&ir_l, &ir_r, sr)
    }
}

/// Uniform-partitioned stereo FFT convolution processor (zero allocation in `process`).
pub struct Convolve {
    sr: f32,
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    scratch_fwd: Vec<Complex<f32>>,
    scratch_inv: Vec<Complex<f32>>,
    /// Built-in IRs precomputed in `prepare()`.
    builtins: [Arc<PreparedIr>; 4],
    /// Optional custom IR (replaces built-ins when set).
    custom: Option<Arc<PreparedIr>>,
    /// Overlap-save input history `[prev_part | cur_part]` per channel.
    in_hist: [[f32; FFT_SIZE]; 2],
    /// Output buffer of the most recently computed partition per channel.
    out_buf: [[f32; PART_SIZE]; 2],
    /// Cursor inside the current `PART_SIZE` block (`0..PART_SIZE`).
    pos: usize,
    /// Frequency-domain delay line (FDL): `fdl_cap` slots of `BINS` complex values per channel.
    fdl_l: Vec<Complex<f32>>,
    fdl_r: Vec<Complex<f32>>,
    fdl_cap: usize,
    fdl_head: usize,
    /// Reusable FFT scratch buffers.
    time_tmp: Vec<f32>,
    acc_buf: Vec<Complex<f32>>,
    /// Post-convolution tone lowpass state.
    lp: [f32; 2],
    /// Requested `(attack_s, decay, damp)`, applied at the next partition boundary.
    shape_want: (f32, f32, f32),
    /// Current and previous IR shape (the previous one is crossfaded out after a change).
    shape: IrShape,
    prev_shape: IrShape,
    /// Pre-delay lines and write position.
    pre: [Vec<f32>; 2],
    pre_w: usize,
    /// Read distance in samples (fractional while it glides), its speed, and whether it glides.
    pre_pos: f32,
    pre_vel: f32,
    pre_glide: bool,
    /// The next block jumps straight to the set pre-delay (after `new` / `reset`).
    pre_snap: bool,
}

/// Pre-delay glide: the read distance approaches its target with this rate per sample…
const PRE_GLIDE_RATE: f32 = 1.0 / 256.0;
/// …its speed follows with this smoothing per sample (no kinks)…
const PRE_GLIDE_ACCEL: f32 = 1.0 / 64.0;
/// …and stays within ±1 sample per sample (pitch 0..2×).
const PRE_GLIDE_MAX: f32 = 1.0;

/// Per-partition IR weights for the attack, decay and damp controls.
#[derive(Clone)]
struct IrShape {
    /// `(attack_s, decay, damp)` the weights were built for; `None` = no shaping (the plain MAC).
    key: Option<(f32, f32, f32)>,
    /// Per-partition IR gain (attack fade-in × decay).
    gain: Vec<f32>,
    /// Per-partition high damping: bin `k` of partition `p` is scaled by `damp[p]^k`.
    damp: Vec<f32>,
    /// Partitions that still count after the decay (the rest are below -80 dB and skipped).
    parts: usize,
}

impl IrShape {
    fn new(cap: usize) -> Self {
        Self { key: None, gain: vec![1.0; cap], damp: vec![1.0; cap], parts: cap }
    }

    /// Rebuild the weights for `key` (no allocation).
    fn build(&mut self, key: Option<(f32, f32, f32)>, sr: f32) {
        self.key = key;
        let Some((attack_s, decay, damp)) = key else {
            return;
        };
        let part_s = PART_SIZE as f32 / sr;
        let n = self.gain.len();
        // Decay: -60 dB after decay / (1 - decay) seconds, so 100 % means no fade and the
        // knob stays continuous up to there. Attack: linear fade-in.
        let decay_r = (-6.91 * part_s * (1.0 - decay) / decay).exp();
        let attack_parts = attack_s / part_s;
        // Damping: the top bin loses up to 60 dB over one second of IR.
        let damp_r = (-6.91 * damp * part_s / (BINS as f32 - 1.0)).exp();
        let (mut g, mut db) = (1.0f32, 1.0f32);
        self.parts = n;
        for p in 0..n {
            let a = if attack_parts > 0.0 { ((p as f32 + 0.5) / attack_parts).min(1.0) } else { 1.0 };
            self.gain[p] = g * a;
            self.damp[p] = db;
            g *= decay_r;
            db *= damp_r;
            if g < 1e-4 {
                self.parts = p + 1;
                break;
            }
        }
    }

    /// The weights as `mac` takes them, and the partition count they allow.
    fn view(&self, n_parts: usize) -> (Shape<'_>, usize) {
        match self.key {
            Some((_, _, damp)) => {
                (Some((&self.gain[..], (damp > 0.0).then_some(&self.damp[..]))), n_parts.min(self.parts))
            }
            None => (None, n_parts),
        }
    }
}

/// Per-partition gains and optional damping bases for [`mac`]; `None` = plain MAC.
type Shape<'a> = Option<(&'a [f32], Option<&'a [f32]>)>;

impl Default for Convolve {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Convolve {
    /// Create a new partitioned FFT convolver preallocated for `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(FFT_SIZE);
        let c2r = planner.plan_fft_inverse(FFT_SIZE);
        let scratch_fwd = r2c.make_scratch_vec();
        let scratch_inv = c2r.make_scratch_vec();
        let builtins = [
            Arc::new(PreparedIr::built_in(IrPreset::Room, sr)),
            Arc::new(PreparedIr::built_in(IrPreset::Plate, sr)),
            Arc::new(PreparedIr::built_in(IrPreset::Hall, sr)),
            Arc::new(PreparedIr::built_in(IrPreset::Spring, sr)),
        ];
        // Preallocate FDL for up to 4 s at current sample rate (capped at MAX_PARTITIONS).
        let fdl_cap = (((MAX_IR_SECONDS * sr) as usize).div_ceil(PART_SIZE) + 1).clamp(16, MAX_PARTITIONS);
        Self {
            sr,
            r2c,
            c2r,
            scratch_fwd,
            scratch_inv,
            builtins,
            custom: None,
            in_hist: [[0.0; FFT_SIZE]; 2],
            out_buf: [[0.0; PART_SIZE]; 2],
            pos: 0,
            fdl_l: vec![Complex::new(0.0, 0.0); fdl_cap * BINS],
            fdl_r: vec![Complex::new(0.0, 0.0); fdl_cap * BINS],
            fdl_cap,
            fdl_head: 0,
            time_tmp: vec![0.0; FFT_SIZE],
            acc_buf: vec![Complex::new(0.0, 0.0); BINS],
            lp: [0.0; 2],
            shape_want: (0.0, 1.0, 0.0),
            shape: IrShape::new(fdl_cap),
            prev_shape: IrShape::new(fdl_cap),
            pre: [vec![0.0; (MAX_PREDELAY_S * sr) as usize + 2], vec![0.0; (MAX_PREDELAY_S * sr) as usize + 2]],
            pre_w: 0,
            pre_pos: 0.0,
            pre_vel: 0.0,
            pre_glide: false,
            pre_snap: true,
        }
    }

    /// Reallocate for a new sample rate (not real-time safe).
    pub fn prepare(&mut self, sample_rate: f32) {
        let custom = self.custom.take();
        *self = Self::new(sample_rate);
        self.custom = custom;
    }

    /// Install a custom pre-FFT'd IR (or `None` to return to built-in IRs).
    /// Note: call off the audio thread or pass back the old `Arc` to avoid audio-thread drops.
    pub fn set_custom_ir(&mut self, ir: Option<Arc<PreparedIr>>) -> Option<Arc<PreparedIr>> {
        let old = self.custom.replace_or_clear(ir);
        self.reset();
        old
    }

    /// Clear overlap-save buffers and FDL history.
    pub fn reset(&mut self) {
        self.in_hist = [[0.0; FFT_SIZE]; 2];
        self.out_buf = [[0.0; PART_SIZE]; 2];
        self.pos = 0;
        self.fdl_l.fill(Complex::new(0.0, 0.0));
        self.fdl_r.fill(Complex::new(0.0, 0.0));
        self.fdl_head = 0;
        self.lp = [0.0; 2];
        for b in &mut self.pre {
            b.fill(0.0);
        }
        self.pre_w = 0;
        self.pre_snap = true;
    }

    /// Apply the requested shape at a partition boundary; returns whether it changed.
    fn update_shape(&mut self) -> bool {
        let finite = |x: f32, neutral: f32| if x.is_finite() { x } else { neutral };
        let (attack_s, decay, damp) = self.shape_want;
        let attack_s = finite(attack_s, 0.0).clamp(0.0, 1.0);
        let decay = finite(decay, 1.0).clamp(0.05, 1.0);
        let damp = finite(damp, 0.0).clamp(0.0, 1.0);
        let key = if attack_s <= 0.0 && decay >= 1.0 && damp <= 0.0 { None } else { Some((attack_s, decay, damp)) };
        if key == self.shape.key {
            return false;
        }
        std::mem::swap(&mut self.shape, &mut self.prev_shape);
        self.shape.build(key, self.sr);
        true
    }

    /// Process stereo buffers in place (zero allocation).
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: ConvolveParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let tone_on = p.tone_hz < 17_900.0;
        let lp_a = 1.0 - (-TAU * p.tone_hz.clamp(1000.0, 0.45 * self.sr) / self.sr).exp();
        let preset_idx = (p.preset as usize).min(3);
        self.shape_want = (p.attack_s, p.decay, p.damp);
        let pre_len = self.pre[0].len();
        let max_d = (pre_len - 2) as f32;
        let pre_s = if p.pre_sync {
            let bpm = p.bpm.clamp(20.0, 300.0);
            let beats = SYNC_DIV_BEATS[p.pre_div.min(SYNC_DIV_BEATS.len() - 1)] as f32;
            (beats * 60.0 / bpm).clamp(0.0, MAX_PREDELAY_S)
        } else {
            p.predelay_s.clamp(0.0, MAX_PREDELAY_S)
        };
        let target = (pre_s * self.sr).min(max_d);
        if self.pre_snap {
            self.pre_snap = false;
            (self.pre_pos, self.pre_vel, self.pre_glide) = (target, 0.0, false);
        } else if target != self.pre_pos {
            // A changed pre-delay glides there (tape-style), so neither steps nor ramps click.
            self.pre_glide = true;
        }
        let gain_db = p.ir_gain_db.clamp(-24.0, 12.0);
        let wet = if gain_db == 0.0 { mix } else { mix * 10.0f32.powf(gain_db / 20.0) };

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            // The line is always written, so a delay turned back up never replays old audio.
            let w = self.pre_w;
            self.pre[0][w] = in_l;
            self.pre[1][w] = in_r;
            self.pre_w = if w + 1 == pre_len { 0 } else { w + 1 };
            if self.pre_glide {
                let want = ((target - self.pre_pos) * PRE_GLIDE_RATE).clamp(-PRE_GLIDE_MAX, PRE_GLIDE_MAX);
                self.pre_vel += (want - self.pre_vel) * PRE_GLIDE_ACCEL;
                self.pre_pos = (self.pre_pos + self.pre_vel).clamp(0.0, max_d);
                if (target - self.pre_pos).abs() < 1e-3 && self.pre_vel.abs() < 1e-5 {
                    (self.pre_pos, self.pre_vel, self.pre_glide) = (target, 0.0, false);
                }
            }
            // Linear interpolation between the taps at floor(pos) and floor(pos) + 1; at
            // pos = 0 this reads the sample just written, exactly.
            let d = self.pre_pos as usize;
            let frac = self.pre_pos - d as f32;
            let rd0 = if w >= d { w - d } else { w + pre_len - d };
            let rd1 = if rd0 == 0 { pre_len - 1 } else { rd0 - 1 };
            let cl = self.pre[0][rd0] + frac * (self.pre[0][rd1] - self.pre[0][rd0]);
            let cr = self.pre[1][rd0] + frac * (self.pre[1][rd1] - self.pre[1][rd0]);
            self.in_hist[0][PART_SIZE + self.pos] = cl;
            self.in_hist[1][PART_SIZE + self.pos] = cr;

            let mut wl = self.out_buf[0][self.pos];
            let mut wr = self.out_buf[1][self.pos];
            if tone_on {
                self.lp[0] += lp_a * (wl - self.lp[0]);
                self.lp[1] += lp_a * (wr - self.lp[1]);
                wl = self.lp[0];
                wr = self.lp[1];
            }
            *sl = dry * in_l + wet * wl;
            *sr_s = dry * in_r + wet * wr;

            self.pos += 1;
            if self.pos == PART_SIZE {
                self.convolve_partition(preset_idx);
                self.pos = 0;
            }
        }
        if self.lp[0].abs() < 1e-24 {
            self.lp[0] = 0.0;
        }
        if self.lp[1].abs() < 1e-24 {
            self.lp[1] = 0.0;
        }
    }

    fn convolve_partition(&mut self, preset_idx: usize) {
        let shape_changed = self.update_shape();
        // A custom IR prepared for another sample rate (stale after a rate change) never plays;
        // the built-in does until the re-prepared one arrives.
        let ir = match &self.custom {
            Some(c) if c.sample_rate == self.sr => c.as_ref(),
            _ => self.builtins[preset_idx].as_ref(),
        };
        let n_all = ir.num_parts.min(self.fdl_cap);
        let head = self.fdl_head;

        // Forward FFT of [prev_part | cur_part] into fdl[head] for both channels.
        self.time_tmp.copy_from_slice(&self.in_hist[0]);
        let _ = self.r2c.process_with_scratch(
            &mut self.time_tmp,
            &mut self.fdl_l[head * BINS..(head + 1) * BINS],
            &mut self.scratch_fwd,
        );
        self.time_tmp.copy_from_slice(&self.in_hist[1]);
        let _ = self.r2c.process_with_scratch(
            &mut self.time_tmp,
            &mut self.fdl_r[head * BINS..(head + 1) * BINS],
            &mut self.scratch_fwd,
        );

        // Shift overlap-save input history: cur_part becomes prev_part.
        for ch in 0..2 {
            self.in_hist[ch].copy_within(PART_SIZE..FFT_SIZE, 0);
        }

        let (shape, n_parts) = self.shape.view(n_all);
        let (prev, prev_parts) = self.prev_shape.view(n_all);
        let fdls = [&self.fdl_l[..], &self.fdl_r[..]];
        for ch in 0..2 {
            // Complex MAC across partitions (one term per IR path feeding this output), then IFFT.
            let terms = ir.layout.terms(ch);
            self.acc_buf.fill(Complex::new(0.0, 0.0));
            for &(input, path) in terms {
                mac(&mut self.acc_buf, fdls[input], ir.path(path), head, self.fdl_cap, n_parts, shape);
            }
            let _ = self.c2r.process_with_scratch(&mut self.acc_buf, &mut self.time_tmp, &mut self.scratch_inv);
            self.out_buf[ch].copy_from_slice(&self.time_tmp[PART_SIZE..FFT_SIZE]);
            if shape_changed {
                // Overlap-save gives no continuity across partitions: render this partition
                // with the old weights too and crossfade, so a shape change never clicks.
                self.acc_buf.fill(Complex::new(0.0, 0.0));
                for &(input, path) in terms {
                    mac(&mut self.acc_buf, fdls[input], ir.path(path), head, self.fdl_cap, prev_parts, prev);
                }
                let _ = self.c2r.process_with_scratch(&mut self.acc_buf, &mut self.time_tmp, &mut self.scratch_inv);
                for (i, (o, &old)) in self.out_buf[ch].iter_mut().zip(&self.time_tmp[PART_SIZE..]).enumerate() {
                    let t = (i as f32 + 0.5) / PART_SIZE as f32;
                    *o = old + t * (*o - old);
                }
            }
        }

        self.fdl_head = (head + 1) % self.fdl_cap;
    }
}

/// Complex multiply-accumulate (added onto `acc`) of the input spectra history with the IR
/// partitions; `shape` carries per-partition gains and optional per-partition high damping bases.
///
/// The damping is a zero-phase per-bin weight on a 512-point spectrum, so its short kernel
/// wraps around inside the partition; on noise-like IRs this is inaudible.
#[inline]
fn mac(
    acc: &mut [Complex<f32>],
    fdl: &[Complex<f32>],
    spec: &[Complex<f32>],
    head: usize,
    cap: usize,
    n_parts: usize,
    shape: Shape<'_>,
) {
    for p in 0..n_parts {
        let slot = (head + cap - p) % cap;
        let x_slice = &fdl[slot * BINS..(slot + 1) * BINS];
        let h_slice = &spec[p * BINS..(p + 1) * BINS];
        match shape {
            None => {
                for k in 0..BINS {
                    acc[k] += x_slice[k] * h_slice[k];
                }
            }
            Some((gain, None)) => {
                let g = gain[p];
                for k in 0..BINS {
                    acc[k] += x_slice[k] * h_slice[k] * g;
                }
            }
            Some((gain, Some(damp))) => {
                // Weights g·d^k in lanes of 8 so the loop has no carried multiply chain.
                let d = damp[p];
                let g = gain[p];
                let mut w: [f32; 8] = std::array::from_fn(|j| g * d.powi(j as i32));
                let d2 = d * d;
                let d8 = (d2 * d2) * (d2 * d2);
                let (acc8, acc_rest) = acc.split_at_mut(BINS / 8 * 8);
                for ((a, xs), hs) in acc8.chunks_exact_mut(8).zip(x_slice.chunks_exact(8)).zip(h_slice.chunks_exact(8))
                {
                    for j in 0..8 {
                        a[j] += xs[j] * hs[j] * w[j];
                    }
                    for wj in &mut w {
                        *wj *= d8;
                    }
                }
                for (j, a) in acc_rest.iter_mut().enumerate() {
                    let k = BINS / 8 * 8 + j;
                    *a += x_slice[k] * h_slice[k] * w[j];
                }
            }
        }
    }
}

trait ReplaceOrClear<T> {
    fn replace_or_clear(&mut self, val: Option<T>) -> Option<T>;
}

impl<T> ReplaceOrClear<T> for Option<T> {
    fn replace_or_clear(&mut self, val: Option<T>) -> Option<T> {
        std::mem::replace(self, val)
    }
}

#[cfg(test)]
mod shape_tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn noise(t: usize) -> f32 {
        let x = (t as u32).wrapping_mul(2_654_435_761).rotate_left(13).wrapping_mul(2_246_822_519);
        (x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }

    /// Wet-only render of an impulse (or `input`) through the Hall IR.
    fn render(p: ConvolveParams, blocks: usize, input: impl Fn(usize) -> f32) -> Vec<f32> {
        let mut c = Convolve::new(SR);
        let p = ConvolveParams { preset: IrPreset::Hall, mix: 1.0, tone_hz: 18_000.0, ..p };
        let mut out = Vec::new();
        for b in 0..blocks {
            let mut l: Vec<f32> = (0..32).map(|i| input(b * 32 + i)).collect();
            let mut r = l.clone();
            c.process(&mut l, &mut r, p);
            out.extend(l);
        }
        out
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|v| v * v).sum()
    }

    #[test]
    // The hash depends on the platform's libm (exp in the built-in IRs), Linux x86-64 only.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn defaults_render_bit_exact_as_before() {
        // Hash rendered by the convolver before #70 (commit 144cc26).
        let mut c = Convolve::new(SR);
        let p = ConvolveParams { preset: IrPreset::Hall, tone_hz: 9000.0, mix: 0.6, ..Default::default() };
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in 0..600 {
            let mut l: [f32; 32] = std::array::from_fn(|i| if b * 32 + i < 4800 { noise(b * 32 + i) } else { 0.0 });
            let mut r = l.map(|v| v * -0.5);
            c.process(&mut l, &mut r, p);
            for x in l.iter().chain(r.iter()) {
                h = (h ^ x.to_bits() as u64).wrapping_mul(0x0100_0000_01b3);
            }
        }
        assert_eq!(h, 0x2934_6dbe_8c19_24e6);
    }

    #[test]
    fn attack_decay_damp_predelay_and_gain_shape_the_ir() {
        let imp = |t: usize| if t == 0 { 1.0 } else { 0.0 };
        let base = render(ConvolveParams::default(), 3200, imp);
        let sec = SR as usize;
        // Decay: the late tail (1..2 s) loses most of its energy.
        let short = render(ConvolveParams { decay: 0.1, ..Default::default() }, 3200, imp);
        assert!(energy(&short[sec..2 * sec]) < 0.01 * energy(&base[sec..2 * sec]));
        // Attack: the first 50 ms are much quieter.
        let soft = render(ConvolveParams { attack_s: 0.3, ..Default::default() }, 3200, imp);
        assert!(energy(&soft[..2400]) < 0.1 * energy(&base[..2400]));
        // Damp: the tail's sample-to-sample differences (highs) drop more than its level.
        let damped = render(ConvolveParams { damp: 1.0, ..Default::default() }, 3200, imp);
        let hi = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>();
        let (t0, t1) = (sec / 2, sec);
        assert!(hi(&damped[t0..t1]) / energy(&damped[t0..t1]) < 0.5 * hi(&base[t0..t1]) / energy(&base[t0..t1]));
        // Pre-delay shifts the onset; IR gain scales the level.
        let first = |x: &[f32]| x.iter().position(|v| v.abs() > 1e-6).unwrap_or(x.len());
        // (A fresh convolver starts at the set pre-delay; later changes glide.)
        let late = render(ConvolveParams { predelay_s: 0.1, ..Default::default() }, 3200, imp);
        assert_eq!(first(&late), first(&base) + 4800);
        let loud = render(ConvolveParams { ir_gain_db: 6.0, ..Default::default() }, 3200, imp);
        let ratio = (energy(&loud) / energy(&base)).sqrt();
        assert!((ratio - 1.9953).abs() < 0.01, "gain ratio {ratio}");
    }

    /// Renders blocks with per-block params and input, wet only.
    fn render_seq(steps: &[(ConvolveParams, usize, bool)]) -> Vec<f32> {
        let mut c = Convolve::new(SR);
        let mut out = Vec::new();
        let mut t = 0;
        for &(p, blocks, sound) in steps {
            let p = ConvolveParams { preset: IrPreset::Hall, mix: 1.0, tone_hz: 18_000.0, ..p };
            for _ in 0..blocks {
                let mut l: Vec<f32> = (0..32).map(|i| if sound { noise(t + i) } else { 0.0 }).collect();
                t += 32;
                let mut r = l.clone();
                c.process(&mut l, &mut r, p);
                out.extend(l);
            }
        }
        out
    }

    #[test]
    fn predelay_turned_back_up_replays_no_old_audio() {
        let (pre, none) = (ConvolveParams { predelay_s: 0.2, ..Default::default() }, ConvolveParams::default());
        // Sound with pre-delay, then sound without, then 4 s of silence (the tail dies), then
        // pre-delay again: the convolver must not hear the audio from before the silence.
        let out = render_seq(&[(pre, 300, true), (none, 300, true), (none, 6000, false), (pre, 600, false)]);
        let tail = &out[(300 + 300 + 6000) * 32..];
        assert!(energy(tail) < 1e-12, "stale pre-delay audio: {}", energy(tail));
    }

    #[test]
    fn decay_knob_is_continuous_near_full() {
        let imp = |t: usize| if t == 0 { 1.0 } else { 0.0 };
        let full = render(ConvolveParams::default(), 3200, imp);
        let near = render(ConvolveParams { decay: 0.99, ..Default::default() }, 3200, imp);
        let ratio = energy(&near) / energy(&full);
        assert!(ratio > 0.9, "decay 99 % loses too much: {ratio}");
    }

    /// Largest second difference: a click bends the waveform, a level swell barely does.
    fn max_step(x: &[f32]) -> f32 {
        x.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0, f32::max)
    }

    /// Renders a steady sine with per-block params from `at(block)`; `delta` installs a
    /// one-tap IR so the wet output is the pre-delayed input itself.
    fn run_sine(delta: bool, at: impl Fn(usize) -> ConvolveParams) -> Vec<f32> {
        let mut c = Convolve::new(SR);
        if delta {
            let _ = c.set_custom_ir(Some(Arc::new(PreparedIr::from_stereo(&[1.0], &[1.0], SR))));
        }
        let mut out = Vec::new();
        for blk in 0..4000 {
            let p = ConvolveParams { preset: IrPreset::Room, mix: 1.0, tone_hz: 18_000.0, ..at(blk) };
            let mut l: Vec<f32> = (0..32).map(|i| ((blk * 32 + i) as f32 * 0.13).sin() * 0.5).collect();
            let mut r = l.clone();
            c.process(&mut l, &mut r, p);
            out.extend(l);
        }
        out
    }

    #[test]
    fn shape_and_predelay_changes_do_not_click() {
        // Change the shape / pre-delay at block 3000 and compare the largest second difference
        // around it with steady renders of either setting.
        let d = ConvolveParams::default();
        let check = |delta: bool, a: ConvolveParams, b: ConvolveParams, change: &dyn Fn(usize) -> ConvolveParams| {
            let out = run_sine(delta, change);
            let steady =
                max_step(&run_sine(delta, |_| a)[2000 * 32..]).max(max_step(&run_sine(delta, |_| b)[2000 * 32..]));
            let at = max_step(&out[2990 * 32..3400 * 32]);
            assert!(at < 1.3 * steady, "click on {b:?}: {at} vs steady {steady}");
        };
        for b in [
            ConvolveParams { decay: 0.1, ..d },
            ConvolveParams { attack_s: 0.2, ..d },
            ConvolveParams { damp: 1.0, ..d },
        ] {
            check(false, d, b, &|blk| if blk < 3000 { d } else { b });
        }
        // Pre-delay: a host step and a ramp that moves every block (automation), both
        // getting longer, which glides the read slower than real time (lower pitch).
        let late = ConvolveParams { predelay_s: 0.03, ..d };
        check(true, d, late, &|blk| if blk < 3000 { d } else { late });
        let ramp = |blk: usize| ConvolveParams { predelay_s: blk.saturating_sub(3000).min(300) as f32 * 1e-4, ..d };
        check(true, d, late, &ramp);
    }

    #[test]
    fn minimum_phase_preserves_magnitude_and_front_loads_energy() {
        // Delayed unit impulse must be pulled to sample 0 with h[0] ≈ 1.0.
        let mut delayed = vec![0.0f32; 64];
        delayed[23] = 1.0;
        minimum_phase(&mut delayed);
        assert!((delayed[0] - 1.0).abs() < 1e-4, "expected h[0] ≈ 1.0, got {}", delayed[0]);
        let tail_max = delayed[1..].iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(tail_max < 1e-4, "expected impulse tail near 0, got {tail_max}");

        // Non-minimum-phase multi-tap IR: late-heavy taps.
        let mut orig = vec![0.0f32; 64];
        orig[4] = 0.2;
        orig[11] = -0.35;
        orig[19] = 0.9;
        orig[27] = 0.5;
        orig[35] = -0.25;
        let mut mp = orig.clone();
        minimum_phase(&mut mp);
        assert!(mp.iter().all(|v| v.is_finite()), "minimum_phase produced non-finite values");

        // Total RMS energy is preserved.
        let rms_ratio = (energy(&mp) / energy(&orig)).sqrt();
        assert!((rms_ratio - 1.0).abs() < 1e-2, "RMS energy ratio {rms_ratio}");

        // Magnitude spectrum is preserved across frequency bins.
        let fft_n = 256;
        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(fft_n);
        let mut scratch = r2c.make_scratch_vec();
        let mag_spec = |x: &[f32], scratch: &mut [Complex<f32>]| {
            let mut t = vec![0.0f32; fft_n];
            t[..x.len()].copy_from_slice(x);
            let mut f = vec![Complex::new(0.0, 0.0); fft_n / 2 + 1];
            let _ = r2c.process_with_scratch(&mut t, &mut f, scratch);
            f.into_iter().map(|c| c.norm()).collect::<Vec<_>>()
        };
        let mag_orig = mag_spec(&orig, &mut scratch);
        let mag_mp = mag_spec(&mp, &mut scratch);
        let peak_mag = mag_orig.iter().copied().fold(0.0f32, f32::max);
        let max_mag_err = mag_orig.iter().zip(&mag_mp).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(max_mag_err < 0.03 * peak_mag, "magnitude spectrum drift {max_mag_err} (peak {peak_mag})");

        // Energy is concentrated earlier (higher early energy and smaller energy centroid).
        let centroid = |x: &[f32]| {
            let e = energy(x);
            x.iter().enumerate().map(|(i, v)| i as f32 * v * v).sum::<f32>() / e
        };
        assert!(
            energy(&mp[..8]) > energy(&orig[..8]),
            "expected more early energy: mp={} vs orig={}",
            energy(&mp[..8]),
            energy(&orig[..8])
        );
        assert!(
            centroid(&mp) < centroid(&orig) * 0.5,
            "expected earlier energy centroid: mp={} vs orig={}",
            centroid(&mp),
            centroid(&orig)
        );

        // Silent and 1-sample IRs remain finite and unchanged.
        let mut silent = vec![0.0f32; 64];
        minimum_phase(&mut silent);
        assert!(silent.iter().all(|&v| v == 0.0 && v.is_finite()));

        let mut single = vec![0.75f32];
        minimum_phase(&mut single);
        assert_eq!(single, vec![0.75]);
    }

    #[test]
    fn predelay_bpm_sync_matches_division_and_glides_cleanly() {
        let imp = |t: usize| if t == 0 { 1.0 } else { 0.0 };
        let first = |x: &[f32]| x.iter().position(|v| v.abs() > 1e-6).unwrap_or(x.len());

        let base = render(ConvolveParams::default(), 1600, imp);
        // 1/16 note is index 2 (0.25 beats); at 120 BPM that is 0.125 s = 6000 samples at 48 kHz.
        assert_eq!(SYNC_DIV_BEATS[2], 0.25);
        let sync_16th = ConvolveParams { pre_sync: true, pre_div: 2, bpm: 120.0, ..Default::default() };
        let out_16th = render(sync_16th, 1600, imp);
        assert_eq!(first(&out_16th), first(&base) + (0.125 * SR) as usize);

        // 1 Bar (index 11, 4.0 beats) at 120 BPM is 2.0 s, which must clamp to MAX_PREDELAY_S (0.25 s).
        assert_eq!(SYNC_DIV_BEATS[11], 4.0);
        let sync_bar = ConvolveParams { pre_sync: true, pre_div: 11, bpm: 120.0, ..Default::default() };
        let out_bar = render(sync_bar, 1600, imp);
        assert_eq!(first(&out_bar), first(&base) + (MAX_PREDELAY_S * SR) as usize);

        // Switching pre_sync on and off mid-sine glides without clicks.
        let d = ConvolveParams::default();
        let steady =
            max_step(&run_sine(true, |_| d)[2000 * 32..]).max(max_step(&run_sine(true, |_| sync_16th)[2000 * 32..]));
        // Off -> On (0 -> 0.125 s, lengthening glide: pitch drops, so second diff stays near steady).
        let on_out = run_sine(true, |blk| if blk < 2000 { d } else { sync_16th });
        let on_step = max_step(&on_out[1990 * 32..2600 * 32]);
        assert!(on_step < 1.3 * steady, "click enabling pre_sync: {on_step} vs steady {steady}");
        // On -> Off (0.125 s -> 0, shortening glide: tape speed up to 2x => 2nd diff up to ~4x steady, no click).
        let off_out = run_sine(true, |blk| if blk < 2000 { sync_16th } else { d });
        let off_step = max_step(&off_out[1990 * 32..2600 * 32]);
        assert!(off_step < 4.5 * steady, "click disabling pre_sync: {off_step} vs steady {steady}");
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn noise(t: usize, seed: u32) -> f32 {
        let x = (t as u32)
            .wrapping_add(seed.wrapping_mul(0x9E37_79B9))
            .wrapping_mul(2_654_435_761)
            .rotate_left(13)
            .wrapping_mul(2_246_822_519);
        (x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }

    /// Wet-only render of `(in_l, in_r)` through `ir`, in 64-sample blocks.
    fn render(ir: PreparedIr, in_l: &[f32], in_r: &[f32], p: ConvolveParams) -> (Vec<f32>, Vec<f32>) {
        let mut c = Convolve::new(SR);
        let _ = c.set_custom_ir(Some(Arc::new(ir)));
        let p = ConvolveParams { mix: 1.0, tone_hz: 18_000.0, ..p };
        let (mut ol, mut or) = (Vec::new(), Vec::new());
        for (bl, br) in in_l.chunks(64).zip(in_r.chunks(64)) {
            let (mut l, mut r) = (bl.to_vec(), br.to_vec());
            c.process(&mut l, &mut r, p);
            ol.extend(l);
            or.extend(r);
        }
        (ol, or)
    }

    /// Direct time-domain convolution, delayed by the convolver's latency.
    fn direct(x: &[f32], h: &[f32]) -> Vec<f32> {
        (0..x.len())
            .map(|n| {
                let Some(m) = n.checked_sub(PART_SIZE) else { return 0.0 };
                h.iter().enumerate().take(m + 1).map(|(k, hk)| hk * x[m - k]).sum()
            })
            .collect()
    }

    fn max_err(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
    }

    fn signal(n: usize, seed: u32) -> Vec<f32> {
        (0..n).map(|t| 0.5 * noise(t, seed)).collect()
    }

    #[test]
    fn unit_impulse_is_identity_for_every_layout() {
        let (xl, xr) = (signal(4096, 1), signal(4096, 2));
        let d: &[f32] = &[1.0];
        let z: &[f32] = &[0.0];
        for ir in [
            PreparedIr::from_mono(d, SR),
            PreparedIr::from_stereo(d, d, SR),
            PreparedIr::from_true_stereo([d, z, z, d], SR),
        ] {
            let layout = ir.layout();
            let (ol, or) = render(ir, &xl, &xr, ConvolveParams::default());
            let (el, er) = (direct(&xl, d), direct(&xr, d));
            let err = max_err(&ol, &el).max(max_err(&or, &er));
            assert!(err < 3e-5, "{layout:?} identity error {err} (> -90 dB)");
        }
    }

    #[test]
    fn true_stereo_cross_path_moves_left_to_right() {
        let xl = signal(4096, 3);
        let silent = vec![0.0; 4096];
        let d: &[f32] = &[1.0];
        let z: &[f32] = &[0.0];
        // Only LR = δ: the left input comes out on the right only.
        let (ol, or) = render(PreparedIr::from_true_stereo([z, d, z, z], SR), &xl, &silent, ConvolveParams::default());
        assert!(ol.iter().all(|v| v.abs() < 1e-6), "left output leaked");
        assert!(max_err(&or, &direct(&xl, d)) < 3e-5);
        // Only RL = δ: the right input comes out on the left only.
        let (ol, or) = render(PreparedIr::from_true_stereo([z, z, d, z], SR), &silent, &xl, ConvolveParams::default());
        assert!(or.iter().all(|v| v.abs() < 1e-6), "right output leaked");
        assert!(max_err(&ol, &direct(&xl, d)) < 3e-5);
    }

    #[test]
    fn random_true_stereo_ir_matches_direct_convolution() {
        let (xl, xr) = (signal(6000, 4), signal(6000, 5));
        // 700 samples per path: three partitions, the last one ragged.
        let h: Vec<Vec<f32>> = (0..4).map(|k| (0..700).map(|t| 0.1 * noise(t, 10 + k)).collect()).collect();
        let ir = PreparedIr::from_true_stereo([&h[0], &h[1], &h[2], &h[3]], SR);
        let (ol, or) = render(ir, &xl, &xr, ConvolveParams::default());
        let sum = |a: Vec<f32>, b: Vec<f32>| a.iter().zip(&b).map(|(x, y)| x + y).collect::<Vec<_>>();
        let el = sum(direct(&xl, &h[0]), direct(&xr, &h[2]));
        let er = sum(direct(&xl, &h[1]), direct(&xr, &h[3]));
        let peak = el.iter().chain(&er).fold(0.0f32, |m, v| m.max(v.abs()));
        let err = max_err(&ol, &el).max(max_err(&or, &er));
        assert!(err < 3e-5 * peak.max(1.0), "true-stereo error {err} (peak {peak})");
        // Mono: one path on both channels.
        let (ol, or) = render(PreparedIr::from_mono(&h[0], SR), &xl, &xr, ConvolveParams::default());
        assert!(max_err(&ol, &direct(&xl, &h[0])).max(max_err(&or, &direct(&xr, &h[0]))) < 3e-5 * peak.max(1.0));
    }

    #[test]
    fn ir_for_another_sample_rate_is_ignored() {
        let (xl, xr) = (signal(4096, 6), signal(4096, 7));
        // A silent IR at 44.1 kHz in a 48 kHz convolver: the built-in Room plays instead.
        let z: &[f32] = &[0.0];
        let (ol, _) = render(PreparedIr::from_stereo(z, z, 44_100.0), &xl, &xr, ConvolveParams::default());
        assert!(ol.iter().map(|v| v * v).sum::<f32>() > 1e-3, "stale IR played");
    }

    #[test]
    fn shaped_true_stereo_matches_stereo_through_shape_changes() {
        // [h, 0, 0, h] true stereo is the stereo IR [h, h] with two extra all-zero terms, which add
        // exactly ±0: the outputs must be bit-identical, also while shape changes crossfade.
        let n = 24_000;
        let (xl, xr) = (signal(n, 8), signal(n, 9));
        let h: Vec<f32> = (0..24_000).map(|t| noise(t, 20) * (-(t as f32) / 6000.0).exp()).collect();
        let z = vec![0.0; h.len()];
        let run = |ir: PreparedIr| {
            let mut c = Convolve::new(SR);
            let _ = c.set_custom_ir(Some(Arc::new(ir)));
            let (mut ol, mut or) = (Vec::new(), Vec::new());
            for (b, (bl, br)) in xl.chunks(64).zip(xr.chunks(64)).enumerate() {
                let p = match b / 60 {
                    0 => ConvolveParams::default(),
                    1 => ConvolveParams { attack_s: 0.1, decay: 0.5, ..Default::default() },
                    2 => ConvolveParams { damp: 0.7, ..Default::default() },
                    _ => ConvolveParams { decay: 0.3, damp: 0.4, predelay_s: 0.01, ..Default::default() },
                };
                let p = ConvolveParams { mix: 1.0, tone_hz: 18_000.0, ..p };
                let (mut l, mut r) = (bl.to_vec(), br.to_vec());
                c.process(&mut l, &mut r, p);
                ol.extend(l);
                or.extend(r);
            }
            (ol, or)
        };
        let ts = run(PreparedIr::from_true_stereo([&h, &z, &z, &h], SR));
        let st = run(PreparedIr::from_stereo(&h, &h, SR));
        assert!(ts.0.iter().chain(&ts.1).all(|v| v.is_finite()));
        assert!(ts.0.iter().any(|v| v.abs() > 1e-3));
        assert_eq!(ts, st);
    }
}

//! Uniform-partitioned FFT stereo Convolution FX (IR ≤ 4 s, zero audio-thread allocation).
//!
//! Uses `PART_SIZE = 256` samples (`FFT_SIZE = 512`) overlap-save partitioned convolution.
//! Impulse responses are pre-FFT'd off the audio thread into [`PreparedIr`] and installed
//! without allocating on the audio thread.

use std::f32::consts::TAU;
use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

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
            attack_s: 0.0,
            decay: 1.0,
            damp: 0.0,
            ir_gain_db: 0.0,
        }
    }
}

/// Longest pre-delay in seconds.
pub const MAX_PREDELAY_S: f32 = 0.25;

/// Pre-FFT'd uniform-partitioned stereo impulse response (built off the audio thread).
#[derive(Clone)]
pub struct PreparedIr {
    /// Number of active partitions (`1..=MAX_PARTITIONS`).
    pub num_parts: usize,
    /// Flattened left-channel partition spectra (`num_parts * BINS`), pre-scaled by `1 / FFT_SIZE`.
    pub spec_l: Vec<Complex<f32>>,
    /// Flattened right-channel partition spectra (`num_parts * BINS`), pre-scaled by `1 / FFT_SIZE`.
    pub spec_r: Vec<Complex<f32>>,
}

impl PreparedIr {
    /// Prepare a stereo impulse response (truncated to [`MAX_IR_SECONDS`] at `sample_rate`).
    /// Call off the audio thread.
    pub fn from_stereo(ir_l: &[f32], ir_r: &[f32], sample_rate: f32) -> Self {
        let max_len = ((MAX_IR_SECONDS * sample_rate.max(1.0)) as usize).min(MAX_PARTITIONS * PART_SIZE);
        let len = ir_l.len().max(ir_r.len()).clamp(1, max_len);
        let num_parts = len.div_ceil(PART_SIZE).clamp(1, MAX_PARTITIONS);

        let mut planner = RealFftPlanner::<f32>::new();
        let r2c = planner.plan_fft_forward(FFT_SIZE);
        let mut scratch = r2c.make_scratch_vec();
        let mut time_buf = vec![0.0f32; FFT_SIZE];
        let mut freq_buf = vec![Complex::new(0.0, 0.0); BINS];
        let scale = 1.0 / FFT_SIZE as f32;

        let mut spec_l = vec![Complex::new(0.0, 0.0); num_parts * BINS];
        let mut spec_r = vec![Complex::new(0.0, 0.0); num_parts * BINS];

        for p in 0..num_parts {
            let start = p * PART_SIZE;
            // Left channel partition
            time_buf.fill(0.0);
            if start < ir_l.len() {
                let n = (ir_l.len() - start).min(PART_SIZE);
                time_buf[..n].copy_from_slice(&ir_l[start..start + n]);
            }
            let _ = r2c.process_with_scratch(&mut time_buf, &mut freq_buf, &mut scratch);
            for (dst, &src) in spec_l[p * BINS..(p + 1) * BINS].iter_mut().zip(freq_buf.iter()) {
                *dst = src * scale;
            }
            // Right channel partition
            time_buf.fill(0.0);
            if start < ir_r.len() {
                let n = (ir_r.len() - start).min(PART_SIZE);
                time_buf[..n].copy_from_slice(&ir_r[start..start + n]);
            }
            let _ = r2c.process_with_scratch(&mut time_buf, &mut freq_buf, &mut scratch);
            for (dst, &src) in spec_r[p * BINS..(p + 1) * BINS].iter_mut().zip(freq_buf.iter()) {
                *dst = src * scale;
            }
        }
        Self { num_parts, spec_l, spec_r }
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
        let target = (p.predelay_s.clamp(0.0, MAX_PREDELAY_S) * self.sr).min(max_d);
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
        let ir = match &self.custom {
            Some(c) => c.as_ref(),
            None => self.builtins[preset_idx].as_ref(),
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
        for (ch, (fdl, spec)) in [(&self.fdl_l, &ir.spec_l), (&self.fdl_r, &ir.spec_r)].into_iter().enumerate() {
            // Complex MAC across partitions, then IFFT.
            mac(&mut self.acc_buf, fdl, spec, head, self.fdl_cap, n_parts, shape);
            let _ = self.c2r.process_with_scratch(&mut self.acc_buf, &mut self.time_tmp, &mut self.scratch_inv);
            self.out_buf[ch].copy_from_slice(&self.time_tmp[PART_SIZE..FFT_SIZE]);
            if shape_changed {
                // Overlap-save gives no continuity across partitions: render this partition
                // with the old weights too and crossfade, so a shape change never clicks.
                mac(&mut self.acc_buf, fdl, spec, head, self.fdl_cap, prev_parts, prev);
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

/// Complex multiply-accumulate of the input spectra history with the IR partitions; `shape`
/// carries per-partition gains and optional per-partition high damping bases.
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
    acc.fill(Complex::new(0.0, 0.0));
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
}

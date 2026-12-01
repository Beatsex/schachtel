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
}

impl Default for ConvolveParams {
    fn default() -> Self {
        Self { preset: IrPreset::Room, tone_hz: 14_000.0, mix: 0.35 }
    }
}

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
}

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

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            self.in_hist[0][PART_SIZE + self.pos] = in_l;
            self.in_hist[1][PART_SIZE + self.pos] = in_r;

            let mut wl = self.out_buf[0][self.pos];
            let mut wr = self.out_buf[1][self.pos];
            if tone_on {
                self.lp[0] += lp_a * (wl - self.lp[0]);
                self.lp[1] += lp_a * (wr - self.lp[1]);
                wl = self.lp[0];
                wr = self.lp[1];
            }
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;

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
        let ir = match &self.custom {
            Some(c) => c.as_ref(),
            None => self.builtins[preset_idx].as_ref(),
        };
        let n_parts = ir.num_parts.min(self.fdl_cap);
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

        // Complex MAC across partitions for Left channel, then IFFT.
        self.acc_buf.fill(Complex::new(0.0, 0.0));
        for p in 0..n_parts {
            let slot = (head + self.fdl_cap - p) % self.fdl_cap;
            let x_slice = &self.fdl_l[slot * BINS..(slot + 1) * BINS];
            let h_slice = &ir.spec_l[p * BINS..(p + 1) * BINS];
            for k in 0..BINS {
                self.acc_buf[k] += x_slice[k] * h_slice[k];
            }
        }
        let _ = self.c2r.process_with_scratch(&mut self.acc_buf, &mut self.time_tmp, &mut self.scratch_inv);
        self.out_buf[0].copy_from_slice(&self.time_tmp[PART_SIZE..FFT_SIZE]);

        // Complex MAC across partitions for Right channel, then IFFT.
        self.acc_buf.fill(Complex::new(0.0, 0.0));
        for p in 0..n_parts {
            let slot = (head + self.fdl_cap - p) % self.fdl_cap;
            let x_slice = &self.fdl_r[slot * BINS..(slot + 1) * BINS];
            let h_slice = &ir.spec_r[p * BINS..(p + 1) * BINS];
            for k in 0..BINS {
                self.acc_buf[k] += x_slice[k] * h_slice[k];
            }
        }
        let _ = self.c2r.process_with_scratch(&mut self.acc_buf, &mut self.time_tmp, &mut self.scratch_inv);
        self.out_buf[1].copy_from_slice(&self.time_tmp[PART_SIZE..FFT_SIZE]);

        self.fdl_head = (head + 1) % self.fdl_cap;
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

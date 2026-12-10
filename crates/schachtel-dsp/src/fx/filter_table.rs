//! Zero-latency hybrid partitioned Filter Table FX:
//! 64-tap direct time-domain FIR head + 7-partition 128-FFT overlap-add tail (`512` total taps)
//! synthesized from built-in 2D multi-frame log-frequency spectral response tables.

use std::f32::consts::PI;
use std::sync::{Arc, OnceLock};

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use crate::smooth::LinearSmoother;

/// Direct FIR head length (and partitioned FFT hop size).
pub const FILTER_HEAD_LEN: usize = 64;
/// FFT length per tail partition (`2 * FILTER_HEAD_LEN`).
pub const FILTER_FFT_LEN: usize = FILTER_HEAD_LEN * 2;
/// Complex spectrum length of each tail partition.
pub const FILTER_PART_BINS: usize = FILTER_FFT_LEN / 2 + 1;
/// Number of uniform tail partitions (`7 * 64 = 448`; total IR length `64 + 448 = 512` taps).
pub const FILTER_TAIL_PARTS: usize = 7;
/// Total IR length in samples (`FILTER_HEAD_LEN * (1 + FILTER_TAIL_PARTS)`).
pub const FILTER_IR_LEN: usize = FILTER_HEAD_LEN * (1 + FILTER_TAIL_PARTS);
/// Frequency bins of the full IR spectrum (`FILTER_IR_LEN / 2 + 1`).
pub const FILTER_IR_BINS: usize = FILTER_IR_LEN / 2 + 1;
/// Number of morph frames per built-in spectral table preset.
pub const FILTER_TABLE_FRAMES: usize = 8;

/// Built-in spectral magnitude filter table presets for [`FilterTable`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FilterTablePreset {
    #[default]
    LpSweep = 0,
    HpSweep = 1,
    Formant = 2,
    CombPeak = 3,
    NotchBank = 4,
    Tilt = 5,
    AcidPeak = 6,
    Harmonic = 7,
}

impl FilterTablePreset {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::HpSweep,
            2 => Self::Formant,
            3 => Self::CombPeak,
            4 => Self::NotchBank,
            5 => Self::Tilt,
            6 => Self::AcidPeak,
            7 => Self::Harmonic,
            _ => Self::LpSweep,
        }
    }
}

/// Phase response mode for [`FilterTable`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FilterPhaseMode {
    /// Causal minimum-phase IR computed via real cepstrum (0 samples latency).
    #[default]
    Minimum = 0,
    /// Symmetric linear-phase IR (`FILTER_IR_LEN / 2` samples internal dry alignment for mix).
    Linear = 1,
}

impl FilterPhaseMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Linear,
            _ => Self::Minimum,
        }
    }
}

/// Control parameters for [`FilterTable`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterTableParams {
    /// Built-in spectral response bank.
    pub preset: FilterTablePreset,
    /// Frame morph position (`0.0..=1.0`).
    pub frame: f32,
    /// Frequency shift center in Hz (`20.0..=20000.0`, normalized against 1000 Hz base).
    pub cutoff_hz: f32,
    /// Spectral contrast / resonance scaling (`0.25..=4.0`).
    pub q: f32,
    /// Spectral slope tilt (`-1.0..=1.0`, negative darkens highs, positive brightens highs).
    pub tilt: f32,
    /// IR phase alignment (`Minimum` = 0 latency, `Linear` = symmetric phase).
    pub phase_mode: FilterPhaseMode,
    /// Dry/wet mix (`0.0..=1.0`).
    pub mix: f32,
}

impl Default for FilterTableParams {
    fn default() -> Self {
        Self {
            preset: FilterTablePreset::LpSweep,
            frame: 0.0,
            cutoff_hz: 1000.0,
            q: 1.0,
            tilt: 0.0,
            phase_mode: FilterPhaseMode::Minimum,
            mix: 1.0,
        }
    }
}

/// Log-frequency response curve stored at 257 normalized log-Hz points covering `1..1024x` shift.
fn build_presets() -> Arc<Vec<Vec<[f32; FILTER_IR_BINS]>>> {
    let presets = 8;
    let mut banks = Vec::with_capacity(presets);
    for p in 0..presets {
        let mut frames = Vec::with_capacity(FILTER_TABLE_FRAMES);
        for f in 0..FILTER_TABLE_FRAMES {
            let tf = f as f32 / (FILTER_TABLE_FRAMES - 1) as f32;
            let mut row = [1.0f32; FILTER_IR_BINS];
            for (i, out) in row.iter_mut().enumerate() {
                // `u` in `[-4.0, +4.0]` octaves around normalized reference (`1000 Hz` at `u=0`).
                let norm = i as f32 / (FILTER_IR_BINS - 1) as f32;
                let oct = (norm - 0.5) * 8.0;
                *out = match p {
                    // LpSweep: smooth resonant lowpass stepping from 2-pole to steep slope
                    0 => {
                        let slope = 1.0 + 3.0 * tf;
                        let r = 2.0f32.powf(oct);
                        let mag = 1.0 / (1.0 + r.powf(2.0 * slope)).sqrt();
                        let res = tf * 0.9 * (-3.5 * oct * oct).exp();
                        (mag + res).clamp(1e-3, 3.0)
                    }
                    // HpSweep: highpass mirror
                    1 => {
                        let slope = 1.0 + 3.0 * tf;
                        let r = 2.0f32.powf(-oct);
                        let mag = 1.0 / (1.0 + r.powf(2.0 * slope)).sqrt();
                        let res = tf * 0.9 * (-3.5 * oct * oct).exp();
                        (mag + res).clamp(1e-3, 3.0)
                    }
                    // Formant: dual shifting vowel peaks
                    2 => {
                        let p1 = -1.2 + 2.0 * tf;
                        let p2 = 0.6 - 0.8 * tf;
                        let g1 = 1.6 * (-4.0 * (oct - p1).powi(2)).exp();
                        let g2 = 1.1 * (-5.5 * (oct - p2).powi(2)).exp();
                        (0.12 + g1 + g2).clamp(1e-3, 3.0)
                    }
                    // CombPeak: harmonic comb notches/peaks
                    3 => {
                        let density = 3.0 + 9.0 * tf;
                        (0.55 + 0.45 * (oct * density).cos()).clamp(0.05, 2.0)
                    }
                    // NotchBank: moving twin spectral notches
                    4 => {
                        let c1 = -1.5 + 3.0 * tf;
                        let c2 = c1 + 1.4;
                        let n1 = 1.0 - 0.92 * (-6.0 * (oct - c1).powi(2)).exp();
                        let n2 = 1.0 - 0.92 * (-6.0 * (oct - c2).powi(2)).exp();
                        (n1 * n2).clamp(0.02, 1.5)
                    }
                    // Tilt: pivoting bright/dark spectral shelf
                    5 => 2.0f32.powf((tf * 2.0 - 1.0) * 0.5 * oct).clamp(0.05, 3.0),
                    // AcidPeak: strong resonant band peak + warm sub shelf
                    6 => {
                        let res = (0.7 + 1.8 * tf) * (-7.0 * oct * oct).exp();
                        let sub = 0.6 / (1.0 + 2.0f32.powf(2.0 * oct));
                        (0.1 + sub + res).clamp(0.02, 3.5)
                    }
                    // Harmonic: stepped bandpass staircase
                    _ => {
                        let center = (tf - 0.5) * 4.0;
                        let d = (oct - center).abs();
                        if d < 0.7 {
                            1.35
                        } else if d < 1.6 {
                            0.45
                        } else {
                            0.08
                        }
                    }
                };
            }
            frames.push(row);
        }
        banks.push(frames);
    }
    Arc::new(banks)
}

static SHARED_PRESETS: OnceLock<Arc<Vec<Vec<[f32; FILTER_IR_BINS]>>>> = OnceLock::new();

#[derive(Clone, Copy, PartialEq)]
struct LastIrKey {
    preset: FilterTablePreset,
    frame: f32,
    cutoff_hz: f32,
    q: f32,
    tilt: f32,
    phase_mode: FilterPhaseMode,
}

/// Hybrid partitioned zero-latency Filter Table processor (zero audio-thread allocation).
pub struct FilterTable {
    sr: f32,
    presets: Arc<Vec<Vec<[f32; FILTER_IR_BINS]>>>,
    // IR synth planners (512-pt)
    ir_r2c: Arc<dyn RealToComplex<f32>>,
    ir_c2r: Arc<dyn ComplexToReal<f32>>,
    ir_time_a: Vec<f32>,
    ir_time_b: Vec<f32>,
    ir_spec_a: Vec<Complex32>,
    ir_r2c_scratch: Vec<Complex32>,
    ir_c2r_scratch: Vec<Complex32>,
    // Tail partition planners (128-pt)
    part_r2c: Arc<dyn RealToComplex<f32>>,
    part_c2r: Arc<dyn ComplexToReal<f32>>,
    part_r2c_scratch: Vec<Complex32>,
    part_c2r_scratch: Vec<Complex32>,
    part_time: Vec<f32>,
    part_spec: Vec<Complex32>,
    // Precomputed FIR head + partitioned tail spectra
    head_taps: [f32; FILTER_HEAD_LEN],
    head_prev: [f32; FILTER_HEAD_LEN],
    tail_specs: Vec<Complex32>, // FILTER_TAIL_PARTS * FILTER_PART_BINS
    // Stereo audio state
    in_ring: [[f32; FILTER_HEAD_LEN * 2]; 2],
    fdl: [Vec<Complex32>; 2],
    fdl_pos: usize,
    ola_buf: [[f32; FILTER_HEAD_LEN]; 2],
    dry_delay: [[f32; FILTER_IR_LEN / 2]; 2],
    dry_dp: usize,
    in_pos: usize,
    xfade_left: usize,
    last_key: Option<LastIrKey>,
    mix_sm: LinearSmoother,
}

impl FilterTable {
    /// Create a new filter table processor preallocated for `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let ir_r2c = planner.plan_fft_forward(FILTER_IR_LEN);
        let ir_c2r = planner.plan_fft_inverse(FILTER_IR_LEN);
        let part_r2c = planner.plan_fft_forward(FILTER_FFT_LEN);
        let part_c2r = planner.plan_fft_inverse(FILTER_FFT_LEN);

        let ir_r2c_scratch = ir_r2c.make_scratch_vec();
        let ir_c2r_scratch = ir_c2r.make_scratch_vec();
        let part_r2c_scratch = part_r2c.make_scratch_vec();
        let part_c2r_scratch = part_c2r.make_scratch_vec();

        let tail_len = FILTER_TAIL_PARTS * FILTER_PART_BINS;
        let mut ft = Self {
            sr: sample_rate.max(1.0),
            presets: Arc::clone(SHARED_PRESETS.get_or_init(build_presets)),
            ir_r2c,
            ir_c2r,
            ir_time_a: vec![0.0; FILTER_IR_LEN],
            ir_time_b: vec![0.0; FILTER_IR_LEN],
            ir_spec_a: vec![Complex32::default(); FILTER_IR_BINS],
            ir_r2c_scratch,
            ir_c2r_scratch,
            part_r2c,
            part_c2r,
            part_r2c_scratch,
            part_c2r_scratch,
            part_time: vec![0.0; FILTER_FFT_LEN],
            part_spec: vec![Complex32::default(); FILTER_PART_BINS],
            head_taps: [0.0; FILTER_HEAD_LEN],
            head_prev: [0.0; FILTER_HEAD_LEN],
            tail_specs: vec![Complex32::default(); tail_len],
            in_ring: [[0.0; FILTER_HEAD_LEN * 2]; 2],
            fdl: [vec![Complex32::default(); tail_len], vec![Complex32::default(); tail_len]],
            fdl_pos: 0,
            ola_buf: [[0.0; FILTER_HEAD_LEN]; 2],
            dry_delay: [[0.0; FILTER_IR_LEN / 2]; 2],
            dry_dp: 0,
            in_pos: 0,
            xfade_left: 0,
            last_key: None,
            mix_sm: LinearSmoother::new(1.0),
        };
        ft.rebuild_ir(&FilterTableParams::default());
        ft.head_prev = ft.head_taps;
        ft.xfade_left = 0;
        ft
    }

    /// Re-prepare for `sample_rate` Hz (zero-latency buffers cleared, tables re-synthesized).
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Clear FIR histories, FDL, and overlap buffers.
    pub fn reset(&mut self) {
        self.in_ring = [[0.0; FILTER_HEAD_LEN * 2]; 2];
        for buf in &mut self.fdl {
            buf.fill(Complex32::default());
        }
        self.fdl_pos = 0;
        self.ola_buf = [[0.0; FILTER_HEAD_LEN]; 2];
        self.dry_delay = [[0.0; FILTER_IR_LEN / 2]; 2];
        self.dry_dp = 0;
        self.in_pos = 0;
        self.xfade_left = 0;
        self.last_key = None;
    }

    /// Synthesize causal minimum-phase or symmetric linear-phase 512-tap IR using preallocated scratch.
    fn rebuild_ir(&mut self, p: &FilterTableParams) {
        self.head_prev = self.head_taps;
        let bank = &self.presets[p.preset as usize];
        let f_pos = p.frame * (FILTER_TABLE_FRAMES - 1) as f32;
        let fi = (f_pos as usize).min(FILTER_TABLE_FRAMES - 2);
        let f_frac = f_pos - fi as f32;
        let fa = &bank[fi];
        let fb = &bank[fi + 1];

        let nyq = 0.5 * self.sr;
        let cutoff_shift = (1000.0 / p.cutoff_hz).log2();
        let inv_n = 1.0 / FILTER_IR_LEN as f32;

        // Sample target log-frequency magnitude at FFT bins `0..=256`.
        for k in 0..FILTER_IR_BINS {
            let hz = ((k as f32 / (FILTER_IR_BINS - 1) as f32) * nyq).max(20.0);
            let oct = (hz / 1000.0).log2() + cutoff_shift;
            let norm = (oct / 8.0 + 0.5).clamp(0.0, 1.0);
            let bin_f = norm * (FILTER_IR_BINS - 1) as f32;
            let bi = (bin_f as usize).min(FILTER_IR_BINS - 2);
            let bf = bin_f - bi as f32;
            let ma = fa[bi] + bf * (fa[bi + 1] - fa[bi]);
            let mb = fb[bi] + bf * (fb[bi + 1] - fb[bi]);
            let mut mag = (ma + f_frac * (mb - ma)).max(1e-4);
            // Spectral contrast (`q`) around unity + global tilt (`tilt`).
            mag = mag.powf(p.q) * 2.0f32.powf(p.tilt * 0.75 * (hz / 1000.0).log2());
            mag = mag.clamp(1e-4, 4.0);
            if p.phase_mode == FilterPhaseMode::Minimum {
                self.ir_spec_a[k] = Complex32::new(mag.ln(), 0.0);
            } else {
                let phase = -PI * k as f32;
                self.ir_spec_a[k] = Complex32::from_polar(mag * inv_n, phase);
            }
        }
        // Nyquist & DC must be purely real for real-to-complex / complex-to-real transforms.
        self.ir_spec_a[0].im = 0.0;
        self.ir_spec_a[FILTER_IR_BINS - 1].im = 0.0;

        if p.phase_mode == FilterPhaseMode::Minimum {
            // Oppenheim-Schafer real cepstrum minimum-phase transform.
            let _ =
                self.ir_c2r.process_with_scratch(&mut self.ir_spec_a, &mut self.ir_time_a, &mut self.ir_c2r_scratch);
            self.ir_time_a[0] *= inv_n;
            for x in &mut self.ir_time_a[1..FILTER_IR_LEN / 2] {
                *x *= 2.0 * inv_n;
            }
            self.ir_time_a[FILTER_IR_LEN / 2] *= inv_n;
            self.ir_time_a[FILTER_IR_LEN / 2 + 1..].fill(0.0);
            let _ =
                self.ir_r2c.process_with_scratch(&mut self.ir_time_a, &mut self.ir_spec_a, &mut self.ir_r2c_scratch);
            for (k, bin) in self.ir_spec_a.iter_mut().enumerate() {
                let mut val = Complex32::from_polar(bin.re.exp().min(8.0) * inv_n, bin.im);
                if k == 0 || k == FILTER_IR_BINS - 1 {
                    val.im = 0.0;
                }
                *bin = val;
            }
        }

        let _ = self.ir_c2r.process_with_scratch(&mut self.ir_spec_a, &mut self.ir_time_b, &mut self.ir_c2r_scratch);
        // Gentle Hann taper on the trailing quarter to avoid truncation ringing.
        let fade_start = (FILTER_IR_LEN * 3) / 4;
        for (i, tap) in self.ir_time_b.iter_mut().enumerate().skip(fade_start) {
            let t = (i - fade_start) as f32 / (FILTER_IR_LEN - fade_start) as f32;
            *tap *= 0.5 * (1.0 + (PI * t).cos());
        }

        self.head_taps.copy_from_slice(&self.ir_time_b[..FILTER_HEAD_LEN]);
        for part in 0..FILTER_TAIL_PARTS {
            let off = (part + 1) * FILTER_HEAD_LEN;
            self.part_time[..FILTER_HEAD_LEN].copy_from_slice(&self.ir_time_b[off..off + FILTER_HEAD_LEN]);
            self.part_time[FILTER_HEAD_LEN..].fill(0.0);
            let dst = &mut self.tail_specs[part * FILTER_PART_BINS..(part + 1) * FILTER_PART_BINS];
            let _ = self.part_r2c.process_with_scratch(&mut self.part_time, dst, &mut self.part_r2c_scratch);
        }
        self.xfade_left = FILTER_HEAD_LEN;
    }

    fn process_tail_hop(&mut self) {
        let part_scale = 1.0 / FILTER_FFT_LEN as f32;
        let cur_fdl = self.fdl_pos;
        for ch in 0..2 {
            // Forward FFT of the 64 newest input samples aligned to start at index 0.
            let pos = self.in_pos;
            self.part_time[..FILTER_HEAD_LEN].copy_from_slice(&self.in_ring[ch][pos..pos + FILTER_HEAD_LEN]);
            self.part_time[FILTER_HEAD_LEN..].fill(0.0);
            let dst = &mut self.fdl[ch][cur_fdl * FILTER_PART_BINS..(cur_fdl + 1) * FILTER_PART_BINS];
            let _ = self.part_r2c.process_with_scratch(&mut self.part_time, dst, &mut self.part_r2c_scratch);

            // Spectral multiply-accumulate over all tail partitions (lags `64..512`).
            self.part_spec.fill(Complex32::default());
            for part in 0..FILTER_TAIL_PARTS {
                // `part = 0` uses the block from 1 hop ago so it lines up with lag `64`.
                let fdl_idx = (cur_fdl + FILTER_TAIL_PARTS - 1 - part) % FILTER_TAIL_PARTS;
                let x_spec = &self.fdl[ch][fdl_idx * FILTER_PART_BINS..(fdl_idx + 1) * FILTER_PART_BINS];
                let h_spec = &self.tail_specs[part * FILTER_PART_BINS..(part + 1) * FILTER_PART_BINS];
                for ((acc, &xs), &hs) in self.part_spec.iter_mut().zip(x_spec).zip(h_spec) {
                    *acc += xs * hs;
                }
            }
            self.part_spec[0].im = 0.0;
            self.part_spec[FILTER_PART_BINS - 1].im = 0.0;
            let _ = self.part_c2r.process_with_scratch(
                &mut self.part_spec,
                &mut self.part_time,
                &mut self.part_c2r_scratch,
            );

            // Extract overlap-save valid second half (`FILTER_HEAD_LEN..FILTER_FFT_LEN`).
            for (dst, &v) in self.ola_buf[ch].iter_mut().zip(&self.part_time[FILTER_HEAD_LEN..FILTER_FFT_LEN]) {
                *dst = v * part_scale;
            }
        }
        self.fdl_pos = (self.fdl_pos + 1) % FILTER_TAIL_PARTS;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: FilterTableParams) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let ramp = (0.006 * self.sr).round().max(1.0) as u32;
        let frame = if p.frame.is_finite() { p.frame.clamp(0.0, 1.0) } else { 0.0 };
        let cutoff_hz = if p.cutoff_hz.is_finite() { p.cutoff_hz.clamp(20.0, 20_000.0) } else { 1000.0 };
        let q = if p.q.is_finite() { p.q.clamp(0.25, 4.0) } else { 1.0 };
        let tilt = if p.tilt.is_finite() { p.tilt.clamp(-1.0, 1.0) } else { 0.0 };
        let mix = if p.mix.is_finite() { p.mix.clamp(0.0, 1.0) } else { 1.0 };

        let key = LastIrKey { preset: p.preset, frame, cutoff_hz, q, tilt, phase_mode: p.phase_mode };
        let changed = match self.last_key {
            None => true,
            Some(prev) => {
                prev.preset != key.preset
                    || prev.phase_mode != key.phase_mode
                    || (prev.frame - key.frame).abs() > 1e-4
                    || (prev.cutoff_hz - key.cutoff_hz).abs() > 0.002 * key.cutoff_hz
                    || (prev.q - key.q).abs() > 1e-4
                    || (prev.tilt - key.tilt).abs() > 1e-4
            }
        };
        if changed {
            self.rebuild_ir(&FilterTableParams {
                preset: p.preset,
                frame,
                cutoff_hz,
                q,
                tilt,
                phase_mode: p.phase_mode,
                mix,
            });
            self.last_key = Some(key);
        }

        self.mix_sm.set_target(mix, ramp);
        let (mx0, mx1) = self.mix_sm.advance(n as u32);
        let dmx = (mx1 - mx0) / n as f32;
        let mut mx = mx0;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()).take(n) {
            let xl = if sl.is_finite() { *sl } else { 0.0 };
            let xr = if sr_s.is_finite() { *sr_s } else { 0.0 };

            let p_write = self.in_pos + FILTER_HEAD_LEN;
            self.in_ring[0][self.in_pos] = xl;
            self.in_ring[0][p_write] = xl;
            self.in_ring[1][self.in_pos] = xr;
            self.in_ring[1][p_write] = xr;

            // Direct FIR head (`0..64` taps) reading backward from `p_write` so slice is contiguous.
            let mut head_l = 0.0f32;
            let mut head_r = 0.0f32;
            if self.xfade_left > 0 {
                let g = 1.0 - (self.xfade_left as f32 / FILTER_HEAD_LEN as f32);
                self.xfade_left -= 1;
                let mut prev_l = 0.0f32;
                let mut prev_r = 0.0f32;
                for k in 0..FILTER_HEAD_LEN {
                    let x_l = self.in_ring[0][p_write - k];
                    let x_r = self.in_ring[1][p_write - k];
                    head_l += x_l * self.head_taps[k];
                    head_r += x_r * self.head_taps[k];
                    prev_l += x_l * self.head_prev[k];
                    prev_r += x_r * self.head_prev[k];
                }
                head_l = prev_l + g * (head_l - prev_l);
                head_r = prev_r + g * (head_r - prev_r);
            } else {
                for (k, &h) in self.head_taps.iter().enumerate() {
                    head_l += self.in_ring[0][p_write - k] * h;
                    head_r += self.in_ring[1][p_write - k] * h;
                }
            }

            let wet_l = head_l + self.ola_buf[0][self.in_pos];
            let wet_r = head_r + self.ola_buf[1][self.in_pos];

            let dry_l = if p.phase_mode == FilterPhaseMode::Linear {
                let d = self.dry_delay[0][self.dry_dp];
                self.dry_delay[0][self.dry_dp] = xl;
                d
            } else {
                self.dry_delay[0][self.dry_dp] = xl;
                xl
            };
            let dry_r = if p.phase_mode == FilterPhaseMode::Linear {
                let d = self.dry_delay[1][self.dry_dp];
                self.dry_delay[1][self.dry_dp] = xr;
                d
            } else {
                self.dry_delay[1][self.dry_dp] = xr;
                xr
            };
            self.dry_dp = (self.dry_dp + 1) % (FILTER_IR_LEN / 2);

            *sl = dry_l + mx * (wet_l - dry_l);
            *sr_s = dry_r + mx * (wet_r - dry_r);
            mx += dmx;

            self.in_pos += 1;
            if self.in_pos == FILTER_HEAD_LEN {
                self.in_pos = 0;
                self.process_tail_hop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::bh_magnitudes;
    use std::f32::consts::TAU;

    #[test]
    fn lp_table_attenuates_highs_and_cutoff_sweep_stays_finite() {
        let sr = 48_000.0;
        let mut ft = FilterTable::new(sr);
        let render_rms = |fx: &mut FilterTable, hz: f32, p: FilterTableParams| {
            fx.reset();
            let mut l = (0..4096).map(|i| 0.4 * (TAU * hz * i as f32 / sr).sin()).collect::<Vec<_>>();
            let mut r = l.clone();
            for blk in (0..4096).step_by(32) {
                fx.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
            }
            (l[2048..].iter().map(|&x| x * x).sum::<f32>() / 2048.0).sqrt()
        };

        let p = FilterTableParams {
            preset: FilterTablePreset::LpSweep,
            frame: 0.7,
            cutoff_hz: 600.0,
            q: 1.0,
            tilt: 0.0,
            phase_mode: FilterPhaseMode::Minimum,
            mix: 1.0,
        };
        let rms_low = render_rms(&mut ft, 200.0, p);
        let rms_hi = render_rms(&mut ft, 12_000.0, p);
        let drop_db = 20.0 * (rms_hi / rms_low).log10();
        assert!(drop_db < -20.0, "LP FilterTable attenuation insufficient: {drop_db} dB");

        // Sweeping cutoff, frame, phase mode, and NaN injection stays smooth and finite.
        let mut l = vec![0.3f32; 2048];
        let mut r = vec![0.3f32; 2048];
        l[10] = f32::NAN;
        for (k, blk) in (0..2048).step_by(32).enumerate() {
            let sweep = FilterTableParams {
                cutoff_hz: 200.0 + k as f32 * 180.0,
                frame: (k as f32 / 64.0).min(1.0),
                phase_mode: if k < 32 { FilterPhaseMode::Minimum } else { FilterPhaseMode::Linear },
                ..p
            };
            ft.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], sweep);
            assert!(l[blk..blk + 32].iter().chain(&r[blk..blk + 32]).all(|v| v.is_finite()));
        }
    }

    #[test]
    fn formant_and_notch_presets_shape_white_impulse() {
        let sr = 48_000.0;
        let mut ft = FilterTable::new(sr);
        let mut l = vec![0.0f32; 4096];
        let mut r = vec![0.0f32; 4096];
        // Place impulse at buffer center where Blackman-Harris window weight is unity.
        l[2048] = 1.0;
        r[2048] = 1.0;
        let p = FilterTableParams { preset: FilterTablePreset::Formant, frame: 0.5, ..Default::default() };
        for blk in (0..4096).step_by(32) {
            ft.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
        }
        let energy: f32 = l.iter().map(|&x| x * x).sum();
        assert!(energy > 0.05, "formant IR energy too low: {energy}");
        let mags = bh_magnitudes(&l);
        let max_m = mags.iter().copied().fold(0.0f32, f32::max);
        let min_m = mags[16..mags.len() / 2].iter().copied().fold(f32::MAX, f32::min);
        assert!(max_m > min_m * 3.0, "expected strong formant spectral shaping: max={max_m} min={min_m}");
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    }
}

//! 8-channel Hadamard FDN algorithmic stereo Reverb with input diffusion, pre-delay, and damping.

use std::f32::consts::TAU;

/// Control parameters for [`Reverb`].
#[derive(Clone, Copy, Debug)]
pub struct ReverbParams {
    /// Room size (`0.1..1.0`).
    pub size: f32,
    /// RT60 decay time in seconds (`0.2..15.0`).
    pub decay_s: f32,
    /// High-frequency damping cutoff in Hz (`1000..18000`).
    pub damp_hz: f32,
    /// Pre-delay in seconds (`0..0.1`).
    pub predelay_s: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self { size: 0.65, decay_s: 2.5, damp_hz: 6500.0, predelay_s: 0.015, mix: 0.3 }
    }
}

const FDN_LINES: usize = 8;
/// Mutually prime delay lengths at 48 kHz (in samples, ~23..67 ms).
const BASE_DELAYS_48K: [usize; FDN_LINES] = [1103, 1327, 1559, 1811, 2087, 2383, 2749, 3191];
/// Input diffuser prime lengths at 48 kHz (~2..9 ms).
const DIFF_DELAYS_48K: [usize; 4] = [113, 197, 311, 449];

struct Ring {
    buf: Vec<f32>,
    idx: usize,
}

impl Ring {
    fn new(cap: usize) -> Self {
        Self { buf: vec![0.0; cap.max(16)], idx: 0 }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
    }

    #[inline]
    fn read_at(&self, delay: usize) -> f32 {
        let len = self.buf.len();
        let d = delay.min(len - 1);
        let r = if self.idx >= d { self.idx - d } else { self.idx + len - d };
        self.buf[r]
    }

    #[inline]
    fn push(&mut self, x: f32) {
        self.buf[self.idx] = x;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
    }
}

/// 8-channel Hadamard FDN stereo algorithmic reverb.
pub struct Reverb {
    sr: f32,
    predelay_l: Ring,
    predelay_r: Ring,
    diff_l: [Ring; 4],
    diff_r: [Ring; 4],
    fdn: [Ring; FDN_LINES],
    lp: [f32; FDN_LINES],
    lfo_phase: f32,
}

impl Default for Reverb {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Reverb {
    /// Create a new FDN Reverb preallocated for `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let scale = sr / 48_000.0;
        let pre_cap = ((0.12 * sr) as usize).max(64);
        let diff_l = std::array::from_fn(|i| Ring::new(((DIFF_DELAYS_48K[i] as f32 * scale) as usize).max(16) + 8));
        let diff_r = std::array::from_fn(|i| Ring::new(((DIFF_DELAYS_48K[i] as f32 * scale) as usize).max(16) + 19));
        let fdn = std::array::from_fn(|i| Ring::new(((BASE_DELAYS_48K[i] as f32 * scale) as usize).max(32) + 32));
        Self {
            sr,
            predelay_l: Ring::new(pre_cap),
            predelay_r: Ring::new(pre_cap),
            diff_l,
            diff_r,
            fdn,
            lp: [0.0; FDN_LINES],
            lfo_phase: 0.0,
        }
    }

    /// Reallocate delay lines for a new sample rate.
    pub fn prepare(&mut self, sample_rate: f32) {
        *self = Self::new(sample_rate);
    }

    /// Clear all delay lines and damping filters.
    pub fn reset(&mut self) {
        self.predelay_l.reset();
        self.predelay_r.reset();
        for d in self.diff_l.iter_mut().chain(self.diff_r.iter_mut()) {
            d.reset();
        }
        for line in &mut self.fdn {
            line.reset();
        }
        self.lp = [0.0; FDN_LINES];
        self.lfo_phase = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: ReverbParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let scale = self.sr / 48_000.0;
        let size = p.size.clamp(0.1, 1.0);
        let rt60 = p.decay_s.clamp(0.2, 15.0);
        let lp_a = 1.0 - (-TAU * p.damp_hz.clamp(1000.0, 0.45 * self.sr) / self.sr).exp();
        let pre_s = ((p.predelay_s.clamp(0.0, 0.1) * self.sr) as usize).max(1);

        let mut delays = [0usize; FDN_LINES];
        let mut gains = [0.0f32; FDN_LINES];
        for i in 0..FDN_LINES {
            let d = ((BASE_DELAYS_48K[i] as f32 * scale * (0.35 + 0.65 * size)) as usize)
                .clamp(16, self.fdn[i].buf.len() - 4);
            delays[i] = d;
            // Exact RT60 feedback gain per delay line: g = 10^(-3 * d / (rt60 * sr)).
            gains[i] = 10.0f32.powf(-3.0 * d as f32 / (rt60 * self.sr)).min(0.995);
        }
        let diff_d_l: [usize; 4] = std::array::from_fn(|i| ((DIFF_DELAYS_48K[i] as f32 * scale) as usize).max(8));
        let diff_d_r: [usize; 4] = std::array::from_fn(|i| diff_d_l[i] + 11);
        const DIFF_G: f32 = 0.55;
        let lfo_inc = 0.45 / self.sr;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let pl = self.predelay_l.read_at(pre_s);
            let pr = self.predelay_r.read_at(pre_s);
            self.predelay_l.push(in_l);
            self.predelay_r.push(in_r);

            // 4-stage stereo allpass input diffusion.
            let mut dl = pl;
            let mut dr = pr;
            for i in 0..4 {
                let d_out_l = self.diff_l[i].read_at(diff_d_l[i]);
                let v_l = dl - DIFF_G * d_out_l;
                self.diff_l[i].push(v_l);
                dl = d_out_l + DIFF_G * v_l;

                let d_out_r = self.diff_r[i].read_at(diff_d_r[i]);
                let v_r = dr - DIFF_G * d_out_r;
                self.diff_r[i].push(v_r);
                dr = d_out_r + DIFF_G * v_r;
            }

            // Read 8 FDN delay lines (with tiny tail modulation on 2 lines to prevent metallic ringing).
            let mod_off = ((self.lfo_phase * TAU).sin() * 2.0) as isize;
            self.lfo_phase += lfo_inc;
            if self.lfo_phase >= 1.0 {
                self.lfo_phase -= 1.0;
            }
            let mut x = [0.0f32; FDN_LINES];
            for (i, x_out) in x.iter_mut().enumerate() {
                let d = if i == 0 || i == 5 { (delays[i] as isize + mod_off).max(8) as usize } else { delays[i] };
                let raw = self.fdn[i].read_at(d);
                self.lp[i] += lp_a * (raw - self.lp[i]);
                *x_out = self.lp[i];
            }

            // Fast 8×8 orthogonal Hadamard matrix (1/sqrt(8) = 0.35355338).
            let h = hadamard8(x);
            let in_scale = 0.35;
            for i in 0..FDN_LINES {
                let inj = if i % 2 == 0 { dl } else { dr } * in_scale;
                self.fdn[i].push(inj + h[i] * gains[i]);
            }

            // Stereo output taps (decorrelated alternating sum).
            let wl = 0.35 * (x[0] - x[2] + x[4] - x[6]);
            let wr = 0.35 * (x[1] - x[3] + x[5] - x[7]);
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        for v in &mut self.lp {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

/// Normalized 8×8 Walsh-Hadamard transform (orthogonal, energy-preserving).
#[inline]
fn hadamard8(mut v: [f32; 8]) -> [f32; 8] {
    // Stage 1 (stride 1)
    for i in (0..8).step_by(2) {
        let (a, b) = (v[i], v[i + 1]);
        v[i] = a + b;
        v[i + 1] = a - b;
    }
    // Stage 2 (stride 2)
    for i in (0..8).step_by(4) {
        for j in 0..2 {
            let (a, b) = (v[i + j], v[i + j + 2]);
            v[i + j] = a + b;
            v[i + j + 2] = a - b;
        }
    }
    // Stage 3 (stride 4)
    for j in 0..4 {
        let (a, b) = (v[j], v[j + 4]);
        v[j] = (a + b) * 0.35355338;
        v[j + 4] = (a - b) * 0.35355338;
    }
    v
}

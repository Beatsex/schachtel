//! 8-channel Hadamard FDN algorithmic stereo Reverb with input diffusion, pre-delay, damping,
//! model types (FDN presets), wet low/high cut and stereo width.

use std::f32::consts::{PI, TAU};

/// Reverb model: a preset of FDN delay scale, diffusion, tail modulation and damping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ReverbType {
    /// The original voicing.
    #[default]
    Classic = 0,
    /// Short, dense and bright.
    Plate = 1,
    /// Long lines, gentle modulation.
    Hall = 2,
    /// Darker, sparser and wobbly.
    Vintage = 3,
    /// Bright with strong chorus-like modulation.
    Swirl = 4,
    /// Very long, dark and slowly moving.
    Cavern = 5,
}

impl ReverbType {
    /// Decode from parameter choice index.
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Plate,
            2 => Self::Hall,
            3 => Self::Vintage,
            4 => Self::Swirl,
            5 => Self::Cavern,
            _ => Self::Classic,
        }
    }

    /// `(delay scale, diffusion gain, mod depth in samples at 48 kHz, mod rate Hz, damping factor)`.
    fn voicing(self) -> (f32, f32, f32, f32, f32) {
        match self {
            Self::Classic => (1.0, 0.55, 2.0, 0.45, 1.0),
            Self::Plate => (0.55, 0.72, 1.5, 0.9, 1.6),
            Self::Hall => (1.45, 0.62, 6.0, 0.35, 0.9),
            Self::Vintage => (0.85, 0.45, 10.0, 0.7, 0.55),
            Self::Swirl => (0.7, 0.68, 14.0, 1.6, 1.2),
            Self::Cavern => (1.9, 0.5, 4.0, 0.25, 0.6),
        }
    }
}

/// Largest FDN delay scale of any model (sizes the delay lines).
const MAX_DELAY_SCALE: f32 = 1.9;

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
    /// Model (FDN preset).
    pub kind: ReverbType,
    /// Tail modulation amount (`0..1`, 0.5 = the model's own).
    pub spin: f32,
    /// Input diffusion amount (`0..1`, 0.5 = the model's own).
    pub diffusion: f32,
    /// Wet low cut in Hz (`20..2000`, 20 = off).
    pub lo_cut_hz: f32,
    /// Wet high cut in Hz (`1000..20000`, 20000 = off).
    pub hi_cut_hz: f32,
    /// Wet stereo width (`0` = mono, `1` = as is, `2` = wide).
    pub width: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self {
            size: 0.65,
            decay_s: 2.5,
            damp_hz: 6500.0,
            predelay_s: 0.015,
            mix: 0.3,
            kind: ReverbType::Classic,
            spin: 0.5,
            diffusion: 0.5,
            lo_cut_hz: 20.0,
            hi_cut_hz: 20_000.0,
            width: 1.0,
        }
    }
}

/// Stereo 2-pole TPT SVF (Butterworth) used for the wet low/high cut.
#[derive(Clone, Copy, Debug, Default)]
struct CutSvf {
    ic1: [f32; 2],
    ic2: [f32; 2],
}

impl CutSvf {
    /// One sample of channel `ch`; returns `(low-pass, high-pass)`.
    #[inline]
    fn tick(&mut self, ch: usize, x: f32, c: (f32, f32, f32)) -> (f32, f32) {
        let (a1, a2, a3) = c;
        let v3 = x - self.ic2[ch];
        let v1 = a1 * self.ic1[ch] + a2 * v3;
        let v2 = self.ic2[ch] + a2 * self.ic1[ch] + a3 * v3;
        self.ic1[ch] = 2.0 * v1 - self.ic1[ch];
        self.ic2[ch] = 2.0 * v2 - self.ic2[ch];
        (v2, x - std::f32::consts::SQRT_2 * v1 - v2)
    }

    fn flush(&mut self) {
        for v in self.ic1.iter_mut().chain(self.ic2.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

/// Per-sample crossfade `(start, step)` from bypass (0) to filtered (1) for a cut toggle.
fn cut_fade(was: bool, on: bool, inv_len: f32) -> (f32, f32) {
    match (was, on) {
        (false, true) => (0.0, inv_len),
        (true, false) => (1.0, -inv_len),
        _ => (if on { 1.0 } else { 0.0 }, 0.0),
    }
}

/// Butterworth SVF coefficients at `fc` Hz.
fn cut_coefs(fc: f32, sr: f32) -> (f32, f32, f32) {
    let g = (PI * fc.min(0.45 * sr) / sr).tan();
    let a1 = 1.0 / (1.0 + g * (g + std::f32::consts::SQRT_2));
    let a2 = g * a1;
    (a1, a2, g * a2)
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

    /// Read `delay` samples back with linear interpolation (`delay >= 1`).
    #[inline]
    fn read_frac(&self, delay: f32) -> f32 {
        let d = delay.max(1.0);
        let i = d as usize;
        let f = d - i as f32;
        let a = self.read_at(i);
        let b = self.read_at(i + 1);
        a + (b - a) * f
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
    lo_cut: CutSvf,
    hi_cut: CutSvf,
    /// Model the FDN currently runs (a change dips the wet signal first).
    kind: ReverbType,
    /// Wet gain of the model-switch dip (`0..1`).
    kind_gain: f32,
    /// Cut on/off state of the previous block (a toggle crossfades over one block).
    lo_was: bool,
    hi_was: bool,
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
        let fdn = std::array::from_fn(|i| {
            Ring::new(((BASE_DELAYS_48K[i] as f32 * scale * MAX_DELAY_SCALE) as usize).max(32) + 64)
        });
        Self {
            sr,
            predelay_l: Ring::new(pre_cap),
            predelay_r: Ring::new(pre_cap),
            diff_l,
            diff_r,
            fdn,
            lp: [0.0; FDN_LINES],
            lfo_phase: 0.0,
            lo_cut: CutSvf::default(),
            hi_cut: CutSvf::default(),
            kind: ReverbType::Classic,
            kind_gain: 1.0,
            lo_was: false,
            hi_was: false,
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
        self.lo_cut = CutSvf::default();
        self.hi_cut = CutSvf::default();
        self.kind_gain = 1.0;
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
        // A model change fades the wet signal out (~8 ms), switches, then fades back in.
        // The old tail is cleared: re-reading it through other delays would click in the loop.
        if p.kind != self.kind && self.kind_gain <= 0.0 {
            self.kind = p.kind;
            for d in self.diff_l.iter_mut().chain(self.diff_r.iter_mut()).chain(self.fdn.iter_mut()) {
                d.reset();
            }
            self.lp = [0.0; FDN_LINES];
        }
        let kind_target = if p.kind == self.kind { 1.0 } else { 0.0 };
        let kind_step = 1.0 / (0.008 * self.sr);
        let kind_ramp = self.kind_gain != kind_target;
        let (dscale, diff_g, mod_depth, mod_hz, damp_mul) = self.kind.voicing();
        // Spin / diffusion scale the model's own amount (0.5 = exactly the model, ×1.0).
        let spin = 2.0 * p.spin.clamp(0.0, 1.0);
        let diff_g = (diff_g * 2.0 * p.diffusion.clamp(0.0, 1.0)).min(0.85);
        let mod_depth = mod_depth * scale * spin;
        // The original voicing reads its two modulated lines at whole samples (kept bit-exact).
        let classic = self.kind == ReverbType::Classic && spin == 1.0;
        let modulated = !classic && mod_depth > 0.0;
        // Classic keeps its two lines moving in step; the other models use quadrature pairs.
        let (m1, m3) = if self.kind == ReverbType::Classic { (0.0, 0.0) } else { (1.0, -1.0) };
        let m2 = if self.kind == ReverbType::Classic { 1.0 } else { -1.0 };
        let lp_a = 1.0 - (-TAU * (p.damp_hz * damp_mul).clamp(1000.0, 0.45 * self.sr) / self.sr).exp();
        let pre_s = ((p.predelay_s.clamp(0.0, 0.1) * self.sr) as usize).max(1);

        let mut delays = [0usize; FDN_LINES];
        let mut gains = [0.0f32; FDN_LINES];
        for i in 0..FDN_LINES {
            let d = ((BASE_DELAYS_48K[i] as f32 * scale * dscale * (0.35 + 0.65 * size)) as usize)
                .clamp(16, self.fdn[i].buf.len() - 4 - mod_depth.ceil() as usize);
            delays[i] = d;
            // Exact RT60 feedback gain per delay line: g = 10^(-3 * d / (rt60 * sr)).
            gains[i] = 10.0f32.powf(-3.0 * d as f32 / (rt60 * self.sr)).min(0.995);
        }
        let diff_d_l: [usize; 4] = std::array::from_fn(|i| ((DIFF_DELAYS_48K[i] as f32 * scale) as usize).max(8));
        let diff_d_r: [usize; 4] = std::array::from_fn(|i| diff_d_l[i] + 11);
        let lfo_inc = mod_hz / self.sr;
        let lo_on = p.lo_cut_hz > 20.5;
        let hi_on = p.hi_cut_hz < 19_999.0;
        // A cut that switches on starts from a neutral state and crossfades in over this block.
        if lo_on && !self.lo_was {
            self.lo_cut = CutSvf::default();
        }
        let hi_prime = hi_on && !self.hi_was;
        let (lo_run, hi_run) = (lo_on || self.lo_was, hi_on || self.hi_was);
        let lo_c = if lo_run { cut_coefs(p.lo_cut_hz.clamp(20.0, 2000.0), self.sr) } else { (0.0, 0.0, 0.0) };
        let hi_c = if hi_run { cut_coefs(p.hi_cut_hz.clamp(1000.0, 20_000.0), self.sr) } else { (0.0, 0.0, 0.0) };
        let inv_len = 1.0 / l.len().max(1) as f32;
        let (lo_t0, lo_dt) = cut_fade(self.lo_was, lo_on, inv_len);
        let (hi_t0, hi_dt) = cut_fade(self.hi_was, hi_on, inv_len);
        let width = p.width.clamp(0.0, 2.0);
        let wide = width != 1.0;
        // Model LFO as a rotating phasor (no sin per sample), re-seeded from the phase each block.
        let ((mut ph_s, mut ph_c), (rot_s, rot_c)) = if modulated {
            ((self.lfo_phase * TAU).sin_cos(), (lfo_inc * TAU).sin_cos())
        } else {
            ((0.0, 0.0), (0.0, 1.0))
        };
        let mut n = 0.0f32;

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
                let v_l = dl - diff_g * d_out_l;
                self.diff_l[i].push(v_l);
                dl = d_out_l + diff_g * v_l;

                let d_out_r = self.diff_r[i].read_at(diff_d_r[i]);
                let v_r = dr - diff_g * d_out_r;
                self.diff_r[i].push(v_r);
                dr = d_out_r + diff_g * v_r;
            }

            // Read 8 FDN delay lines (with tail modulation to prevent metallic ringing).
            let mut x = [0.0f32; FDN_LINES];
            if classic {
                // Original voicing: two lines moved by whole samples.
                let mod_off = ((self.lfo_phase * TAU).sin() * 2.0) as isize;
                for (i, x_out) in x.iter_mut().enumerate() {
                    let d = if i == 0 || i == 5 { (delays[i] as isize + mod_off).max(8) as usize } else { delays[i] };
                    let raw = self.fdn[i].read_at(d);
                    self.lp[i] += lp_a * (raw - self.lp[i]);
                    *x_out = self.lp[i];
                }
            } else {
                // Models: lines 0/2/5/7 moved by the phasor, interpolated (no zipper at deep spin).
                let mut raw = [0.0f32; FDN_LINES];
                for i in [1, 3, 4, 6] {
                    raw[i] = self.fdn[i].read_at(delays[i]);
                }
                if modulated {
                    let (s, c) = (ph_s * mod_depth, ph_c * mod_depth);
                    (ph_s, ph_c) = (ph_s * rot_c + ph_c * rot_s, ph_c * rot_c - ph_s * rot_s);
                    raw[0] = self.fdn[0].read_frac((delays[0] as f32 + s).max(8.0));
                    raw[2] = self.fdn[2].read_frac((delays[2] as f32 + m1 * c).max(8.0));
                    raw[5] = self.fdn[5].read_frac((delays[5] as f32 + m2 * s).max(8.0));
                    raw[7] = self.fdn[7].read_frac((delays[7] as f32 + m3 * c).max(8.0));
                } else {
                    for i in [0, 2, 5, 7] {
                        raw[i] = self.fdn[i].read_at(delays[i]);
                    }
                }
                for ((lp, &r), x_out) in self.lp.iter_mut().zip(&raw).zip(x.iter_mut()) {
                    *lp += lp_a * (r - *lp);
                    *x_out = *lp;
                }
            }
            self.lfo_phase += lfo_inc;
            if self.lfo_phase >= 1.0 {
                self.lfo_phase -= 1.0;
            }

            // Fast 8×8 orthogonal Hadamard matrix (1/sqrt(8) = 0.35355338).
            let h = hadamard8(x);
            let in_scale = 0.35;
            for i in 0..FDN_LINES {
                let inj = if i % 2 == 0 { dl } else { dr } * in_scale;
                self.fdn[i].push(inj + h[i] * gains[i]);
            }

            // Stereo output taps (decorrelated alternating sum).
            let mut wl = 0.35 * (x[0] - x[2] + x[4] - x[6]);
            let mut wr = 0.35 * (x[1] - x[3] + x[5] - x[7]);
            if lo_run {
                let t = lo_t0 + lo_dt * n;
                wl += t * (self.lo_cut.tick(0, wl, lo_c).1 - wl);
                wr += t * (self.lo_cut.tick(1, wr, lo_c).1 - wr);
            }
            if hi_run {
                if hi_prime && n == 0.0 {
                    // Low-pass DC steady state for the current sample: no step at turn-on.
                    self.hi_cut = CutSvf { ic1: [0.0; 2], ic2: [wl, wr] };
                }
                let t = hi_t0 + hi_dt * n;
                wl += t * (self.hi_cut.tick(0, wl, hi_c).0 - wl);
                wr += t * (self.hi_cut.tick(1, wr, hi_c).0 - wr);
            }
            n += 1.0;
            if wide {
                let (m, sd) = (0.5 * (wl + wr), 0.5 * (wl - wr) * width);
                wl = m + sd;
                wr = m - sd;
            }
            if kind_ramp {
                self.kind_gain = if kind_target > self.kind_gain {
                    (self.kind_gain + kind_step).min(1.0)
                } else {
                    (self.kind_gain - kind_step).max(0.0)
                };
                wl *= self.kind_gain;
                wr *= self.kind_gain;
            }
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        (self.lo_was, self.hi_was) = (lo_on, hi_on);
        for v in &mut self.lp {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
        self.lo_cut.flush();
        self.hi_cut.flush();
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

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    /// Wet-only render: `input` for 0.25 s then silence; returns (left, right).
    fn render(p: ReverbParams, input: impl Fn(usize) -> f32, secs: f32) -> (Vec<f32>, Vec<f32>) {
        let mut rv = Reverb::new(SR);
        let p = ReverbParams { mix: 1.0, ..p };
        let n = (secs * SR) as usize / 32 * 32;
        let (mut ol, mut or) = (Vec::with_capacity(n), Vec::with_capacity(n));
        for b in 0..n / 32 {
            let mut l = [0.0f32; 32];
            for (i, v) in l.iter_mut().enumerate() {
                let t = b * 32 + i;
                *v = if t < (0.25 * SR) as usize { input(t) } else { 0.0 };
            }
            let mut r = l;
            rv.process(&mut l, &mut r, p);
            ol.extend_from_slice(&l);
            or.extend_from_slice(&r);
        }
        (ol, or)
    }

    fn noise(t: usize) -> f32 {
        let x = (t as u32).wrapping_mul(2_654_435_761).rotate_left(13).wrapping_mul(2_246_822_519);
        (x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// RMS of a one-pole low/high split of `x` at ~300 Hz: (low, high).
    fn bands(x: &[f32]) -> (f32, f32) {
        let a = 1.0 - (-TAU * 300.0 / SR).exp();
        let mut lp = 0.0;
        let (mut lo, mut hi) = (Vec::with_capacity(x.len()), Vec::with_capacity(x.len()));
        for &v in x {
            lp += a * (v - lp);
            lo.push(lp);
            hi.push(v - lp);
        }
        (rms(&lo), rms(&hi))
    }

    #[test]
    fn every_model_is_finite_and_decays() {
        for k in 0..6 {
            let p = ReverbParams { kind: ReverbType::from_index(k), decay_s: 1.0, ..Default::default() };
            let (l, r) = render(p, noise, 3.0);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "model {k}");
            let early = rms(&l[(0.3 * SR) as usize..(0.6 * SR) as usize]);
            let late = rms(&l[(2.5 * SR) as usize..]);
            assert!(early > 1e-3, "model {k} produces a tail");
            // RT60 = 1 s: two seconds later the tail is far below (allow for model colour).
            assert!(late < early * 0.01, "model {k}: {late} vs {early}");
        }
    }

    #[test]
    fn deep_spin_has_no_zipper() {
        // A steady sine through a heavily modulated model: no sample steps far above the sine's own.
        let p = ReverbParams { kind: ReverbType::Swirl, spin: 1.0, decay_s: 4.0, ..Default::default() };
        let (l, _) = render(p, |t| (TAU * 220.0 * t as f32 / SR).sin(), 1.0);
        let tail = &l[(0.3 * SR) as usize..];
        let max_step = tail.windows(2).fold(0.0f32, |a, w| a.max((w[1] - w[0]).abs()));
        let peak = tail.iter().fold(0.0f32, |a, &v| a.max(v.abs()));
        assert!(max_step < 0.06 * peak.max(1e-6), "step {max_step} vs peak {peak}");
    }

    /// FNV-1a over the bits of a 1 s stereo render (noise burst, then tail).
    fn golden(p: ReverbParams) -> u64 {
        let mut rv = Reverb::new(SR);
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in 0..(SR as usize / 32) {
            let mut l = [0.0f32; 32];
            for (i, v) in l.iter_mut().enumerate() {
                let t = b * 32 + i;
                *v = if t < (0.25 * SR) as usize { noise(t) } else { 0.0 };
            }
            let mut r = l.map(|v| v * -0.5);
            rv.process(&mut l, &mut r, p);
            for x in l.iter().chain(r.iter()) {
                h = (h ^ x.to_bits() as u64).wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    }

    #[test]
    fn classic_defaults_render_bit_exact_as_before() {
        // Hashes rendered by the reverb before models existed (commit 144cc26).
        assert_eq!(golden(ReverbParams::default()), 0x7ebb_3d9c_a9e3_0b2a);
        let big =
            ReverbParams { size: 1.0, decay_s: 6.0, damp_hz: 3000.0, predelay_s: 0.05, mix: 0.8, ..Default::default() };
        assert_eq!(golden(big), 0x4afa_d1e2_3a8e_90c4);
    }

    /// Largest sample step of a steady 220 Hz tone through the reverb in blocks 140..170, with
    /// `change` applied each block (0 = control run without the change).
    fn max_step(change: impl Fn(&mut ReverbParams, usize)) -> f32 {
        let mut rv = Reverb::new(SR);
        let mut p = ReverbParams { mix: 1.0, decay_s: 3.0, ..Default::default() };
        let (mut step, mut last) = (0.0f32, 0.0f32);
        for b in 0..170 {
            change(&mut p, b);
            let mut l = [0.0f32; 32];
            for (i, v) in l.iter_mut().enumerate() {
                *v = 0.3 * (TAU * 220.0 * (b * 32 + i) as f32 / SR).sin();
            }
            let mut r = l;
            rv.process(&mut l, &mut r, p);
            for &x in &l {
                if b >= 140 {
                    step = step.max((x - last).abs());
                }
                last = x;
            }
        }
        step
    }

    #[test]
    fn switching_type_or_cuts_does_not_click() {
        type Change = fn(&mut ReverbParams, usize);
        let cases: [(&str, Change, Change); 4] = [
            (
                "type",
                |p, b| p.kind = if b >= 141 { ReverbType::Plate } else { ReverbType::Classic },
                |p, _| p.kind = ReverbType::Classic,
            ),
            ("spin", |p, b| p.spin = if b >= 141 { 0.51 } else { 0.5 }, |p, _| p.spin = 0.5),
            ("low cut on", |p, b| p.lo_cut_hz = if b >= 141 { 21.0 } else { 20.0 }, |_, _| ()),
            ("low cut off", |p, b| p.lo_cut_hz = if b >= 141 { 20.0 } else { 21.0 }, |p, _| p.lo_cut_hz = 21.0),
        ];
        for (name, change, control) in cases {
            let (a, c) = (max_step(change), max_step(control));
            assert!(a < 1.3 * c, "{name}: step {a} vs {c} without the change");
        }
        // High cut on/off: compare against the filtered run (the cut lowers the tone's steps).
        let on = max_step(|p, b| p.hi_cut_hz = if b >= 141 { 19_000.0 } else { 20_000.0 });
        let off = max_step(|p, b| p.hi_cut_hz = if b >= 141 { 20_000.0 } else { 19_000.0 });
        let c = max_step(|_, _| ());
        assert!(on < 1.3 * c && off < 1.3 * c, "high cut: on {on}, off {off} vs {c}");
    }

    #[test]
    fn cuts_shape_the_wet_signal() {
        let base = ReverbParams::default();
        let (l, _) = render(base, noise, 1.0);
        let (lo0, hi0) = bands(&l);
        let (l, _) = render(ReverbParams { lo_cut_hz: 1000.0, ..base }, noise, 1.0);
        let (lo1, _) = bands(&l);
        let (l, _) = render(ReverbParams { hi_cut_hz: 1000.0, ..base }, noise, 1.0);
        let (_, hi2) = bands(&l);
        assert!(lo1 < 0.5 * lo0, "low cut: {lo1} vs {lo0}");
        assert!(hi2 < 0.5 * hi0, "high cut: {hi2} vs {hi0}");
    }

    #[test]
    fn width_zero_makes_the_wet_signal_mono() {
        let (l, r) = render(ReverbParams { width: 0.0, ..Default::default() }, noise, 0.5);
        assert!(l.iter().zip(&r).all(|(a, b)| (a - b).abs() < 1e-6));
        let (l, r) = render(ReverbParams { width: 2.0, ..Default::default() }, noise, 0.5);
        let (l1, r1) = render(ReverbParams::default(), noise, 0.5);
        let side = |l: &[f32], r: &[f32]| rms(&l.iter().zip(r).map(|(a, b)| a - b).collect::<Vec<_>>());
        assert!(side(&l, &r) > 1.9 * side(&l1, &r1));
    }
}

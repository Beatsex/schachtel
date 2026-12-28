//! 8-channel Hadamard FDN algorithmic stereo Reverb with input diffusion, pre-delay, damping,
//! model types (FDN presets), wet low/high cut and stereo width.

use super::cut::StereoCut;
use std::f32::consts::TAU;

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

const FDN_LINES: usize = 8;
/// Mutually prime delay lengths at 48 kHz (in samples, ~23..67 ms).
const BASE_DELAYS_48K: [usize; FDN_LINES] = [1103, 1327, 1559, 1811, 2087, 2383, 2749, 3191];
/// Per-line tail-LFO rate factors (decorrelated, so the lines never move in step).
const LFO_RATE_MUL: [f32; FDN_LINES] = [1.0, 0.87, 1.13, 0.79, 1.21, 0.93, 1.07, 0.71];
/// Per-line tail-LFO start phases in turns.
const LFO_PHASE0: [f32; FDN_LINES] = [0.0, 0.37, 0.71, 0.12, 0.55, 0.86, 0.24, 0.63];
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

    /// Read `delay` samples back with 4-point Hermite interpolation (`delay >= 2`, `delay + 3 < len`).
    #[inline]
    fn read_herm(&self, delay: f32) -> f32 {
        let len = self.buf.len();
        let i = delay as usize;
        let f = delay - i as f32;
        // Positions for delays i-1 (newer), i, i+1, i+2 (older), wrapped into the ring.
        let at = |d: usize| {
            let r = self.idx + len - d;
            self.buf[if r >= len { r - len } else { r }]
        };
        let (y0, y1, y2, y3) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * f + c2) * f + c1) * f + y1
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
    /// Per-line model LFO phasors (sin, cos), advanced only while a model is modulated.
    lfo_s: [f32; FDN_LINES],
    lfo_c: [f32; FDN_LINES],
    /// Modulation depth in samples reached at the end of the last block (ramped per sample).
    depth_cur: f32,
    lo_cut: StereoCut,
    hi_cut: StereoCut,
    /// Model the FDN currently runs (a change dips the wet signal first).
    kind: ReverbType,
    /// Wet gain of the model-switch dip (`0..1`).
    kind_gain: f32,
    /// Current per-line FDN delay length in samples (glided per sample on models when Size moves).
    delay_cur: [f32; FDN_LINES],
    /// True right after `new`/`prepare`/`reset`: adopt the requested model and delays at once.
    fresh: bool,
    /// True once audio has been written into the delay lines (cleared on `reset`).
    has_tail: bool,
    /// Set when `process` sees `mix == 0` while `has_tail` is true; clears lines on resume.
    clear_on_resume: bool,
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
            lfo_s: std::array::from_fn(|i| (LFO_PHASE0[i] * TAU).sin()),
            lfo_c: std::array::from_fn(|i| (LFO_PHASE0[i] * TAU).cos()),
            depth_cur: 0.0,
            lo_cut: StereoCut::new(false),
            hi_cut: StereoCut::new(true),
            kind: ReverbType::Classic,
            kind_gain: 1.0,
            delay_cur: [0.0; FDN_LINES],
            fresh: true,
            has_tail: false,
            clear_on_resume: false,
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
        self.lfo_s = std::array::from_fn(|i| (LFO_PHASE0[i] * TAU).sin());
        self.lfo_c = std::array::from_fn(|i| (LFO_PHASE0[i] * TAU).cos());
        self.depth_cur = 0.0;
        self.lo_cut.reset();
        self.hi_cut.reset();
        self.kind_gain = 1.0;
        self.delay_cur = [0.0; FDN_LINES];
        self.fresh = true;
        self.has_tail = false;
        self.clear_on_resume = false;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: ReverbParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            if self.has_tail {
                self.clear_on_resume = true;
            }
            return;
        }
        if self.clear_on_resume {
            self.reset();
        }
        self.has_tail = true;
        let dry = 1.0 - mix;
        let scale = self.sr / 48_000.0;
        let size = p.size.clamp(0.1, 1.0);
        let rt60 = p.decay_s.clamp(0.2, 15.0);
        // Right after prepare/reset (or resuming from Mix 0), adopt the requested model at once
        // so the attack at sample 0 is not faded out and cleared. Mid-tail model changes still
        // fade wet out (~8 ms), clear the lines, switch, then fade back in.
        let mut snap_delays = false;
        if self.fresh {
            self.kind = p.kind;
            self.kind_gain = 1.0;
            self.fresh = false;
            snap_delays = true;
        } else if p.kind != self.kind && self.kind_gain <= 0.0 {
            self.kind = p.kind;
            for d in self.diff_l.iter_mut().chain(self.diff_r.iter_mut()).chain(self.fdn.iter_mut()) {
                d.reset();
            }
            self.lp = [0.0; FDN_LINES];
            snap_delays = true;
        }
        let kind_target = if p.kind == self.kind { 1.0 } else { 0.0 };
        let kind_step = 1.0 / (0.008 * self.sr);
        let kind_ramp = self.kind_gain != kind_target;
        let (dscale, diff_g, mod_depth, mod_hz, damp_mul) = self.kind.voicing();
        // Spin / diffusion scale the model's own amount (0.5 = exactly the model, ×1.0).
        let spin = 2.0 * p.spin.clamp(0.0, 1.0);
        let diff_g = (diff_g * 2.0 * p.diffusion.clamp(0.0, 1.0)).min(0.85);
        // Depth grows with room size (longer lines drift further), 1.0 at the default size.
        let mod_depth = mod_depth * scale * spin * (0.35 + 0.65 * size) / 0.7725;
        // The original voicing reads its two modulated lines at whole samples (kept bit-exact).
        let classic = self.kind == ReverbType::Classic && spin == 1.0;
        let modulated = !classic && mod_depth > 0.0;
        let lp_a = 1.0 - (-TAU * (p.damp_hz * damp_mul).clamp(1000.0, 0.45 * self.sr) / self.sr).exp();
        let pre_s = ((p.predelay_s.clamp(0.0, 0.1) * self.sr) as usize).max(1);

        let mut delays = [0usize; FDN_LINES];
        let mut gains = [0.0f32; FDN_LINES];
        for i in 0..FDN_LINES {
            let d = ((BASE_DELAYS_48K[i] as f32 * scale * dscale * (0.35 + 0.65 * size)) as usize)
                .clamp(16, self.fdn[i].buf.len() - 6 - mod_depth.max(self.depth_cur).ceil() as usize);
            delays[i] = d;
            // Exact RT60 feedback gain per delay line: g = 10^(-3 * d / (rt60 * sr)).
            gains[i] = 10.0f32.powf(-3.0 * d as f32 / (rt60 * self.sr)).min(0.995);
        }
        if snap_delays || classic {
            for (cur, &d) in self.delay_cur.iter_mut().zip(&delays) {
                *cur = d as f32;
            }
        }
        let mut delay_gliding = false;
        if !classic {
            for (cur, &d) in self.delay_cur.iter_mut().zip(&delays) {
                if (d as f32 - *cur).abs() > 1e-3 {
                    delay_gliding = true;
                } else {
                    *cur = d as f32;
                }
            }
        }
        // ~40 ms one-pole glide for Size automation on models (zero cost when Size is static).
        let delay_a = if delay_gliding { 1.0 - (-1.0 / (0.04 * self.sr)).exp() } else { 0.0 };
        let diff_d_l: [usize; 4] = std::array::from_fn(|i| ((DIFF_DELAYS_48K[i] as f32 * scale) as usize).max(8));
        let diff_d_r: [usize; 4] = std::array::from_fn(|i| diff_d_l[i] + 11);
        let lfo_inc = mod_hz / self.sr;
        // Cuts switch on/off with a one-block crossfade.
        let lo_run = self.lo_cut.begin(p.lo_cut_hz > 20.5, p.lo_cut_hz.clamp(20.0, 2000.0), self.sr, l.len());
        let hi_run = self.hi_cut.begin(p.hi_cut_hz < 19_999.0, p.hi_cut_hz.clamp(1000.0, 20_000.0), self.sr, l.len());
        let width = p.width.clamp(0.0, 2.0);
        let wide = width != 1.0;
        // Per-line model LFOs as rotating phasors (no sin per sample), renormalised each block.
        let mut rot = [(0.0f32, 1.0f32); FDN_LINES];
        if modulated {
            for i in 0..FDN_LINES {
                rot[i] = (lfo_inc * LFO_RATE_MUL[i] * TAU).sin_cos();
                let n = (self.lfo_s[i] * self.lfo_s[i] + self.lfo_c[i] * self.lfo_c[i]).sqrt().max(1e-6);
                self.lfo_s[i] /= n;
                self.lfo_c[i] /= n;
            }
        }

        // Depth glides linearly to this block's target so spin/size automation never steps.
        let depth_target = if modulated { mod_depth } else { 0.0 };
        let depth_step = (depth_target - self.depth_cur) / l.len().max(1) as f32;
        let mut depth = self.depth_cur;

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
                // Models: every line moved by its own LFO, Hermite-interpolated (no zipper, no ticks).
                let mut raw = [0.0f32; FDN_LINES];
                if delay_gliding {
                    let mod_active = modulated || depth > 0.0;
                    if mod_active {
                        depth += depth_step;
                    }
                    for i in 0..FDN_LINES {
                        self.delay_cur[i] += delay_a * (delays[i] as f32 - self.delay_cur[i]);
                        let max_d = (self.fdn[i].buf.len() - 4) as f32;
                        let d = if mod_active {
                            let s = self.lfo_s[i];
                            let (rs, rc) = rot[i];
                            self.lfo_s[i] = s * rc + self.lfo_c[i] * rs;
                            self.lfo_c[i] = self.lfo_c[i] * rc - s * rs;
                            (self.delay_cur[i] + s * depth).clamp(8.0, max_d)
                        } else {
                            self.delay_cur[i].clamp(8.0, max_d)
                        };
                        raw[i] = self.fdn[i].read_herm(d);
                    }
                } else if modulated || depth > 0.0 {
                    depth += depth_step;
                    for i in 0..FDN_LINES {
                        let s = self.lfo_s[i];
                        raw[i] = self.fdn[i].read_herm((delays[i] as f32 + s * depth).max(8.0));
                        let (rs, rc) = rot[i];
                        self.lfo_s[i] = s * rc + self.lfo_c[i] * rs;
                        self.lfo_c[i] = self.lfo_c[i] * rc - s * rs;
                    }
                } else {
                    for i in 0..FDN_LINES {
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
                (wl, wr) = self.lo_cut.tick(wl, wr);
            }
            if hi_run {
                (wl, wr) = self.hi_cut.tick(wl, wr);
            }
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
        for v in &mut self.lp {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
        self.depth_cur = depth_target;
        self.lo_cut.end();
        self.hi_cut.end();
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

    /// RMS above ~4 kHz (x minus a one-pole low-pass at 4 kHz).
    fn hf_rms(x: &[f32]) -> f32 {
        let a = 1.0 - (-TAU * 4000.0 / SR).exp();
        let mut lp = 0.0;
        let hi: Vec<f32> = x
            .iter()
            .map(|&v| {
                lp += a * (v - lp);
                v - lp
            })
            .collect();
        rms(&hi)
    }

    #[test]
    fn modulated_tail_adds_no_hf_spikes() {
        // 10 s tail of a 440 Hz sine burst: modulation must not add HF content (ticks) over the
        // unmodulated tail, for every model, with the damping opened up so HF would show.
        for k in 0..6 {
            let base = ReverbParams {
                kind: ReverbType::from_index(k),
                decay_s: 8.0,
                damp_hz: 16_000.0,
                size: 1.0,
                ..Default::default()
            };
            let tone = |t: usize| 0.5 * (TAU * 440.0 * t as f32 / SR).sin();
            let (still, _) = render(ReverbParams { spin: 0.0, ..base }, tone, 10.0);
            let (moving, _) = render(ReverbParams { spin: 1.0, ..base }, tone, 10.0);
            let from = (1.0 * SR) as usize;
            let (a, b) = (hf_rms(&still[from..]), hf_rms(&moving[from..]));
            assert!(b < 1.5 * a + 1e-5, "model {k}: HF {b} vs {a} unmodulated");
            let peak = moving[from..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            let step = moving[from..].windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
            assert!(step < 0.2 * peak.max(1e-6), "model {k}: step {step} vs peak {peak}");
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
    #[allow(dead_code)]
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
    // Hashes depend on the platform's libm (sin/exp/powf), so they are pinned on Linux x86-64 only.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn classic_defaults_render_bit_exact_as_before() {
        // Hashes rendered by the reverb before models existed (commit 144cc26).
        assert_eq!(golden(ReverbParams::default()), 0x7ebb_3d9c_a9e3_0b2a);
        let big =
            ReverbParams { size: 1.0, decay_s: 6.0, damp_hz: 3000.0, predelay_s: 0.05, mix: 0.8, ..Default::default() };
        assert_eq!(golden(big), 0x4afa_d1e2_3a8e_90c4);
    }

    #[test]
    // Hashes depend on the platform's libm (sin/exp/powf), so they are pinned on Linux x86-64 only.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn model_and_cut_path_render_is_pinned() {
        // Pins the model path with both cuts and width on (re-pinned after #119 adopted the
        // initial model on block 0 without fading through Classic).
        let p = ReverbParams {
            kind: ReverbType::Hall,
            spin: 0.8,
            lo_cut_hz: 300.0,
            hi_cut_hz: 6000.0,
            width: 1.4,
            ..Default::default()
        };
        assert_eq!(golden(p), 0xe16a_7ec3_e46e_ad68);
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
                |p, _| p.kind = ReverbType::Plate,
            ),
            ("spin", |p, b| p.spin = if b >= 141 { 0.51 } else { 0.5 }, |p, _| p.spin = 0.5),
            ("low cut on", |p, b| p.lo_cut_hz = if b >= 141 { 21.0 } else { 20.0 }, |_, _| ()),
            ("low cut off", |p, b| p.lo_cut_hz = if b >= 141 { 20.0 } else { 21.0 }, |p, _| p.lo_cut_hz = 21.0),
        ];
        for (name, change, control) in cases {
            let (a, c) = (max_step(change), max_step(control));
            assert!(a < 1.3 * c, "{name}: step {a} vs {c} without the change");
        }
        // Spin jump on a deeply modulated model: depth glides, no step beyond the steady run.
        let jump = max_step(|p, b| {
            p.kind = ReverbType::Swirl;
            p.spin = if b >= 141 { 1.0 } else { 0.0 };
        });
        let steady = max_step(|p, _| {
            p.kind = ReverbType::Swirl;
            p.spin = 1.0;
        });
        assert!(jump < 1.3 * steady, "spin jump: step {jump} vs {steady}");
        // High cut on/off: compare against the filtered run (the cut lowers the tone's steps).
        let on = max_step(|p, b| p.hi_cut_hz = if b >= 141 { 19_000.0 } else { 20_000.0 });
        let off = max_step(|p, b| p.hi_cut_hz = if b >= 141 { 20_000.0 } else { 19_000.0 });
        let c = max_step(|_, _| ());
        assert!(on < 1.3 * c && off < 1.3 * c, "high cut: on {on}, off {off} vs {c}");
    }

    #[test]
    fn non_classic_model_keeps_attack_after_prepare_and_reset() {
        // #119: Plate with pre-delay 0 and a 5 ms burst at sample 0 must not lose its attack to
        // an initial fade/clear from Classic.
        let p = ReverbParams {
            kind: ReverbType::Plate,
            predelay_s: 0.0,
            mix: 1.0,
            spin: 0.0,
            decay_s: 2.0,
            ..Default::default()
        };
        let render_burst = |rv: &mut Reverb| -> Vec<f32> {
            let mut out = Vec::with_capacity(4800);
            for b in 0..150 {
                let mut l = [0.0f32; 32];
                for (i, v) in l.iter_mut().enumerate() {
                    let t = b * 32 + i;
                    *v = if t < 240 { noise(t) } else { 0.0 };
                }
                let mut r = l;
                rv.process(&mut l, &mut r, p);
                out.extend_from_slice(&l);
            }
            out
        };

        // Reference: warmed up on Plate with 20 ms of silence before the burst.
        let mut warmed = Reverb::new(SR);
        for _ in 0..32 {
            let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
            warmed.process(&mut l, &mut r, p);
        }
        let ref_out = render_burst(&mut warmed);
        let ref_rms = rms(&ref_out);
        assert!(ref_rms > 0.01, "reference attack too quiet: {ref_rms}");

        // Fresh after new().
        let mut rv = Reverb::new(SR);
        assert_eq!(render_burst(&mut rv), ref_out, "after new()");

        // After running Classic, then reset().
        let mut cl = [0.5f32; 32];
        let mut cr = cl;
        rv.process(&mut cl, &mut cr, ReverbParams { kind: ReverbType::Classic, mix: 1.0, ..Default::default() });
        rv.reset();
        assert_eq!(render_burst(&mut rv), ref_out, "after reset()");

        // After prepare().
        rv.prepare(SR);
        assert_eq!(render_burst(&mut rv), ref_out, "after prepare()");
    }

    #[test]
    fn size_automation_does_not_click_on_models() {
        // #120: automating Size on non-Classic models glides delay lengths per sample (both with
        // Spin on and with Spin at 0).
        for kind in [ReverbType::Hall, ReverbType::Cavern] {
            for spin in [0.5, 0.0] {
                let steady = max_step(|p, _| {
                    p.kind = kind;
                    p.spin = spin;
                    p.size = 0.4;
                });
                let ramp = max_step(|p, b| {
                    p.kind = kind;
                    p.spin = spin;
                    p.size = if b < 141 { 0.4 } else { (0.4 + 0.002 * (b - 141) as f32).min(1.0) };
                });
                let jump = max_step(|p, b| {
                    p.kind = kind;
                    p.spin = spin;
                    p.size = if b >= 141 { 1.0 } else { 0.4 };
                });
                assert!(ramp < 1.5 * steady, "{kind:?} spin={spin} ramp: {ramp} vs {steady}");
                assert!(jump < 2.5 * steady, "{kind:?} spin={spin} jump: {jump} vs {steady}");
            }
        }
    }

    #[test]
    fn mix_zero_clears_frozen_tail_on_resume() {
        // #121: setting Mix to 0 leaves zero CPU cost while idle and clears the stale tail on the
        // first active block when Mix is raised again.
        let mut rv = Reverb::new(SR);
        let wet = ReverbParams { kind: ReverbType::Hall, decay_s: 8.0, mix: 1.0, ..Default::default() };
        let off = ReverbParams { mix: 0.0, ..wet };

        // Build up a loud tail.
        for b in 0..375 {
            let mut l: [f32; 32] = std::array::from_fn(|i| noise(b * 32 + i));
            let mut r = l;
            rv.process(&mut l, &mut r, wet);
        }

        // Wait at Mix 0: dry input passes through untouched.
        for _ in 0..750 {
            let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
            rv.process(&mut l, &mut r, off);
            assert!(l.iter().chain(&r).all(|&v| v == 0.0));
        }

        // Raise Mix with silent input: the old frozen tail must NOT replay.
        let mut peak = 0.0f32;
        for _ in 0..375 {
            let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
            rv.process(&mut l, &mut r, wet);
            for &v in l.iter().chain(&r) {
                peak = peak.max(v.abs());
            }
        }
        assert_eq!(peak, 0.0, "stale tail replayed after Mix 0 (peak={peak})");

        // A new note after resuming still produces a normal tail.
        let mut new_peak = 0.0f32;
        for b in 0..375 {
            let mut l: [f32; 32] = std::array::from_fn(|i| if b < 64 { noise(b * 32 + i) } else { 0.0 });
            let mut r = l;
            rv.process(&mut l, &mut r, wet);
            if b >= 128 {
                for &v in l.iter().chain(&r) {
                    new_peak = new_peak.max(v.abs());
                }
            }
        }
        assert!(new_peak > 0.01, "reverb did not produce a new tail after resume (peak={new_peak})");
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

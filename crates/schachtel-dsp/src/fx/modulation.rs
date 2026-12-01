//! Modulation FX: Stereo Chorus (4-voice quadrature Hermite delay), Flanger, and 8-stage Phaser.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Cubic Hermite interpolation on a power-of-two ring buffer at fractional delay `delay_samples`.
#[inline]
fn read_hermite(buf: &[f32], write_idx: usize, mask: usize, delay_samples: f32) -> f32 {
    let max_d = (buf.len().saturating_sub(4)) as f32;
    let d = delay_samples.clamp(1.0, max_d);
    let di = d.floor() as usize;
    let frac = d - di as f32;
    let i0 = write_idx.wrapping_sub(di);
    let xm1 = buf[i0.wrapping_add(1) & mask];
    let x0 = buf[i0 & mask];
    let x1 = buf[i0.wrapping_sub(1) & mask];
    let x2 = buf[i0.wrapping_sub(2) & mask];
    let c0 = x0;
    let c1 = 0.5 * (x1 - xm1);
    let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    ((c3 * frac + c2) * frac + c1) * frac + c0
}

// ============================================================================
// Chorus
// ============================================================================

/// Control parameters for [`Chorus`].
#[derive(Clone, Copy, Debug)]
pub struct ChorusParams {
    /// LFO rate in Hz (`0.05..10`).
    pub rate_hz: f32,
    /// Modulation depth (`0..1`).
    pub depth: f32,
    /// Base delay time in milliseconds (`2..30`).
    pub delay_ms: f32,
    /// Feedback (`-0.85..0.85`).
    pub feedback: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for ChorusParams {
    fn default() -> Self {
        Self { rate_hz: 0.8, depth: 0.45, delay_ms: 12.0, feedback: 0.15, mix: 0.5 }
    }
}

/// 4-voice quadrature-LFO stereo Chorus.
pub struct Chorus {
    sr: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    write: usize,
    phase: f32,
    fb_l: f32,
    fb_r: f32,
}

impl Default for Chorus {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Chorus {
    /// Create a new stereo Chorus preallocated for up to 60 ms delay at `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sr: sample_rate.max(1.0),
            buf_l: Vec::new(),
            buf_r: Vec::new(),
            mask: 0,
            write: 0,
            phase: 0.0,
            fb_l: 0.0,
            fb_r: 0.0,
        };
        s.prepare(sample_rate);
        s
    }

    /// Preallocate delay buffers for `sample_rate`.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        let need = ((0.065 * self.sr) as usize).max(256).next_power_of_two();
        self.buf_l.resize(need, 0.0);
        self.buf_r.resize(need, 0.0);
        self.mask = need - 1;
        self.reset();
    }

    /// Clear delay buffers and LFO phase.
    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write = 0;
        self.phase = 0.0;
        self.fb_l = 0.0;
        self.fb_r = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: ChorusParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let inc = p.rate_hz.clamp(0.05, 10.0) / self.sr;
        let base_s = p.delay_ms.clamp(2.0, 30.0) * 0.001 * self.sr;
        let mod_s = p.depth.clamp(0.0, 1.0) * 0.006 * self.sr;
        let fb = p.feedback.clamp(-0.85, 0.85);
        let mask = self.mask;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let w = self.write;
            self.buf_l[w] = in_l + self.fb_l * fb;
            self.buf_r[w] = in_r + self.fb_r * fb;

            let ph = self.phase * TAU;
            let (s0, c0) = ph.sin_cos();
            let d_l1 = base_s + mod_s * s0;
            let d_l2 = base_s - mod_s * s0 * 0.7;
            let d_r1 = base_s + mod_s * c0;
            let d_r2 = base_s - mod_s * c0 * 0.7;

            let wl = 0.5 * (read_hermite(&self.buf_l, w, mask, d_l1) + read_hermite(&self.buf_l, w, mask, d_l2));
            let wr = 0.5 * (read_hermite(&self.buf_r, w, mask, d_r1) + read_hermite(&self.buf_r, w, mask, d_r2));

            self.fb_l = wl;
            self.fb_r = wr;
            self.write = (w + 1) & mask;
            self.phase += inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        if self.fb_l.abs() < 1e-24 {
            self.fb_l = 0.0;
        }
        if self.fb_r.abs() < 1e-24 {
            self.fb_r = 0.0;
        }
    }
}

// ============================================================================
// Flanger
// ============================================================================

/// Control parameters for [`Flanger`].
#[derive(Clone, Copy, Debug)]
pub struct FlangerParams {
    /// LFO rate in Hz (`0.05..10`).
    pub rate_hz: f32,
    /// Modulation depth (`0..1`).
    pub depth: f32,
    /// Feedback (`-0.95..0.95`).
    pub feedback: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for FlangerParams {
    fn default() -> Self {
        Self { rate_hz: 0.4, depth: 0.65, feedback: 0.5, mix: 0.5 }
    }
}

/// Stereo short-delay Flanger with quadrature LFO and bipolar feedback.
pub struct Flanger {
    sr: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    write: usize,
    phase: f32,
    fb_l: f32,
    fb_r: f32,
}

impl Default for Flanger {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Flanger {
    /// Create a new stereo Flanger at `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sr: sample_rate.max(1.0),
            buf_l: Vec::new(),
            buf_r: Vec::new(),
            mask: 0,
            write: 0,
            phase: 0.0,
            fb_l: 0.0,
            fb_r: 0.0,
        };
        s.prepare(sample_rate);
        s
    }

    /// Preallocate delay buffers for `sample_rate`.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        let need = ((0.025 * self.sr) as usize).max(128).next_power_of_two();
        self.buf_l.resize(need, 0.0);
        self.buf_r.resize(need, 0.0);
        self.mask = need - 1;
        self.reset();
    }

    /// Clear delay lines and LFO phase.
    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write = 0;
        self.phase = 0.0;
        self.fb_l = 0.0;
        self.fb_r = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: FlangerParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let inc = p.rate_hz.clamp(0.05, 10.0) / self.sr;
        let min_d = 0.0003 * self.sr; // 0.3 ms
        let span_d = p.depth.clamp(0.0, 1.0) * 0.008 * self.sr; // up to 8.3 ms
        let fb = p.feedback.clamp(-0.95, 0.95);
        let mask = self.mask;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let w = self.write;
            self.buf_l[w] = (in_l + self.fb_l * fb).clamp(-4.0, 4.0);
            self.buf_r[w] = (in_r + self.fb_r * fb).clamp(-4.0, 4.0);

            let ph = self.phase * TAU;
            let d_l = min_d + span_d * (0.5 + 0.5 * ph.sin());
            let d_r = min_d + span_d * (0.5 + 0.5 * (ph + FRAC_PI_2).sin());

            let wl = read_hermite(&self.buf_l, w, mask, d_l);
            let wr = read_hermite(&self.buf_r, w, mask, d_r);

            self.fb_l = wl;
            self.fb_r = wr;
            self.write = (w + 1) & mask;
            self.phase += inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        if self.fb_l.abs() < 1e-24 {
            self.fb_l = 0.0;
        }
        if self.fb_r.abs() < 1e-24 {
            self.fb_r = 0.0;
        }
    }
}

// ============================================================================
// Phaser
// ============================================================================

/// Control parameters for [`Phaser`].
#[derive(Clone, Copy, Debug)]
pub struct PhaserParams {
    /// LFO rate in Hz (`0.05..10`).
    pub rate_hz: f32,
    /// Sweep depth (`0..1`).
    pub depth: f32,
    /// Center notch frequency in Hz (`100..6000`).
    pub center_hz: f32,
    /// Feedback (`-0.9..0.9`).
    pub feedback: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for PhaserParams {
    fn default() -> Self {
        Self { rate_hz: 0.5, depth: 0.7, center_hz: 900.0, feedback: 0.5, mix: 0.5 }
    }
}

const PHASER_STAGES: usize = 8;

/// Stereo 8-stage allpass Phaser with quadrature LFO sweep and feedback.
#[derive(Clone, Copy, Debug)]
pub struct Phaser {
    sr: f32,
    ap_l: [f32; PHASER_STAGES],
    ap_r: [f32; PHASER_STAGES],
    fb_l: f32,
    fb_r: f32,
    phase: f32,
}

impl Default for Phaser {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Phaser {
    /// Create a new 8-stage stereo Phaser at `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0),
            ap_l: [0.0; PHASER_STAGES],
            ap_r: [0.0; PHASER_STAGES],
            fb_l: 0.0,
            fb_r: 0.0,
            phase: 0.0,
        }
    }

    /// Update sample rate and clear states.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Clear allpass states and LFO phase.
    pub fn reset(&mut self) {
        self.ap_l = [0.0; PHASER_STAGES];
        self.ap_r = [0.0; PHASER_STAGES];
        self.fb_l = 0.0;
        self.fb_r = 0.0;
        self.phase = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: PhaserParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let inc = p.rate_hz.clamp(0.05, 10.0) / self.sr;
        let center = p.center_hz.clamp(100.0, 6000.0);
        let depth = p.depth.clamp(0.0, 1.0) * 2.2; // ±2.2 octaves
        let fb = p.feedback.clamp(-0.9, 0.9);
        let max_fc = 0.42 * self.sr;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let ph = self.phase * TAU;
            let fc_l = (center * 2.0f32.powf(depth * ph.sin())).clamp(40.0, max_fc);
            let fc_r = (center * 2.0f32.powf(depth * (ph + FRAC_PI_2).sin())).clamp(40.0, max_fc);
            let t_l = (PI * fc_l / self.sr).tan();
            let t_r = (PI * fc_r / self.sr).tan();
            let a_l = (t_l - 1.0) / (t_l + 1.0);
            let a_r = (t_r - 1.0) / (t_r + 1.0);

            let (in_l, in_r) = (*sl, *sr_s);
            let mut yl = (in_l + self.fb_l * fb).clamp(-4.0, 4.0);
            let mut yr = (in_r + self.fb_r * fb).clamp(-4.0, 4.0);

            for st in &mut self.ap_l {
                let y = a_l * yl + *st;
                *st = yl - a_l * y;
                yl = y;
            }
            for st in &mut self.ap_r {
                let y = a_r * yr + *st;
                *st = yr - a_r * y;
                yr = y;
            }
            self.fb_l = yl;
            self.fb_r = yr;
            self.phase += inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            *sl = dry * in_l + mix * yl;
            *sr_s = dry * in_r + mix * yr;
        }
        for v in self.ap_l.iter_mut().chain(self.ap_r.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

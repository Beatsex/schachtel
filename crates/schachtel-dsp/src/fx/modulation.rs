//! Modulation FX: Stereo Chorus (4-voice quadrature Hermite delay), Flanger, and 8-stage Phaser.

use std::f32::consts::{PI, TAU};

use crate::lfo::{NUM_SYNC_DIVS, SYNC_DIV_BEATS};

/// LFO increment in cycles per sample. Free: `rate_hz` clamped to `0.05..10` Hz. Synced: one cycle
/// per division (`div_idx` into [`SYNC_DIV_BEATS`]) at `bpm` (20..300; unknown or ≤ 0 → 120),
/// clamped to `0.01..max_sync_hz` (delay-based modules keep 10 Hz so the sweep never reads backwards).
#[inline]
fn lfo_inc(rate_hz: f32, sync: bool, div_idx: usize, bpm: f32, sr: f32, max_sync_hz: f32) -> f32 {
    if sync {
        let beats = SYNC_DIV_BEATS[div_idx.min(NUM_SYNC_DIVS - 1)] as f32;
        let bpm = if bpm.is_finite() && bpm > 0.0 { bpm.clamp(20.0, 300.0) } else { 120.0 };
        (bpm / 60.0 / beats).clamp(0.01, max_sync_hz) / sr
    } else {
        rate_hz.clamp(0.05, 10.0) / sr
    }
}

/// Right-channel LFO phase offset in radians for `deg` (clamped to `0..180`).
/// 90° gives exactly `FRAC_PI_2` (quadrature, the voicing before the offset was adjustable).
#[inline]
fn stereo_offset(deg: f32) -> f32 {
    deg.clamp(0.0, 180.0) / 180.0 * PI
}

/// Two cascaded TPT one-pole stages (12 dB/oct) split into lowpass and highpass states.
#[derive(Clone, Copy, Default)]
struct PostFilter {
    lp: [f32; 2],
    hp: [f32; 2],
}

impl PostFilter {
    /// Reset the lowpass state (used while the lowpass is off).
    #[inline]
    fn clear_lp(&mut self) {
        self.lp = [0.0; 2];
    }

    /// Reset the highpass state (used while the highpass is off).
    #[inline]
    fn clear_hp(&mut self) {
        self.hp = [0.0; 2];
    }

    /// One sample through the optional LP then HP; `g_*` = `g / (1 + g)` with `g = tan(pi fc / sr)`.
    #[inline]
    fn tick(&mut self, x: f32, lp: Option<f32>, hp: Option<f32>) -> f32 {
        let mut y = x;
        if let Some(gg) = lp {
            for s in &mut self.lp {
                let v = (y - *s) * gg;
                let low = v + *s;
                *s = low + v;
                y = low;
            }
        }
        if let Some(gg) = hp {
            for s in &mut self.hp {
                let v = (y - *s) * gg;
                let low = v + *s;
                *s = low + v;
                y -= low;
            }
        }
        y
    }
}

/// `g / (1 + g)` one-pole coefficient for cutoff `fc` at `sr`.
#[inline]
fn onepole_coeff(fc: f32, sr: f32) -> f32 {
    let g = (PI * fc.clamp(10.0, 0.45 * sr) / sr).tan();
    g / (1.0 + g)
}

/// Cubic Hermite interpolation on a power-of-two ring buffer at fractional delay `delay_samples`.
#[inline]
pub(crate) fn read_hermite(buf: &[f32], write_idx: usize, mask: usize, delay_samples: f32) -> f32 {
    let max_d = (buf.len().saturating_sub(4)) as f32;
    let d = delay_samples.clamp(1.0, max_d);
    // Truncation = floor here (d >= 1) and avoids a `floorf` call on baseline x86-64.
    let di = d as usize;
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
    /// Lock the LFO to the tempo: one cycle per `div_idx` instead of `rate_hz`.
    pub sync: bool,
    /// Sync division, index into [`SYNC_DIV_BEATS`] (`0..15`).
    pub div_idx: usize,
    /// Host tempo in BPM used when `sync` is on (`20..300`).
    pub bpm: f32,
    /// Base delay of the second voice pair in ms; below 2 it is off and both pairs use `delay_ms`.
    pub delay2_ms: f32,
    /// Post lowpass on the wet signal in Hz (`200..20000`); 20000 or more = off.
    pub lpf_hz: f32,
    /// Post highpass on the wet signal in Hz (`20..2000`); 20 or less = off.
    pub hpf_hz: f32,
}

impl Default for ChorusParams {
    fn default() -> Self {
        Self {
            rate_hz: 0.8,
            depth: 0.45,
            delay_ms: 12.0,
            feedback: 0.15,
            mix: 0.5,
            sync: false,
            div_idx: 8,
            bpm: 120.0,
            delay2_ms: 0.0,
            lpf_hz: 20_000.0,
            hpf_hz: 20.0,
        }
    }
}

/// 4-voice quadrature-LFO stereo Chorus.
pub struct Chorus {
    sr: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    write: usize,
    /// LFO phase in cycles (f64: slow synced rates must not drift against the grid).
    phase: f64,
    fb_l: f32,
    fb_r: f32,
    post: [PostFilter; 2],
    /// Smoothed second-tap base delay in samples (negative = not yet initialised).
    base2_cur: f32,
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
            post: [PostFilter::default(); 2],
            base2_cur: -1.0,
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
        self.post = [PostFilter::default(); 2];
        self.base2_cur = -1.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: ChorusParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let inc = lfo_inc(p.rate_hz, p.sync, p.div_idx, p.bpm, self.sr, 10.0);
        let base_s = p.delay_ms.clamp(2.0, 30.0) * 0.001 * self.sr;
        // Delay 2 below 2 ms means "off": the second tap follows the first. The base is slewed (~30 ms)
        // so crossing that threshold or sweeping the knob never steps the delay.
        let base2_tgt = if p.delay2_ms >= 2.0 { p.delay2_ms.clamp(2.0, 30.0) * 0.001 * self.sr } else { base_s };
        if self.base2_cur < 0.0 {
            self.base2_cur = base2_tgt;
        }
        let slew = 1.0 - (-1.0 / (0.03 * self.sr)).exp();
        let lp = (p.lpf_hz < 19_999.0).then(|| onepole_coeff(p.lpf_hz.max(200.0), self.sr));
        let hp = (p.hpf_hz > 20.5).then(|| onepole_coeff(p.hpf_hz, self.sr));
        if lp.is_none() {
            self.post.iter_mut().for_each(PostFilter::clear_lp);
        }
        if hp.is_none() {
            self.post.iter_mut().for_each(PostFilter::clear_hp);
        }
        let mod_s = p.depth.clamp(0.0, 1.0) * 0.006 * self.sr;
        let fb = p.feedback.clamp(-0.85, 0.85);
        let mask = self.mask;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let w = self.write;
            self.buf_l[w] = in_l + self.fb_l * fb;
            self.buf_r[w] = in_r + self.fb_r * fb;

            let ph = self.phase as f32 * TAU;
            let (s0, c0) = ph.sin_cos();
            let d_l1 = base_s + mod_s * s0;
            if self.base2_cur != base2_tgt {
                self.base2_cur += (base2_tgt - self.base2_cur) * slew;
                if (base2_tgt - self.base2_cur).abs() < 1e-3 {
                    self.base2_cur = base2_tgt;
                }
            }
            let base2_s = self.base2_cur;
            let d_l2 = base2_s - mod_s * s0 * 0.7;
            let d_r1 = base_s + mod_s * c0;
            let d_r2 = base2_s - mod_s * c0 * 0.7;

            let wl = 0.5 * (read_hermite(&self.buf_l, w, mask, d_l1) + read_hermite(&self.buf_l, w, mask, d_l2));
            let wr = 0.5 * (read_hermite(&self.buf_r, w, mask, d_r1) + read_hermite(&self.buf_r, w, mask, d_r2));

            self.fb_l = wl;
            self.fb_r = wr;
            self.write = (w + 1) & mask;
            self.phase += inc as f64;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            let (wl, wr) = if lp.is_some() || hp.is_some() {
                (self.post[0].tick(wl, lp, hp), self.post[1].tick(wr, lp, hp))
            } else {
                (wl, wr)
            };
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        if self.fb_l.abs() < 1e-24 {
            self.fb_l = 0.0;
        }
        if self.fb_r.abs() < 1e-24 {
            self.fb_r = 0.0;
        }
        for f in &mut self.post {
            for v in f.lp.iter_mut().chain(f.hp.iter_mut()) {
                if v.abs() < 1e-24 {
                    *v = 0.0;
                }
            }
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
    /// Lock the LFO to the tempo: one cycle per `div_idx` instead of `rate_hz`.
    pub sync: bool,
    /// Sync division, index into [`SYNC_DIV_BEATS`] (`0..15`).
    pub div_idx: usize,
    /// Host tempo in BPM used when `sync` is on (`20..300`).
    pub bpm: f32,
    /// Right-channel LFO phase offset in degrees (`0..180`; 90 = quadrature).
    pub stereo_deg: f32,
}

impl Default for FlangerParams {
    fn default() -> Self {
        Self {
            rate_hz: 0.4,
            depth: 0.65,
            feedback: 0.5,
            mix: 0.5,
            sync: false,
            div_idx: 8,
            bpm: 120.0,
            stereo_deg: 90.0,
        }
    }
}

/// Stereo short-delay Flanger with quadrature LFO and bipolar feedback.
pub struct Flanger {
    sr: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    write: usize,
    /// LFO phase in cycles (f64: slow synced rates must not drift against the grid).
    phase: f64,
    fb_l: f32,
    fb_r: f32,
    /// Stereo offset (radians) at the end of the previous block (NaN = not yet initialised).
    off_cur: f32,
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
            off_cur: f32::NAN,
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
        self.off_cur = f32::NAN;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: FlangerParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let inc = lfo_inc(p.rate_hz, p.sync, p.div_idx, p.bpm, self.sr, 10.0);
        let off = stereo_offset(p.stereo_deg);
        if self.off_cur.is_nan() {
            self.off_cur = off;
        }
        // Ramp the stereo offset across the block; an unchanged offset has a zero step (exact constant).
        let off_step = (off - self.off_cur) / l.len().max(1) as f32;
        let min_d = 0.0003 * self.sr; // 0.3 ms
        let span_d = p.depth.clamp(0.0, 1.0) * 0.008 * self.sr; // up to 8.3 ms
        let fb = p.feedback.clamp(-0.95, 0.95);
        let mask = self.mask;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let w = self.write;
            self.buf_l[w] = (in_l + self.fb_l * fb).clamp(-4.0, 4.0);
            self.buf_r[w] = (in_r + self.fb_r * fb).clamp(-4.0, 4.0);

            let ph = self.phase as f32 * TAU;
            let d_l = min_d + span_d * (0.5 + 0.5 * ph.sin());
            let d_r = min_d + span_d * (0.5 + 0.5 * (ph + self.off_cur).sin());
            self.off_cur += off_step;

            let wl = read_hermite(&self.buf_l, w, mask, d_l);
            let wr = read_hermite(&self.buf_r, w, mask, d_r);

            self.fb_l = wl;
            self.fb_r = wr;
            self.write = (w + 1) & mask;
            self.phase += inc as f64;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        self.off_cur = off;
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
    /// Lock the LFO to the tempo: one cycle per `div_idx` instead of `rate_hz`.
    pub sync: bool,
    /// Sync division, index into [`SYNC_DIV_BEATS`] (`0..15`).
    pub div_idx: usize,
    /// Host tempo in BPM used when `sync` is on (`20..300`).
    pub bpm: f32,
    /// Right-channel LFO phase offset in degrees (`0..180`; 90 = quadrature).
    pub stereo_deg: f32,
    /// Allpass stage count (`2..12`, clamped; 8 = original voicing).
    pub poles: usize,
    /// Stage spread (`0..1`): stage notch frequencies fan out over up to 4 octaves; 0 = all stages equal.
    pub depth2: f32,
}

impl Default for PhaserParams {
    fn default() -> Self {
        Self {
            rate_hz: 0.5,
            depth: 0.7,
            center_hz: 900.0,
            feedback: 0.5,
            mix: 0.5,
            sync: false,
            div_idx: 8,
            bpm: 120.0,
            stereo_deg: 90.0,
            poles: 8,
            depth2: 0.0,
        }
    }
}

/// Most allpass stages a [`Phaser`] can run.
const PHASER_STAGES: usize = 12;
/// Samples between stage-coefficient updates when `depth2` fans the stages out.
const PHASER_BLOCK: usize = 8;

/// Allpass coefficient for notch frequency `fc` (Hz, clamped to `40..max_fc`).
#[inline]
fn allpass_coeff(fc: f32, sr: f32, max_fc: f32) -> f32 {
    let t = (PI * fc.clamp(40.0, max_fc) / sr).tan();
    (t - 1.0) / (t + 1.0)
}

/// Stereo 2..12-stage allpass Phaser with quadrature LFO sweep and feedback.
#[derive(Clone, Copy, Debug)]
pub struct Phaser {
    sr: f32,
    ap_l: [f32; PHASER_STAGES],
    ap_r: [f32; PHASER_STAGES],
    fb_l: f32,
    fb_r: f32,
    /// LFO phase in cycles (f64: slow synced rates must not drift against the grid).
    phase: f64,
    /// Stereo offset (radians) at the end of the previous block (NaN = not yet initialised).
    off_cur: f32,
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
            off_cur: f32::NAN,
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
        self.off_cur = f32::NAN;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: PhaserParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let inc = lfo_inc(p.rate_hz, p.sync, p.div_idx, p.bpm, self.sr, 40.0);
        let center = p.center_hz.clamp(100.0, 6000.0);
        let depth = p.depth.clamp(0.0, 1.0) * 2.2; // ±2.2 octaves
        let fb = p.feedback.clamp(-0.9, 0.9);
        let max_fc = 0.42 * self.sr;
        let n = p.poles.clamp(2, PHASER_STAGES);
        let off = stereo_offset(p.stereo_deg);
        if self.off_cur.is_nan() {
            self.off_cur = off;
        }
        let off_step = (off - self.off_cur) / l.len().max(1) as f32;
        let spread = p.depth2 > 1e-4;
        let spread_oct = p.depth2.clamp(0.0, 1.0) * 4.0;
        self.ap_l[n..].fill(0.0);
        self.ap_r[n..].fill(0.0);
        // Per-stage coefficients; without spread only entry 0 is used and it is recomputed every sample.
        let mut a_l = [0.0f32; PHASER_STAGES];
        let mut a_r = [0.0f32; PHASER_STAGES];
        let mut da_l = [0.0f32; PHASER_STAGES];
        let mut da_r = [0.0f32; PHASER_STAGES];
        let spread_coeffs = |sw: f32, a: &mut [f32; PHASER_STAGES], sr: f32| {
            // Stages are spread symmetrically around the swept center.
            for (k, ak) in a[..n].iter_mut().enumerate() {
                let oct = spread_oct * (k as f32 / (n - 1) as f32 - 0.5);
                *ak = allpass_coeff(center * 2.0f32.powf(sw + oct), sr, max_fc);
            }
        };

        for (i, (sl, sr_s)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
            let ph = self.phase as f32 * TAU;
            let off_i = self.off_cur;
            if !spread {
                a_l[0] = allpass_coeff(center * 2.0f32.powf(depth * ph.sin()), self.sr, max_fc);
                a_r[0] = allpass_coeff(center * 2.0f32.powf(depth * (ph + off_i).sin()), self.sr, max_fc);
            } else if i % PHASER_BLOCK == 0 {
                // Control rate: coefficients at this sample, then a per-sample ramp to the values
                // one update interval ahead (no staircase).
                let ahead = PHASER_BLOCK as f32;
                let ph_end = (self.phase + inc as f64 * PHASER_BLOCK as f64) as f32 * TAU;
                let off_end = off_i + off_step * ahead;
                let mut t_l = [0.0f32; PHASER_STAGES];
                let mut t_r = [0.0f32; PHASER_STAGES];
                spread_coeffs(depth * ph.sin(), &mut a_l, self.sr);
                spread_coeffs(depth * (ph + off_i).sin(), &mut a_r, self.sr);
                spread_coeffs(depth * ph_end.sin(), &mut t_l, self.sr);
                spread_coeffs(depth * (ph_end + off_end).sin(), &mut t_r, self.sr);
                for k in 0..n {
                    da_l[k] = (t_l[k] - a_l[k]) / ahead;
                    da_r[k] = (t_r[k] - a_r[k]) / ahead;
                }
            }
            self.off_cur += off_step;

            let (in_l, in_r) = (*sl, *sr_s);
            let mut yl = (in_l + self.fb_l * fb).clamp(-4.0, 4.0);
            let mut yr = (in_r + self.fb_r * fb).clamp(-4.0, 4.0);

            for (k, st) in self.ap_l[..n].iter_mut().enumerate() {
                let a = a_l[if spread { k } else { 0 }];
                let y = a * yl + *st;
                *st = yl - a * y;
                yl = y;
            }
            for (k, st) in self.ap_r[..n].iter_mut().enumerate() {
                let a = a_r[if spread { k } else { 0 }];
                let y = a * yr + *st;
                *st = yr - a * y;
                yr = y;
            }
            self.fb_l = yl;
            self.fb_r = yr;
            if spread {
                for k in 0..n {
                    a_l[k] += da_l[k];
                    a_r[k] += da_r[k];
                }
            }
            self.phase += inc as f64;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            *sl = dry * in_l + mix * yl;
            *sr_s = dry * in_r + mix * yr;
        }
        self.off_cur = off;
        for v in self.ap_l.iter_mut().chain(self.ap_r.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    /// Distance of an LFO phase (cycles) from the nearest whole cycle.
    fn off_cycle(phase: f64) -> f64 {
        phase.min(1.0 - phase)
    }

    #[test]
    fn synced_lfo_period_matches_the_division() {
        // 1/4 at 120 BPM = 0.5 s per cycle: 24000 samples bring the phase back to a whole cycle,
        // while a quarter of that (a quarter cycle) does not.
        let n = 24_000;
        let silence = vec![0.0f32; n];
        let (mut l, mut r) = (silence.clone(), silence.clone());
        let mut c = Chorus::new(SR);
        let p = ChorusParams { sync: true, div_idx: 8, bpm: 120.0, rate_hz: 7.0, ..Default::default() };
        c.process(&mut l, &mut r, p);
        assert!(off_cycle(c.phase) < 2e-3, "chorus phase {}", c.phase);
        let mut f = Flanger::new(SR);
        f.process(&mut l, &mut r, FlangerParams { sync: true, div_idx: 8, bpm: 120.0, ..Default::default() });
        assert!(off_cycle(f.phase) < 2e-3, "flanger phase {}", f.phase);
        let mut ph = Phaser::new(SR);
        ph.process(&mut l, &mut r, PhaserParams { sync: true, div_idx: 8, bpm: 120.0, ..Default::default() });
        assert!(off_cycle(ph.phase) < 2e-3, "phaser phase {}", ph.phase);
        // Half the time at half the tempo (60 BPM, 1/4 = 1 s per cycle): a quarter cycle.
        let mut c = Chorus::new(SR);
        c.process(&mut l[..n / 2], &mut r[..n / 2], ChorusParams { sync: true, div_idx: 8, bpm: 60.0, ..p });
        assert!((c.phase - 0.25).abs() < 2e-3, "60 BPM chorus phase {}", c.phase);
        // 1 bar at 120 BPM = 2 s; the 8-bar end of the list and 1/32 stay inside the clamp.
        assert!((lfo_inc(1.0, true, 11, 120.0, SR, 40.0) * SR - 0.5).abs() < 1e-5);
        assert!(lfo_inc(1.0, true, 14, 20.0, SR, 40.0) * SR >= 0.01);
        assert!(lfo_inc(1.0, true, 0, 300.0, SR, 40.0) * SR <= 40.0);
        assert!(lfo_inc(1.0, true, 0, 300.0, SR, 10.0) * SR <= 10.0);
        assert!((lfo_inc(1.0, true, 11, 0.0, SR, 40.0) * SR - 0.5).abs() < 1e-5, "0 BPM falls back to 120");
    }

    #[test]
    fn sync_off_ignores_division_and_tempo() {
        let input: Vec<f32> = (0..2048).map(|i| ((i as f32) * 0.05).sin() * 0.5).collect();
        let run = |p: ChorusParams, fp: FlangerParams, pp: PhaserParams| {
            let (mut l, mut r) = (input.clone(), input.clone());
            Chorus::new(SR).process(&mut l, &mut r, p);
            let (mut fl, mut fr) = (input.clone(), input.clone());
            Flanger::new(SR).process(&mut fl, &mut fr, fp);
            let (mut pl, mut pr) = (input.clone(), input.clone());
            Phaser::new(SR).process(&mut pl, &mut pr, pp);
            (l, r, fl, fr, pl, pr)
        };
        let base = run(ChorusParams::default(), FlangerParams::default(), PhaserParams::default());
        let other = run(
            ChorusParams { div_idx: 2, bpm: 200.0, ..Default::default() },
            FlangerParams { div_idx: 2, bpm: 200.0, ..Default::default() },
            PhaserParams { div_idx: 2, bpm: 200.0, ..Default::default() },
        );
        assert_eq!(base, other);
    }

    fn noise(n: usize) -> Vec<f32> {
        let mut x = 12345u32;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 8) as f32 / 8_388_608.0 - 1.0
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn stereo_offset_90_is_exact_quadrature() {
        assert_eq!(stereo_offset(90.0), std::f32::consts::FRAC_PI_2);
        assert_eq!(stereo_offset(-5.0), 0.0);
        assert_eq!(stereo_offset(500.0), PI);
    }

    #[test]
    fn stereo_zero_makes_flanger_and_phaser_mono() {
        let input = noise(4096);
        let (mut l, mut r) = (input.clone(), input.clone());
        Flanger::new(SR).process(&mut l, &mut r, FlangerParams { stereo_deg: 0.0, ..Default::default() });
        assert_eq!(l, r);
        let (mut l, mut r) = (input.clone(), input.clone());
        Phaser::new(SR).process(&mut l, &mut r, PhaserParams { stereo_deg: 0.0, ..Default::default() });
        assert_eq!(l, r);
        let (mut l, mut r) = (input.clone(), input.clone());
        Flanger::new(SR).process(&mut l, &mut r, FlangerParams::default());
        assert_ne!(l, r, "default 90 degrees decorrelates the channels");
    }

    #[test]
    fn defaults_keep_the_original_voicing() {
        // The new params' defaults must be the old fixed behaviour: explicit defaults equal Default,
        // the quadrature offset is bit-exact, 8 poles with no spread run the per-sample path, and
        // the second chorus delay and post filters are off.
        let input = noise(4096);
        let run_p = |p: PhaserParams| {
            let (mut l, mut r) = (input.clone(), input.clone());
            Phaser::new(SR).process(&mut l, &mut r, p);
            (l, r)
        };
        assert_eq!(
            run_p(PhaserParams::default()),
            run_p(PhaserParams { poles: 8, depth2: 0.0, stereo_deg: 90.0, ..Default::default() })
        );
        let run_c = |p: ChorusParams| {
            let (mut l, mut r) = (input.clone(), input.clone());
            Chorus::new(SR).process(&mut l, &mut r, p);
            (l, r)
        };
        let base = run_c(ChorusParams::default());
        assert_eq!(base, run_c(ChorusParams { delay2_ms: 1.9, lpf_hz: 20_000.0, hpf_hz: 20.0, ..Default::default() }));
        assert_ne!(base, run_c(ChorusParams { delay2_ms: 20.0, ..Default::default() }));
    }

    /// Response of a phaser at full mix to a sine at `hz`, as RMS out / RMS in.
    fn phaser_gain(p: PhaserParams, hz: f32) -> f32 {
        let n = 8192;
        let x: Vec<f32> = (0..n).map(|i| (TAU * hz * i as f32 / SR).sin() * 0.5).collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        Phaser::new(SR).process(&mut l, &mut r, p);
        rms(&l[n / 2..]) / rms(&x[n / 2..])
    }

    #[test]
    fn poles_change_the_notch_count() {
        // Static allpass cascade (depth 0, no feedback), mix 0.5: the output is the dry/allpass
        // average, so each notch (phase = 180 degrees) is a deep dip. Count dips over frequency.
        let dips = |poles: usize| {
            let p = PhaserParams { depth: 0.0, feedback: 0.0, poles, center_hz: 900.0, ..Default::default() };
            let g: Vec<f32> = (1..120).map(|i| phaser_gain(p, 100.0 * i as f32)).collect();
            (1..g.len() - 1).filter(|&i| g[i] < 0.3 && g[i] <= g[i - 1] && g[i] <= g[i + 1]).count()
        };
        let (d2, d4, d8) = (dips(2), dips(4), dips(8));
        assert!(d2 <= d4 && d4 < d8, "notches 2:{d2} 4:{d4} 8:{d8}");
        assert!(d8 > d2);
    }

    #[test]
    fn depth2_spreads_the_stages() {
        let base = PhaserParams { depth: 0.0, feedback: 0.0, ..Default::default() };
        let spread = PhaserParams { depth2: 1.0, ..base };
        let a: Vec<f32> = (1..60).map(|i| phaser_gain(base, 150.0 * i as f32)).collect();
        let b: Vec<f32> = (1..60).map(|i| phaser_gain(spread, 150.0 * i as f32)).collect();
        assert!(a.iter().zip(&b).any(|(x, y)| (x - y).abs() > 0.05), "spread changes the response");
        assert!(b.iter().all(|v| v.is_finite() && *v < 1.5));
    }

    #[test]
    fn chorus_post_filters_attenuate() {
        let n = 16_384;
        let gain = |hz: f32, lpf: f32, hpf: f32| {
            let x: Vec<f32> = (0..n).map(|i| (TAU * hz * i as f32 / SR).sin() * 0.5).collect();
            let (mut l, mut r) = (x.clone(), x.clone());
            let p =
                ChorusParams { mix: 1.0, depth: 0.0, feedback: 0.0, lpf_hz: lpf, hpf_hz: hpf, ..Default::default() };
            Chorus::new(SR).process(&mut l, &mut r, p);
            rms(&l[n / 2..]) / rms(&x[n / 2..])
        };
        let open = gain(8000.0, 20_000.0, 20.0);
        assert!((open - 1.0).abs() < 0.05);
        assert!(gain(8000.0, 1000.0, 20.0) < 0.1 * open, "lowpass cuts highs");
        assert!(
            gain(1000.0, 1000.0, 20.0) > 0.3 && gain(1000.0, 1000.0, 20.0) < 0.8,
            "about -6 dB at the corner of two cascaded poles"
        );
        assert!(gain(100.0, 20_000.0, 1000.0) < 0.1 * open, "highpass cuts lows");
        assert!(gain(8000.0, 20_000.0, 1000.0) > 0.9 * open, "highpass passes highs");
    }

    #[test]
    fn parameter_jumps_stay_finite() {
        let input = noise(512);
        let mut c = Chorus::new(SR);
        let mut f = Flanger::new(SR);
        let mut ph = Phaser::new(SR);
        for k in 0..200 {
            let x = (k * 37 % 100) as f32 / 100.0;
            let (mut l, mut r) = (input.clone(), input.clone());
            c.process(
                &mut l,
                &mut r,
                ChorusParams {
                    delay2_ms: x * 40.0,
                    lpf_hz: 100.0 + x * 30_000.0,
                    hpf_hz: x * 3000.0,
                    feedback: 0.85,
                    mix: 1.0,
                    ..Default::default()
                },
            );
            f.process(&mut l, &mut r, FlangerParams { stereo_deg: x * 200.0, feedback: 0.95, ..Default::default() });
            ph.process(
                &mut l,
                &mut r,
                PhaserParams {
                    poles: (k % 14) as usize,
                    depth2: x,
                    stereo_deg: x * 180.0,
                    feedback: 0.9,
                    depth: 1.0,
                    ..Default::default()
                },
            );
            assert!(l.iter().chain(r.iter()).all(|v| v.is_finite() && v.abs() < 1e3), "iteration {k}");
        }
    }

    fn sine(n: usize, hz: f32, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (TAU * hz * i as f32 / SR).sin()).collect()
    }

    fn max_step(x: &[f32], skip: usize) -> f32 {
        x[skip..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn chorus_delay2_sweep_across_threshold_has_no_jump() {
        let n = 96_000;
        let input = sine(n, 200.0, 0.5);
        let (mut l, mut r) = (input.clone(), input.clone());
        let mut c = Chorus::new(SR);
        let blocks = n / 64;
        for b in 0..blocks {
            let d2 = 1.9 + 0.2 * b as f32 / blocks as f32;
            let p = ChorusParams { depth: 0.0, feedback: 0.0, delay2_ms: d2, ..Default::default() };
            let s = b * 64;
            c.process(&mut l[s..s + 64], &mut r[s..s + 64], p);
        }
        // Normal slope of a 0.5-amplitude 200 Hz sine is about 0.013 per sample.
        assert!(max_step(&l, 2000) < 0.03, "chorus step {}", max_step(&l, 2000));
        assert!(max_step(&r, 2000) < 0.03);
    }

    #[test]
    fn flanger_stereo_jump_has_no_step() {
        let n = 512 * 180;
        let input = sine(n, 200.0, 0.5);
        let (mut l, mut r) = (input.clone(), input.clone());
        let mut f = Flanger::new(SR);
        for b in 0..n / 512 {
            let deg = if b % 2 == 0 { 0.0 } else { 180.0 };
            let p = FlangerParams { depth: 0.1, feedback: 0.0, stereo_deg: deg, ..Default::default() };
            let s = b * 512;
            f.process(&mut l[s..s + 512], &mut r[s..s + 512], p);
        }
        assert!(max_step(&r, 2000) < 0.03, "flanger step {}", max_step(&r, 2000));
        assert!(max_step(&l, 2000) < 0.03);
    }

    #[test]
    fn phaser_depth2_has_no_eight_sample_steps() {
        let n = 48_000;
        let input = sine(n, 300.0, 0.5);
        let (mut l, mut r) = (input.clone(), input.clone());
        let mut p = Phaser::new(SR);
        let prm = PhaserParams { rate_hz: 10.0, depth: 1.0, feedback: 0.0, depth2: 1.0, ..Default::default() };
        p.process(&mut l, &mut r, prm);
        // Mean |second difference| at the 8-sample update points vs. everywhere else.
        let (mut at, mut na, mut other, mut no) = (0.0f64, 0usize, 0.0f64, 0usize);
        for i in 2000..n - 2 {
            let d2 = (l[i + 1] - 2.0 * l[i] + l[i - 1]).abs() as f64;
            if i % PHASER_BLOCK == 0 {
                at += d2;
                na += 1;
            } else {
                other += d2;
                no += 1;
            }
        }
        let ratio = (at / na as f64) / (other / no as f64);
        assert!(ratio < 1.15, "8-sample periodic steps: ratio {ratio}");
    }
}

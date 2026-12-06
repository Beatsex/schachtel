//! Modulation FX: Stereo Chorus (4-voice quadrature Hermite delay), Flanger, and 8-stage Phaser.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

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
    /// Lock the LFO to the tempo: one cycle per `div_idx` instead of `rate_hz`.
    pub sync: bool,
    /// Sync division, index into [`SYNC_DIV_BEATS`] (`0..15`).
    pub div_idx: usize,
    /// Host tempo in BPM used when `sync` is on (`20..300`).
    pub bpm: f32,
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
        let inc = lfo_inc(p.rate_hz, p.sync, p.div_idx, p.bpm, self.sr, 10.0);
        let base_s = p.delay_ms.clamp(2.0, 30.0) * 0.001 * self.sr;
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
            let d_l2 = base_s - mod_s * s0 * 0.7;
            let d_r1 = base_s + mod_s * c0;
            let d_r2 = base_s - mod_s * c0 * 0.7;

            let wl = 0.5 * (read_hermite(&self.buf_l, w, mask, d_l1) + read_hermite(&self.buf_l, w, mask, d_l2));
            let wr = 0.5 * (read_hermite(&self.buf_r, w, mask, d_r1) + read_hermite(&self.buf_r, w, mask, d_r2));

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
    /// Lock the LFO to the tempo: one cycle per `div_idx` instead of `rate_hz`.
    pub sync: bool,
    /// Sync division, index into [`SYNC_DIV_BEATS`] (`0..15`).
    pub div_idx: usize,
    /// Host tempo in BPM used when `sync` is on (`20..300`).
    pub bpm: f32,
}

impl Default for FlangerParams {
    fn default() -> Self {
        Self { rate_hz: 0.4, depth: 0.65, feedback: 0.5, mix: 0.5, sync: false, div_idx: 8, bpm: 120.0 }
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
        let inc = lfo_inc(p.rate_hz, p.sync, p.div_idx, p.bpm, self.sr, 10.0);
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
            let d_r = min_d + span_d * (0.5 + 0.5 * (ph + FRAC_PI_2).sin());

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
        }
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
    /// LFO phase in cycles (f64: slow synced rates must not drift against the grid).
    phase: f64,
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
        let inc = lfo_inc(p.rate_hz, p.sync, p.div_idx, p.bpm, self.sr, 40.0);
        let center = p.center_hz.clamp(100.0, 6000.0);
        let depth = p.depth.clamp(0.0, 1.0) * 2.2; // ±2.2 octaves
        let fb = p.feedback.clamp(-0.9, 0.9);
        let max_fc = 0.42 * self.sr;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let ph = self.phase as f32 * TAU;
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
            self.phase += inc as f64;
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
}

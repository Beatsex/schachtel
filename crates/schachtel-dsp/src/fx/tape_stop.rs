//! Tape Stop FX: smooth tape deceleration and spin-up with a power-of-two ring buffer and a
//! precomputed 16-tap Hann-windowed sinc resampler.

use std::sync::{Arc, OnceLock};

use crate::smooth::LinearSmoother;

/// Fractional-phase resolution of the precomputed 16-tap windowed sinc kernel.
const SINC_PHASES: usize = 64;
const SINC_TAPS: usize = 16;
const SINC_HALF: isize = 7; // taps covering offsets [-7 .. +8] around integer index
const MAX_BUFFER_S: f32 = 4.5;

/// Control parameters for [`TapeStop`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TapeStopParams {
    /// Engage tape stop (`true` = slow to halt; `false` = spin back up to live signal).
    pub stop: bool,
    /// Deceleration time in seconds (`0.01..=4.0`).
    pub stop_time_s: f32,
    /// Spin-up / recovery time in seconds (`0.01..=4.0`).
    pub start_time_s: f32,
    /// Deceleration curve exponent (`0.25..=4.0`, `1.0` = linear, `> 1` = slow start then sharp drop).
    pub curve: f32,
    /// Dry/wet mix (`0.0..=1.0`).
    pub mix: f32,
}

impl Default for TapeStopParams {
    fn default() -> Self {
        Self { stop: false, stop_time_s: 0.2, start_time_s: 0.2, curve: 1.0, mix: 1.0 }
    }
}

fn build_sinc_lut() -> Arc<Vec<[f32; SINC_TAPS]>> {
    let mut table = Vec::with_capacity(SINC_PHASES + 1);
    let pi = std::f64::consts::PI;
    for p in 0..=SINC_PHASES {
        let frac = p as f64 / SINC_PHASES as f64;
        let mut row = [0.0f32; SINC_TAPS];
        let mut sum = 0.0f64;
        for (k, w) in row.iter_mut().enumerate() {
            let off = (k as isize - SINC_HALF) as f64 - frac;
            let sinc = if off.abs() < 1e-8 { 1.0 } else { (pi * off).sin() / (pi * off) };
            let hann = if off.abs() >= 8.0 { 0.0 } else { 0.5 + 0.5 * (pi * off / 8.0).cos() };
            let v = sinc * hann;
            *w = v as f32;
            sum += v;
        }
        let inv = (1.0 / sum) as f32;
        for w in &mut row {
            *w *= inv;
        }
        table.push(row);
    }
    Arc::new(table)
}

static SHARED_SINC: OnceLock<Arc<Vec<[f32; SINC_TAPS]>>> = OnceLock::new();

/// Stereo Tape Stop resampler (zero allocation in `process`).
pub struct TapeStop {
    sr: f32,
    sinc_lut: Arc<Vec<[f32; SINC_TAPS]>>,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    wp: usize,
    /// Normalized progression `0.0` (live playback) .. `1.0` (stopped).
    t: f32,
    /// Read head delay behind `wp` in samples.
    delay: f64,
    /// Current playback speed (`0.0..=1.0`).
    rate: f32,
    /// Live return crossfade progress (`0.0` = live dry, `1.0` = tape head) while returning to 0 delay.
    head_fade: f32,
    mix_sm: LinearSmoother,
}

impl TapeStop {
    /// Create a new tape stop processor preallocated for `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let cap = ((MAX_BUFFER_S * sr).ceil() as usize).next_power_of_two().max(65_536);
        Self {
            sr,
            sinc_lut: Arc::clone(SHARED_SINC.get_or_init(build_sinc_lut)),
            buf_l: vec![0.0; cap],
            buf_r: vec![0.0; cap],
            mask: cap - 1,
            wp: 0,
            t: 0.0,
            delay: 0.0,
            rate: 1.0,
            head_fade: 0.0,
            mix_sm: LinearSmoother::new(1.0),
        }
    }

    /// Resize preallocated delay buffer for `sample_rate` Hz and reset playback state.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        let cap = ((MAX_BUFFER_S * self.sr).ceil() as usize).next_power_of_two().max(65_536);
        if self.buf_l.len() != cap {
            self.buf_l.resize(cap, 0.0);
            self.buf_r.resize(cap, 0.0);
            self.mask = cap - 1;
        }
        self.reset();
    }

    /// Clear delay buffer and snap back to live bypass state.
    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.wp = 0;
        self.t = 0.0;
        self.delay = 0.0;
        self.rate = 1.0;
        self.head_fade = 0.0;
    }

    #[inline]
    fn read_sinc(&self, delay: f64) -> (f32, f32) {
        let d_safe = delay.clamp(0.0, (self.buf_l.len() - SINC_TAPS - 2) as f64);
        let rp = self.wp as f64 - d_safe;
        let idx_f = rp.floor();
        let frac = (rp - idx_f) as f32;
        let row = (frac * SINC_PHASES as f32).round().clamp(0.0, SINC_PHASES as f32) as usize;
        let weights = &self.sinc_lut[row];
        let base = idx_f as isize - SINC_HALF;
        let mod_mask = (self.mask + 1) as isize;
        let mut acc_l = 0.0f32;
        let mut acc_r = 0.0f32;
        for (k, &w) in weights.iter().enumerate() {
            let idx = (base + k as isize).rem_euclid(mod_mask) as usize;
            acc_l += self.buf_l[idx] * w;
            acc_r += self.buf_r[idx] * w;
        }
        (acc_l, acc_r)
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: TapeStopParams) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let ramp = (0.005 * self.sr).round().max(1.0) as u32;
        let stop_time = if p.stop_time_s.is_finite() { p.stop_time_s.clamp(0.01, 4.0) } else { 0.2 };
        let start_time = if p.start_time_s.is_finite() { p.start_time_s.clamp(0.01, 4.0) } else { 0.2 };
        let curve = if p.curve.is_finite() { p.curve.clamp(0.25, 4.0) } else { 1.0 };
        let tgt_mix = if p.mix.is_finite() { p.mix.clamp(0.0, 1.0) } else { 1.0 };

        self.mix_sm.set_target(tgt_mix, ramp);
        let (mx0, mx1) = self.mix_sm.advance(n as u32);

        // Live pass-through when disengaged and spun completely back up.
        if !p.stop && self.t <= 0.0 && self.head_fade <= 0.0 {
            for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()).take(n) {
                let xl = if sl.is_finite() { *sl } else { 0.0 };
                let xr = if sr_s.is_finite() { *sr_s } else { 0.0 };
                self.buf_l[self.wp] = xl;
                self.buf_r[self.wp] = xr;
                self.wp = (self.wp + 1) & self.mask;
                *sl = xl;
                *sr_s = xr;
            }
            self.delay = 0.0;
            return;
        }

        let t0 = self.t;
        let t1 = if p.stop {
            (t0 + n as f32 / (stop_time * self.sr)).min(1.0)
        } else {
            (t0 - n as f32 / (start_time * self.sr)).max(0.0)
        };
        self.t = t1;

        let speed_fn = |t: f32| {
            let rem = (1.0 - t).clamp(0.0, 1.0);
            if rem <= 1e-6 {
                0.0
            } else {
                rem.powf(curve)
            }
        };
        let r0 = self.rate;
        let r1 = speed_fn(t1);
        self.rate = r1;

        // Smooth 5 ms fade to live when returning to t == 0, or fast fade-in to tape head when engaging.
        let fade_step = 1.0 / (0.015 * self.sr).max(1.0);
        let max_delay = (self.buf_l.len().saturating_sub(SINC_TAPS + 4)) as f64;
        let inv_n = 1.0 / n as f32;
        let dr = (r1 - r0) * inv_n;
        let dt = (t1 - t0) * inv_n;
        let dmx = (mx1 - mx0) * inv_n;

        let mut rt = r0;
        let mut tt = t0;
        let mut mx = mx0;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()).take(n) {
            let xl = if sl.is_finite() { *sl } else { 0.0 };
            let xr = if sr_s.is_finite() { *sr_s } else { 0.0 };
            self.buf_l[self.wp] = xl;
            self.buf_r[self.wp] = xr;

            if p.stop {
                self.head_fade = (self.head_fade + fade_step * 3.0).min(1.0);
            } else if tt <= 1e-4 {
                self.head_fade = (self.head_fade - fade_step).max(0.0);
            }

            self.delay = (self.delay + (1.0 - rt as f64)).clamp(0.0, max_delay);
            let (mut tl, mut tr) = self.read_sinc(self.delay);
            // Smooth end-of-stop amplitude fade to exact silence when tape halts (t > 0.96).
            if tt > 0.96 {
                let amp = ((1.0 - tt) / 0.04).clamp(0.0, 1.0);
                tl *= amp;
                tr *= amp;
            }

            let u = self.head_fade;
            let hs = u * u * (3.0 - 2.0 * u);
            let wet_l = xl + hs * (tl - xl);
            let wet_r = xr + hs * (tr - xr);

            *sl = xl + mx * (wet_l - xl);
            *sr_s = xr + mx * (wet_r - xr);

            self.wp = (self.wp + 1) & self.mask;
            rt += dr;
            tt += dt;
            mx += dmx;
        }

        if !p.stop && self.t <= 0.0 && self.head_fade <= 0.0 {
            self.delay = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn slows_to_silence_and_recovers_without_clicks_or_nan() {
        let sr = 48_000.0;
        let mut ts = TapeStop::new(sr);
        let p_stop = TapeStopParams { stop: true, stop_time_s: 0.1, start_time_s: 0.1, curve: 1.0, mix: 1.0 };

        let n = 16_384;
        let mut l = (0..n).map(|i| 0.5 * (TAU * 440.0 * i as f32 / sr).sin()).collect::<Vec<_>>();
        let mut r = l.clone();
        l[100] = f32::NAN;

        for blk in (0..n).step_by(32) {
            let p = if blk < 8192 { p_stop } else { TapeStopParams { stop: false, ..p_stop } };
            ts.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
        }

        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        // Around t = 1 (after ~4800 samples of 0.1s stop time), tape reaches silence.
        let stop_peak = l[5200..7800].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(stop_peak < 1e-4, "expected silent halted tape: {stop_peak}");
        // After spin-up recovery finishes, full dry amplitude returns.
        let rec_peak = l[14_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(rec_peak > 0.45, "expected live signal restored: {rec_peak}");
    }
}

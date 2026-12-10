//! Tuned stereo Resonator FX: fractional delay waveguide with Even/Odd harmonic polarity,
//! Comb-to-Schroeder All-Pass tone morphing, and 1-pole feedback loop damping.

use std::f32::consts::TAU;

use crate::interp::hermite;
use crate::math::{flush_tiny, note_to_hz};
use crate::smooth::LinearSmoother;

/// Lowest supported resonator pitch in Hz (~10 Hz).
const MIN_PITCH_HZ: f32 = 10.0;

/// Harmonic series selection for [`Resonator`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum ResonatorHarmonic {
    /// Positive feedback at `f0`: sustains all integer harmonics `f0, 2*f0, 3*f0...`.
    #[default]
    Even = 0,
    /// Negative feedback at half-period `2*f0`: sustains odd harmonics `f0, 3*f0, 5*f0...`.
    Odd = 1,
}

impl ResonatorHarmonic {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Odd,
            _ => Self::Even,
        }
    }
}

/// Control parameters for [`Resonator`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResonatorParams {
    /// Fundamental pitch in fractional MIDI note number (`12.0..=120.0`, default `69.0` = A4).
    pub note: f32,
    /// Feedback decay amount (`0.001..=0.999`, longer ringing near `1.0`).
    pub decay: f32,
    /// Feedback topology blend: `-1.0` = Comb filter, `0.0` = balanced, `+1.0` = All-Pass resonator.
    pub tone: f32,
    /// Harmonic series mode (`Even` = all harmonics, `Odd` = hollow odd harmonics).
    pub harmonic: ResonatorHarmonic,
    /// One-pole damping low-pass cutoff in Hz inside the feedback loop (`200.0..=20000.0`).
    pub damp_hz: f32,
    /// Dry/wet mix (`0.0..=1.0`).
    pub mix: f32,
}

impl Default for ResonatorParams {
    fn default() -> Self {
        Self { note: 69.0, decay: 0.5, tone: 0.0, harmonic: ResonatorHarmonic::Even, damp_hz: 16_000.0, mix: 1.0 }
    }
}

/// Stereo tuned fractional-delay waveguide resonator (zero allocation in `process`).
pub struct Resonator {
    sr: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    wp: usize,
    lp_l: f32,
    lp_r: f32,
    note_sm: LinearSmoother,
    decay_sm: LinearSmoother,
    tone_sm: LinearSmoother,
    mix_sm: LinearSmoother,
}

impl Resonator {
    /// Create a new resonator with preallocated delay buffers for `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        let def = ResonatorParams::default();
        let sr = sample_rate.max(1.0);
        let cap = ((sr / MIN_PITCH_HZ).ceil() as usize).next_power_of_two().max(8192);
        Self {
            sr,
            buf_l: vec![0.0; cap],
            buf_r: vec![0.0; cap],
            mask: cap - 1,
            wp: 0,
            lp_l: 0.0,
            lp_r: 0.0,
            note_sm: LinearSmoother::new(def.note),
            decay_sm: LinearSmoother::new(def.decay),
            tone_sm: LinearSmoother::new(def.tone),
            mix_sm: LinearSmoother::new(def.mix),
        }
    }

    /// Reallocate if needed for `sample_rate` Hz and reset delay lines.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        let cap = ((self.sr / MIN_PITCH_HZ).ceil() as usize).next_power_of_two().max(8192);
        if self.buf_l.len() != cap {
            self.buf_l.resize(cap, 0.0);
            self.buf_r.resize(cap, 0.0);
            self.mask = cap - 1;
        }
        self.reset();
    }

    /// Clear delay lines and damping filters.
    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.wp = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
    }

    /// Process stereo audio in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: ResonatorParams) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let ramp = (0.008 * self.sr).round().max(1.0) as u32;
        let note = if p.note.is_finite() { p.note.clamp(12.0, 120.0) } else { 69.0 };
        let decay = if p.decay.is_finite() { p.decay.clamp(0.001, 0.999) } else { 0.5 };
        let tone = if p.tone.is_finite() { p.tone.clamp(-1.0, 1.0) } else { 0.0 };
        let mix = if p.mix.is_finite() { p.mix.clamp(0.0, 1.0) } else { 1.0 };
        let damp_hz = if p.damp_hz.is_finite() { p.damp_hz.clamp(200.0, 0.48 * self.sr) } else { 16_000.0 };

        self.note_sm.set_target(note, ramp);
        self.decay_sm.set_target(decay, ramp);
        self.tone_sm.set_target(tone, ramp);
        self.mix_sm.set_target(mix, ramp);

        let (n0, n1) = self.note_sm.advance(n as u32);
        let (dc0, dc1) = self.decay_sm.advance(n as u32);
        let (tn0, tn1) = self.tone_sm.advance(n as u32);
        let (mx0, mx1) = self.mix_sm.advance(n as u32);

        let mul = if p.harmonic == ResonatorHarmonic::Odd { 2.0 } else { 1.0 };
        let max_delay = (self.buf_l.len().saturating_sub(4)) as f32;
        let calc_delay = |nt: f32| {
            let hz = (note_to_hz(nt) * mul).max(MIN_PITCH_HZ);
            (self.sr / hz).clamp(2.0, max_delay)
        };
        let d0 = calc_delay(n0);
        let d1 = calc_delay(n1);
        let calc_fb = |dec: f32, d: f32| {
            let cycles = d / self.sr * 55.0;
            // Decay shaped to stay controllable across low bass to high treble notes.
            let mag = (-0.015 * (1.0 - dec) / cycles.max(0.001)).exp().clamp(0.0, 0.9995);
            if p.harmonic == ResonatorHarmonic::Odd {
                -mag
            } else {
                mag
            }
        };
        let fb0 = calc_fb(dc0, d0);
        let fb1 = calc_fb(dc1, d1);
        let damp_k = 1.0 - (-TAU * damp_hz / self.sr).exp();

        let inv_n = 1.0 / n as f32;
        let dd = (d1 - d0) * inv_n;
        let dfb = (fb1 - fb0) * inv_n;
        let dtn = (tn1 - tn0) * inv_n;
        let dmx = (mx1 - mx0) * inv_n;

        let mut d = d0;
        let mut fb = fb0;
        let mut tn = tn0;
        let mut mx = mx0;
        let mask = self.mask;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()).take(n) {
            let x_l = if sl.is_finite() { *sl } else { 0.0 };
            let x_r = if sr_s.is_finite() { *sr_s } else { 0.0 };

            let rp = self.wp as f32 - d;
            let i0_signed = rp.floor() as isize;
            let t = rp - i0_signed as f32;
            let idx = |off: isize| ((i0_signed + off).rem_euclid(mask as isize + 1)) as usize & mask;
            let im1 = idx(-1);
            let i0 = idx(0);
            let i1 = idx(1);
            let i2 = idx(2);

            let xd_l = hermite(self.buf_l[im1], self.buf_l[i0], self.buf_l[i1], self.buf_l[i2], t);
            let xd_r = hermite(self.buf_r[im1], self.buf_r[i0], self.buf_r[i1], self.buf_r[i2], t);

            self.lp_l += damp_k * (xd_l - self.lp_l);
            self.lp_r += damp_k * (xd_r - self.lp_r);

            let v_l = (x_l + fb * self.lp_l).clamp(-4.0, 4.0);
            let v_r = (x_r + fb * self.lp_r).clamp(-4.0, 4.0);

            self.buf_l[self.wp] = v_l;
            self.buf_r[self.wp] = v_r;
            self.wp = (self.wp + 1) & mask;

            // `tone` morphs output from pure Comb (`-1`) through balanced (`0`) to Schroeder All-Pass (`+1`).
            let ap_mul = 0.5 * (tn + 1.0);
            let wet_l = xd_l - (fb * ap_mul) * v_l;
            let wet_r = xd_r - (fb * ap_mul) * v_r;

            *sl = x_l + mx * (wet_l - x_l);
            *sr_s = x_r + mx * (wet_r - x_r);

            d += dd;
            fb += dfb;
            tn += dtn;
            mx += dmx;
        }

        self.lp_l = flush_tiny(self.lp_l);
        self.lp_r = flush_tiny(self.lp_r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::bh_magnitudes;

    #[test]
    fn even_and_odd_harmonics_resonate_at_tuned_peaks() {
        let sr = 48_000.0;
        let run = |harmonic| {
            let mut r_fx = Resonator::new(sr);
            let p = ResonatorParams { note: 69.0, decay: 0.94, tone: -1.0, harmonic, damp_hz: 18_000.0, mix: 1.0 };
            let n = 16_384;
            let mut l = vec![0.0f32; n];
            let mut r = vec![0.0f32; n];
            l[0] = 0.5;
            r[0] = 0.5;
            for blk in (0..n).step_by(32) {
                r_fx.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
            }
            assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 4.0));
            let mags = bh_magnitudes(&l);
            let bin = |hz: f32| (hz / (sr / n as f32)).round() as usize;
            let band = |hz: f32| mags[bin(hz) - 3..=bin(hz) + 3].iter().copied().fold(0.0f32, f32::max);
            (band(440.0), band(880.0), band(1320.0))
        };

        let (e1, e2, _e3) = run(ResonatorHarmonic::Even);
        let (o1, o2, o3) = run(ResonatorHarmonic::Odd);
        assert!(e1 > 0.05 && e2 > 0.02, "even peaks ({e1}, {e2})");
        assert!(o1 > 0.05 && o3 > 0.02 && o2 < o1 * 0.25, "odd mode should suppress 2*f0: o1={o1} o2={o2} o3={o3}");
    }

    #[test]
    fn extreme_decay_and_nan_input_stay_bounded() {
        let mut res = Resonator::new(48_000.0);
        let p = ResonatorParams { decay: 0.999, note: 120.0, tone: 1.0, ..Default::default() };
        let mut l = vec![0.25f32; 4096];
        let mut r = vec![0.25f32; 4096];
        l[0] = f32::NAN;
        for blk in (0..l.len()).step_by(32) {
            res.process(&mut l[blk..blk + 32], &mut r[blk..blk + 32], p);
            assert!(l[blk..blk + 32].iter().chain(&r[blk..blk + 32]).all(|v| v.is_finite() && v.abs() < 8.0));
        }
    }
}

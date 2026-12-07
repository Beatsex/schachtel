//! Stereo 12 dB/oct low/high cut that costs nothing while off and crossfades over one block when
//! it is switched on or off (no click at the end stops of a cut knob).

use std::f32::consts::{PI, SQRT_2};

/// Stereo 2-pole TPT SVF (Butterworth) used as a low cut (high-pass) or high cut (low-pass).
#[derive(Clone, Copy, Debug)]
pub struct StereoCut {
    high: bool,
    ic1: [f32; 2],
    ic2: [f32; 2],
    c: (f32, f32, f32),
    was: bool,
    run: bool,
    prime: bool,
    t: f32,
    dt: f32,
}

impl StereoCut {
    /// A low cut (`high == false`, high-pass) or a high cut (`high == true`, low-pass).
    pub const fn new(high: bool) -> Self {
        Self {
            high,
            ic1: [0.0; 2],
            ic2: [0.0; 2],
            c: (0.0, 0.0, 0.0),
            was: false,
            run: false,
            prime: false,
            t: 0.0,
            dt: 0.0,
        }
    }

    /// Clear the filter state; the next block starts as switched off.
    pub fn reset(&mut self) {
        *self = Self::new(self.high);
    }

    /// Set up one block of `len` samples with the cut `on` at `fc_hz`; returns whether
    /// [`Self::tick`] has to run this block (on, or fading out).
    pub fn begin(&mut self, on: bool, fc_hz: f32, sr: f32, len: usize) -> bool {
        self.run = on || self.was;
        if !self.run {
            return false;
        }
        if on && !self.was {
            // Start neutral: a zeroed high-pass passes the input; a low-pass is primed to it.
            self.ic1 = [0.0; 2];
            self.ic2 = [0.0; 2];
            self.prime = self.high;
        }
        let g = (PI * fc_hz.clamp(1.0, 0.45 * sr) / sr).tan();
        let a1 = 1.0 / (1.0 + g * (g + SQRT_2));
        let a2 = g * a1;
        self.c = (a1, a2, g * a2);
        let inv = 1.0 / len.max(1) as f32;
        (self.t, self.dt) = match (self.was, on) {
            (false, true) => (0.0, inv),
            (true, false) => (1.0, -inv),
            _ => (1.0, 0.0),
        };
        self.was = on;
        true
    }

    /// One stereo sample; only call while [`Self::begin`] returned `true`.
    #[inline]
    pub fn tick(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.prime {
            // Low-pass DC steady state for the current sample: no step at turn-on.
            self.prime = false;
            self.ic2 = [l, r];
        }
        let t = self.t;
        self.t += self.dt;
        let fl = self.svf(0, l);
        let fr = self.svf(1, r);
        (l + t * (fl - l), r + t * (fr - r))
    }

    #[inline]
    fn svf(&mut self, ch: usize, x: f32) -> f32 {
        let (a1, a2, a3) = self.c;
        let v3 = x - self.ic2[ch];
        let v1 = a1 * self.ic1[ch] + a2 * v3;
        let v2 = self.ic2[ch] + a2 * self.ic1[ch] + a3 * v3;
        self.ic1[ch] = 2.0 * v1 - self.ic1[ch];
        self.ic2[ch] = 2.0 * v2 - self.ic2[ch];
        if self.high {
            v2
        } else {
            x - SQRT_2 * v1 - v2
        }
    }

    /// Flush denormal state at the end of a block.
    pub fn end(&mut self) {
        if self.run {
            for v in self.ic1.iter_mut().chain(self.ic2.iter_mut()) {
                if v.abs() < 1e-24 {
                    *v = 0.0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn run(cut: &mut StereoCut, on: bool, fc: f32, x: &mut [f32]) {
        if cut.begin(on, fc, SR, x.len()) {
            for v in x.iter_mut() {
                *v = cut.tick(*v, *v).0;
            }
        }
        cut.end();
    }

    #[test]
    fn off_passes_and_on_filters() {
        let tone =
            |f: f32, n: usize| (0..n).map(|i| (std::f32::consts::TAU * f * i as f32 / SR).sin()).collect::<Vec<_>>();
        let peak = |x: &[f32]| x[x.len() / 2..].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        for (high, fc, f, want_lt) in [(false, 1000.0, 100.0, 0.05), (true, 1000.0, 10_000.0, 0.05)] {
            let mut c = StereoCut::new(high);
            let mut x = tone(f, 4096);
            let orig = x.clone();
            run(&mut c, false, fc, &mut x);
            assert_eq!(x, orig, "off is a bypass");
            for chunk in x.chunks_mut(32) {
                run(&mut c, true, fc, chunk);
            }
            assert!(peak(&x) < want_lt, "high={high}: {}", peak(&x));
        }
    }

    #[test]
    fn toggling_does_not_step() {
        // A steady 200 Hz tone; toggle each cut every 4 blocks: no step above the tone's own.
        for high in [false, true] {
            let mut c = StereoCut::new(high);
            let mut last = 0.0f32;
            let mut max = 0.0f32;
            for b in 0..64 {
                let mut x: Vec<f32> =
                    (0..32).map(|i| (std::f32::consts::TAU * 200.0 * (b * 32 + i) as f32 / SR).sin()).collect();
                let fc = if high { 19_000.0 } else { 21.0 };
                run(&mut c, (b / 4) % 2 == 1, fc, &mut x);
                for v in x {
                    max = max.max((v - last).abs());
                    last = v;
                }
            }
            let own = std::f32::consts::TAU * 200.0 / SR;
            assert!(max < 1.1 * own, "high={high}: step {max} vs {own}");
        }
    }
}

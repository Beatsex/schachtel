//! Safety limiter on the synth's final stereo output.

/// Limiter ceiling as a linear peak (-0.3 dBFS).
pub const LIMIT_CEILING: f32 = 0.966_051;
/// Limiter release time constant in seconds.
pub const LIMIT_RELEASE_S: f32 = 0.05;

/// Zero-latency, stereo-linked peak limiter: instant attack to the gain that keeps the louder
/// channel at the ceiling, exponential release. Below the ceiling with no reduction left, the gain
/// is exactly 1, so quiet material passes bit-identical. Non-finite samples (NaN/Inf) become 0.
/// Without lookahead, a sustained over is shaped by the gain steps (a mild clipper character):
/// this is a safety net, not a mastering limiter.
#[derive(Clone, Debug)]
pub struct OutputLimiter {
    release: f32,
    /// Gain reduction `1 - gain` (kept as the state so the release reaches exactly 0).
    reduction: f32,
}

impl Default for OutputLimiter {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl OutputLimiter {
    /// Coefficients for `sample_rate` in Hz, no reduction.
    pub fn new(sample_rate: f32) -> Self {
        Self { release: (-1.0 / (LIMIT_RELEASE_S * sample_rate.max(1.0))).exp(), reduction: 0.0 }
    }

    /// Release at once (e.g. after silence).
    pub fn reset(&mut self) {
        self.reduction = 0.0;
    }

    /// Current gain, 0..1 (1 = not limiting).
    pub fn gain(&self) -> f32 {
        1.0 - self.reduction
    }

    /// Process equal-length stereo slices in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len());
        let mut d = self.reduction;
        if d == 0.0 && l[..n].iter().chain(&r[..n]).all(|x| x.abs() <= LIMIT_CEILING) {
            return;
        }
        let rel = self.release;
        for (a, b) in l[..n].iter_mut().zip(r[..n].iter_mut()) {
            if !a.is_finite() {
                *a = 0.0;
            }
            if !b.is_finite() {
                *b = 0.0;
            }
            let peak = a.abs().max(b.abs());
            let need = if peak > LIMIT_CEILING { 1.0 - LIMIT_CEILING / peak } else { 0.0 };
            d = need.max(d * rel);
            let g = 1.0 - d;
            *a *= g;
            *b *= g;
        }
        self.reduction = if d < 1.0e-7 { 0.0 } else { d };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_input_passes_bit_identical() {
        let mut g = OutputLimiter::new(48_000.0);
        let x: Vec<f32> = (0..4_800).map(|i| 0.9 * (i as f32 * 0.05).sin()).collect();
        let (mut l, mut r) = (x.clone(), x.clone());
        g.process(&mut l, &mut r);
        assert_eq!(l, x);
        assert_eq!(r, x);
    }

    #[test]
    fn hot_input_stays_below_the_ceiling() {
        let sr = 48_000.0;
        let mut g = OutputLimiter::new(sr);
        let mut l: Vec<f32> = (0..9_600).map(|i| 4.0 * (std::f32::consts::TAU * 220.0 * i as f32 / sr).sin()).collect();
        let mut r = l.clone();
        g.process(&mut l, &mut r);
        let pk = l.iter().chain(r.iter()).fold(0.0_f32, |m, x| m.max(x.abs()));
        assert!(pk <= LIMIT_CEILING + 1.0e-6, "peak {pk}");
        assert!(l.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn limiter_releases_to_unity() {
        let mut g = OutputLimiter::new(48_000.0);
        let (mut l, mut r) = (vec![3.0_f32, -3.0], vec![0.0_f32; 2]);
        g.process(&mut l, &mut r);
        assert!(g.gain() < 0.5);
        let (mut l, mut r) = (vec![0.0_f32; 48_000], vec![0.0_f32; 48_000]);
        g.process(&mut l, &mut r);
        assert_eq!(g.gain(), 1.0);
    }

    #[test]
    fn non_finite_input_becomes_silence() {
        let mut g = OutputLimiter::new(48_000.0);
        let mut l = vec![f32::NAN, f32::INFINITY, 0.5, 2.0];
        let mut r = vec![0.1, f32::NEG_INFINITY, f32::NAN, 0.0];
        g.process(&mut l, &mut r);
        assert!(l.iter().chain(r.iter()).all(|x| x.is_finite() && x.abs() <= LIMIT_CEILING + 1.0e-6), "{l:?} {r:?}");
        assert_eq!((l[0], l[1], r[1], r[2]), (0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn block_size_does_not_change_the_output() {
        let sr = 48_000.0;
        let x: Vec<f32> = (0..4_801)
            .map(|i| 3.0 * (std::f32::consts::TAU * 110.0 * i as f32 / sr).sin() * (i as f32 / 4_801.0))
            .collect();
        let (mut l1, mut r1) = (x.clone(), x.clone());
        OutputLimiter::new(sr).process(&mut l1, &mut r1);
        let mut g = OutputLimiter::new(sr);
        let (mut l2, mut r2) = (x.clone(), x.clone());
        for (a, b) in l2.chunks_mut(37).zip(r2.chunks_mut(37)) {
            g.process(a, b);
        }
        assert_eq!(l1, l2);
        assert_eq!(r1, r2);
    }
}

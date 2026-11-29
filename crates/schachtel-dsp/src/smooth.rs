//! Parameter smoothing at control rate: linear ramps of fixed duration (no exp, no per-sample work).

/// Linear-ramp smoother. A new target restarts a ramp of `ramp_samples` from the current value.
#[derive(Clone, Copy, Debug)]
pub struct LinearSmoother {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
}

impl LinearSmoother {
    /// Smoother sitting at `value`.
    pub const fn new(value: f32) -> Self {
        Self { current: value, target: value, step: 0.0, remaining: 0 }
    }

    /// Ramp to `target` over `ramp_samples` samples (0 = jump).
    pub fn set_target(&mut self, target: f32, ramp_samples: u32) {
        if target == self.target && self.remaining > 0 {
            return;
        }
        self.target = target;
        if ramp_samples == 0 || target == self.current {
            self.current = target;
            self.remaining = 0;
        } else {
            self.step = (target - self.current) / ramp_samples as f32;
            self.remaining = ramp_samples;
        }
    }

    /// Jump to `value` immediately.
    pub fn reset(&mut self, value: f32) {
        self.current = value;
        self.target = value;
        self.remaining = 0;
    }

    /// Current value.
    #[inline]
    pub fn value(&self) -> f32 {
        self.current
    }

    /// Target value.
    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    /// Whether a ramp is in progress.
    #[inline]
    pub fn is_ramping(&self) -> bool {
        self.remaining > 0
    }

    /// Advance by `n` samples; returns `(value_before, value_after)` for a per-sample linear ramp.
    #[inline]
    pub fn advance(&mut self, n: u32) -> (f32, f32) {
        let before = self.current;
        if self.remaining > 0 {
            if n >= self.remaining {
                self.current = self.target;
                self.remaining = 0;
            } else {
                self.current += self.step * n as f32;
                self.remaining -= n;
            }
        }
        (before, self.current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_target_exactly() {
        let mut s = LinearSmoother::new(0.0);
        s.set_target(1.0, 100);
        let mut last = 0.0;
        for _ in 0..10 {
            let (a, b) = s.advance(32);
            assert_eq!(a, last);
            assert!(b >= a);
            last = b;
        }
        assert_eq!(s.value(), 1.0);
        assert!(!s.is_ramping());
    }
}

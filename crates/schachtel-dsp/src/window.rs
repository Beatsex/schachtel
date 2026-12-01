//! Precomputed grain window lookup tables (Hann, Tukey, Gauss) for allocation-free,
//! transcendental-free grain enveloping on the audio thread.

use std::f32::consts::TAU;

/// Window table resolution (power of two); one trailing guard sample lets linear interpolation
/// read `lut[i]` and `lut[i + 1]` without wrapping or clamping.
pub const WINDOW_LEN: usize = 1024;

/// Grain envelope shape. Order matches the parameter registry (`osc*_gr_win`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowShape {
    /// Raised cosine: smooth, bell-shaped, zero slope at edges.
    #[default]
    Hann,
    /// Tapered cosine (α = 0.5): flat top with smooth edges, preserves transient body.
    Tukey,
    /// Truncated Gaussian (σ = 0.35), tapered to exact 0 at both ends: minimal sidelobes.
    Gauss,
}

impl WindowShape {
    /// From registry option index.
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => WindowShape::Tukey,
            2 => WindowShape::Gauss,
            _ => WindowShape::Hann,
        }
    }

    #[inline]
    const fn idx(self) -> usize {
        match self {
            WindowShape::Hann => 0,
            WindowShape::Tukey => 1,
            WindowShape::Gauss => 2,
        }
    }
}

/// Precomputed window LUTs and their mean-square energies (for equal-power overlap normalization).
#[derive(Clone)]
pub struct GrainWindows {
    luts: [[f32; WINDOW_LEN + 1]; 3],
    energy: [f32; 3],
}

impl Default for GrainWindows {
    fn default() -> Self {
        Self::new()
    }
}

impl GrainWindows {
    /// Build all three window LUTs (call off the audio thread, e.g. in `new()`).
    pub fn new() -> Self {
        let mut luts = [[0.0f32; WINDOW_LEN + 1]; 3];
        let mut energy = [0.0f32; 3];
        let inv = 1.0 / WINDOW_LEN as f32;

        // Hann: 0.5 * (1 - cos(2π t))
        for (i, dst) in luts[0].iter_mut().enumerate() {
            let t = i as f32 * inv;
            *dst = 0.5 * (1.0 - (TAU * t).cos());
        }
        luts[0][0] = 0.0;
        luts[0][WINDOW_LEN] = 0.0;

        // Tukey (α = 0.5): 25 % cosine fade-in, 50 % flat top, 25 % cosine fade-out.
        let alpha = 0.5f32;
        let half_a = 0.5 * alpha;
        for (i, dst) in luts[1].iter_mut().enumerate() {
            let t = i as f32 * inv;
            *dst = if t < half_a {
                0.5 * (1.0 - (std::f32::consts::PI * t / half_a).cos())
            } else if t > 1.0 - half_a {
                0.5 * (1.0 - (std::f32::consts::PI * (1.0 - t) / half_a).cos())
            } else {
                1.0
            };
        }
        luts[1][0] = 0.0;
        luts[1][WINDOW_LEN] = 0.0;

        // Gauss (σ = 0.35 on [-1, 1]): subtract edge value and normalize so endpoints are exact 0
        // and the centre is exact 1.
        let sigma = 0.35f32;
        let inv2s2 = 0.5 / (sigma * sigma);
        let edge = (-inv2s2).exp();
        let norm = 1.0 / (1.0 - edge);
        for (i, dst) in luts[2].iter_mut().enumerate() {
            let x = 2.0 * (i as f32 * inv) - 1.0;
            *dst = (((-x * x * inv2s2).exp() - edge) * norm).max(0.0);
        }
        luts[2][0] = 0.0;
        luts[2][WINDOW_LEN] = 0.0;

        for (lut, e) in luts.iter().zip(energy.iter_mut()) {
            let sum_sq: f64 = lut[..WINDOW_LEN].iter().map(|&w| (w as f64) * (w as f64)).sum();
            *e = (sum_sq / WINDOW_LEN as f64) as f32;
        }
        Self { luts, energy }
    }

    /// Linearly interpolated window gain at normalized phase `t` in `[0, 1]`.
    #[inline(always)]
    pub fn sample(&self, shape: WindowShape, t: f32) -> f32 {
        let lut = &self.luts[shape.idx()];
        let x = t.clamp(0.0, 1.0) * WINDOW_LEN as f32;
        let i = (x as usize).min(WINDOW_LEN - 1);
        let f = x - i as f32;
        lut[i] + f * (lut[i + 1] - lut[i])
    }

    /// Direct access to `shape`'s LUT (`WINDOW_LEN + 1` entries) for inner grain loops.
    #[inline(always)]
    pub fn lut(&self, shape: WindowShape) -> &[f32; WINDOW_LEN + 1] {
        &self.luts[shape.idx()]
    }

    /// Mean-square energy `∫₀¹ w(t)² dt` of `shape` (used for equal-power density scaling).
    #[inline(always)]
    pub fn energy(&self, shape: WindowShape) -> f32 {
        self.energy[shape.idx()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_zero_at_edges_symmetric_and_unity_at_center() {
        let w = GrainWindows::new();
        for shape in [WindowShape::Hann, WindowShape::Tukey, WindowShape::Gauss] {
            assert_eq!(w.sample(shape, 0.0), 0.0);
            assert_eq!(w.sample(shape, 1.0), 0.0);
            assert!((w.sample(shape, 0.5) - 1.0).abs() < 1e-5, "{shape:?} center");
            for k in 0..=100 {
                let t = k as f32 / 100.0;
                let a = w.sample(shape, t);
                let b = w.sample(shape, 1.0 - t);
                assert!((a - b).abs() < 1e-4, "{shape:?} sym at {t}: {a} vs {b}");
                assert!((0.0..=1.0001).contains(&a));
            }
            // Monotone non-decreasing on [0, 0.5].
            let mut prev = 0.0;
            for k in 1..=50 {
                let v = w.sample(shape, k as f32 / 100.0);
                assert!(v >= prev - 1e-6, "{shape:?} dipped at {k}");
                prev = v;
            }
        }
        assert!((w.energy(WindowShape::Hann) - 0.375).abs() < 1e-3);
        assert!((w.energy(WindowShape::Tukey) - 0.6875).abs() < 1e-3);
        assert!(w.energy(WindowShape::Gauss) > 0.2 && w.energy(WindowShape::Gauss) < 0.5);
    }
}

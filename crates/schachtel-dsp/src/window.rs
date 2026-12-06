//! Precomputed grain window lookup tables (Hann, Tukey, Gauss and seven more shapes) for allocation-free,
//! transcendental-free grain enveloping on the audio thread.

use std::f32::consts::TAU;

/// Window table resolution (power of two); one trailing guard sample lets linear interpolation
/// read `lut[i]` and `lut[i + 1]` without wrapping or clamping.
pub const WINDOW_LEN: usize = 1024;

/// Grain envelope shape. The first three follow the registry's `osc*_gr_win`; the rest come from
/// `osc*_gr_shape` (appended after the compatibility freeze).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowShape {
    /// Raised cosine: smooth, bell-shaped, zero slope at edges.
    #[default]
    Hann,
    /// Tapered cosine (α = 0.5): flat top with smooth edges, preserves transient body.
    Tukey,
    /// Truncated Gaussian (σ = 0.35), tapered to exact 0 at both ends: minimal sidelobes.
    Gauss,
    /// Parabola `1 - (2t - 1)²`: rounded, focused centre.
    Welch,
    /// 4-term Blackman-Harris: steep edges, narrow peak.
    BlackmanHarris,
    /// Sinc with two side lobes per edge, tapered by a Hann: sharp centre, ringing tails.
    Sinc,
    /// Linear rise to the centre and linear fall.
    Triangle,
    /// Linear rise over the first quarter, flat middle, linear fall over the last quarter.
    Trapezoid,
    /// Exponential decay from full level (short 0.8 % fade-in so the start does not click).
    ExpDec,
    /// Mirror of [`WindowShape::ExpDec`]: exponential swell into a fast cut.
    ExpDecRev,
}

/// Number of window shapes.
pub const NUM_SHAPES: usize = 10;

/// Every shape, in [`WindowShape`] order.
pub const SHAPES: [WindowShape; NUM_SHAPES] = [
    WindowShape::Hann,
    WindowShape::Tukey,
    WindowShape::Gauss,
    WindowShape::Welch,
    WindowShape::BlackmanHarris,
    WindowShape::Sinc,
    WindowShape::Triangle,
    WindowShape::Trapezoid,
    WindowShape::ExpDec,
    WindowShape::ExpDecRev,
];

impl WindowShape {
    /// From the `osc*_gr_win` option index (Hann / Tukey / Gauss).
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => WindowShape::Tukey,
            2 => WindowShape::Gauss,
            _ => WindowShape::Hann,
        }
    }

    /// From the `osc*_gr_shape` option index: `0` keeps `classic` (the `osc*_gr_win` shape),
    /// `1..` pick Welch, Blackman-Harris, Sinc, Triangle, Trapezoid, Exp Dec, Exp Dec Rev.
    #[inline]
    pub fn from_shape_index(i: u32, classic: WindowShape) -> Self {
        match i {
            1 => WindowShape::Welch,
            2 => WindowShape::BlackmanHarris,
            3 => WindowShape::Sinc,
            4 => WindowShape::Triangle,
            5 => WindowShape::Trapezoid,
            6 => WindowShape::ExpDec,
            7 => WindowShape::ExpDecRev,
            _ => classic,
        }
    }

    #[inline]
    const fn idx(self) -> usize {
        self as usize
    }
}

/// Precomputed window LUTs and their mean-square energies (for equal-power overlap normalization).
#[derive(Clone)]
pub struct GrainWindows {
    luts: [[f32; WINDOW_LEN + 1]; NUM_SHAPES],
    energy: [f32; NUM_SHAPES],
    mean: [f32; NUM_SHAPES],
}

impl Default for GrainWindows {
    fn default() -> Self {
        Self::new()
    }
}

/// Window value of `shape` at `t` in `[0, 1]` (slow; only used to build the tables).
fn shape_at(shape: WindowShape, t: f32) -> f32 {
    use std::f32::consts::PI;
    match shape {
        WindowShape::Hann => 0.5 * (1.0 - (TAU * t).cos()),
        WindowShape::Tukey => {
            // α = 0.5: 25 % cosine fade-in, 50 % flat top, 25 % cosine fade-out.
            let half_a = 0.25f32;
            if t < half_a {
                0.5 * (1.0 - (PI * t / half_a).cos())
            } else if t > 1.0 - half_a {
                0.5 * (1.0 - (PI * (1.0 - t) / half_a).cos())
            } else {
                1.0
            }
        }
        WindowShape::Gauss => {
            // σ = 0.35 on [-1, 1]: subtract the edge value so the endpoints are exact 0.
            let inv2s2 = 0.5 / (0.35f32 * 0.35);
            let edge = (-inv2s2).exp();
            let x = 2.0 * t - 1.0;
            (((-x * x * inv2s2).exp() - edge) / (1.0 - edge)).max(0.0)
        }
        WindowShape::Welch => {
            let x = 2.0 * t - 1.0;
            1.0 - x * x
        }
        WindowShape::BlackmanHarris => {
            let a = TAU * t;
            0.35875 - 0.48829 * a.cos() + 0.14128 * (2.0 * a).cos() - 0.01168 * (3.0 * a).cos()
        }
        WindowShape::Sinc => {
            let x = 3.0 * PI * (2.0 * t - 1.0);
            let sinc = if x.abs() < 1e-6 { 1.0 } else { x.sin() / x };
            sinc * 0.5 * (1.0 - (TAU * t).cos())
        }
        WindowShape::Triangle => 1.0 - (2.0 * t - 1.0).abs(),
        WindowShape::Trapezoid => (4.0 * t.min(1.0 - t)).min(1.0),
        WindowShape::ExpDec => exp_dec(t),
        WindowShape::ExpDecRev => exp_dec(1.0 - t),
    }
}

/// `e^(-6t)` scaled to end at exact 0, with a 0.8 % linear fade-in.
fn exp_dec(t: f32) -> f32 {
    let edge = (-6.0f32).exp();
    let d = ((-6.0 * t).exp() - edge) / (1.0 - edge);
    let fade = (t / 0.008).min(1.0);
    (d * fade).max(0.0)
}

impl GrainWindows {
    /// Build all window LUTs (call off the audio thread, e.g. in `new()`).
    pub fn new() -> Self {
        let mut luts = [[0.0f32; WINDOW_LEN + 1]; NUM_SHAPES];
        let mut energy = [0.0f32; NUM_SHAPES];
        let mut mean = [0.0f32; NUM_SHAPES];
        let inv = 1.0 / WINDOW_LEN as f32;
        for (si, lut) in luts.iter_mut().enumerate() {
            let shape = SHAPES[si];
            for (i, dst) in lut.iter_mut().enumerate() {
                *dst = shape_at(shape, i as f32 * inv);
            }
            lut[0] = 0.0;
            lut[WINDOW_LEN] = 0.0;
        }
        for ((lut, e), m) in luts.iter().zip(energy.iter_mut()).zip(mean.iter_mut()) {
            let sum_sq: f64 = lut[..WINDOW_LEN].iter().map(|&w| (w as f64) * (w as f64)).sum();
            *e = (sum_sq / WINDOW_LEN as f64) as f32;
            *m = (lut[..WINDOW_LEN].iter().map(|&w| w as f64).sum::<f64>() / WINDOW_LEN as f64) as f32;
        }
        Self { luts, energy, mean }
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

    /// Mean-square energy of `shape` blended toward a flat window: `w' = amount * w + (1 - amount)`,
    /// `amount` in `0..1` (`1` = the plain shape, `0` = rectangular).
    #[inline]
    pub fn energy_with_amount(&self, shape: WindowShape, amount: f32) -> f32 {
        let a = amount.clamp(0.0, 1.0);
        let i = shape.idx();
        a * a * self.energy[i] + 2.0 * a * (1.0 - a) * self.mean[i] + (1.0 - a) * (1.0 - a)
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

    #[test]
    fn every_shape_starts_and_ends_at_zero_and_has_energy() {
        let w = GrainWindows::new();
        for shape in SHAPES {
            assert_eq!(w.sample(shape, 0.0), 0.0, "{shape:?}");
            assert_eq!(w.sample(shape, 1.0), 0.0, "{shape:?}");
            let peak = (0..=WINDOW_LEN).map(|i| w.lut(shape)[i]).fold(0.0f32, f32::max);
            assert!((peak - 1.0).abs() < 0.06, "{shape:?} peak {peak}");
            assert!(w.energy(shape) > 0.05 && w.energy(shape) <= 1.0, "{shape:?}");
        }
        // Exp Dec peaks early, its mirror late; the fade-in keeps the first step small.
        assert!(w.sample(WindowShape::ExpDec, 0.02) > 0.8);
        assert!(w.sample(WindowShape::ExpDecRev, 0.98) > 0.8);
        assert!(w.lut(WindowShape::ExpDec)[1] < 0.2);
        // Sinc rings below zero in its tails.
        assert!((0..WINDOW_LEN).any(|i| w.lut(WindowShape::Sinc)[i] < -0.05));
        assert_eq!(WindowShape::from_shape_index(0, WindowShape::Gauss), WindowShape::Gauss);
        assert_eq!(WindowShape::from_shape_index(7, WindowShape::Hann), WindowShape::ExpDecRev);
    }
}

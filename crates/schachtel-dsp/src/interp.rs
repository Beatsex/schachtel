//! Interpolation kernels for reading tables with guard samples.

/// 4-point, 3rd-order Hermite (Catmull-Rom) interpolation between `x0` and `x1`, `t` in [0, 1).
#[inline(always)]
pub fn hermite(xm1: f32, x0: f32, x1: f32, x2: f32, t: f32) -> f32 {
    let c1 = 0.5 * (x1 - xm1);
    let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    ((c3 * t + c2) * t + c1) * t + x0
}

/// Linear interpolation between `x0` and `x1`, `t` in [0, 1).
#[inline(always)]
pub fn linear(x0: f32, x1: f32, t: f32) -> f32 {
    x0 + (x1 - x0) * t
}

/// Interpolation quality, chosen once per block (never per sample).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InterpMode {
    /// 2-point linear (Eco quality).
    Linear,
    /// 4-point cubic Hermite (Normal/High quality).
    Hermite,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hermite_hits_nodes() {
        assert_eq!(hermite(1.0, 2.0, 3.0, 4.0, 0.0), 2.0);
        assert!((hermite(1.0, 2.0, 3.0, 4.0, 0.5) - 2.5).abs() < 1e-6);
        assert!((hermite(0.0, 0.0, 1.0, 0.0, 1.0) - 1.0).abs() < 1e-6);
    }
}

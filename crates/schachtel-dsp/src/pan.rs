//! Equal-power panning (control rate only: uses sin/cos).

/// Left/right gains for `pan` in [-1, 1] (-1 = left), equal power, centre = -3 dB per side.
#[inline]
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let a = (pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    let (s, c) = a.sin_cos();
    (c, s)
}

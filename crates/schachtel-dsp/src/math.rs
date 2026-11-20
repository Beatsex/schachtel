//! Cheap math for control-rate use. Nothing here is meant to run per sample per voice.

#[allow(clippy::excessive_precision)]
/// `2^x` for `x` in roughly -126..126. Relative error < 1e-6 (≈ 0.002 cents when used for pitch).
#[inline]
pub fn fast_exp2(x: f32) -> f32 {
    let x = x.clamp(-126.0, 126.0);
    let xi = x.floor();
    let f = x - xi;
    // Degree-6 Chebyshev fit of 2^f on [0, 1) (max rel. error ≈ 6e-9 before f32 rounding).
    let p = 1.000_000_006
        + f * (0.693_146_84
            + f * (0.240_231_1
                + f * (0.055_478_91 + f * (0.009_686_186 + f * (0.001_238_241_5 + f * 0.000_218_712_6)))));
    let bits = ((xi as i32 + 127) as u32) << 23;
    p * f32::from_bits(bits)
}

/// Decibels to linear gain.
#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    fast_exp2(db * (std::f32::consts::LOG2_10 / 20.0))
}

/// Linear gain to decibels (`-inf` for 0).
#[inline]
pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.log10()
}

/// MIDI note number (fractional) to frequency in Hz, A4 = 440 Hz.
#[inline]
pub fn note_to_hz(note: f32) -> f32 {
    440.0 * fast_exp2((note - 69.0) * (1.0 / 12.0))
}

/// Frequency ratio for a pitch offset in semitones.
#[inline]
pub fn semis_to_ratio(semis: f32) -> f32 {
    fast_exp2(semis * (1.0 / 12.0))
}

/// Replace values too small to matter (incl. denormals) by zero.
#[inline]
pub fn flush_tiny(x: f32) -> f32 {
    if x.abs() < 1.0e-20 {
        0.0
    } else {
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp2_accuracy() {
        let mut x = -40.0f32;
        while x < 40.0 {
            let exact = (x as f64).exp2();
            let approx = fast_exp2(x) as f64;
            assert!(((approx - exact) / exact).abs() < 1e-6, "x={x} exact={exact} approx={approx}");
            x += 0.0137;
        }
        assert_eq!(fast_exp2(0.0), 1.0);
        assert_eq!(fast_exp2(1.0), 2.0);
    }

    #[test]
    fn note_to_hz_reference() {
        assert!((note_to_hz(69.0) - 440.0).abs() < 1e-3);
        assert!((note_to_hz(81.0) - 880.0).abs() < 1e-3);
        assert!((note_to_hz(60.0) - 261.6256).abs() < 1e-3);
    }

    #[test]
    fn db_roundtrip() {
        for db in [-60.0f32, -12.0, -6.0, 0.0, 6.0] {
            assert!((gain_to_db(db_to_gain(db)) - db).abs() < 1e-3);
        }
    }
}

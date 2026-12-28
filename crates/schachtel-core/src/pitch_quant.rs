//! Per-oscillator pitch quantizer: snaps a pitch modulation offset to the steps of a scale.
//!
//! The scale is rooted on the played note: modulation `0` always stays `0`, `+7` semitones is a
//! fifth above whatever was played. Control rate only, never per sample.

/// Scale step masks, bit `n` set = semitone `n` above the root is allowed. Index = `osc*_pq_scale`.
const MASKS: [u16; 12] = [
    0,                // Off
    0b1111_1111_1111, // Chromatic
    0b1010_1011_0101, // Major: 0 2 4 5 7 9 11
    0b0101_1010_1101, // Minor: 0 2 3 5 7 8 10
    0b1001_1010_1101, // Harmonic Minor: 0 2 3 5 7 8 11
    0b0110_1010_1101, // Dorian: 0 2 3 5 7 9 10
    0b0110_1011_0101, // Mixolydian: 0 2 4 5 7 9 10
    0b0010_1001_0101, // Pentatonic Major: 0 2 4 7 9
    0b0100_1010_1001, // Pentatonic Minor: 0 3 5 7 10
    0b0101_0101_0101, // Whole Tone: 0 2 4 6 8 10
    0b0000_1000_0001, // Fifths: 0 7
    0b0000_0000_0001, // Octaves: 0
];

/// Quantizer settings of one oscillator, computed once per block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PitchQuant {
    mask: u16,
    amount: f32,
}

impl Default for PitchQuant {
    fn default() -> Self {
        Self { mask: 0, amount: 0.0 }
    }
}

impl PitchQuant {
    /// `scale` is the `osc*_pq_scale` choice index, `amount` in `[0, 1]`.
    pub fn new(scale: u32, amount: f32) -> Self {
        let mask = MASKS.get(scale as usize).copied().unwrap_or(0);
        Self { mask, amount: amount.clamp(0.0, 1.0) }
    }

    /// True when the quantizer changes anything.
    #[inline]
    pub fn is_active(self) -> bool {
        self.mask != 0 && self.amount > 0.0
    }

    /// Snap `semis` (pitch offset in semitones) to the scale, blended by the amount.
    #[inline]
    pub fn apply(self, semis: f32) -> f32 {
        if !self.is_active() || semis == 0.0 || !semis.is_finite() {
            return semis;
        }
        let oct = (semis / 12.0).floor();
        let r = semis - 12.0 * oct;
        // Nearest allowed degree in [0, 12], where 12 is the next octave's root.
        let mut best = 12.0f32;
        let mut best_d = (12.0 - r).abs();
        for n in 0..12u16 {
            if self.mask & (1 << n) != 0 {
                let d = (n as f32 - r).abs();
                if d < best_d {
                    best = n as f32;
                    best_d = d;
                }
            }
        }
        let snapped = 12.0 * oct + best;
        semis + self.amount * (snapped - semis)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_and_zero_amount_are_identity() {
        for x in [-30.3, -1.0, 0.0, 0.4, 7.7, 23.9] {
            assert_eq!(PitchQuant::new(0, 1.0).apply(x), x);
            assert_eq!(PitchQuant::new(2, 0.0).apply(x), x);
        }
    }

    #[test]
    fn major_snaps_to_scale_degrees_in_every_octave() {
        let q = PitchQuant::new(2, 1.0);
        assert_eq!(q.apply(1.2), 2.0); // between 0 and 2, nearer 2
        assert_eq!(q.apply(0.4), 0.0);
        assert_eq!(q.apply(3.4), 4.0);
        assert_eq!(q.apply(11.8), 12.0);
        assert_eq!(q.apply(-1.0), -1.0); // 11 below an octave root
        assert_eq!(q.apply(-2.9), -3.0); // -3 = 9 in the octave below
        assert_eq!(q.apply(14.1), 14.0);
    }

    #[test]
    fn pentatonic_minor_uses_its_own_mask() {
        let q = PitchQuant::new(8, 1.0);
        assert_eq!(q.apply(2.9), 3.0);
        assert_eq!(q.apply(9.2), 10.0);
    }

    #[test]
    fn amount_blends_and_output_is_finite() {
        let q = PitchQuant::new(11, 0.5); // octaves only
                                          // 5 st snaps to 0 (nearer than 12); half amount lands halfway.
        assert!((q.apply(5.0) - 2.5).abs() < 1e-6);
        assert!(q.apply(f32::NAN).is_nan()); // passed through untouched, never used by the synth
    }
}

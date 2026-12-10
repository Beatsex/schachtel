//! Real-time phase-domain wavetable warp modes (M5c): two chainable warp slots per wavetable
//! oscillator running inside the phase→table lookup with mipmap band-limiting from the warp's
//! effective frequency slope.
//!
//! All functions are branch-light, allocation-free, `Copy`, and identity (`u -> u`) when
//! `mode == Off` or `amount == 0.0`.

/// Number of control points in the drawable [`PhaseWarpMode::Remap`] phase LUT (`0..=16`).
pub const REMAP_POINTS: usize = 17;

/// Phase-domain wavetable warp mode (`oscN_warp{1,2}_mode` registry enum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PhaseWarpMode {
    /// Bypass: bit-identical to unwarped lookup.
    #[default]
    Off = 0,
    /// Hard-sync style phase multiplication (`1×..8×` wrapped to `[0, 1)`).
    Sync = 1,
    /// Asymmetric phase bend toward cycle end (`u^k`, `k >= 1`).
    BendPlus = 2,
    /// Asymmetric phase bend toward cycle start (`1 - (1 - u)^k`).
    BendMinus = 3,
    /// Symmetric phase bend around cycle center (`0.5`).
    BendBi = 4,
    /// Phase mirror / triangle fold (`1×..4×`).
    Mirror = 5,
    /// Pulse-width phase compression/expansion around split point `d`.
    Pwm = 6,
    /// Phase quantization (sample-and-hold staircasing of the wavetable frame).
    Quantize = 7,
    /// Polarity flip of the trailing portion of the cycle (with short anti-click ramp).
    Flip = 8,
    /// Drawable 17-point phase remap curve blended by `amount`.
    Remap = 9,
}

impl PhaseWarpMode {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Sync,
            2 => Self::BendPlus,
            3 => Self::BendMinus,
            4 => Self::BendBi,
            5 => Self::Mirror,
            6 => Self::Pwm,
            7 => Self::Quantize,
            8 => Self::Flip,
            9 => Self::Remap,
            _ => Self::Off,
        }
    }
}

/// One phase-warp slot (`mode` + `amount` in `[0, 1]`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhaseWarpSlot {
    pub mode: PhaseWarpMode,
    pub amount: f32,
}

impl PhaseWarpSlot {
    /// True when this slot has a non-zero effect.
    #[inline]
    pub fn is_active(self) -> bool {
        self.mode != PhaseWarpMode::Off && self.amount > 1e-6
    }
}

/// Default 17-point S-curve / wavefold phase remap LUT (`u in [0, 1] -> [0, 1]`).
pub fn default_remap_lut() -> [f32; REMAP_POINTS] {
    let mut lut = [0.0f32; REMAP_POINTS];
    for (i, out) in lut.iter_mut().enumerate() {
        let u = i as f32 / (REMAP_POINTS - 1) as f32;
        // Smooth S-curve fold: compresses extremes, steepens center.
        let s = u * u * (3.0 - 2.0 * u);
        *out = (0.5 * s + 0.5 * (u * 2.0).sin().abs()).clamp(0.0, 1.0);
    }
    lut[0] = 0.0;
    lut[REMAP_POINTS - 1] = 1.0;
    lut
}

/// One phase-warp slot with its amount-dependent constants computed once per block, so the
/// per-sample path does no `powf` or constant math. Identity when the slot is inactive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PreparedWarp {
    mode: PhaseWarpMode,
    /// Clamped amount `[0, 1]`.
    a: f32,
    /// Mode constant: Sync ratio, Bend exponent, Mirror multiplier, PWM split, Quantize steps or
    /// Flip edge.
    c: f32,
}

impl PreparedWarp {
    /// Precompute `slot`'s per-block constants (control rate).
    #[inline]
    pub fn new(slot: PhaseWarpSlot) -> Self {
        let a = slot.amount.clamp(0.0, 1.0);
        if slot.mode == PhaseWarpMode::Off || a <= 1e-6 {
            return Self::default();
        }
        let c = match slot.mode {
            PhaseWarpMode::Off | PhaseWarpMode::Remap => 0.0,
            PhaseWarpMode::Sync => 1.0 + 7.0 * a,
            PhaseWarpMode::BendPlus | PhaseWarpMode::BendMinus | PhaseWarpMode::BendBi => 1.0 + 5.0 * a,
            PhaseWarpMode::Mirror => 1.0 + 3.0 * a,
            // Split point moves from 0.5 down to 0.05 as amount goes 0 -> 1.
            PhaseWarpMode::Pwm => (0.5 - 0.45 * a).max(0.05),
            // 256 steps down to 2 steps, smoothly blended with unquantized phase.
            PhaseWarpMode::Quantize => (256.0 * (2.0f32).powf(-7.0 * a)).max(2.0),
            PhaseWarpMode::Flip => 1.0 - a,
        };
        Self { mode: slot.mode, a, c }
    }

    /// True when this slot changes the phase or sign (same test as [`PhaseWarpSlot::is_active`]).
    #[inline]
    pub fn is_active(self) -> bool {
        self.mode != PhaseWarpMode::Off
    }

    /// Apply this slot to normalized phase `u` in `[0, 1)`.
    /// Returns `(warped_u in [0, 1), amplitude_sign_mul)`.
    #[inline(always)]
    pub fn apply(self, u: f32, remap_lut: &[f32; REMAP_POINTS]) -> (f32, f32) {
        let (a, c) = (self.a, self.c);
        match self.mode {
            PhaseWarpMode::Off => (u, 1.0),
            PhaseWarpMode::Sync => {
                let p = u * c;
                (p - p.floor(), 1.0)
            }
            PhaseWarpMode::BendPlus => (u.clamp(0.0, 1.0).powf(c).min(0.999_999), 1.0),
            PhaseWarpMode::BendMinus => ((1.0 - (1.0 - u.clamp(0.0, 1.0)).powf(c)).clamp(0.0, 0.999_999), 1.0),
            PhaseWarpMode::BendBi => {
                let w = if u < 0.5 { 0.5 * (2.0 * u).powf(c) } else { 1.0 - 0.5 * (2.0 * (1.0 - u)).powf(c) };
                (w.clamp(0.0, 0.999_999), 1.0)
            }
            PhaseWarpMode::Mirror => {
                let p = u * c;
                let seg = p.floor() as i32;
                let f = p - seg as f32;
                let w = if seg & 1 == 1 { 1.0 - f } else { f };
                (w.clamp(0.0, 0.999_999), 1.0)
            }
            PhaseWarpMode::Pwm => {
                let d = c;
                let w = if u < d { 0.5 * (u / d) } else { 0.5 + 0.5 * ((u - d) / (1.0 - d)) };
                (w.clamp(0.0, 0.999_999), 1.0)
            }
            PhaseWarpMode::Quantize => {
                let q = (u * c).floor() / c;
                let w = u + (q - u) * a;
                (w.clamp(0.0, 0.999_999), 1.0)
            }
            PhaseWarpMode::Flip => {
                // Invert polarity over the trailing `a` fraction of the cycle, with a 1% linear
                // crossfade at the flip boundary to avoid harsh DC/aliasing spikes.
                let edge = c;
                let width = 0.01;
                let sign = if u <= edge {
                    1.0
                } else if u < edge + width {
                    1.0 - 2.0 * ((u - edge) / width)
                } else {
                    -1.0
                };
                (u, sign)
            }
            PhaseWarpMode::Remap => {
                let pos = (u * (REMAP_POINTS - 1) as f32).clamp(0.0, (REMAP_POINTS - 1) as f32);
                let i0 = (pos.floor() as usize).min(REMAP_POINTS - 2);
                let f = pos - i0 as f32;
                let mapped = remap_lut[i0] + (remap_lut[i0 + 1] - remap_lut[i0]) * f;
                let w = u + (mapped - u) * a;
                (w.clamp(0.0, 0.999_999), 1.0)
            }
        }
    }
}

/// Apply one phase-warp slot to normalized phase `u` in `[0, 1)`.
/// Returns `(warped_u in [0, 1), amplitude_sign_mul)`. Prepares the slot on every call; per-sample
/// loops use [`PreparedWarp`] instead.
#[inline(always)]
pub fn apply_slot(u: f32, slot: PhaseWarpSlot, remap_lut: &[f32; REMAP_POINTS]) -> (f32, f32) {
    PreparedWarp::new(slot).apply(u, remap_lut)
}

/// Apply two chained prepared warp slots (`w[0]` → `w[1]`) to normalized phase `u` in `[0, 1)`.
/// Returns `(warped_u in [0, 1), amplitude_sign_mul)`.
#[inline(always)]
pub fn apply_phase_warp(u: f32, w: [PreparedWarp; 2], remap_lut: &[f32; REMAP_POINTS]) -> (f32, f32) {
    let (u1, s1) = w[0].apply(u, remap_lut);
    let (u2, s2) = w[1].apply(u1, remap_lut);
    (u2, s1 * s2)
}

/// Peak frequency multiplier (`>= 1.0`) of one warp slot, used to select a band-limited mipmap
/// level from the warped oscillator's effective instantaneous frequency.
#[inline]
pub fn slot_freq_scale(slot: PhaseWarpSlot) -> f32 {
    let a = slot.amount.clamp(0.0, 1.0);
    if slot.mode == PhaseWarpMode::Off || a <= 1e-6 {
        return 1.0;
    }
    match slot.mode {
        PhaseWarpMode::Off => 1.0,
        PhaseWarpMode::Sync => 1.0 + 7.0 * a,
        PhaseWarpMode::BendPlus | PhaseWarpMode::BendMinus | PhaseWarpMode::BendBi => 1.0 + 5.0 * a,
        PhaseWarpMode::Mirror => 1.0 + 3.0 * a,
        PhaseWarpMode::Pwm => {
            let d = (0.5 - 0.45 * a).max(0.05);
            0.5 / d
        }
        PhaseWarpMode::Quantize => 1.0 + 4.0 * a,
        PhaseWarpMode::Flip => 1.0 + 3.0 * a,
        PhaseWarpMode::Remap => 1.0 + 3.0 * a,
    }
}

/// Combined effective frequency scale for two chained warp slots.
#[inline]
pub fn effective_freq_scale(slot1: PhaseWarpSlot, slot2: PhaseWarpSlot) -> f32 {
    (slot_freq_scale(slot1) * slot_freq_scale(slot2)).min(32.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_amount_and_off_are_exact_identity() {
        let lut = default_remap_lut();
        for mode_idx in 0..=9 {
            let mode = PhaseWarpMode::from_index(mode_idx);
            let slot = PhaseWarpSlot { mode, amount: 0.0 };
            assert_eq!(slot_freq_scale(slot), 1.0);
            for i in 0..16 {
                let u = i as f32 / 16.0;
                assert_eq!(apply_slot(u, slot, &lut), (u, 1.0));
            }
        }
    }

    #[test]
    fn prepared_chain_matches_chained_slots() {
        let lut = default_remap_lut();
        for m1 in 0..=9 {
            for m2 in 0..=9 {
                for a in [0.0, 1e-7, 0.13, 0.5, 0.87, 1.0] {
                    let s1 = PhaseWarpSlot { mode: PhaseWarpMode::from_index(m1), amount: a };
                    let s2 = PhaseWarpSlot { mode: PhaseWarpMode::from_index(m2), amount: 1.0 - a };
                    let w = [PreparedWarp::new(s1), PreparedWarp::new(s2)];
                    assert_eq!(w[0].is_active(), s1.is_active());
                    for i in 0..97 {
                        let u = i as f32 / 97.0;
                        let (u1, g1) = apply_slot(u, s1, &lut);
                        let (u2, g2) = apply_slot(u1, s2, &lut);
                        assert_eq!(apply_phase_warp(u, w, &lut), (u2, g1 * g2), "{m1} {m2} {a} {u}");
                    }
                }
            }
        }
    }

    #[test]
    fn all_warp_modes_stay_in_unit_range_and_scale_freq() {
        let lut = default_remap_lut();
        for mode_idx in 1..=9 {
            let mode = PhaseWarpMode::from_index(mode_idx);
            let slot = PhaseWarpSlot { mode, amount: 0.65 };
            assert!(slot_freq_scale(slot) > 1.0, "{mode:?} must scale effective frequency");
            for i in 0..64 {
                let u = i as f32 / 64.0;
                let (w, s) = apply_slot(u, slot, &lut);
                assert!(w.is_finite() && (0.0..1.0).contains(&w), "{mode:?} u={u} -> w={w}");
                assert!(s.is_finite() && (-1.0..=1.0).contains(&s), "{mode:?} u={u} -> s={s}");
            }
        }
    }
}

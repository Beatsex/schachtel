//! DAHDSR envelope (Delay, Attack, Hold, Decay, Sustain, Release) with per-segment curve
//! shaping evaluated at control rate. Plain ADSR (delay = 0, hold = 0, curves = 0) takes a
//! bit-identical fast path. Callers ramp linearly between control points.

/// Envelope stage.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Finished; output 0.
    Idle,
    /// Waiting before attack starts (output stays at `stage_start`, 0 from idle).
    Delay,
    /// Rising to 1.
    Attack,
    /// Holding at 1 after attack completes.
    Hold,
    /// Falling to sustain.
    Decay,
    /// Holding at sustain.
    Sustain,
    /// Falling to 0.
    Release,
}

/// Value below which a releasing envelope ends (-80 dB).
pub const END_LEVEL: f32 = 1.0e-4;
/// ln(1000): decay/release times are the time to fall by 60 dB of the remaining distance.
const LN_1000: f32 = 6.907_755;

/// Per-sample-rate coefficients derived from DAHDSR times & curves; recompute when params change.
#[derive(Copy, Clone, Debug)]
pub struct AdsrCoefs {
    /// Delay duration in samples (0 = skip delay).
    pub delay_samples: f32,
    /// Attack increment per sample (linear).
    pub attack_step: f32,
    /// Attack duration in samples (for curved segments).
    pub attack_samples: f32,
    /// Hold duration in samples (0 = skip hold).
    pub hold_samples: f32,
    /// Per-sample decay multiplier (exponential).
    pub decay_k: f32,
    /// Decay duration in samples (for curved segments).
    pub decay_samples: f32,
    /// Sustain level 0..1.
    pub sustain: f32,
    /// Per-sample release multiplier (exponential).
    pub release_k: f32,
    /// Release duration in samples (for curved segments).
    pub release_samples: f32,
    /// Attack segment curve tension in `[-1, 1]` (`0` = linear).
    pub attack_curve: f32,
    /// Decay segment curve tension in `[-1, 1]` (`0` = classic exponential).
    pub decay_curve: f32,
    /// Release segment curve tension in `[-1, 1]` (`0` = classic exponential).
    pub release_curve: f32,
}

impl AdsrCoefs {
    /// Build plain ADSR coefficients (delay = 0, hold = 0, curves = 0) from times in seconds.
    pub fn new(attack_s: f32, decay_s: f32, sustain: f32, release_s: f32, sample_rate: f32) -> Self {
        Self::new_dahdsr(0.0, attack_s, 0.0, decay_s, sustain, release_s, 0.0, 0.0, 0.0, sample_rate)
    }

    /// Build full DAHDSR coefficients with per-segment curve shaping (`-1..1`).
    #[allow(clippy::too_many_arguments)]
    pub fn new_dahdsr(
        delay_s: f32,
        attack_s: f32,
        hold_s: f32,
        decay_s: f32,
        sustain: f32,
        release_s: f32,
        attack_curve: f32,
        decay_curve: f32,
        release_curve: f32,
        sample_rate: f32,
    ) -> Self {
        let sr = sample_rate.max(1.0);
        let samples = |t: f32| (t.max(0.0005) * sr).max(1.0);
        let atk_s = samples(attack_s);
        let dec_s = samples(decay_s);
        let rel_s = samples(release_s);
        Self {
            delay_samples: delay_s.max(0.0) * sr,
            attack_step: 1.0 / atk_s,
            attack_samples: atk_s,
            hold_samples: hold_s.max(0.0) * sr,
            decay_k: (-LN_1000 / dec_s).exp(),
            decay_samples: dec_s,
            sustain: if sustain.is_finite() { sustain.clamp(0.0, 1.0) } else { 0.0 },
            release_k: (-LN_1000 / rel_s).exp(),
            release_samples: rel_s,
            attack_curve: if attack_curve.is_finite() { attack_curve.clamp(-1.0, 1.0) } else { 0.0 },
            decay_curve: if decay_curve.is_finite() { decay_curve.clamp(-1.0, 1.0) } else { 0.0 },
            release_curve: if release_curve.is_finite() { release_curve.clamp(-1.0, 1.0) } else { 0.0 },
        }
    }

    /// Return a copy with Attack, Decay and Release times scaled by positive multipliers.
    #[inline]
    pub fn scaled(&self, atk_mul: f32, dec_mul: f32, rel_mul: f32, sample_rate: f32) -> Self {
        let mut out = *self;
        if (atk_mul - 1.0).abs() > 1e-4 {
            let atk = (self.attack_samples * atk_mul.clamp(0.0625, 16.0)).max(0.0005 * sample_rate.max(1.0)).max(1.0);
            out.attack_samples = atk;
            out.attack_step = 1.0 / atk;
        }
        if (dec_mul - 1.0).abs() > 1e-4 {
            let dec = (self.decay_samples * dec_mul.clamp(0.0625, 16.0)).max(0.0005 * sample_rate.max(1.0)).max(1.0);
            out.decay_samples = dec;
            out.decay_k = (-LN_1000 / dec).exp();
        }
        if (rel_mul - 1.0).abs() > 1e-4 {
            let rel = (self.release_samples * rel_mul.clamp(0.0625, 16.0)).max(0.0005 * sample_rate.max(1.0)).max(1.0);
            out.release_samples = rel;
            out.release_k = (-LN_1000 / rel).exp();
        }
        out
    }
}

/// Shape normalized progress `t in [0, 1]` with segment tension `c in [-1, 1]`.
#[inline]
fn shape_curve(t: f32, c: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if c.abs() <= 1e-4 {
        t
    } else {
        t.powf(crate::math::fast_exp2(c * 3.0))
    }
}

/// DAHDSR state for one voice.
#[derive(Copy, Clone, Debug)]
pub struct Adsr {
    stage: Stage,
    value: f32,
    /// Per-note release multiplier (e.g. from release velocity); 0 = use the shared coefficient.
    release_k: f32,
    /// Elapsed samples inside the current Delay / Hold / curved stage.
    stage_pos: f32,
    /// Starting level when entering the current Attack / Decay / Release stage.
    stage_start: f32,
}

impl Default for Adsr {
    fn default() -> Self {
        Self { stage: Stage::Idle, value: 0.0, release_k: 0.0, stage_pos: 0.0, stage_start: 0.0 }
    }
}

/// Per-sample release multiplier for a release time in seconds (for [`Adsr::note_off_with`]).
pub fn release_coef(release_s: f32, sample_rate: f32) -> f32 {
    (-LN_1000 / (release_s.max(0.0005) * sample_rate.max(1.0)).max(1.0)).exp()
}

impl Adsr {
    /// Start (or restart from the current level, click-free) the attack.
    pub fn note_on(&mut self) {
        self.stage = Stage::Attack;
        self.release_k = 0.0;
        self.stage_pos = 0.0;
        self.stage_start = self.value;
    }

    /// Start (or restart) honoring [`AdsrCoefs::delay_samples`].
    pub fn note_on_with(&mut self, c: &AdsrCoefs) {
        self.release_k = 0.0;
        self.stage_pos = 0.0;
        self.stage_start = self.value;
        self.stage = if c.delay_samples > 0.5 { Stage::Delay } else { Stage::Attack };
    }

    /// Enter release from wherever the envelope is.
    pub fn note_off(&mut self) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
            self.stage_pos = 0.0;
            self.stage_start = self.value;
        }
    }

    /// Enter release with this note's own per-sample release multiplier (see [`release_coef`]).
    pub fn note_off_with(&mut self, release_k: f32) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
            self.release_k = release_k;
            self.stage_pos = 0.0;
            self.stage_start = self.value;
        }
    }

    /// Stop immediately.
    pub fn reset(&mut self) {
        self.stage = Stage::Idle;
        self.value = 0.0;
        self.release_k = 0.0;
        self.stage_pos = 0.0;
        self.stage_start = 0.0;
    }

    /// Current stage.
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// Current value 0..1.
    pub fn value(&self) -> f32 {
        self.value
    }

    /// Advance by `n` samples and return the value at the end of that span.
    pub fn advance(&mut self, c: &AdsrCoefs, n: usize) -> f32 {
        let n_f = n as f32;
        match self.stage {
            Stage::Idle => {}
            Stage::Delay => {
                self.stage_pos += n_f;
                if self.stage_pos >= c.delay_samples {
                    self.stage = Stage::Attack;
                    self.stage_pos = 0.0;
                    self.stage_start = self.value;
                }
            }
            Stage::Attack => {
                if c.attack_curve.abs() <= 1e-4 {
                    self.value += c.attack_step * n_f;
                    if self.value >= 1.0 {
                        self.value = 1.0;
                        self.stage_pos = 0.0;
                        self.stage_start = 1.0;
                        self.stage = if c.hold_samples > 0.5 { Stage::Hold } else { Stage::Decay };
                    }
                } else {
                    self.stage_pos = (self.stage_pos + n_f / c.attack_samples.max(1.0)).min(1.0);
                    let t = self.stage_pos;
                    let s = shape_curve(t, c.attack_curve);
                    self.value = (self.stage_start + (1.0 - self.stage_start) * s).clamp(0.0, 1.0);
                    if t >= 1.0 || self.value >= 1.0 {
                        self.value = 1.0;
                        self.stage_pos = 0.0;
                        self.stage_start = 1.0;
                        self.stage = if c.hold_samples > 0.5 { Stage::Hold } else { Stage::Decay };
                    }
                }
            }
            Stage::Hold => {
                self.value = 1.0;
                self.stage_pos += n_f;
                if self.stage_pos >= c.hold_samples {
                    self.stage_pos = 0.0;
                    self.stage_start = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                if c.decay_curve.abs() <= 1e-4 {
                    let k = c.decay_k.powi(n as i32);
                    self.value = c.sustain + (self.value - c.sustain) * k;
                    if (self.value - c.sustain).abs() < END_LEVEL {
                        self.value = c.sustain;
                        self.stage = Stage::Sustain;
                    }
                } else {
                    self.stage_pos = (self.stage_pos + n_f / c.decay_samples.max(1.0)).min(1.0);
                    let t = self.stage_pos;
                    let s = shape_curve(t, c.decay_curve);
                    self.value = (self.stage_start + (c.sustain - self.stage_start) * s).clamp(0.0, 1.0);
                    if t >= 1.0 {
                        self.value = c.sustain;
                        self.stage = Stage::Sustain;
                    }
                }
            }
            // Follow sustain changes with the decay curve instead of jumping (no zipper noise).
            Stage::Sustain => {
                self.value = c.sustain + (self.value - c.sustain) * c.decay_k.powi(n as i32);
            }
            Stage::Release => {
                if c.release_curve.abs() <= 1e-4 {
                    let k = if self.release_k > 0.0 { self.release_k } else { c.release_k };
                    self.value *= k.powi(n as i32);
                    if self.value < END_LEVEL {
                        self.value = 0.0;
                        self.stage = Stage::Idle;
                    }
                } else {
                    let eff_samples = if self.release_k > 0.0 {
                        (-LN_1000 / self.release_k.ln().min(-1e-6)).max(1.0)
                    } else {
                        c.release_samples
                    };
                    self.stage_pos = (self.stage_pos + n_f / eff_samples.max(1.0)).min(1.0);
                    let t = self.stage_pos;
                    let s = shape_curve(t, c.release_curve);
                    self.value = (self.stage_start * (1.0 - s)).max(0.0);
                    if t >= 1.0 || self.value < END_LEVEL {
                        self.value = 0.0;
                        self.stage = Stage::Idle;
                    }
                }
            }
        }
        self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_cycle_ends_idle() {
        let c = AdsrCoefs::new(0.01, 0.1, 0.5, 0.1, 48_000.0);
        let mut e = Adsr::default();
        e.note_on();
        let mut t = 0;
        while e.stage() != Stage::Sustain && t < 48_000 {
            e.advance(&c, 32);
            t += 32;
        }
        assert_eq!(e.stage(), Stage::Sustain);
        assert!((e.value() - 0.5).abs() < 1e-3);
        e.note_off();
        let mut t = 0;
        while e.stage() != Stage::Idle && t < 48_000 {
            e.advance(&c, 32);
            t += 32;
        }
        assert_eq!(e.value(), 0.0);
        // -80 dB from 0.5 with a 0.1 s / -60 dB release ≈ 0.12 s.
        assert!(t < 7000, "release took {t} samples");
    }

    #[test]
    fn dahdsr_delay_hold_and_curves_behave_smoothly() {
        let sr = 48_000.0;
        let c = AdsrCoefs::new_dahdsr(0.02, 0.04, 0.03, 0.05, 0.4, 0.05, 0.5, -0.5, 0.5, sr);
        let mut e = Adsr::default();
        e.note_on_with(&c);
        assert_eq!(e.stage(), Stage::Delay);
        // First 15 ms (720 samples) stay in Delay at 0.
        for _ in 0..22 {
            assert_eq!(e.advance(&c, 32), 0.0);
        }
        assert_eq!(e.stage(), Stage::Delay);
        // Advance through Attack into Hold.
        let mut t = 0;
        while e.stage() != Stage::Hold && t < 48_000 {
            e.advance(&c, 32);
            t += 32;
        }
        assert_eq!(e.stage(), Stage::Hold);
        assert_eq!(e.value(), 1.0);
        // Advance through Hold into Decay -> Sustain.
        let mut hold_samples = 0;
        while e.stage() == Stage::Hold && hold_samples < 48_000 {
            assert_eq!(e.advance(&c, 32), 1.0);
            hold_samples += 32;
        }
        assert!((hold_samples as f32 - 0.03 * sr).abs() < 64.0, "hold took {hold_samples}");
        while e.stage() != Stage::Sustain && t < 48_000 {
            e.advance(&c, 32);
            t += 32;
        }
        assert_eq!(e.stage(), Stage::Sustain);
        assert!((e.value() - 0.4).abs() < 1e-4);
        e.note_off();
        while e.stage() != Stage::Idle && t < 48_000 {
            e.advance(&c, 32);
            t += 32;
        }
        assert_eq!(e.value(), 0.0);
    }
}

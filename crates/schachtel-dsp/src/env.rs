//! ADSR envelope evaluated at control rate. Callers ramp linearly between control points.

/// Envelope stage.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Finished; output 0.
    Idle,
    /// Linear rise to 1.
    Attack,
    /// Exponential fall to sustain.
    Decay,
    /// Holding at sustain.
    Sustain,
    /// Exponential fall to 0.
    Release,
}

/// Value below which a releasing envelope ends (-80 dB).
pub const END_LEVEL: f32 = 1.0e-4;
/// ln(1000): decay/release times are the time to fall by 60 dB of the remaining distance.
const LN_1000: f32 = 6.907_755;

/// Per-sample-rate coefficients derived from ADSR times; recompute when times change.
#[derive(Copy, Clone, Debug)]
pub struct AdsrCoefs {
    /// Attack increment per sample (linear).
    pub attack_step: f32,
    /// Per-sample decay multiplier.
    pub decay_k: f32,
    /// Sustain level 0..1.
    pub sustain: f32,
    /// Per-sample release multiplier.
    pub release_k: f32,
}

impl AdsrCoefs {
    /// Build from attack/decay/release in seconds, sustain 0..1, sample rate in Hz.
    pub fn new(attack_s: f32, decay_s: f32, sustain: f32, release_s: f32, sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let samples = |t: f32| (t.max(0.0005) * sr).max(1.0);
        Self {
            attack_step: 1.0 / samples(attack_s),
            decay_k: (-LN_1000 / samples(decay_s)).exp(),
            sustain: sustain.clamp(0.0, 1.0),
            release_k: (-LN_1000 / samples(release_s)).exp(),
        }
    }
}

/// ADSR state for one voice.
#[derive(Copy, Clone, Debug)]
pub struct Adsr {
    stage: Stage,
    value: f32,
    /// Per-note release multiplier (e.g. from release velocity); 0 = use the shared coefficient.
    release_k: f32,
}

impl Default for Adsr {
    fn default() -> Self {
        Self { stage: Stage::Idle, value: 0.0, release_k: 0.0 }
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
    }

    /// Enter release from wherever the envelope is.
    pub fn note_off(&mut self) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
        }
    }

    /// Enter release with this note's own per-sample release multiplier (see [`release_coef`]).
    pub fn note_off_with(&mut self, release_k: f32) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
            self.release_k = release_k;
        }
    }

    /// Stop immediately.
    pub fn reset(&mut self) {
        self.stage = Stage::Idle;
        self.value = 0.0;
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
            Stage::Attack => {
                self.value += c.attack_step * n_f;
                if self.value >= 1.0 {
                    self.value = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                let k = c.decay_k.powi(n as i32);
                self.value = c.sustain + (self.value - c.sustain) * k;
                if (self.value - c.sustain).abs() < END_LEVEL {
                    self.value = c.sustain;
                    self.stage = Stage::Sustain;
                }
            }
            // Follow sustain changes with the decay curve instead of jumping (no zipper noise).
            Stage::Sustain => {
                self.value = c.sustain + (self.value - c.sustain) * c.decay_k.powi(n as i32);
            }
            Stage::Release => {
                let k = if self.release_k > 0.0 { self.release_k } else { c.release_k };
                self.value *= k.powi(n as i32);
                if self.value < END_LEVEL {
                    self.value = 0.0;
                    self.stage = Stage::Idle;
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
}

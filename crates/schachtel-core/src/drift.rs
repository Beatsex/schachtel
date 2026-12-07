//! Analog Drift: slow, smooth random wandering per voice and oscillator, generated at the
//! control rate only (no per-sample work, and none at all while the amount is 0).

use schachtel_dsp::rng::{hash_seed, XorShift32};
use schachtel_dsp::CONTROL_BLOCK;

/// Signals per voice: pitch of Osc 1-3, then wavetable position of Osc 1-3.
pub const DRIFT_SIGNALS: usize = 6;
/// Peak wandering pitch deviation at full amount, in cents.
pub const DRIFT_PITCH_CENTS: f32 = 8.0;
/// Peak fixed per-note, per-osc pitch offset at full amount, in cents.
pub const DRIFT_STATIC_CENTS: f32 = 3.0;
/// Peak wavetable position deviation at full amount, in frames of the table.
pub const DRIFT_POS_FRAMES: f32 = 0.4;
/// Upper limit of the wavetable position deviation (fraction of the range), for short tables.
pub const DRIFT_POS_MAX: f32 = 0.02;

/// Mean rate at which a signal picks a new random target, in Hz (a little different per signal).
const TARGET_HZ: [f32; DRIFT_SIGNALS] = [0.7, 1.0, 1.4, 0.55, 0.85, 1.25];
/// Time constant of the glide toward the target, in seconds.
const GLIDE_S: f32 = 0.25;

/// Wavetable position drifted by `wander` in `[-1, 1]` at `amount`: the excursion is
/// `DRIFT_POS_FRAMES` frames of a `frames`-frame table (at most `DRIFT_POS_MAX` of the range),
/// reflected at the edges of `[0, 1]` so it stays symmetric there.
#[inline]
pub fn drift_pos(pos: f32, amount: f32, wander: f32, frames: usize) -> f32 {
    let range = (DRIFT_POS_FRAMES / frames.saturating_sub(1).max(1) as f32).min(DRIFT_POS_MAX);
    let mut p = pos + amount * wander * range;
    if p < 0.0 {
        p = -p;
    } else if p > 1.0 {
        p = 2.0 - p;
    }
    p.clamp(0.0, 1.0)
}

/// Sample-rate dependent constants, computed once in `prepare`.
#[derive(Clone, Copy, Debug)]
pub struct DriftRates {
    /// One-pole coefficient per control block.
    coef: f32,
    /// Mean control blocks between new targets.
    interval: [u32; DRIFT_SIGNALS],
}

impl DriftRates {
    /// Constants for a sample rate in Hz.
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let blocks_per_s = sr / CONTROL_BLOCK as f32;
        Self {
            coef: 1.0 - (-(CONTROL_BLOCK as f32) / (GLIDE_S * sr)).exp(),
            interval: TARGET_HZ.map(|hz| ((blocks_per_s / hz) as u32).max(2)),
        }
    }
}

/// Per-voice drift state.
#[derive(Clone, Copy, Debug)]
pub struct VoiceDrift {
    rng: XorShift32,
    left: [u32; DRIFT_SIGNALS],
    target: [f32; DRIFT_SIGNALS],
    /// Signal values at the last two control-block steps (the output interpolates between them).
    prev: [f32; DRIFT_SIGNALS],
    next: [f32; DRIFT_SIGNALS],
    /// Samples elapsed since the last step, `< CONTROL_BLOCK`.
    acc: u32,
    /// Fixed offsets of this note, `[-1, 1]` per oscillator.
    stat: [f32; 3],
}

impl Default for VoiceDrift {
    fn default() -> Self {
        Self {
            rng: XorShift32::new(1),
            left: [1; DRIFT_SIGNALS],
            target: [0.0; DRIFT_SIGNALS],
            prev: [0.0; DRIFT_SIGNALS],
            next: [0.0; DRIFT_SIGNALS],
            acc: 0,
            stat: [0.0; 3],
        }
    }
}

impl VoiceDrift {
    /// Re-seed at note-on from the note's deterministic seed.
    pub fn note_on(&mut self, seed: u32, rates: &DriftRates) {
        self.rng = XorShift32::new(hash_seed(seed, 0xD21F));
        for s in self.stat.iter_mut() {
            *s = self.rng.next_bipolar();
        }
        for i in 0..DRIFT_SIGNALS {
            self.target[i] = self.rng.next_bipolar();
            self.prev[i] = 0.0;
            self.next[i] = 0.0;
            self.left[i] = 1 + self.rng.next_u32() % rates.interval[i];
        }
        self.acc = 0;
    }

    /// Fixed per-note offsets of Osc 1-3 in `[-1, 1]`.
    #[inline]
    pub fn stat(&self) -> [f32; 3] {
        self.stat
    }

    /// Advance by `len` samples. The signals step every `CONTROL_BLOCK` samples counted from
    /// note-on, whatever the chunking; returns the interpolated signals at the start and at the
    /// end of the chunk, each in `[-1, 1]`.
    pub fn advance(&mut self, len: u32, rates: &DriftRates) -> ([f32; DRIFT_SIGNALS], [f32; DRIFT_SIGNALS]) {
        const INV: f32 = 1.0 / CONTROL_BLOCK as f32;
        let before = self.lerp(self.acc as f32 * INV);
        self.acc += len;
        while self.acc >= CONTROL_BLOCK as u32 {
            self.acc -= CONTROL_BLOCK as u32;
            self.prev = self.next;
            self.step(rates);
        }
        (before, self.lerp(self.acc as f32 * INV))
    }

    /// One control-block step of every signal.
    fn step(&mut self, rates: &DriftRates) {
        for i in 0..DRIFT_SIGNALS {
            self.left[i] -= 1;
            if self.left[i] == 0 {
                self.target[i] = self.rng.next_bipolar();
                let iv = rates.interval[i];
                self.left[i] = iv / 2 + 1 + self.rng.next_u32() % iv;
            }
            self.next[i] += (self.target[i] - self.next[i]) * rates.coef;
        }
    }

    #[inline]
    fn lerp(&self, t: f32) -> [f32; DRIFT_SIGNALS] {
        std::array::from_fn(|i| self.prev[i] + (self.next[i] - self.prev[i]) * t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        seeds: u32,
        sr: f32,
        seconds: f32,
        mut f: impl FnMut(&VoiceDrift, [f32; DRIFT_SIGNALS]),
    ) -> [u32; DRIFT_SIGNALS] {
        let rates = DriftRates::new(sr);
        let steps = (seconds * sr / CONTROL_BLOCK as f32) as u32;
        let mut changes = [0u32; DRIFT_SIGNALS];
        for seed in 0..seeds {
            let mut d = VoiceDrift::default();
            d.note_on(hash_seed(seed, 60), &rates);
            for _ in 0..steps {
                let t = d.target;
                let (_, after) = d.advance(CONTROL_BLOCK as u32, &rates);
                for i in 0..DRIFT_SIGNALS {
                    changes[i] += (t[i] != d.target[i]) as u32;
                }
                f(&d, after);
            }
        }
        changes
    }

    #[test]
    fn bounded_and_reaches_extremes() {
        let (mut max_abs, mut st_min, mut st_max) = (0.0f32, 1.0f32, -1.0f32);
        run(1000, 48_000.0, 20.0, |d, v| {
            for x in v {
                assert!(x.abs() <= 1.0, "value {x}");
                max_abs = max_abs.max(x.abs());
            }
            for x in d.stat() {
                assert!(x.abs() <= 1.0);
                st_min = st_min.min(x);
                st_max = st_max.max(x);
            }
        });
        assert!(max_abs >= 0.85, "never gets near full scale: {max_abs}");
        assert!(st_min < -0.5 && st_max > 0.5, "static offset one-signed: {st_min}..{st_max}");
    }

    #[test]
    fn target_rate_matches_config_at_all_sample_rates() {
        for sr in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
            let (seeds, secs) = (1000u32, 20.0f32);
            let changes = run(seeds, sr, secs, |_, _| {});
            for (i, &c) in changes.iter().enumerate() {
                let hz = c as f32 / (seeds as f32 * secs);
                let ratio = hz / TARGET_HZ[i];
                assert!((0.9..1.1).contains(&ratio), "sr {sr} signal {i}: {hz} Hz vs {} Hz", TARGET_HZ[i]);
            }
        }
    }

    #[test]
    fn chunking_does_not_change_the_signals() {
        let rates = DriftRates::new(48_000.0);
        let mut a = VoiceDrift::default();
        let mut b = VoiceDrift::default();
        a.note_on(7, &rates);
        b.note_on(7, &rates);
        let mut total = 0u32;
        let mut k = 0u32;
        while total < 20_000 {
            a.advance(1, &rates);
            let len = [5, 32, 37, 100, 1, 64][(k % 6) as usize];
            k += 1;
            let (_, v) = b.advance(len, &rates);
            // Catch `a` up to the same sample and compare.
            for _ in 1..len {
                a.advance(1, &rates);
            }
            let (_, w) = a.advance(0, &rates);
            total += len;
            for i in 0..DRIFT_SIGNALS {
                assert!((v[i] - w[i]).abs() < 1e-6, "signal {i} at {total}");
            }
        }
    }

    #[test]
    fn position_stays_in_range_and_is_symmetric() {
        for frames in [2usize, 64, 256] {
            for pos in [0.0f32, 1.0] {
                for k in -100..=100 {
                    let p = drift_pos(pos, 1.0, k as f32 / 100.0, frames);
                    assert!((0.0..=1.0).contains(&p));
                }
            }
            // Excursion in frames, independent of table size, capped.
            let up = drift_pos(0.5, 1.0, 1.0, frames) - 0.5;
            assert!(up <= DRIFT_POS_MAX + 1e-6);
            assert!((0.5 - drift_pos(0.5, 1.0, -1.0, frames) - up).abs() < 1e-6);
        }
        // At pos 0 a negative wander mirrors the positive one.
        assert_eq!(drift_pos(0.0, 1.0, -0.5, 64), drift_pos(0.0, 1.0, 0.5, 64));
    }
}

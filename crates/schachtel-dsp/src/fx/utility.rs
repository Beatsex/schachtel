//! Stereo Utility FX: Gain, Stereo Width, and Mono-Bass crossover (HPF on Side channel).

use std::f32::consts::PI;

/// Control parameters for [`Utility`].
#[derive(Clone, Copy, Debug)]
pub struct UtilityParams {
    /// Output gain in dB (`-24..24`).
    pub gain_db: f32,
    /// Stereo width (`0` = mono, `1` = unchanged, `2` = wide).
    pub width: f32,
    /// Mono-bass frequency in Hz (`0` = off, `20..400` = high-pass Side channel).
    pub mono_bass_hz: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for UtilityParams {
    fn default() -> Self {
        Self { gain_db: 0.0, width: 1.0, mono_bass_hz: 0.0, mix: 1.0 }
    }
}

/// Stereo utility processor (gain, width, mono-bass).
#[derive(Clone, Copy, Debug)]
pub struct Utility {
    sr: f32,
    // 2nd-order Butterworth SVF on the Side channel for mono-bass.
    ic1: f32,
    ic2: f32,
}

impl Default for Utility {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Utility {
    /// Create a new Utility processor at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self { sr: sample_rate.max(1.0), ic1: 0.0, ic2: 0.0 }
    }

    /// Update sample rate and reset state.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Clear filter state.
    pub fn reset(&mut self) {
        self.ic1 = 0.0;
        self.ic2 = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: UtilityParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let gain = 10.0f32.powf(p.gain_db.clamp(-24.0, 24.0) / 20.0);
        let width = p.width.clamp(0.0, 2.0);
        let mono_on = p.mono_bass_hz >= 20.0;

        let (a1, a2, a3) = if mono_on {
            let fc = p.mono_bass_hz.clamp(20.0, 400.0).min(0.45 * self.sr);
            let g = (PI * fc / self.sr).tan();
            let k = std::f32::consts::SQRT_2;
            let a1 = 1.0 / (1.0 + g * (g + k));
            (a1, g * a1, g * g * a1)
        } else {
            (0.0, 0.0, 0.0)
        };

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let mid = 0.5 * (in_l + in_r);
            let mut side = 0.5 * (in_l - in_r);
            if mono_on {
                let v3 = side - self.ic2;
                let v1 = a1 * self.ic1 + a2 * v3;
                let v2 = self.ic2 + a2 * self.ic1 + a3 * v3;
                self.ic1 = 2.0 * v1 - self.ic1;
                self.ic2 = 2.0 * v2 - self.ic2;
                side = side - std::f32::consts::SQRT_2 * v1 - v2;
            }
            side *= width;
            let wl = (mid + side) * gain;
            let wr = (mid - side) * gain;
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        if self.ic1.abs() < 1e-24 {
            self.ic1 = 0.0;
        }
        if self.ic2.abs() < 1e-24 {
            self.ic2 = 0.0;
        }
    }
}

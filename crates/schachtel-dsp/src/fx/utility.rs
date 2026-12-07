//! Stereo Utility FX: polarity, high/low-pass, gain, stereo width, mono-bass crossover (HPF on
//! the Side channel) and balance.

use super::cut::StereoCut;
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
    /// Invert the polarity of the left / right channel.
    pub invert: [bool; 2],
    /// High-pass cutoff in Hz (`20..2000`, 20 = off).
    pub hpf_hz: f32,
    /// Low-pass cutoff in Hz (`200..20000`, 20000 = off).
    pub lpf_hz: f32,
    /// Balance (`-1` = left only, `0` = centre, `1` = right only).
    pub pan: f32,
}

impl Default for UtilityParams {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            width: 1.0,
            mono_bass_hz: 0.0,
            mix: 1.0,
            invert: [false; 2],
            hpf_hz: 20.0,
            lpf_hz: 20_000.0,
            pan: 0.0,
        }
    }
}

/// Stereo utility processor (polarity, high/low-pass, gain, width, mono-bass, balance).
#[derive(Clone, Copy, Debug)]
pub struct Utility {
    sr: f32,
    // 2nd-order Butterworth SVF on the Side channel for mono-bass.
    ic1: f32,
    ic2: f32,
    hpf: StereoCut,
    lpf: StereoCut,
    /// Polarity factor per channel of the previous block (a toggle ramps over one block).
    pol: [f32; 2],
}

impl Default for Utility {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Utility {
    /// Create a new Utility processor at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0),
            ic1: 0.0,
            ic2: 0.0,
            hpf: StereoCut::new(false),
            lpf: StereoCut::new(true),
            pol: [1.0; 2],
        }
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
        self.hpf.reset();
        self.lpf.reset();
        self.pol = [1.0; 2];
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
        // Polarity: a toggle ramps the channel's factor between +1 and -1 over the block.
        let pol_to = p.invert.map(|i| if i { -1.0f32 } else { 1.0 });
        let inv_len = 1.0 / l.len().max(1) as f32;
        let mut pol = self.pol;
        let pol_step = [(pol_to[0] - pol[0]) * inv_len, (pol_to[1] - pol[1]) * inv_len];
        let flip = pol != [1.0; 2] || pol_to != [1.0; 2];
        let hp_run = self.hpf.begin(p.hpf_hz > 20.5, p.hpf_hz.clamp(20.0, 2000.0), self.sr, l.len());
        let lp_run = self.lpf.begin(p.lpf_hz < 19_999.0, p.lpf_hz.clamp(200.0, 20_000.0), self.sr, l.len());
        // Balance: the opposite channel goes down, the near one stays at unity.
        let pan = p.pan.clamp(-1.0, 1.0);
        let bal = [(1.0 - pan).min(1.0), (1.0 + pan).min(1.0)];
        let balanced = pan != 0.0;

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
            let (mut xl, mut xr) = (in_l, in_r);
            if flip {
                pol = [pol[0] + pol_step[0], pol[1] + pol_step[1]];
                (xl, xr) = (xl * pol[0], xr * pol[1]);
            }
            if hp_run {
                (xl, xr) = self.hpf.tick(xl, xr);
            }
            if lp_run {
                (xl, xr) = self.lpf.tick(xl, xr);
            }
            let mid = 0.5 * (xl + xr);
            let mut side = 0.5 * (xl - xr);
            if mono_on {
                let v3 = side - self.ic2;
                let v1 = a1 * self.ic1 + a2 * v3;
                let v2 = self.ic2 + a2 * self.ic1 + a3 * v3;
                self.ic1 = 2.0 * v1 - self.ic1;
                self.ic2 = 2.0 * v2 - self.ic2;
                side = side - std::f32::consts::SQRT_2 * v1 - v2;
            }
            side *= width;
            let mut wl = (mid + side) * gain;
            let mut wr = (mid - side) * gain;
            if balanced {
                (wl, wr) = (wl * bal[0], wr * bal[1]);
            }
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        self.pol = pol_to;
        self.hpf.end();
        self.lpf.end();
        if self.ic1.abs() < 1e-24 {
            self.ic1 = 0.0;
        }
        if self.ic2.abs() < 1e-24 {
            self.ic2 = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn run(p: UtilityParams, f: f32) -> (Vec<f32>, Vec<f32>) {
        let mut u = Utility::new(SR);
        let (mut ol, mut or) = (Vec::new(), Vec::new());
        for b in 0..64 {
            let mut l: Vec<f32> =
                (0..32).map(|i| (std::f32::consts::TAU * f * (b * 32 + i) as f32 / SR).sin()).collect();
            let mut r = l.iter().map(|v| 0.5 * v).collect::<Vec<_>>();
            u.process(&mut l, &mut r, p);
            ol.extend(l);
            or.extend(r);
        }
        (ol, or)
    }

    fn peak(x: &[f32]) -> f32 {
        x[x.len() / 2..].iter().fold(0.0f32, |a, v| a.max(v.abs()))
    }

    #[test]
    fn defaults_pass_the_signal_unchanged() {
        let (l, r) = run(UtilityParams::default(), 440.0);
        let (l0, r0) = run(UtilityParams { mix: 0.0, ..Default::default() }, 440.0);
        let close = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6);
        assert!(close(&l, &l0) && close(&r, &r0));
    }

    #[test]
    fn polarity_filters_and_balance_work() {
        let (l, r) = run(UtilityParams { invert: [true, false], ..Default::default() }, 440.0);
        let (l0, r0) = run(UtilityParams { mix: 0.0, ..Default::default() }, 440.0);
        assert!(l[32..].iter().zip(&l0[32..]).all(|(a, b)| (a + b).abs() < 1e-6), "inverted after the ramp");
        assert!(r.iter().zip(&r0).all(|(a, b)| (a - b).abs() < 1e-6));
        let (l, _) = run(UtilityParams { hpf_hz: 1000.0, ..Default::default() }, 60.0);
        assert!(peak(&l) < 0.02, "hpf {}", peak(&l));
        let (l, _) = run(UtilityParams { lpf_hz: 500.0, ..Default::default() }, 8000.0);
        assert!(peak(&l) < 0.02, "lpf {}", peak(&l));
        let (l, r) = run(UtilityParams { pan: 0.5, ..Default::default() }, 440.0);
        assert!((peak(&l) - 0.5).abs() < 0.01 && (peak(&r) - 0.5).abs() < 0.01, "{} {}", peak(&l), peak(&r));
    }

    #[test]
    fn polarity_toggle_does_not_step() {
        let mut u = Utility::new(SR);
        let (mut last, mut max) = (0.0f32, 0.0f32);
        for b in 0..64 {
            let mut l: Vec<f32> =
                (0..32).map(|i| (std::f32::consts::TAU * 200.0 * (b * 32 + i) as f32 / SR).sin()).collect();
            let mut r = l.clone();
            let inv = (b / 4) % 2 == 1;
            u.process(&mut l, &mut r, UtilityParams { invert: [inv, inv], ..Default::default() });
            for v in l {
                max = max.max((v - last).abs());
                last = v;
            }
        }
        // A sign flip at a block edge would step by up to 2; the ramp keeps steps near the tone's.
        assert!(max < 0.1, "step {max}");
    }
}

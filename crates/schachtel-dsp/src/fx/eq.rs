//! 4-band stereo parametric EQ using RBJ biquads: low band (shelf / peak / high-pass), two peaks,
//! high band (shelf / peak / low-pass), each with its own Q.

use std::f32::consts::TAU;

/// Control parameters for [`Eq4`].
#[derive(Clone, Copy, Debug)]
pub struct EqParams {
    /// Band 1 low-shelf frequency in Hz (`40..500`).
    pub low_freq: f32,
    /// Band 1 gain in dB (`-18..18`).
    pub low_gain_db: f32,
    /// Band 2 peak frequency in Hz (`200..4000`).
    pub mid1_freq: f32,
    /// Band 2 gain in dB (`-18..18`).
    pub mid1_gain_db: f32,
    /// Band 3 peak frequency in Hz (`800..10000`).
    pub mid2_freq: f32,
    /// Band 3 gain in dB (`-18..18`).
    pub mid2_gain_db: f32,
    /// Band 4 high-shelf frequency in Hz (`2000..16000`).
    pub high_freq: f32,
    /// Band 4 gain in dB (`-18..18`).
    pub high_gain_db: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
    /// Q of the low band, mid 1, mid 2 and high band (`0.1..10`).
    pub q: [f32; 4],
    /// Outer band types `[low, high]`: 0 = shelf, 1 = peak, 2 = pass (high-pass / low-pass).
    pub outer: [u8; 2],
}

impl Default for EqParams {
    fn default() -> Self {
        Self {
            low_freq: 120.0,
            low_gain_db: 0.0,
            mid1_freq: 600.0,
            mid1_gain_db: 0.0,
            mid2_freq: 2500.0,
            mid2_gain_db: 0.0,
            high_freq: 8000.0,
            high_gain_db: 0.0,
            mix: 1.0,
            q: [std::f32::consts::FRAC_1_SQRT_2, 1.0, 1.0, std::f32::consts::FRAC_1_SQRT_2],
            outer: [0; 2],
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    s1: [f32; 2],
    s2: [f32; 2],
}

impl Biquad {
    fn identity() -> Self {
        Self { b0: 1.0, ..Self::default() }
    }

    fn reset(&mut self) {
        self.s1 = [0.0; 2];
        self.s2 = [0.0; 2];
    }

    #[inline]
    fn process_sample(&mut self, ch: usize, x: f32) -> f32 {
        let y = self.b0 * x + self.s1[ch];
        self.s1[ch] = self.b1 * x - self.a1 * y + self.s2[ch];
        self.s2[ch] = self.b2 * x - self.a2 * y;
        y
    }

    fn set_low_shelf(&mut self, sr: f32, freq: f32, gain_db: f32, q: f32) {
        if gain_db.abs() < 1e-4 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = TAU * freq.clamp(20.0, 0.45 * sr) / sr;
        let (sin_w, cos_w) = w0.sin_cos();
        // 1/Q at the default Q (1/sqrt 2) is exactly SQRT_2, as in the fixed-Q shelf before #70.
        let alpha = sin_w * 0.5 * (1.0 / q.clamp(0.1, SHELF_Q_MAX));
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) + (a - 1.0) * cos_w + two_sqrt_a_alpha;
        let inv_a0 = 1.0 / a0;
        self.b0 = a * ((a + 1.0) - (a - 1.0) * cos_w + two_sqrt_a_alpha) * inv_a0;
        self.b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w) * inv_a0;
        self.b2 = a * ((a + 1.0) - (a - 1.0) * cos_w - two_sqrt_a_alpha) * inv_a0;
        self.a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w) * inv_a0;
        self.a2 = ((a + 1.0) + (a - 1.0) * cos_w - two_sqrt_a_alpha) * inv_a0;
    }

    fn set_high_shelf(&mut self, sr: f32, freq: f32, gain_db: f32, q: f32) {
        if gain_db.abs() < 1e-4 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = TAU * freq.clamp(20.0, 0.45 * sr) / sr;
        let (sin_w, cos_w) = w0.sin_cos();
        // 1/Q at the default Q (1/sqrt 2) is exactly SQRT_2, as in the fixed-Q shelf before #70.
        let alpha = sin_w * 0.5 * (1.0 / q.clamp(0.1, SHELF_Q_MAX));
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos_w + two_sqrt_a_alpha;
        let inv_a0 = 1.0 / a0;
        self.b0 = a * ((a + 1.0) + (a - 1.0) * cos_w + two_sqrt_a_alpha) * inv_a0;
        self.b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w) * inv_a0;
        self.b2 = a * ((a + 1.0) + (a - 1.0) * cos_w - two_sqrt_a_alpha) * inv_a0;
        self.a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w) * inv_a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos_w - two_sqrt_a_alpha) * inv_a0;
    }

    fn set_peak(&mut self, sr: f32, freq: f32, gain_db: f32, q: f32) {
        if gain_db.abs() < 1e-4 {
            self.b0 = 1.0;
            self.b1 = 0.0;
            self.b2 = 0.0;
            self.a1 = 0.0;
            self.a2 = 0.0;
            return;
        }
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = TAU * freq.clamp(20.0, 0.45 * sr) / sr;
        let (sin_w, cos_w) = w0.sin_cos();
        let alpha = sin_w / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha / a;
        let inv_a0 = 1.0 / a0;
        self.b0 = (1.0 + alpha * a) * inv_a0;
        self.b1 = (-2.0 * cos_w) * inv_a0;
        self.b2 = (1.0 - alpha * a) * inv_a0;
        self.a1 = (-2.0 * cos_w) * inv_a0;
        self.a2 = (1.0 - alpha / a) * inv_a0;
    }

    /// RBJ high-pass (`high == false`) or low-pass (`high == true`) with resonance `q`.
    fn set_pass(&mut self, sr: f32, freq: f32, q: f32, high: bool) {
        let w0 = TAU * freq.clamp(20.0, 0.45 * sr) / sr;
        let (sin_w, cos_w) = w0.sin_cos();
        let alpha = sin_w / (2.0 * q.max(0.1));
        let inv_a0 = 1.0 / (1.0 + alpha);
        let (b0, b1) = if high { (0.5 * (1.0 - cos_w), 1.0 - cos_w) } else { (0.5 * (1.0 + cos_w), -(1.0 + cos_w)) };
        self.b0 = b0 * inv_a0;
        self.b1 = b1 * inv_a0;
        self.b2 = b0 * inv_a0;
        self.a1 = -2.0 * cos_w * inv_a0;
        self.a2 = (1.0 - alpha) * inv_a0;
    }

    fn flush_denormals(&mut self) {
        for v in self.s1.iter_mut().chain(self.s2.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

/// 4-band parametric stereo EQ.
#[derive(Clone, Copy, Debug)]
pub struct Eq4 {
    sr: f32,
    bands: [Biquad; 4],
    /// Current outer band types `[low, high]`.
    outer: [u8; 2],
    /// The outer bands as they were before a type change, faded out over [`TYPE_FADE_S`].
    old: [Biquad; 2],
    /// Weight of `old` per outer band (`1` right after a type change, `0` = no fade).
    old_w: [f32; 2],
}

/// Highest shelf Q: above it the corner bump of an RBJ shelf grows far past the band gain.
const SHELF_Q_MAX: f32 = 2.0;

/// Crossfade time between the old and new filter of an outer band after a type change.
const TYPE_FADE_S: f32 = 0.01;

impl Default for Eq4 {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Eq4 {
    /// Create a new 4-band EQ at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0),
            bands: [Biquad::identity(); 4],
            outer: [0; 2],
            old: [Biquad::identity(); 2],
            old_w: [0.0; 2],
        }
    }

    /// Update sample rate and clear filter states.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Clear filter delay states.
    pub fn reset(&mut self) {
        for b in &mut self.bands {
            b.reset();
        }
        self.old_w = [0.0; 2];
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: EqParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        // A type change keeps the old filter running and crossfades to the new one (no click).
        for (k, band) in [0, 3].into_iter().enumerate() {
            let t = p.outer[k].min(2);
            // A change during a running fade waits for it to end (at most 10 ms), so no jump.
            if t != self.outer[k] && self.old_w[k] == 0.0 {
                self.outer[k] = t;
                self.old[k] = self.bands[band];
                self.old_w[k] = 1.0;
            }
        }
        let q = p.q.map(|q| q.clamp(0.1, 10.0));
        let (lo_g, hi_g) = (p.low_gain_db.clamp(-18.0, 18.0), p.high_gain_db.clamp(-18.0, 18.0));
        match self.outer[0] {
            1 => self.bands[0].set_peak(self.sr, p.low_freq, lo_g, q[0]),
            2 => self.bands[0].set_pass(self.sr, p.low_freq, q[0], false),
            _ => self.bands[0].set_low_shelf(self.sr, p.low_freq, lo_g, q[0]),
        }
        self.bands[1].set_peak(self.sr, p.mid1_freq, p.mid1_gain_db.clamp(-18.0, 18.0), q[1]);
        self.bands[2].set_peak(self.sr, p.mid2_freq, p.mid2_gain_db.clamp(-18.0, 18.0), q[2]);
        match self.outer[1] {
            1 => self.bands[3].set_peak(self.sr, p.high_freq, hi_g, q[3]),
            2 => self.bands[3].set_pass(self.sr, p.high_freq, q[3], true),
            _ => self.bands[3].set_high_shelf(self.sr, p.high_freq, hi_g, q[3]),
        }

        let dry = 1.0 - mix;
        if self.old_w != [0.0; 2] {
            self.process_fading(l, r, mix);
            return;
        }
        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let mut yl = *sl;
            let mut yr = *sr_s;
            for b in &mut self.bands {
                yl = b.process_sample(0, yl);
                yr = b.process_sample(1, yr);
            }
            *sl = dry * *sl + mix * yl;
            *sr_s = dry * *sr_s + mix * yr;
        }
        for b in &mut self.bands {
            b.flush_denormals();
        }
    }

    /// The sample loop while an outer band crossfades from its old filter to the new one.
    #[inline(never)]
    fn process_fading(&mut self, l: &mut [f32], r: &mut [f32], mix: f32) {
        let dry = 1.0 - mix;
        let step = 1.0 / (TYPE_FADE_S * self.sr);
        let mut w = self.old_w;
        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (mut yl, mut yr) = (*sl, *sr_s);
            for (i, b) in self.bands.iter_mut().enumerate() {
                let (nl, nr) = (b.process_sample(0, yl), b.process_sample(1, yr));
                let k = match i {
                    0 => 0,
                    3 => 1,
                    _ => {
                        (yl, yr) = (nl, nr);
                        continue;
                    }
                };
                if w[k] > 0.0 {
                    let (ol, or) = (self.old[k].process_sample(0, yl), self.old[k].process_sample(1, yr));
                    (yl, yr) = (nl + w[k] * (ol - nl), nr + w[k] * (or - nr));
                    w[k] = (w[k] - step).max(0.0);
                } else {
                    (yl, yr) = (nl, nr);
                }
            }
            *sl = dry * *sl + mix * yl;
            *sr_s = dry * *sr_s + mix * yr;
        }
        self.old_w = w;
        for b in self.bands.iter_mut().chain(self.old.iter_mut()) {
            b.flush_denormals();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    #[allow(dead_code)]
    fn noise(t: usize) -> f32 {
        let x = (t as u32).wrapping_mul(2_654_435_761).rotate_left(13).wrapping_mul(2_246_822_519);
        (x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }

    /// Peak of the second half of a `f` Hz sine through the EQ.
    fn gain_at(p: EqParams, f: f32) -> f32 {
        let mut e = Eq4::new(SR);
        let mut peak = 0.0f32;
        for b in 0..200 {
            let mut l: Vec<f32> =
                (0..32).map(|i| (std::f32::consts::TAU * f * (b * 32 + i) as f32 / SR).sin()).collect();
            let mut r = l.clone();
            e.process(&mut l, &mut r, p);
            if b >= 100 {
                peak = l.iter().fold(peak, |a, v| a.max(v.abs()));
            }
        }
        peak
    }

    #[test]
    // The hash depends on the platform's libm (sin/powf), so it is pinned on Linux x86-64 only.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn default_q_and_types_render_bit_exact_as_before() {
        // Hash rendered by the fixed-Q EQ before #70 (commit 144cc26).
        let mut e = Eq4::new(SR);
        let p = EqParams {
            low_gain_db: 6.0,
            mid1_gain_db: -4.0,
            mid2_gain_db: 3.0,
            high_gain_db: -5.0,
            ..Default::default()
        };
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in 0..200 {
            let mut l: [f32; 32] = std::array::from_fn(|i| noise(b * 32 + i));
            let mut r = l.map(|v| v * -0.5);
            e.process(&mut l, &mut r, p);
            for x in l.iter().chain(r.iter()) {
                h = (h ^ x.to_bits() as u64).wrapping_mul(0x0100_0000_01b3);
            }
        }
        assert_eq!(h, 0x77cb_ee6b_85b6_bf5d);
    }

    #[test]
    fn q_and_band_types_shape_the_response() {
        let base = EqParams { mid1_freq: 1000.0, mid1_gain_db: 12.0, ..Default::default() };
        // Narrow Q: the boost stays at 1 kHz and leaves 2 kHz nearly alone.
        let wide = gain_at(EqParams { q: [0.707, 0.3, 1.0, 0.707], ..base }, 2000.0);
        let narrow = gain_at(EqParams { q: [0.707, 8.0, 1.0, 0.707], ..base }, 2000.0);
        assert!(narrow < 0.6 * wide && gain_at(EqParams { q: [0.707, 8.0, 1.0, 0.707], ..base }, 1000.0) > 3.5);
        // Pass modes ignore the gain and cut.
        let hp = EqParams { outer: [2, 0], low_freq: 400.0, low_gain_db: 12.0, ..Default::default() };
        assert!(gain_at(hp, 50.0) < 0.05 && (gain_at(hp, 4000.0) - 1.0).abs() < 0.05);
        let lp = EqParams { outer: [0, 2], high_freq: 2000.0, ..Default::default() };
        assert!(gain_at(lp, 15_000.0) < 0.05 && (gain_at(lp, 200.0) - 1.0).abs() < 0.05);
        // Peak mode on an outer band boosts around its frequency only.
        let pk = EqParams {
            outer: [1, 0],
            low_freq: 200.0,
            low_gain_db: 12.0,
            q: [4.0, 1.0, 1.0, 0.707],
            ..Default::default()
        };
        assert!(gain_at(pk, 200.0) > 3.5 && gain_at(pk, 40.0) < 1.3);
    }

    #[test]
    fn switching_a_band_type_does_not_click() {
        let steps = |switch: bool, quick: bool| {
            let mut e = Eq4::new(SR);
            let (mut last, mut max) = (0.0f32, 0.0f32);
            for b in 0..120 {
                let lo = match (switch, quick, b) {
                    (true, true, 63..) => 1,
                    (true, _, 60..) => 2,
                    _ => 0,
                };
                let outer = [lo, 0];
                let p = EqParams { outer, low_freq: 300.0, low_gain_db: 9.0, ..Default::default() };
                let mut l: Vec<f32> =
                    (0..32).map(|i| 0.5 * (std::f32::consts::TAU * 150.0 * (b * 32 + i) as f32 / SR).sin()).collect();
                let mut r = l.clone();
                e.process(&mut l, &mut r, p);
                for v in l {
                    if b >= 40 {
                        max = max.max((v - last).abs());
                    }
                    last = v;
                }
            }
            max
        };
        let (with, without) = (steps(true, false), steps(false, false));
        assert!(with < 1.1 * without, "step {with} vs {without}");
        // A second change inside the fade (shelf -> high-pass -> peak within 10 ms).
        let quick = steps(true, true);
        assert!(quick < 1.1 * without, "quick step {quick} vs {without}");
    }
}

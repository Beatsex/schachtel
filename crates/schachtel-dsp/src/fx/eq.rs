//! 4-band stereo parametric EQ (Low Shelf, 2× Peak, High Shelf) using RBJ biquads.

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

    fn set_low_shelf(&mut self, sr: f32, freq: f32, gain_db: f32) {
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
        let alpha = sin_w * 0.5 * std::f32::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) + (a - 1.0) * cos_w + two_sqrt_a_alpha;
        let inv_a0 = 1.0 / a0;
        self.b0 = a * ((a + 1.0) - (a - 1.0) * cos_w + two_sqrt_a_alpha) * inv_a0;
        self.b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w) * inv_a0;
        self.b2 = a * ((a + 1.0) - (a - 1.0) * cos_w - two_sqrt_a_alpha) * inv_a0;
        self.a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w) * inv_a0;
        self.a2 = ((a + 1.0) + (a - 1.0) * cos_w - two_sqrt_a_alpha) * inv_a0;
    }

    fn set_high_shelf(&mut self, sr: f32, freq: f32, gain_db: f32) {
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
        let alpha = sin_w * 0.5 * std::f32::consts::SQRT_2;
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
}

impl Default for Eq4 {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Eq4 {
    /// Create a new 4-band EQ at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self { sr: sample_rate.max(1.0), bands: [Biquad::identity(); 4] }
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
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: EqParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        self.bands[0].set_low_shelf(self.sr, p.low_freq, p.low_gain_db.clamp(-18.0, 18.0));
        self.bands[1].set_peak(self.sr, p.mid1_freq, p.mid1_gain_db.clamp(-18.0, 18.0), 1.0);
        self.bands[2].set_peak(self.sr, p.mid2_freq, p.mid2_gain_db.clamp(-18.0, 18.0), 1.0);
        self.bands[3].set_high_shelf(self.sr, p.high_freq, p.high_gain_db.clamp(-18.0, 18.0));

        let dry = 1.0 - mix;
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
}

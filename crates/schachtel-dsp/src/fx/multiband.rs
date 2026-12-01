//! 3-band OTT-style multiband compressor (upward + downward) with phase-coherent
//! 4th-order Linkwitz-Riley crossovers.

use std::f32::consts::PI;

/// Control parameters for [`MultibandComp`].
#[derive(Clone, Copy, Debug)]
pub struct MultibandParams {
    /// Global upward/downward compression depth (`0..1`).
    pub amount: f32,
    /// Attack/release time multiplier (`0.1..4.0`).
    pub time: f32,
    /// Low band post-gain in dB (`-12..12`).
    pub low_gain_db: f32,
    /// Mid band post-gain in dB (`-12..12`).
    pub mid_gain_db: f32,
    /// High band post-gain in dB (`-12..12`).
    pub high_gain_db: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for MultibandParams {
    fn default() -> Self {
        Self { amount: 0.5, time: 1.0, low_gain_db: 0.0, mid_gain_db: 0.0, high_gain_db: 0.0, mix: 1.0 }
    }
}

/// 2nd-order Butterworth SVF used in pairs to build 4th-order Linkwitz-Riley crossovers.
#[derive(Clone, Copy, Debug, Default)]
struct Svf2 {
    ic1: [f32; 2],
    ic2: [f32; 2],
}

impl Svf2 {
    fn reset(&mut self) {
        self.ic1 = [0.0; 2];
        self.ic2 = [0.0; 2];
    }

    #[inline]
    fn process(&mut self, ch: usize, x: f32, g: f32, a1: f32, a2: f32, a3: f32) -> (f32, f32) {
        let v3 = x - self.ic2[ch];
        let v1 = a1 * self.ic1[ch] + a2 * v3;
        let v2 = self.ic2[ch] + a2 * self.ic1[ch] + a3 * v3;
        self.ic1[ch] = 2.0 * v1 - self.ic1[ch];
        self.ic2[ch] = 2.0 * v2 - self.ic2[ch];
        let lp = v2;
        let hp = x - std::f32::consts::SQRT_2 * v1 - v2;
        let _ = g;
        (lp, hp)
    }

    fn flush_denormals(&mut self) {
        for v in self.ic1.iter_mut().chain(self.ic2.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

/// 4th-order Linkwitz-Riley crossover pair (LP + HP sum flat with 0 dB ripple).
#[derive(Clone, Copy, Debug, Default)]
struct Lr4 {
    lp1: Svf2,
    lp2: Svf2,
    hp1: Svf2,
    hp2: Svf2,
}

impl Lr4 {
    fn reset(&mut self) {
        self.lp1.reset();
        self.lp2.reset();
        self.hp1.reset();
        self.hp2.reset();
    }

    #[inline]
    fn coefs(sr: f32, freq: f32) -> (f32, f32, f32, f32) {
        let fc = freq.clamp(20.0, 0.45 * sr);
        let g = (PI * fc / sr).tan();
        let k = std::f32::consts::SQRT_2;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        (g, a1, a2, a3)
    }

    #[inline]
    fn split(&mut self, ch: usize, x: f32, c: (f32, f32, f32, f32)) -> (f32, f32) {
        let (l1, _) = self.lp1.process(ch, x, c.0, c.1, c.2, c.3);
        let (lp, _) = self.lp2.process(ch, l1, c.0, c.1, c.2, c.3);
        let (_, h1) = self.hp1.process(ch, x, c.0, c.1, c.2, c.3);
        let (_, hp) = self.hp2.process(ch, h1, c.0, c.1, c.2, c.3);
        (lp, hp)
    }

    fn flush_denormals(&mut self) {
        self.lp1.flush_denormals();
        self.lp2.flush_denormals();
        self.hp1.flush_denormals();
        self.hp2.flush_denormals();
    }
}

/// 3-band upward + downward stereo multiband compressor.
#[derive(Clone, Copy, Debug)]
pub struct MultibandComp {
    sr: f32,
    xover_lo: Lr4,
    xover_hi: Lr4,
    ap_lo: Lr4,
    env: [f32; 3],
}

impl Default for MultibandComp {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl MultibandComp {
    /// Create a new 3-band multiband compressor at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0),
            xover_lo: Lr4::default(),
            xover_hi: Lr4::default(),
            ap_lo: Lr4::default(),
            env: [1e-4; 3],
        }
    }

    /// Update sample rate and clear states.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Reset crossover filters and envelope followers.
    pub fn reset(&mut self) {
        self.xover_lo.reset();
        self.xover_hi.reset();
        self.ap_lo.reset();
        self.env = [1e-4; 3];
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: MultibandParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let amt = p.amount.clamp(0.0, 1.0);
        let tscale = p.time.clamp(0.1, 4.0);
        let c_lo = Lr4::coefs(self.sr, 200.0);
        let c_hi = Lr4::coefs(self.sr, 2500.0);

        // Per-band attack/release times (low slower, high faster).
        let atk_s = [0.020 * tscale, 0.010 * tscale, 0.005 * tscale];
        let rel_s = [0.180 * tscale, 0.120 * tscale, 0.080 * tscale];
        let atk_c = atk_s.map(|t| (-1.0 / (t * self.sr).max(1.0)).exp());
        let rel_c = rel_s.map(|t| (-1.0 / (t * self.sr).max(1.0)).exp());

        // OTT-style thresholds (in linear RMS): downward above -14 dB, upward below -34 dB.
        const DOWN_THRESH_DB: f32 = -14.0;
        const UP_THRESH_DB: f32 = -34.0;
        const FLOOR_DB: f32 = -60.0;
        let band_gains = [
            10.0f32.powf(p.low_gain_db.clamp(-12.0, 12.0) / 20.0),
            10.0f32.powf(p.mid_gain_db.clamp(-12.0, 12.0) / 20.0),
            10.0f32.powf(p.high_gain_db.clamp(-12.0, 12.0) / 20.0),
        ];

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let (lo_l, rest_l) = self.xover_lo.split(0, in_l, c_lo);
            let (lo_r, rest_r) = self.xover_lo.split(1, in_r, c_lo);
            let (mid_l, hi_l) = self.xover_hi.split(0, rest_l, c_hi);
            let (mid_r, hi_r) = self.xover_hi.split(1, rest_r, c_hi);
            // Phase-align the low band through an allpass equivalent (LP + HP of c_hi).
            let (ap_l1, ap_l2) = self.ap_lo.split(0, lo_l, c_hi);
            let (ap_r1, ap_r2) = self.ap_lo.split(1, lo_r, c_hi);
            let bands_l = [ap_l1 + ap_l2, mid_l, hi_l];
            let bands_r = [ap_r1 + ap_r2, mid_r, hi_r];

            let mut sum_l = 0.0f32;
            let mut sum_r = 0.0f32;
            for b in 0..3 {
                let det = bands_l[b].abs().max(bands_r[b].abs());
                let c = if det > self.env[b] { atk_c[b] } else { rel_c[b] };
                self.env[b] = c * self.env[b] + (1.0 - c) * det;
                let lvl_db = 20.0 * self.env[b].max(1e-5).log10();

                let mut gr_db = 0.0f32;
                if lvl_db > DOWN_THRESH_DB {
                    // Downward compression (~4:1 at full amount).
                    gr_db = -(lvl_db - DOWN_THRESH_DB) * 0.75 * amt;
                } else if lvl_db < UP_THRESH_DB && lvl_db > FLOOR_DB {
                    // Upward compression (~3:1, capped at +12 dB to prevent noise-floor blowup).
                    gr_db = ((UP_THRESH_DB - lvl_db) * 0.55 * amt).min(12.0);
                }
                let g = 10.0f32.powf(gr_db / 20.0) * band_gains[b];
                sum_l += bands_l[b] * g;
                sum_r += bands_r[b] * g;
            }
            *sl = dry * in_l + mix * sum_l;
            *sr_s = dry * in_r + mix * sum_r;
        }
        self.xover_lo.flush_denormals();
        self.xover_hi.flush_denormals();
        self.ap_lo.flush_denormals();
    }
}

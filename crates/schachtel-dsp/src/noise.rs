//! Noise generators (white / pink / brown) and a one-pole tilt filter. All per-block, branch-free
//! inner loops; the color is matched once per block.

use crate::rng::XorShift32;

/// Noise color.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NoiseColor {
    /// Flat spectrum.
    White,
    /// -3 dB/octave.
    Pink,
    /// -6 dB/octave (leaky integrator, no DC buildup).
    Brown,
}

impl NoiseColor {
    /// From the registry enum index (0 = white, 1 = pink, 2 = brown).
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => NoiseColor::Pink,
            2 => NoiseColor::Brown,
            _ => NoiseColor::White,
        }
    }
}

/// Output scaling so the three colors have roughly the same RMS (≈ 0.3).
const WHITE_GAIN: f32 = 0.52;
const PINK_GAIN: f32 = 0.11 * 1.12;
const BROWN_GAIN: f32 = 0.053;
/// Brown leak: corner ≈ 38 Hz at 48 kHz; keeps DC from building up.
const BROWN_LEAK: f32 = 0.995;

/// Noise generator state for one voice/channel.
#[derive(Clone, Copy, Debug)]
pub struct NoiseGen {
    rng: XorShift32,
    pink: [f32; 7],
    brown: f32,
}

impl NoiseGen {
    /// New generator with a seed.
    pub fn new(seed: u32) -> Self {
        Self { rng: XorShift32::new(seed), pink: [0.0; 7], brown: 0.0 }
    }

    /// Reseed and clear filter state.
    pub fn reset(&mut self, seed: u32) {
        *self = Self::new(seed);
    }

    /// Fill `out` with noise of `color`.
    pub fn fill(&mut self, color: NoiseColor, out: &mut [f32]) {
        match color {
            NoiseColor::White => {
                for o in out.iter_mut() {
                    *o = self.rng.next_bipolar() * WHITE_GAIN;
                }
            }
            NoiseColor::Pink => {
                // Paul Kellet's refined pink filter (public domain), ~-3 dB/oct across the band.
                let [mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut b6] = self.pink;
                for o in out.iter_mut() {
                    let w = self.rng.next_bipolar();
                    b0 = 0.998_86 * b0 + w * 0.055_517_9;
                    b1 = 0.993_32 * b1 + w * 0.075_075_9;
                    b2 = 0.969 * b2 + w * 0.153_852;
                    b3 = 0.8665 * b3 + w * 0.310_485_6;
                    b4 = 0.55 * b4 + w * 0.532_952_2;
                    b5 = -0.7616 * b5 - w * 0.016_898;
                    let p = b0 + b1 + b2 + b3 + b4 + b5 + b6 + w * 0.5362;
                    b6 = w * 0.115_926;
                    *o = p * PINK_GAIN;
                }
                self.pink = [b0, b1, b2, b3, b4, b5, b6];
            }
            NoiseColor::Brown => {
                let mut b = self.brown;
                for o in out.iter_mut() {
                    b = BROWN_LEAK * b + self.rng.next_bipolar();
                    *o = b * BROWN_GAIN;
                }
                self.brown = b;
            }
        }
    }
}

/// Tilt filter: `tone` in [-1, 1]; -1 = dark (low-pass), 0 = flat, +1 = bright (high-pass).
/// One-pole split at ~1 kHz; coefficients at control rate.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tilt {
    lp: f32,
}

impl Tilt {
    /// One-pole low-pass coefficient for the split frequency at `sample_rate`.
    pub fn coef(sample_rate: f32) -> f32 {
        1.0 - (-2.0 * std::f32::consts::PI * 1000.0 / sample_rate.max(1.0)).exp()
    }

    /// Clear state.
    pub fn reset(&mut self) {
        self.lp = 0.0;
    }

    /// Filter `buf` in place with the tone ramping linearly from `t0` to `t1`.
    pub fn process(&mut self, buf: &mut [f32], coef: f32, t0: f32, t1: f32) {
        if t0 == 0.0 && t1 == 0.0 {
            // Keep the state tracking so a later tone change doesn't click.
            for &x in buf.iter() {
                self.lp += coef * (x - self.lp);
            }
            self.lp = crate::math::flush_tiny(self.lp);
            return;
        }
        let dt = if buf.is_empty() { 0.0 } else { (t1 - t0) / buf.len() as f32 };
        let mut t = t0;
        for x in buf.iter_mut() {
            self.lp += coef * (*x - self.lp);
            let hp = *x - self.lp;
            *x = self.lp * (1.0 - t) + hp * (1.0 + t);
            t += dt;
        }
        self.lp = crate::math::flush_tiny(self.lp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::hann_magnitudes;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Average magnitude spectrum (dB) over many 4096-point frames.
    fn avg_spectrum_db(color: NoiseColor) -> Vec<f32> {
        let mut g = NoiseGen::new(1234);
        let mut acc = vec![0.0f32; 2049];
        let mut buf = vec![0.0f32; 4096];
        for _ in 0..200 {
            g.fill(color, &mut buf);
            for (a, m) in acc.iter_mut().zip(hann_magnitudes(&buf)) {
                *a += m * m;
            }
        }
        acc.iter().map(|p| 10.0 * (p / 200.0).max(1e-30).log10()).collect()
    }

    /// Slope in dB/octave from a least-squares fit between `f_lo` and `f_hi` (Hz, sr 48k).
    fn slope_db_per_oct(spec: &[f32], f_lo: f32, f_hi: f32) -> f32 {
        let bin_hz = 48_000.0 / 4096.0;
        let (mut sx, mut sy, mut sxx, mut sxy, mut n) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for (k, &db) in spec.iter().enumerate().skip(1) {
            let f = k as f32 * bin_hz;
            if f < f_lo || f > f_hi {
                continue;
            }
            let x = (f as f64).log2();
            let y = db as f64;
            sx += x;
            sy += y;
            sxx += x * x;
            sxy += x * y;
            n += 1.0;
        }
        ((n * sxy - sx * sy) / (n * sxx - sx * sx)) as f32
    }

    #[test]
    fn colors_have_expected_slopes() {
        let white = slope_db_per_oct(&avg_spectrum_db(NoiseColor::White), 100.0, 10_000.0);
        let pink = slope_db_per_oct(&avg_spectrum_db(NoiseColor::Pink), 100.0, 10_000.0);
        let brown = slope_db_per_oct(&avg_spectrum_db(NoiseColor::Brown), 200.0, 10_000.0);
        assert!(white.abs() < 0.5, "white slope {white}");
        assert!((pink + 3.0).abs() < 0.6, "pink slope {pink}");
        assert!((brown + 6.0).abs() < 0.8, "brown slope {brown}");
    }

    #[test]
    fn levels_similar_and_no_dc() {
        for color in [NoiseColor::White, NoiseColor::Pink, NoiseColor::Brown] {
            let mut g = NoiseGen::new(99);
            let mut buf = vec![0.0f32; 48_000 * 10];
            g.fill(color, &mut buf);
            let r = rms(&buf);
            assert!(r > 0.2 && r < 0.45, "{color:?} rms {r}");
            // DC over the last second stays small (no drift/buildup).
            let tail = &buf[buf.len() - 48_000..];
            let mean = tail.iter().sum::<f32>() / tail.len() as f32;
            assert!(mean.abs() < 0.05, "{color:?} dc {mean}");
            assert!(buf.iter().all(|v| v.is_finite() && v.abs() < 4.0));
        }
    }
}

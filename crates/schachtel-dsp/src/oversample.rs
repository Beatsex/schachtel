//! 2× decimation for oversampled voices: a polyphase halfband IIR made of two chains of
//! first-order allpass sections, `H(z) = ½·(A0(z²) + z⁻¹·A1(z²))`. Passband flat to 0.21·fs,
//! stopband ≥ 95 dB from 0.29·fs (99 dB designed, f32 coefficients) (fs = the oversampled rate); at 48 kHz output that is flat to
//! 20 kHz with aliases from up to 27.8 kHz suppressed. Group delay ≈ 1.8 output samples.

/// Allpass coefficients, transition band 0.04·fs, 8 sections (even → path 0, odd → path 1).
/// Designed with the classic elliptic-function method for two-path halfband filters; the
/// response is checked in the tests below.
const COEFS: [f32; 8] =
    [0.040_633_46, 0.150_505_13, 0.300_757_06, 0.460_774_5, 0.609_524_3, 0.738_503_8, 0.849_223_8, 0.949_742_8];

/// One first-order allpass chain at the low rate: `y = a·(x − y₋₁) + x₋₁` per section.
#[derive(Clone, Copy, Debug, Default)]
struct Chain {
    x: [f32; 4],
    y: [f32; 4],
}

impl Chain {
    #[inline(always)]
    fn process(&mut self, mut v: f32, coefs: [f32; 4]) -> f32 {
        for (k, a) in coefs.iter().enumerate() {
            let y = a * (v - self.y[k]) + self.x[k];
            self.x[k] = v;
            self.y[k] = y;
            v = y;
        }
        v
    }
}

/// 2× decimator state for one channel.
#[derive(Clone, Copy, Debug, Default)]
pub struct Decimator2x {
    path0: Chain,
    path1: Chain,
    /// Last odd input sample (path 1 sees the odd samples one low-rate sample late).
    odd: f32,
}

impl Decimator2x {
    /// Clear the filter state.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Start as if the input had been `v` forever (steady state: every section holds `v`), so a
    /// voice that starts decimating mid-note doesn't fade in from zero and ring.
    pub fn prime(&mut self, v: f32) {
        for c in [&mut self.path0, &mut self.path1] {
            c.x = [v; 4];
            c.y = [v; 4];
        }
        self.odd = v;
    }

    /// Decimate `input` (2·n samples at the oversampled rate) and add the n results to `out`.
    pub fn process_add(&mut self, input: &[f32], out: &mut [f32]) {
        const A0: [f32; 4] = [COEFS[0], COEFS[2], COEFS[4], COEFS[6]];
        const A1: [f32; 4] = [COEFS[1], COEFS[3], COEFS[5], COEFS[7]];
        for (pair, o) in input.chunks_exact(2).zip(out.iter_mut()) {
            let a = self.path0.process(pair[0], A0);
            let b = self.path1.process(self.odd, A1);
            self.odd = pair[1];
            *o += 0.5 * (a + b);
        }
        for c in [&mut self.path0, &mut self.path1] {
            c.x = c.x.map(crate::math::flush_tiny);
            c.y = c.y.map(crate::math::flush_tiny);
        }
        self.odd = crate::math::flush_tiny(self.odd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Steady-state gain of a sine at `f` (fraction of the oversampled rate).
    fn gain(f: f64) -> f64 {
        let n = 1 << 14;
        let x: Vec<f32> = (0..2 * n).map(|i| (std::f64::consts::TAU * f * i as f64).sin() as f32).collect();
        let mut y = vec![0.0f32; n];
        let mut d = Decimator2x::default();
        d.process_add(&x, &mut y);
        let tail = &y[n / 2..];
        (tail.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / tail.len() as f64 * 2.0).sqrt()
    }

    #[test]
    fn passband_is_flat_and_stopband_rejects_aliases() {
        for f in [0.01, 0.1, 0.2, 0.21] {
            let g = gain(f);
            assert!((20.0 * g.log10()).abs() < 0.01, "passband {f}: {g}");
        }
        for f in [0.29, 0.33, 0.4, 0.49] {
            let db = 20.0 * gain(f).log10();
            assert!(db < -95.0, "stopband {f}: {db:.1} dB");
        }
    }
}

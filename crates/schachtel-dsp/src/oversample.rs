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

    /// Decimate one pair `(even, odd)` of 2× oversampled inputs into one base-rate sample.
    #[inline(always)]
    pub fn process_sample(&mut self, even: f32, odd: f32) -> f32 {
        const A0: [f32; 4] = [COEFS[0], COEFS[2], COEFS[4], COEFS[6]];
        const A1: [f32; 4] = [COEFS[1], COEFS[3], COEFS[5], COEFS[7]];
        let a = self.path0.process(even, A0);
        let b = self.path1.process(self.odd, A1);
        self.odd = odd;
        0.5 * (a + b)
    }

    /// Flush denormals in all filter state variables (call at block end).
    #[inline]
    pub fn flush_denormals(&mut self) {
        for c in [&mut self.path0, &mut self.path1] {
            c.x = c.x.map(crate::math::flush_tiny);
            c.y = c.y.map(crate::math::flush_tiny);
        }
        self.odd = crate::math::flush_tiny(self.odd);
    }

    /// Decimate `input` (2·n samples at the oversampled rate) into `out` (n results, overwritten).
    pub fn process_into(&mut self, input: &[f32], out: &mut [f32]) {
        for (pair, o) in input.chunks_exact(2).zip(out.iter_mut()) {
            *o = self.process_sample(pair[0], pair[1]);
        }
        self.flush_denormals();
    }

    /// Decimate `input` (2·n samples at the oversampled rate) and add the n results to `out`.
    pub fn process_add(&mut self, input: &[f32], out: &mut [f32]) {
        for (pair, o) in input.chunks_exact(2).zip(out.iter_mut()) {
            *o += self.process_sample(pair[0], pair[1]);
        }
        self.flush_denormals();
    }
}

/// 2× polyphase halfband IIR upsampler (exact transpose of [`Decimator2x`]): turns one base-rate
/// sample into `[even, odd]` at 2× rate with > 95 dB image rejection and zero heap allocation.
#[derive(Clone, Copy, Debug, Default)]
pub struct Upsampler2x {
    path0: Chain,
    path1: Chain,
}

impl Upsampler2x {
    /// Clear filter state.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Prime all state to DC value `v` for click-free engagement.
    pub fn prime(&mut self, v: f32) {
        for c in [&mut self.path0, &mut self.path1] {
            c.x = [v; 4];
            c.y = [v; 4];
        }
    }

    /// Upsample one base-rate sample into `[even, odd]` at 2× rate.
    #[inline(always)]
    pub fn process_sample(&mut self, x: f32) -> [f32; 2] {
        const A0: [f32; 4] = [COEFS[0], COEFS[2], COEFS[4], COEFS[6]];
        const A1: [f32; 4] = [COEFS[1], COEFS[3], COEFS[5], COEFS[7]];
        // Polyphase halfband interpolator matching H(z) = A0(z^2) + z^-1 * A1(z^2):
        // even samples come from A0, odd samples come from A1.
        let even = self.path0.process(x, A0);
        let odd = self.path1.process(x, A1);
        [even, odd]
    }

    /// Flush denormals at block end.
    #[inline]
    pub fn flush_denormals(&mut self) {
        for c in [&mut self.path0, &mut self.path1] {
            c.x = c.x.map(crate::math::flush_tiny);
            c.y = c.y.map(crate::math::flush_tiny);
        }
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

    #[test]
    fn upsample_then_decimate_is_unity_in_passband() {
        let n = 8192usize;
        for f in [0.02, 0.15, 0.35, 0.42] {
            let mut up = Upsampler2x::default();
            let mut dn = Decimator2x::default();
            let mut rms_in = 0.0f64;
            let mut rms_out = 0.0f64;
            for i in 0..n {
                let x = (std::f64::consts::TAU * f * i as f64).sin() as f32;
                let [e, o] = up.process_sample(x);
                let y = dn.process_sample(e, o);
                if i >= n / 2 {
                    rms_in += (x as f64).powi(2);
                    rms_out += (y as f64).powi(2);
                }
            }
            let db = 10.0 * (rms_out / rms_in).log10();
            assert!(db.abs() < 0.05, "up+down passband f={f}: {db:.3} dB");
        }
    }
}

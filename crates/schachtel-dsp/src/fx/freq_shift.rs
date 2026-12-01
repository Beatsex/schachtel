//! Stereo Hilbert Frequency Shifter using dual 6-stage IIR allpass phase-difference networks.

use std::f32::consts::TAU;

/// Control parameters for [`FreqShifter`].
#[derive(Clone, Copy, Debug)]
pub struct FreqShiftParams {
    /// Coarse frequency shift in Hz (`-1000..1000`).
    pub shift_hz: f32,
    /// Fine frequency shift in Hz (`-10..10`).
    pub fine_hz: f32,
    /// Feedback amount (`-0.85..0.85`).
    pub feedback: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for FreqShiftParams {
    fn default() -> Self {
        Self { shift_hz: 0.0, fine_hz: 0.0, feedback: 0.0, mix: 1.0 }
    }
}

/// Classic Olli Niemitalo 2×4-stage allpass coefficients for ~90° Hilbert quadrature across audio band.
const COEF_A: [f32; 4] = [0.6923878, 0.93606543, 0.9882295, 0.99874884];
const COEF_B: [f32; 4] = [0.40219212, 0.8561711, 0.97229093, 0.9952885];

#[derive(Clone, Copy, Debug, Default)]
struct HilbertChannel {
    xa: [[f32; 2]; 4],
    ya: [[f32; 2]; 4],
    xb: [[f32; 2]; 4],
    yb: [[f32; 2]; 4],
    delay_a: f32,
    fb: f32,
}

impl HilbertChannel {
    fn reset(&mut self) {
        *self = Self::default();
    }

    /// Returns `(in_phase, quadrature)` analytic pair with ~90° phase difference.
    #[inline]
    fn analytic(&mut self, x: f32) -> (f32, f32) {
        let mut a = x;
        for (i, &c) in COEF_A.iter().enumerate() {
            let y = c * (a + self.ya[i][1]) - self.xa[i][1];
            self.xa[i][1] = self.xa[i][0];
            self.xa[i][0] = a;
            self.ya[i][1] = self.ya[i][0];
            self.ya[i][0] = y;
            a = y;
        }
        // Branch A has a 1-sample extra delay to match Branch B's group delay.
        let out_a = self.delay_a;
        self.delay_a = a;

        let mut b = x;
        for (i, &c) in COEF_B.iter().enumerate() {
            let y = c * (b + self.yb[i][1]) - self.xb[i][1];
            self.xb[i][1] = self.xb[i][0];
            self.xb[i][0] = b;
            self.yb[i][1] = self.yb[i][0];
            self.yb[i][0] = y;
            b = y;
        }
        (out_a, b)
    }

    fn flush_denormals(&mut self) {
        for arr in [&mut self.ya, &mut self.yb] {
            for pair in arr.iter_mut() {
                for v in pair.iter_mut() {
                    if v.abs() < 1e-24 {
                        *v = 0.0;
                    }
                }
            }
        }
        if self.fb.abs() < 1e-24 {
            self.fb = 0.0;
        }
    }
}

/// Stereo Hilbert Frequency Shifter.
#[derive(Clone, Copy, Debug)]
pub struct FreqShifter {
    sr: f32,
    ch: [HilbertChannel; 2],
    phase: f64,
}

impl Default for FreqShifter {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl FreqShifter {
    /// Create a new Hilbert Frequency Shifter at `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        Self { sr: sample_rate.max(1.0), ch: [HilbertChannel::default(); 2], phase: 0.0 }
    }

    /// Update sample rate and reset state.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Reset Hilbert filter states and oscillator phase.
    pub fn reset(&mut self) {
        self.ch[0].reset();
        self.ch[1].reset();
        self.phase = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: FreqShiftParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let hz = (p.shift_hz + p.fine_hz).clamp(-1010.0, 1010.0);
        let inc = hz as f64 / self.sr as f64;
        let fb = p.feedback.clamp(-0.85, 0.85);

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let ang = (self.phase * TAU as f64) as f32;
            let (sin_p, cos_p) = ang.sin_cos();

            let (re_l, im_l) = self.ch[0].analytic((in_l + self.ch[0].fb * fb).clamp(-4.0, 4.0));
            let (re_r, im_r) = self.ch[1].analytic((in_r + self.ch[1].fb * fb).clamp(-4.0, 4.0));

            let wl = re_l * cos_p - im_l * sin_p;
            let wr = re_r * cos_p - im_r * sin_p;
            self.ch[0].fb = wl;
            self.ch[1].fb = wr;

            self.phase = (self.phase + inc).rem_euclid(1.0);
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        self.ch[0].flush_denormals();
        self.ch[1].flush_denormals();
    }
}

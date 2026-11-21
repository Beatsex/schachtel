//! Sub oscillator shapes: table sine, PolyBLEP square/saw, PolyBLAMP triangle.

use crate::interp::hermite;
use crate::wavetable::{Frame, FRAME_SIZE};

/// Sub oscillator waveform.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SubShape {
    /// Sine (table lookup).
    Sine,
    /// Triangle (PolyBLAMP corrected).
    Triangle,
    /// Square (PolyBLEP corrected).
    Square,
    /// Saw (PolyBLEP corrected).
    Saw,
}

impl SubShape {
    /// From the registry enum index.
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => SubShape::Triangle,
            2 => SubShape::Square,
            3 => SubShape::Saw,
            _ => SubShape::Sine,
        }
    }
}

/// 2-point PolyBLEP residual for a unit step at phase 0; `t` phase in [0,1), `dt` increment.
#[inline(always)]
pub fn poly_blep(t: f32, dt: f32) -> f32 {
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

/// 2-point PolyBLAMP residual for a unit slope change (per sample) at phase 0.
#[inline(always)]
pub fn poly_blamp(t: f32, dt: f32) -> f32 {
    if t < dt {
        let x = t / dt - 1.0;
        -x * x * x * (1.0 / 3.0)
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt + 1.0;
        x * x * x * (1.0 / 3.0)
    } else {
        0.0
    }
}

/// Sub oscillator state for one voice. Phase in cycles [0,1), f64 so it tracks Osc 1 exactly.
#[derive(Clone, Copy, Debug, Default)]
pub struct SubOsc {
    phase: f64,
}

impl SubOsc {
    /// Restart at phase 0.
    pub fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Render `out.len()` samples (overwrite) starting at `inc` cycles/sample (< 0.5), the
    /// increment changing by `dinc` per sample (pitch glide). `sine` is a band-limited
    /// single-cycle frame.
    pub fn render(&mut self, shape: SubShape, inc: f64, dinc: f64, sine: &Frame, out: &mut [f32]) {
        let mut inc = inc;
        let mut p = self.phase;
        match shape {
            SubShape::Sine => {
                for o in out.iter_mut() {
                    let x = p * FRAME_SIZE as f64;
                    let xi = x as usize;
                    let t = (x - xi as f64) as f32;
                    let i = xi & (FRAME_SIZE - 1);
                    *o = hermite(sine[i], sine[i + 1], sine[i + 2], sine[i + 3], t);
                    p += inc;
                    inc += dinc;
                    p -= p.floor();
                }
            }
            SubShape::Saw => {
                for o in out.iter_mut() {
                    let (t, dt) = (p as f32, inc as f32);
                    *o = 2.0 * t - 1.0 - poly_blep(t, dt);
                    p += inc;
                    inc += dinc;
                    p -= p.floor();
                }
            }
            SubShape::Square => {
                for o in out.iter_mut() {
                    let (t, dt) = (p as f32, inc as f32);
                    let t2 = (p + 0.5).fract() as f32;
                    // Decide the half-cycle in f64: rounding p to f32 near 0.5 must not flip it.
                    let naive = if p < 0.5 { 1.0 } else { -1.0 };
                    *o = naive + poly_blep(t, dt) - poly_blep(t2, dt);
                    p += inc;
                    inc += dinc;
                    p -= p.floor();
                }
            }
            SubShape::Triangle => {
                // Rising -1→1 on [0, 0.5), falling on [0.5, 1). Slope ±4 per cycle.
                for o in out.iter_mut() {
                    let (t, dt) = (p as f32, inc as f32);
                    let k = 8.0 * dt;
                    let t2 = (p + 0.5).fract() as f32;
                    let naive = if p < 0.5 { 4.0 * t - 1.0 } else { 3.0 - 4.0 * t };
                    *o = naive + k * poly_blamp(t, dt) - k * poly_blamp(t2, dt);
                    p += inc;
                    inc += dinc;
                    p -= p.floor();
                }
            }
        }
        self.phase = p;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::alias_ratio_db;
    use crate::wavetable::sine_table;

    fn alias_db(shape: SubShape, freq: f64) -> f32 {
        let sine = sine_table();
        let mut o = SubOsc::default();
        let mut buf = vec![0.0f32; 1 << 15];
        o.render(shape, freq / 48_000.0, 0.0, sine.frame(0, 0), &mut buf);
        alias_ratio_db(&buf, freq, 48_000.0)
    }

    #[test]
    fn blep_shapes_reduce_aliasing() {
        // 880 Hz sub = Osc 1 playing A6 an octave up; well above typical sub range.
        for (shape, limit) in [(SubShape::Saw, -30.0), (SubShape::Square, -30.0), (SubShape::Triangle, -50.0)] {
            let a = alias_db(shape, 880.0);
            eprintln!("{shape:?} alias {a:.1} dB");
            assert!(a < limit, "{shape:?} alias {a} dB");
        }
        assert!(alias_db(SubShape::Sine, 880.0) < -90.0);
    }

    #[test]
    fn triangle_is_bounded_and_zero_mean() {
        let sine = sine_table();
        let mut o = SubOsc::default();
        let mut buf = vec![0.0f32; 48_000];
        o.render(SubShape::Triangle, 110.0 / 48_000.0, 0.0, sine.frame(0, 0), &mut buf);
        assert!(buf.iter().all(|v| v.abs() <= 1.01));
        let mean = buf.iter().sum::<f32>() / buf.len() as f32;
        assert!(mean.abs() < 0.01);
    }
}

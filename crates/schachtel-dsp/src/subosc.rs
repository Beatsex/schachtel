//! Sub oscillator shapes: table sine and rounded rect, PolyBLEP square/saw/pulse, PolyBLAMP
//! triangle.

use crate::interp::hermite;
use crate::wavetable::{max_harmonic, sine_table, Frame, Wavetable, FRAME_SIZE, NUM_LEVELS};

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
    /// Square with rounded edges (band-limited table, mipmapped).
    RoundRect,
    /// 25 % pulse, DC-free (PolyBLEP corrected).
    Pulse,
}

impl SubShape {
    /// From the registry enum index.
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => SubShape::Triangle,
            2 => SubShape::Square,
            3 => SubShape::Saw,
            4 => SubShape::RoundRect,
            5 => SubShape::Pulse,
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

/// Duty cycle of [`SubShape::Pulse`] (0..1).
pub const PULSE_WIDTH: f32 = 0.25;

/// Edge sharpness of [`SubShape::RoundRect`]: `tanh(k·sin)`, higher = closer to a square.
const ROUND_RECT_K: f32 = 4.0;

/// Read-only single-cycle tables of the sub oscillator, built once (allocates; off-thread).
pub struct SubTables {
    sine: Wavetable,
    round_rect: Wavetable,
}

impl Default for SubTables {
    fn default() -> Self {
        Self::new()
    }
}

impl SubTables {
    /// Build the sine and rounded-rect tables.
    pub fn new() -> Self {
        let n = FRAME_SIZE as f32;
        let samples: Vec<f32> =
            (0..FRAME_SIZE).map(|i| (ROUND_RECT_K * (std::f32::consts::TAU * i as f32 / n).sin()).tanh()).collect();
        let round_rect = match Wavetable::from_samples("Rounded Rect", &samples) {
            Ok(t) => t,
            Err(_) => unreachable!("rounded rect table is valid by construction"),
        };
        Self { sine: sine_table(), round_rect }
    }

    /// The band-limited sine table.
    pub fn sine(&self) -> &Wavetable {
        &self.sine
    }
}

/// Richest mipmap level whose top harmonic stays below Nyquist at `inc` cycles/sample.
fn level_for_inc(inc: f64) -> usize {
    let mut level = 0;
    while level < NUM_LEVELS - 1 && max_harmonic(level) as f64 * inc > 0.5 {
        level += 1;
    }
    level
}

/// Read one table frame with Hermite interpolation, phase `p` advancing by `inc` (+ `dinc`).
#[inline(always)]
fn render_table(frame: &Frame, p: &mut f64, inc: &mut f64, dinc: f64, out: &mut [f32]) {
    for o in out.iter_mut() {
        let x = *p * FRAME_SIZE as f64;
        let xi = x as usize;
        let t = (x - xi as f64) as f32;
        let i = xi & (FRAME_SIZE - 1);
        *o = hermite(frame[i], frame[i + 1], frame[i + 2], frame[i + 3], t);
        *p += *inc;
        *inc += dinc;
        *p -= p.floor();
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

    /// Current phase in cycles `[0, 1)`.
    pub fn phase(&self) -> f64 {
        self.phase
    }

    /// Set the phase in cycles (wrapped into `[0, 1)`; non-finite = 0).
    pub fn set_phase(&mut self, phase: f64) {
        self.phase = if phase.is_finite() { phase - phase.floor() } else { 0.0 };
    }

    /// Render `out.len()` samples (overwrite) starting at `inc` cycles/sample (< 0.5), the
    /// increment changing by `dinc` per sample (pitch glide).
    pub fn render(&mut self, shape: SubShape, inc: f64, dinc: f64, tables: &SubTables, out: &mut [f32]) {
        let mut inc = inc;
        let mut p = self.phase;
        match shape {
            SubShape::Sine => render_table(tables.sine.frame(0, 0), &mut p, &mut inc, dinc, out),
            SubShape::RoundRect => {
                // Mipmap from the highest increment of the block (control rate).
                let top = inc.max(inc + dinc * out.len() as f64);
                render_table(tables.round_rect.frame(level_for_inc(top), 0), &mut p, &mut inc, dinc, out);
            }
            SubShape::Pulse => {
                // High on [0, w), low after; DC removed and scaled so the peak is 1.
                let w = PULSE_WIDTH as f64;
                let (dc, g) = (2.0 * PULSE_WIDTH - 1.0, 0.5 / (1.0 - PULSE_WIDTH));
                for o in out.iter_mut() {
                    let (t, dt) = (p as f32, inc as f32);
                    let t2 = (p - w + 1.0).fract() as f32;
                    let naive = if p < w { 1.0 } else { -1.0 };
                    *o = (naive - dc + poly_blep(t, dt) - poly_blep(t2, dt)) * g;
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

    fn alias_db(shape: SubShape, freq: f64) -> f32 {
        let mut o = SubOsc::default();
        let mut buf = vec![0.0f32; 1 << 15];
        o.render(shape, freq / 48_000.0, 0.0, &SubTables::new(), &mut buf);
        alias_ratio_db(&buf, freq, 48_000.0)
    }

    #[test]
    fn blep_shapes_reduce_aliasing() {
        // 880 Hz sub = Osc 1 playing A6 an octave up; well above typical sub range.
        for (shape, limit) in [
            (SubShape::Saw, -30.0),
            (SubShape::Square, -30.0),
            (SubShape::Pulse, -30.0),
            (SubShape::Triangle, -50.0),
            (SubShape::RoundRect, -60.0),
        ] {
            let a = alias_db(shape, 880.0);
            eprintln!("{shape:?} alias {a:.1} dB");
            assert!(a < limit, "{shape:?} alias {a} dB");
        }
        assert!(alias_db(SubShape::Sine, 880.0) < -90.0);
    }

    #[test]
    fn shapes_are_bounded_and_zero_mean() {
        let tables = SubTables::new();
        for shape in (0..6).map(SubShape::from_index) {
            let mut o = SubOsc::default();
            let mut buf = vec![0.0f32; 48_000];
            o.render(shape, 110.0 / 48_000.0, 0.0, &tables, &mut buf);
            let peak = buf.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak <= 1.02 && peak > 0.9, "{shape:?} peak {peak}");
            let mean = buf.iter().sum::<f32>() / buf.len() as f32;
            assert!(mean.abs() < 0.01, "{shape:?} mean {mean}");
        }
    }

    #[test]
    fn pulse_has_quarter_duty() {
        let mut o = SubOsc::default();
        let mut buf = vec![0.0f32; 4800];
        o.render(SubShape::Pulse, 100.0 / 48_000.0, 0.0, &SubTables::new(), &mut buf);
        let high = buf.iter().filter(|v| **v > 0.0).count() as f32 / buf.len() as f32;
        assert!((high - PULSE_WIDTH).abs() < 0.01, "high fraction {high}");
    }

    #[test]
    fn set_phase_starts_there() {
        let tables = SubTables::new();
        let mut o = SubOsc::default();
        o.set_phase(1.25);
        assert!((o.phase() - 0.25).abs() < 1e-12);
        let mut buf = [0.0f32; 1];
        o.render(SubShape::Sine, 0.001, 0.0, &tables, &mut buf);
        assert!((buf[0] - 1.0).abs() < 1e-3, "sine at 90° = {}", buf[0]);
    }
}

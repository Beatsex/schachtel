//! Control-rate LFO with 7 shapes (Sine, Triangle, Saw, Square, S&H, Smooth Random, Chaos),
//! 3 trigger modes (Free, Retrig, Envelope one-shot), tempo-synced beat lock, delay, rise, and
//! output smoothing. Allocation-free and `Copy` so it lives directly in voice DSP state.

use std::f32::consts::TAU;

use crate::interp::hermite;
use crate::math::flush_tiny;
use crate::rng::XorShift32;

/// Number of musical tempo-sync divisions.
pub const NUM_SYNC_DIVS: usize = 15;

/// Musical tempo-sync divisions in quarter-note beats (1/32 .. 8 bars).
pub const SYNC_DIV_BEATS: [f64; NUM_SYNC_DIVS] = [
    0.125,     // 1/32
    1.0 / 6.0, // 1/16T
    0.25,      // 1/16
    0.375,     // 1/16D
    1.0 / 3.0, // 1/8T
    0.5,       // 1/8
    0.75,      // 1/8D
    2.0 / 3.0, // 1/4T
    1.0,       // 1/4
    1.5,       // 1/4D
    2.0,       // 1/2
    4.0,       // 1 Bar
    8.0,       // 2 Bars
    16.0,      // 4 Bars
    32.0,      // 8 Bars
];

/// Display labels matching [`SYNC_DIV_BEATS`].
pub const SYNC_DIV_LABELS: [&str; NUM_SYNC_DIVS] = [
    "1/32", "1/16T", "1/16", "1/16D", "1/8T", "1/8", "1/8D", "1/4T", "1/4", "1/4D", "1/2", "1 Bar", "2 Bars", "4 Bars",
    "8 Bars",
];

/// LFO waveform shape. Order matches `lfo{1..4}_shape` in the parameter registry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum LfoShape {
    /// Sine wave (`sin(2πφ)`).
    #[default]
    Sine = 0,
    /// Triangle wave (`-1..+1`).
    Triangle = 1,
    /// Rising sawtooth (`-1..+1`).
    Saw = 2,
    /// Square wave (`+1` for first half, `-1` for second half).
    Square = 3,
    /// Sample-and-hold stepped random (updates on each cycle wrap).
    SampleAndHold = 4,
    /// Smooth cubic-interpolated random (Catmull-Rom / Hermite between random nodes).
    SmoothRandom = 5,
    /// Deterministic bounded Lorenz chaotic attractor stepped at control rate.
    Chaos = 6,
    /// Custom multi-segment envelope/LFO curve (MSEG) baked into a 256-point LUT.
    Custom = 7,
}

impl LfoShape {
    /// Convert a registry choice index to [`LfoShape`].
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            0 => Self::Sine,
            1 => Self::Triangle,
            2 => Self::Saw,
            3 => Self::Square,
            4 => Self::SampleAndHold,
            5 => Self::SmoothRandom,
            6 => Self::Chaos,
            7 => Self::Custom,
            _ => Self::Sine,
        }
    }
}

/// Resolution of a baked custom MSEG LFO curve table.
pub const CUSTOM_CURVE_LEN: usize = 256;

/// Pre-baked 256-point bipolar `[-1, 1]` lookup table for [`LfoShape::Custom`].
/// Stored once per LFO slot on the synth (not per voice); `Copy` and zero-allocation.
#[derive(Clone, Copy, Debug)]
pub struct LfoCurveLut {
    /// Sampled bipolar values at `x = i / (CUSTOM_CURVE_LEN - 1)` for `i in 0..256`.
    pub table: [f32; CUSTOM_CURVE_LEN],
}

impl Default for LfoCurveLut {
    fn default() -> Self {
        // Default custom curve: smooth falling pluck ramp (+1 -> -1).
        let mut table = [0.0f32; CUSTOM_CURVE_LEN];
        for (i, dst) in table.iter_mut().enumerate() {
            let x = i as f32 / (CUSTOM_CURVE_LEN - 1) as f32;
            *dst = 1.0 - 2.0 * x;
        }
        Self { table }
    }
}

impl LfoCurveLut {
    /// Bake a list of `(x, y, curve)` breakpoints (up to 64 points, zero heap allocation) into a
    /// 256-point bipolar LUT.
    /// - `x`: normalized phase in `[0, 1]`
    /// - `y`: unipolar height in `[0, 1]` (mapped to `[-1, 1]` via `2*y - 1`)
    /// - `curve`: segment tension in `[-1, 1]` (`0` = linear, `>0` = convex/fast, `<0` = concave/slow)
    pub fn from_breakpoints(points: &[(f32, f32, f32)]) -> Self {
        if points.len() < 2 {
            return Self::default();
        }
        let mut buf = [(0.0f32, 0.0f32, 0.0f32); 64];
        let mut n = 0usize;
        for &(x, y, c) in points {
            if x.is_finite() && y.is_finite() && n < buf.len() {
                buf[n] = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0), if c.is_finite() { c.clamp(-1.0, 1.0) } else { 0.0 });
                n += 1;
            }
        }
        if n < 2 {
            return Self::default();
        }
        let sorted = &mut buf[..n];
        sorted.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));

        let mut table = [0.0f32; CUSTOM_CURVE_LEN];
        for (i, dst) in table.iter_mut().enumerate() {
            let x = i as f32 / (CUSTOM_CURVE_LEN - 1) as f32;
            let y = if x <= sorted[0].0 {
                sorted[0].1
            } else if x >= sorted[sorted.len() - 1].0 {
                sorted[sorted.len() - 1].1
            } else {
                let mut seg = 0usize;
                for k in 0..sorted.len() - 1 {
                    if x >= sorted[k].0 && x <= sorted[k + 1].0 {
                        seg = k;
                        break;
                    }
                }
                let (x0, y0, c0) = sorted[seg];
                let (x1, y1, _) = sorted[seg + 1];
                let dx = x1 - x0;
                if dx <= 1e-6 {
                    y1
                } else {
                    let t = ((x - x0) / dx).clamp(0.0, 1.0);
                    let shaped = if c0.abs() <= 1e-4 { t } else { t.powf(2.0f32.powf(c0 * 4.0)) };
                    y0 + (y1 - y0) * shaped
                }
            };
            *dst = (2.0 * y - 1.0).clamp(-1.0, 1.0);
        }
        Self { table }
    }

    /// Evaluate the baked curve at normalized phase `phi` in `[0, 1]`.
    #[inline]
    pub fn eval(&self, phi: f32) -> f32 {
        let pos = phi.clamp(0.0, 1.0) * (CUSTOM_CURVE_LEN - 1) as f32;
        let idx = (pos as usize).min(CUSTOM_CURVE_LEN - 2);
        let frac = pos - idx as f32;
        self.table[idx] + (self.table[idx + 1] - self.table[idx]) * frac
    }
}

/// LFO trigger / phase mode. Order matches `lfo{1..4}_mode` in the parameter registry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum LfoMode {
    /// Free-running (phase-locked to host beat position when synced).
    #[default]
    Free = 0,
    /// Retriggers to `phase_offset` on every note-on.
    Retrig = 1,
    /// One-shot envelope: runs one cycle from `phase_offset` and holds its final value.
    Env = 2,
}

impl LfoMode {
    /// Convert a registry choice index to [`LfoMode`].
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            0 => Self::Free,
            1 => Self::Retrig,
            2 => Self::Env,
            _ => Self::Free,
        }
    }
}

/// Control-rate parameters for one LFO advance step.
#[derive(Clone, Copy, Debug)]
pub struct LfoParams {
    /// Waveform shape.
    pub shape: LfoShape,
    /// Free / Retrig / Env mode.
    pub mode: LfoMode,
    /// `true` = rate comes from `sync_div` and host tempo/beats; `false` = `rate_hz`.
    pub sync: bool,
    /// Free rate in Hz (0.02..40.0).
    pub rate_hz: f32,
    /// Index into [`SYNC_DIV_BEATS`] (0..15).
    pub sync_div: usize,
    /// Phase offset in cycles (0..1).
    pub phase_offset: f32,
    /// Delay before fade-in starts in seconds (0..4.0).
    pub delay_s: f32,
    /// Fade-in (rise) duration after delay in seconds (0..4.0).
    pub rise_s: f32,
    /// Output smoothing amount (0 = none, 1 = heavy ~120 ms one-pole).
    pub smooth: f32,
}

impl Default for LfoParams {
    fn default() -> Self {
        Self {
            shape: LfoShape::Sine,
            mode: LfoMode::Retrig,
            sync: false,
            rate_hz: 1.0,
            sync_div: 8, // 1/4
            phase_offset: 0.0,
            delay_s: 0.0,
            rise_s: 0.0,
            smooth: 0.0,
        }
    }
}

/// Control-rate LFO state. `Copy`, allocation-free, deterministic per seed.
#[derive(Clone, Copy, Debug)]
pub struct Lfo {
    /// Phase in cycles `[0, 1)` (or `>= 1.0` when finished in [`LfoMode::Env`]).
    phase: f64,
    /// Seconds elapsed since note-on (for delay and rise fade-in).
    elapsed_s: f32,
    /// Deterministic RNG for S&H and SmoothRandom.
    rng: XorShift32,
    /// 4-point history for S&H / Hermite SmoothRandom (`[xm1, x0, x1, x2]`).
    rand_hist: [f32; 4],
    /// Last integer beat-cycle index seen while locked to host `beat_position` (for S&H steps).
    last_beat_cycle: i64,
    /// Lorenz attractor state `[x, y, z]` for [`LfoShape::Chaos`].
    chaos: [f32; 3],
    /// Smoothed bipolar output `[-1, 1]`.
    out: f32,
    /// True once `note_on` / `reset` has seeded random history.
    seeded: bool,
}

impl Default for Lfo {
    fn default() -> Self {
        Self::new(0x5C4A_C47E)
    }
}

impl Lfo {
    /// Create a new LFO with a deterministic RNG seed.
    pub fn new(seed: u32) -> Self {
        let mut lfo = Self {
            phase: 0.0,
            elapsed_s: 0.0,
            rng: XorShift32::new(seed),
            rand_hist: [0.0; 4],
            last_beat_cycle: i64::MIN,
            chaos: [0.1, 0.0, 0.0],
            out: 0.0,
            seeded: false,
        };
        lfo.reseed(seed);
        lfo
    }

    /// Re-seed random & chaos state deterministically.
    pub fn reseed(&mut self, seed: u32) {
        self.rng = XorShift32::new(seed);
        for v in &mut self.rand_hist {
            *v = self.rng.next_bipolar();
        }
        // Small deterministic perturbation on Lorenz initial conditions (stays well inside attractor).
        let eps = self.rng.next_bipolar() * 0.05;
        self.chaos = [0.1 + eps, 0.0, 0.0];
        self.last_beat_cycle = i64::MIN;
        self.seeded = true;
    }

    /// Reset phase and envelope fade for a new note (using `seed` for deterministic S&H / Chaos).
    pub fn note_on(&mut self, seed: u32, p: &LfoParams) {
        self.reseed(seed);
        self.elapsed_s = 0.0;
        self.phase = 0.0;
        let raw = self.eval_shape(p.shape, (self.phase + p.phase_offset as f64).rem_euclid(1.0) as f32, None);
        let env = self.fade_gain(p.delay_s, p.rise_s);
        self.out = raw * env;
    }

    /// Reset to idle defaults.
    pub fn reset(&mut self, seed: u32) {
        self.phase = 0.0;
        self.elapsed_s = 0.0;
        self.out = 0.0;
        self.reseed(seed);
    }

    /// Current bipolar output in `[-1, 1]`.
    #[inline]
    pub fn value(&self) -> f32 {
        self.out
    }

    /// Current fade-in envelope gain (`0..1`) from `delay_s` and `rise_s`.
    #[inline]
    fn fade_gain(&self, delay_s: f32, rise_s: f32) -> f32 {
        if self.elapsed_s < delay_s {
            return 0.0;
        }
        if rise_s <= 1e-4 {
            return 1.0;
        }
        ((self.elapsed_s - delay_s) / rise_s).clamp(0.0, 1.0)
    }

    /// Step the 4-point random history forward by one cycle.
    #[inline]
    fn step_random(&mut self) {
        self.rand_hist[0] = self.rand_hist[1];
        self.rand_hist[1] = self.rand_hist[2];
        self.rand_hist[2] = self.rand_hist[3];
        self.rand_hist[3] = self.rng.next_bipolar();
    }

    /// Advance Lorenz attractor by `dt` seconds (clamped substeps for unconditional stability).
    fn step_chaos(&mut self, dt_s: f32, rate_hz: f32) {
        // Lorenz classic parameters: sigma=10, rho=28, beta=8/3.
        // Scale time so rate_hz=1.0 gives a musical ~1 Hz orbital cadence.
        let total_dt = (dt_s * rate_hz.clamp(0.02, 40.0) * 1.6).min(0.25);
        let steps = ((total_dt / 0.005).ceil() as usize).clamp(1, 32);
        let h = total_dt / steps as f32;
        let (mut x, mut y, mut z) = (self.chaos[0], self.chaos[1], self.chaos[2]);
        for _ in 0..steps {
            let dx = 10.0 * (y - x);
            let dy = x * (28.0 - z) - y;
            let dz = x * y - (8.0 / 3.0) * z;
            x += dx * h;
            y += dy * h;
            z += dz * h;
            if !x.is_finite() || !y.is_finite() || !z.is_finite() || x.abs() > 80.0 || y.abs() > 80.0 || z.abs() > 80.0
            {
                x = 0.1;
                y = 0.0;
                z = 0.0;
            }
        }
        self.chaos = [x, y, z];
    }

    /// Evaluate waveform at phase `phi` in `[0, 1]`.
    #[inline]
    fn eval_shape(&self, shape: LfoShape, phi: f32, curve: Option<&LfoCurveLut>) -> f32 {
        match shape {
            LfoShape::Sine => (phi * TAU).sin(),
            LfoShape::Triangle => {
                // 0 -> 0, 0.25 -> +1, 0.75 -> -1, 1 -> 0
                let t = (phi + 0.25).fract();
                4.0 * (t - 0.5).abs() - 1.0
            }
            LfoShape::Saw => 2.0 * phi - 1.0,
            LfoShape::Square => {
                if phi < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            LfoShape::SampleAndHold => self.rand_hist[1],
            LfoShape::SmoothRandom => {
                hermite(self.rand_hist[0], self.rand_hist[1], self.rand_hist[2], self.rand_hist[3], phi)
                    .clamp(-1.0, 1.0)
            }
            LfoShape::Chaos => (self.chaos[0] * (1.0 / 22.0)).clamp(-1.0, 1.0),
            LfoShape::Custom => curve.map_or(1.0 - 2.0 * phi, |c| c.eval(phi)),
        }
    }

    /// Advance by `n` samples at `sr` Hz and return the updated bipolar value in `[-1, 1]`.
    pub fn advance(&mut self, p: &LfoParams, sr: f32, n: usize, tempo_bpm: f64, beat_pos: Option<f64>) -> f32 {
        self.advance_with_curve(p, None, sr, n, tempo_bpm, beat_pos)
    }

    /// Advance by `n` samples at `sr` Hz with an optional baked custom MSEG curve table.
    pub fn advance_with_curve(
        &mut self,
        p: &LfoParams,
        curve: Option<&LfoCurveLut>,
        sr: f32,
        n: usize,
        tempo_bpm: f64,
        beat_pos: Option<f64>,
    ) -> f32 {
        if !self.seeded {
            self.reseed(0x5C4A_C47E);
        }
        let sr_f = sr.max(1.0);
        let dt_s = n as f32 / sr_f;
        self.elapsed_s = (self.elapsed_s + dt_s).min(100.0);

        let div_beats = SYNC_DIV_BEATS[p.sync_div.min(NUM_SYNC_DIVS - 1)];
        let bpm = if tempo_bpm.is_finite() { tempo_bpm.clamp(20.0, 400.0) } else { 120.0 };
        let rate_hz = if p.sync { (bpm / 60.0 / div_beats) as f32 } else { p.rate_hz.clamp(0.02, 40.0) };
        let beat_clean = beat_pos.filter(|b| b.is_finite());
        let env_done = p.mode == LfoMode::Env && self.phase >= 1.0;

        let phi: f32 = match p.mode {
            LfoMode::Free => {
                if p.sync {
                    if let Some(beats) = beat_clean {
                        // Phase-lock directly to the host beat clock (zero drift over 64+ bars).
                        let cycles =
                            (beats + (n as f64) * (bpm / 60.0) / sr_f as f64) / div_beats + p.phase_offset as f64;
                        let cyc_idx = cycles.floor() as i64;
                        if cyc_idx != self.last_beat_cycle {
                            self.step_random();
                            self.last_beat_cycle = cyc_idx;
                        }
                        self.phase = cycles.rem_euclid(1.0);
                        self.phase as f32
                    } else {
                        let prev_cyc = (self.phase + p.phase_offset as f64).floor() as i64;
                        self.phase += (rate_hz as f64) * (dt_s as f64);
                        let cur_cyc = (self.phase + p.phase_offset as f64).floor() as i64;
                        if cur_cyc != prev_cyc {
                            self.step_random();
                        }
                        self.phase = self.phase.rem_euclid(1.0);
                        (self.phase + p.phase_offset as f64).rem_euclid(1.0) as f32
                    }
                } else {
                    let prev_cyc = (self.phase + p.phase_offset as f64).floor() as i64;
                    self.phase += (rate_hz as f64) * (dt_s as f64);
                    let cur_cyc = (self.phase + p.phase_offset as f64).floor() as i64;
                    if cur_cyc != prev_cyc {
                        self.step_random();
                    }
                    self.phase = self.phase.rem_euclid(1.0);
                    (self.phase + p.phase_offset as f64).rem_euclid(1.0) as f32
                }
            }
            LfoMode::Retrig => {
                let prev_cyc = (self.phase + p.phase_offset as f64).floor() as i64;
                self.phase += (rate_hz as f64) * (dt_s as f64);
                let cur_cyc = (self.phase + p.phase_offset as f64).floor() as i64;
                if cur_cyc != prev_cyc {
                    self.step_random();
                }
                self.phase = self.phase.rem_euclid(1.0);
                (self.phase + p.phase_offset as f64).rem_euclid(1.0) as f32
            }
            LfoMode::Env => {
                // One-shot: advance to 1.0 and hold the final endpoint value.
                if self.phase < 1.0 {
                    self.phase = (self.phase + (rate_hz as f64) * (dt_s as f64)).min(1.0);
                }
                if p.shape == LfoShape::Custom && p.phase_offset.abs() <= 1e-6 {
                    self.phase.clamp(0.0, 1.0) as f32
                } else {
                    let p_clamped = self.phase.min(0.999_999);
                    (p_clamped + p.phase_offset as f64).rem_euclid(1.0) as f32
                }
            }
        };

        if p.shape == LfoShape::Chaos && !env_done {
            self.step_chaos(dt_s, rate_hz);
        }

        let raw = self.eval_shape(p.shape, phi, curve);
        let target = raw * self.fade_gain(p.delay_s, p.rise_s);

        let sm = p.smooth.clamp(0.0, 1.0);
        if sm <= 1e-4 {
            self.out = target;
        } else {
            // Exponential time constant from 1 ms (sm -> 0) to 120 ms (sm = 1).
            let tau_s = 0.001 + sm * sm * 0.12;
            let k = (-dt_s / tau_s).exp();
            self.out = flush_tiny(target + (self.out - target) * k);
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_lfo_stays_phase_locked_over_64_bars() {
        let mut lfo = Lfo::new(42);
        let p = LfoParams {
            shape: LfoShape::Saw,
            mode: LfoMode::Free,
            sync: true,
            sync_div: 8, // 1/4 note = 1 beat
            ..LfoParams::default()
        };
        let sr = 48_000.0f32;
        let bpm = 128.0f64;
        // 64 bars = 256 quarter notes.
        let mut beats = 0.0f64;
        let block = 32usize;
        let d_beats = block as f64 * (bpm / 60.0) / sr as f64;
        let steps = (256.0 / d_beats).round() as usize;
        for _ in 0..steps {
            lfo.advance(&p, sr, block, bpm, Some(beats));
            beats += d_beats;
        }
        let expected_phase = beats.rem_euclid(1.0) as f32;
        let expected_saw = 2.0 * expected_phase - 1.0;
        assert!(
            (lfo.value() - expected_saw).abs() < 1e-3,
            "64-bar sync drift: got {}, expected {}",
            lfo.value(),
            expected_saw
        );
    }

    #[test]
    fn env_mode_lfo_holds_last_value() {
        let mut lfo = Lfo::new(7);
        let p = LfoParams {
            shape: LfoShape::Saw,
            mode: LfoMode::Env,
            sync: false,
            rate_hz: 10.0, // 0.1 s cycle
            ..LfoParams::default()
        };
        lfo.note_on(7, &p);
        for _ in 0..300 {
            lfo.advance(&p, 48_000.0, 32, 120.0, None);
        }
        // Saw reaches +1.0 at end of 1 cycle and holds it indefinitely.
        let held1 = lfo.value();
        for _ in 0..300 {
            lfo.advance(&p, 48_000.0, 32, 120.0, None);
        }
        let held2 = lfo.value();
        assert!(held1 > 0.99, "Env saw should reach ~+1, got {held1}");
        assert!((held1 - held2).abs() < 1e-6, "Env LFO should hold last value: {held1} vs {held2}");
    }

    #[test]
    fn chaos_lfo_is_bounded_and_deterministic() {
        let p = LfoParams { shape: LfoShape::Chaos, mode: LfoMode::Retrig, rate_hz: 4.0, ..LfoParams::default() };
        let mut a = Lfo::new(12345);
        let mut b = Lfo::new(12345);
        a.note_on(12345, &p);
        b.note_on(12345, &p);
        let (mut min_v, mut max_v) = (f32::INFINITY, f32::NEG_INFINITY);
        for _ in 0..4_000 {
            let va = a.advance(&p, 48_000.0, 32, 120.0, None);
            let vb = b.advance(&p, 48_000.0, 32, 120.0, None);
            assert_eq!(va, vb, "Chaos LFO must be deterministic for a fixed seed");
            assert!(va.is_finite() && (-1.0..=1.0).contains(&va), "Chaos out of bounds: {va}");
            min_v = min_v.min(va);
            max_v = max_v.max(va);
        }
        assert!(max_v - min_v > 0.5, "Chaos LFO should explore range: [{min_v}, {max_v}]");
    }

    #[test]
    fn delay_and_rise_fade_in_smoothly() {
        let mut lfo = Lfo::new(99);
        let p = LfoParams {
            shape: LfoShape::Square,
            mode: LfoMode::Retrig,
            rate_hz: 0.5,
            delay_s: 0.05,
            rise_s: 0.1,
            ..LfoParams::default()
        };
        lfo.note_on(99, &p);
        // During delay (first 0.04 s = 60 blocks of 32 @ 48k): output stays 0.
        for _ in 0..55 {
            assert_eq!(lfo.advance(&p, 48_000.0, 32, 120.0, None), 0.0);
        }
        // Halfway through rise (~0.10 s total = 150 blocks): output near 0.5.
        for _ in 0..95 {
            lfo.advance(&p, 48_000.0, 32, 120.0, None);
        }
        let mid = lfo.value();
        assert!(mid > 0.35 && mid < 0.65, "Expected ~0.5 mid-rise, got {mid}");
        // After delay+rise (0.20 s total): full amplitude 1.0.
        for _ in 0..160 {
            lfo.advance(&p, 48_000.0, 32, 120.0, None);
        }
        assert!((lfo.value() - 1.0).abs() < 1e-4, "Expected 1.0 after rise, got {}", lfo.value());
    }
}

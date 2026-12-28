//! Control-rate LFO with 10 shapes (Sine, Triangle, Saw, Square, S&H, Smooth Random, Lorenz
//! Chaos, Custom MSEG, Rössler Chaos, 2D Path X/Y), 3 trigger modes (Free, Retrig, Envelope
//! one-shot), direction (Forward, Reverse, Ping-Pong), tempo-synced beat lock / Anchor, delay,
//! rise, and output smoothing. Allocation-free and `Copy` so it lives directly in voice DSP state.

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
    /// Deterministic bounded Rössler chaotic attractor (2D X/Y) stepped at control rate.
    Rossler = 8,
    /// 2D parametric trajectory outputting independent X and Y axes.
    Path = 9,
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
            8 => Self::Rossler,
            9 => Self::Path,
            _ => Self::Sine,
        }
    }
}

/// Extended LFO mode selector (`lfo{1..10}_ext_shape`, appended for freeze compatibility).
/// `Classic` uses the base `lfo{1..10}_shape`; `Rossler` and `Path` override it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum LfoExtShape {
    /// Use the base `LfoShape` parameter (`0..=7`).
    #[default]
    Classic = 0,
    /// Rössler chaotic attractor (2D X/Y).
    Rossler = 1,
    /// 2D parametric Path trajectory (X/Y).
    Path = 2,
}

impl LfoExtShape {
    /// Convert a registry choice index to [`LfoExtShape`].
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Rossler,
            2 => Self::Path,
            _ => Self::Classic,
        }
    }

    /// Resolve effective [`LfoShape`] given the base shape parameter.
    #[inline]
    pub fn resolve(self, base: LfoShape) -> LfoShape {
        match self {
            Self::Classic => base,
            Self::Rossler => LfoShape::Rossler,
            Self::Path => LfoShape::Path,
        }
    }
}

/// LFO playback phase direction (`lfo{1..10}_dir`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum LfoDir {
    /// Normal forward scan `0 -> 1`.
    #[default]
    Forward = 0,
    /// Reverse scan `1 -> 0`.
    Reverse = 1,
    /// Ping-pong triangle scan `0 -> 1 -> 0` per cycle.
    PingPong = 2,
}

impl LfoDir {
    /// Convert a registry choice index to [`LfoDir`].
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Reverse,
            2 => Self::PingPong,
            _ => Self::Forward,
        }
    }

    /// Map normalized phase `phi` in `[0, 1]` according to direction.
    #[inline]
    pub fn map_phase(self, phi: f32) -> f32 {
        match self {
            Self::Forward => phi,
            Self::Reverse => (1.0 - phi).clamp(0.0, 1.0),
            Self::PingPong => {
                if phi < 0.5 {
                    (2.0 * phi).clamp(0.0, 1.0)
                } else {
                    (2.0 * (1.0 - phi)).clamp(0.0, 1.0)
                }
            }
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

/// Pre-baked 256-point 2D bipolar `[-1, 1] × [-1, 1]` trajectory LUT for [`LfoShape::Path`].
/// Stored once per LFO slot on the synth; `Copy` and zero-allocation.
#[derive(Clone, Copy, Debug)]
pub struct LfoPathLut {
    /// Sampled X axis values in `[-1, 1]`.
    pub x: [f32; CUSTOM_CURVE_LEN],
    /// Sampled Y axis values in `[-1, 1]`.
    pub y: [f32; CUSTOM_CURVE_LEN],
}

impl Default for LfoPathLut {
    fn default() -> Self {
        // Default 2D path: closed unit circle `(cos(2πφ), sin(2πφ))`.
        let mut x = [0.0f32; CUSTOM_CURVE_LEN];
        let mut y = [0.0f32; CUSTOM_CURVE_LEN];
        for i in 0..CUSTOM_CURVE_LEN {
            let a = (i as f32 / (CUSTOM_CURVE_LEN - 1) as f32) * TAU;
            let (s, c) = a.sin_cos();
            x[i] = c;
            y[i] = s;
        }
        Self { x, y }
    }
}

impl LfoPathLut {
    /// Bake a closed/open list of up to 64 `(x, y)` coordinates in `[-1, 1]` into a 256-point LUT
    /// with uniform parameter spacing by point index (denser clusters slow the cursor naturally).
    /// Zero heap allocation.
    pub fn from_points(points: &[(f32, f32)]) -> Self {
        if points.len() < 2 {
            return Self::default();
        }
        let mut buf = [(0.0f32, 0.0f32); 64];
        let mut n = 0usize;
        for &(px, py) in points {
            if px.is_finite() && py.is_finite() && n < buf.len() {
                buf[n] = (px.clamp(-1.0, 1.0), py.clamp(-1.0, 1.0));
                n += 1;
            }
        }
        if n < 2 {
            return Self::default();
        }
        let pts = &buf[..n];
        let segs = n - 1;
        let mut x = [0.0f32; CUSTOM_CURVE_LEN];
        let mut y = [0.0f32; CUSTOM_CURVE_LEN];
        for i in 0..CUSTOM_CURVE_LEN {
            let u = i as f32 / (CUSTOM_CURVE_LEN - 1) as f32;
            let pos = u * segs as f32;
            let seg = (pos.floor() as usize).min(segs - 1);
            let t = (pos - seg as f32).clamp(0.0, 1.0);
            x[i] = pts[seg].0 + (pts[seg + 1].0 - pts[seg].0) * t;
            y[i] = pts[seg].1 + (pts[seg + 1].1 - pts[seg].1) * t;
        }
        Self { x, y }
    }

    /// Evaluate `(x, y)` in `[-1, 1] × [-1, 1]` at normalized phase `phi` in `[0, 1]`.
    #[inline]
    pub fn eval_xy(&self, phi: f32) -> (f32, f32) {
        let pos = phi.clamp(0.0, 1.0) * (CUSTOM_CURVE_LEN - 1) as f32;
        let idx = (pos as usize).min(CUSTOM_CURVE_LEN - 2);
        let frac = pos - idx as f32;
        let vx = self.x[idx] + (self.x[idx + 1] - self.x[idx]) * frac;
        let vy = self.y[idx] + (self.y[idx + 1] - self.y[idx]) * frac;
        (vx, vy)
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
    /// Playback phase direction (Forward, Reverse, PingPong).
    pub dir: LfoDir,
    /// Mono/global sharing: when `true`, Retrig/Env modes use the shared global LFO instance.
    pub mono: bool,
    /// Anchor: when `true` and `sync` is active with host beats, lock phase to the DAW bar/beat clock.
    pub anchor: bool,
    /// High-rate switch: free `rate_hz` runs [`HI_RATE_FACTOR`] times faster (ignored when `sync`).
    pub hi: bool,
}

/// Rate multiplier of a high-rate LFO (0.02..40 Hz becomes 0.5..1000 Hz).
pub const HI_RATE_FACTOR: f32 = 25.0;

impl LfoParams {
    /// Highest free rate in Hz this LFO can run at (40 Hz, or 1000 Hz with the high-rate switch).
    #[inline]
    pub fn max_rate_hz(&self) -> f32 {
        if self.hi && !self.sync {
            40.0 * HI_RATE_FACTOR
        } else {
            40.0
        }
    }

    /// Free rate in Hz after the high-rate multiplier, clamped to `0.02..=max_rate_hz()`.
    #[inline]
    pub fn free_rate_hz(&self) -> f32 {
        let k = if self.hi && !self.sync { HI_RATE_FACTOR } else { 1.0 };
        (self.rate_hz * k).clamp(0.02, self.max_rate_hz())
    }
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
            dir: LfoDir::Forward,
            mono: false,
            anchor: false,
            hi: false,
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
    /// Rössler attractor state `[x, y, z]` for [`LfoShape::Rossler`].
    rossler: [f32; 3],
    /// Smoothed bipolar X / primary output `[-1, 1]`.
    out: f32,
    /// Smoothed bipolar Y output `[-1, 1]` (Path / Chaos / Rössler; equals `out` for 1D shapes).
    out_y: f32,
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
            rossler: [0.1, 0.0, 0.0],
            out: 0.0,
            out_y: 0.0,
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
        // Small deterministic perturbation on Lorenz/Rössler initial conditions (stays well inside attractor).
        let eps = self.rng.next_bipolar() * 0.05;
        self.chaos = [0.1 + eps, 0.0, 0.0];
        self.rossler = [0.1 + eps, 0.0, 0.0];
        self.last_beat_cycle = i64::MIN;
        self.seeded = true;
    }

    /// Reset phase and envelope fade for a new note (using `seed` for deterministic S&H / Chaos).
    pub fn note_on(&mut self, seed: u32, p: &LfoParams) {
        self.note_on_with(seed, p, None, None);
    }

    /// Reset phase and envelope fade for a new note with optional custom MSEG and 2D path LUTs.
    pub fn note_on_with(&mut self, seed: u32, p: &LfoParams, curve: Option<&LfoCurveLut>, path: Option<&LfoPathLut>) {
        self.reseed(seed);
        self.elapsed_s = 0.0;
        self.phase = 0.0;
        let phi = p.dir.map_phase((self.phase + p.phase_offset as f64).rem_euclid(1.0) as f32);
        let (raw_x, raw_y) = self.eval_shape_xy(p.shape, phi, curve, path);
        let env = self.fade_gain(p.delay_s, p.rise_s);
        self.out = raw_x * env;
        self.out_y = raw_y * env;
    }

    /// Reset to idle defaults.
    pub fn reset(&mut self, seed: u32) {
        self.phase = 0.0;
        self.elapsed_s = 0.0;
        self.out = 0.0;
        self.out_y = 0.0;
        self.reseed(seed);
    }

    /// Current bipolar primary (X) output in `[-1, 1]`.
    #[inline]
    pub fn value(&self) -> f32 {
        self.out
    }

    /// Current bipolar secondary (Y) output in `[-1, 1]`.
    #[inline]
    pub fn value_y(&self) -> f32 {
        self.out_y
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
        let total_dt = (dt_s * rate_hz.clamp(0.02, 1000.0) * 1.6).min(0.25);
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

    /// Advance Rössler attractor by `dt` seconds (clamped substeps for unconditional stability).
    fn step_rossler(&mut self, dt_s: f32, rate_hz: f32) {
        // Rössler classic parameters: a=0.2, b=0.2, c=5.7; orbital period ~2π so scale by 6.0.
        let total_dt = (dt_s * rate_hz.clamp(0.02, 1000.0) * 6.0).min(0.35);
        let steps = ((total_dt / 0.01).ceil() as usize).clamp(1, 32);
        let h = total_dt / steps as f32;
        let (mut x, mut y, mut z) = (self.rossler[0], self.rossler[1], self.rossler[2]);
        for _ in 0..steps {
            let dx = -y - z;
            let dy = x + 0.2 * y;
            let dz = 0.2 + z * (x - 5.7);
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
        self.rossler = [x, y, z];
    }

    /// Evaluate waveform `(x, y)` at phase `phi` in `[0, 1]`.
    #[inline]
    fn eval_shape_xy(
        &self,
        shape: LfoShape,
        phi: f32,
        curve: Option<&LfoCurveLut>,
        path: Option<&LfoPathLut>,
    ) -> (f32, f32) {
        match shape {
            LfoShape::Sine => {
                let v = (phi * TAU).sin();
                (v, v)
            }
            LfoShape::Triangle => {
                // 0 -> 0, 0.25 -> +1, 0.75 -> -1, 1 -> 0
                let t = (phi + 0.25).fract();
                let v = 4.0 * (t - 0.5).abs() - 1.0;
                (v, v)
            }
            LfoShape::Saw => {
                let v = 2.0 * phi - 1.0;
                (v, v)
            }
            LfoShape::Square => {
                let v = if phi < 0.5 { 1.0 } else { -1.0 };
                (v, v)
            }
            LfoShape::SampleAndHold => {
                let v = self.rand_hist[1];
                (v, v)
            }
            LfoShape::SmoothRandom => {
                let v = hermite(self.rand_hist[0], self.rand_hist[1], self.rand_hist[2], self.rand_hist[3], phi)
                    .clamp(-1.0, 1.0);
                (v, v)
            }
            LfoShape::Chaos => {
                let vx = (self.chaos[0] * (1.0 / 22.0)).clamp(-1.0, 1.0);
                let vy = (self.chaos[1] * (1.0 / 28.0)).clamp(-1.0, 1.0);
                (vx, vy)
            }
            LfoShape::Custom => {
                let v = curve.map_or(1.0 - 2.0 * phi, |c| c.eval(phi));
                (v, v)
            }
            LfoShape::Rossler => {
                let vx = (self.rossler[0] * (1.0 / 14.0)).clamp(-1.0, 1.0);
                let vy = (self.rossler[1] * (1.0 / 14.0)).clamp(-1.0, 1.0);
                (vx, vy)
            }
            LfoShape::Path => match path {
                Some(pt) => pt.eval_xy(phi),
                None => {
                    let (s, c) = (phi * TAU).sin_cos();
                    (c, s)
                }
            },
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
        self.advance_full(p, curve, None, sr, n, tempo_bpm, beat_pos).0
    }

    /// Advance by `n` samples at `sr` Hz with optional custom curve and 2D path LUTs, returning
    /// `(x, y)` in `[-1, 1] × [-1, 1]`.
    #[allow(clippy::too_many_arguments)]
    pub fn advance_full(
        &mut self,
        p: &LfoParams,
        curve: Option<&LfoCurveLut>,
        path: Option<&LfoPathLut>,
        sr: f32,
        n: usize,
        tempo_bpm: f64,
        beat_pos: Option<f64>,
    ) -> (f32, f32) {
        if !self.seeded {
            self.reseed(0x5C4A_C47E);
        }
        let sr_f = sr.max(1.0);
        let dt_s = n as f32 / sr_f;
        self.elapsed_s = (self.elapsed_s + dt_s).min(100.0);

        let div_beats = SYNC_DIV_BEATS[p.sync_div.min(NUM_SYNC_DIVS - 1)];
        let bpm = if tempo_bpm.is_finite() { tempo_bpm.clamp(20.0, 400.0) } else { 120.0 };
        let rate_hz = if p.sync { (bpm / 60.0 / div_beats) as f32 } else { p.free_rate_hz() };
        let beat_clean = beat_pos.filter(|b| b.is_finite());
        let env_done = p.mode == LfoMode::Env && self.phase >= 1.0;

        let lock_to_beats = p.sync && ((p.mode == LfoMode::Free) || (p.anchor && p.mode == LfoMode::Retrig));
        let phi: f32 = if lock_to_beats {
            if let Some(beats) = beat_clean {
                // Phase-lock directly to the host beat clock (zero drift over 64+ bars).
                // Store un-offset phase in `self.phase` so stopping transport doesn't double-apply `phase_offset`.
                let raw_cycles = (beats + (n as f64) * (bpm / 60.0) / sr_f as f64) / div_beats;
                let cycles = raw_cycles + p.phase_offset as f64;
                let cyc_idx = cycles.floor() as i64;
                if cyc_idx != self.last_beat_cycle {
                    self.step_random();
                    self.last_beat_cycle = cyc_idx;
                }
                self.phase = raw_cycles.rem_euclid(1.0);
                cycles.rem_euclid(1.0) as f32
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
            match p.mode {
                LfoMode::Free | LfoMode::Retrig => {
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
                    if matches!(p.shape, LfoShape::Custom | LfoShape::Path) && p.phase_offset.abs() <= 1e-6 {
                        self.phase.clamp(0.0, 1.0) as f32
                    } else {
                        let p_clamped = self.phase.min(0.999_999);
                        (p_clamped + p.phase_offset as f64).rem_euclid(1.0) as f32
                    }
                }
            }
        };

        if !env_done {
            match p.shape {
                LfoShape::Chaos => self.step_chaos(dt_s, rate_hz),
                LfoShape::Rossler => self.step_rossler(dt_s, rate_hz),
                _ => {}
            }
        }

        let phi_dir = p.dir.map_phase(phi);
        let (raw_x, raw_y) = self.eval_shape_xy(p.shape, phi_dir, curve, path);
        let fade = self.fade_gain(p.delay_s, p.rise_s);
        let tx = raw_x * fade;
        let ty = raw_y * fade;

        let sm = p.smooth.clamp(0.0, 1.0);
        if sm <= 1e-4 {
            self.out = tx;
            self.out_y = ty;
        } else {
            let k = (-dt_s / smooth_tau_s(sm)).exp();
            self.out = flush_tiny(tx + (self.out - tx) * k);
            self.out_y = flush_tiny(ty + (self.out_y - ty) * k);
        }
        (self.out, self.out_y)
    }
}

/// Time constant in seconds of the LFO output smoothing for `amount` 0..1 (1 ms .. 121 ms).
pub fn smooth_tau_s(amount: f32) -> f32 {
    0.001 + amount * amount * 0.12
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
    fn hi_switch_multiplies_free_rate_but_not_sync() {
        let p = LfoParams { rate_hz: 40.0, hi: true, ..LfoParams::default() };
        assert_eq!(p.free_rate_hz(), 1000.0);
        assert_eq!(LfoParams { rate_hz: 0.02, hi: true, ..p }.free_rate_hz(), 0.5);
        assert_eq!(LfoParams { hi: false, ..p }.free_rate_hz(), 40.0);
        assert_eq!(LfoParams { sync: true, ..p }.max_rate_hz(), 40.0);
        // 500 Hz at 4-sample control blocks: exactly 500 cycles in one second.
        let mut lfo = Lfo::new(3);
        let q = LfoParams { rate_hz: 20.0, hi: true, mode: LfoMode::Free, ..LfoParams::default() };
        let mut crossings = 0i32;
        let mut prev = lfo.advance(&q, 48_000.0, 4, 120.0, None);
        for _ in 0..12_000 {
            let v = lfo.advance(&q, 48_000.0, 4, 120.0, None);
            if prev < 0.0 && v >= 0.0 {
                crossings += 1;
            }
            prev = v;
        }
        assert!((crossings - 500i32).abs() <= 1, "expected ~500 cycles, got {crossings}");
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

    #[test]
    fn rossler_lfo_is_bounded_and_deterministic_in_2d() {
        let p = LfoParams { shape: LfoShape::Rossler, mode: LfoMode::Retrig, rate_hz: 3.0, ..LfoParams::default() };
        let mut a = Lfo::new(9876);
        let mut b = Lfo::new(9876);
        a.note_on(9876, &p);
        b.note_on(9876, &p);
        let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
        for _ in 0..4_000 {
            let (xa, ya) = a.advance_full(&p, None, None, 48_000.0, 32, 120.0, None);
            let (xb, yb) = b.advance_full(&p, None, None, 48_000.0, 32, 120.0, None);
            assert_eq!((xa, ya), (xb, yb));
            assert!(xa.is_finite() && (-1.0..=1.0).contains(&xa));
            assert!(ya.is_finite() && (-1.0..=1.0).contains(&ya));
            min_x = min_x.min(xa);
            max_x = max_x.max(xa);
            min_y = min_y.min(ya);
            max_y = max_y.max(ya);
        }
        assert!(max_x - min_x > 0.5 && max_y - min_y > 0.5);
    }

    #[test]
    fn path_lfo_and_direction_and_anchor_work() {
        // Path LFO with custom diamond points.
        let path = LfoPathLut::from_points(&[(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 1.0)]);
        let (x0, y0) = path.eval_xy(0.0);
        let (x1, y1) = path.eval_xy(0.25);
        assert!((x0 - 0.0).abs() < 1e-4 && (y0 - 1.0).abs() < 1e-4);
        assert!((x1 - 1.0).abs() < 0.015 && (y1 - 0.0).abs() < 0.015);

        // Reverse saw goes from +1 down to -1.
        let mut rev = Lfo::new(1);
        let p_rev = LfoParams {
            shape: LfoShape::Saw,
            mode: LfoMode::Env,
            rate_hz: 10.0,
            dir: LfoDir::Reverse,
            ..LfoParams::default()
        };
        rev.note_on(1, &p_rev);
        assert!((rev.value() - 1.0).abs() < 1e-4);
        for _ in 0..200 {
            rev.advance(&p_rev, 48_000.0, 32, 120.0, None);
        }
        assert!((rev.value() + 1.0).abs() < 1e-4);

        // Ping-pong saw rises to +1 at mid-cycle and returns to -1 at end of cycle.
        let mut pp = Lfo::new(1);
        let p_pp = LfoParams {
            shape: LfoShape::Saw,
            mode: LfoMode::Env,
            rate_hz: 1.0,
            dir: LfoDir::PingPong,
            ..LfoParams::default()
        };
        pp.note_on(1, &p_pp);
        for _ in 0..750 {
            pp.advance(&p_pp, 48_000.0, 32, 120.0, None); // 0.5 s
        }
        assert!(pp.value() > 0.98, "PingPong mid should be ~+1, got {}", pp.value());
        for _ in 0..800 {
            pp.advance(&p_pp, 48_000.0, 32, 120.0, None);
        }
        assert!(pp.value() < -0.98, "PingPong end should be ~-1, got {}", pp.value());

        // Anchor locks Retrig LFO to DAW beat clock.
        let mut anc = Lfo::new(5);
        let p_anc = LfoParams {
            shape: LfoShape::Saw,
            mode: LfoMode::Retrig,
            sync: true,
            sync_div: 8, // 1/4 = 1 beat
            anchor: true,
            ..LfoParams::default()
        };
        anc.note_on(5, &p_anc);
        let v = anc.advance(&p_anc, 48_000.0, 32, 120.0, Some(0.5));
        assert!(v > 0.0, "Anchor at 0.5 beat should track beat phase, got {v}");
    }
}

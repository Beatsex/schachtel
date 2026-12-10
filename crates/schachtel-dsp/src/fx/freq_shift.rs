//! Stereo Hilbert Frequency Shifter using dual 6-stage IIR allpass phase-difference networks, with
//! an up/down balance, opposite-direction stereo, a (synced) delay with blur in the feedback loop
//! and note retrigger.

use std::f32::consts::TAU;

use crate::lfo::SYNC_DIV_BEATS;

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
    /// Shift the right channel the opposite way.
    pub opposite: bool,
    /// Blend from the shift as set (`0`) to its mirror image (`1`); `0.5` = both sidebands.
    pub balance: f32,
    /// Feedback delay time in seconds (`0..1`, 0 = the plain one-sample loop).
    pub delay_s: f32,
    /// Sync the feedback delay to the host tempo.
    pub sync: bool,
    /// Tempo-sync division index into [`SYNC_DIV_BEATS`] when `sync` is `true`.
    pub div_idx: usize,
    /// Host tempo in BPM.
    pub bpm: f32,
    /// Wow on the feedback delay (`0..1`, up to ±4 ms).
    pub blur: f32,
    /// Reset the shift oscillator when [`Self::note_count`] changes.
    pub retrig: bool,
    /// Note-on counter of the synth (only compared for changes).
    pub note_count: u32,
}

impl Default for FreqShiftParams {
    fn default() -> Self {
        Self {
            shift_hz: 0.0,
            fine_hz: 0.0,
            feedback: 0.0,
            mix: 1.0,
            opposite: false,
            balance: 0.0,
            delay_s: 0.0,
            sync: false,
            div_idx: 8,
            bpm: 120.0,
            blur: 0.0,
            retrig: false,
            note_count: 0,
        }
    }
}

/// Longest feedback delay in seconds (plus blur headroom in the buffer).
const MAX_DELAY_S: f32 = 1.0;
/// Peak blur excursion in seconds.
const BLUR_S: f32 = 0.004;
/// Blur LFO rate in Hz.
const BLUR_HZ: f32 = 0.7;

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
#[derive(Clone, Debug)]
pub struct FreqShifter {
    sr: f32,
    ch: [HilbertChannel; 2],
    phase: f64,
    /// Feedback delay lines (power-of-two length) and write position.
    buf: [Vec<f32>; 2],
    mask: usize,
    write: usize,
    /// Smoothed feedback delay in samples (1 = the plain loop).
    cur_d: f32,
    /// Samples written since the last reset (reads never reach further back).
    filled: usize,
    blur_phase: f32,
    last_notes: u32,
    /// Right channel's shift direction (`1` = same, `-1` = opposite), ramped on a change.
    r_sign: f32,
    /// Balance of the previous block (ramped across the block).
    bal: f32,
}

/// Ramp time of the right channel's direction change.
const DIR_FADE_S: f32 = 0.008;

impl Default for FreqShifter {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl FreqShifter {
    /// Create a new Hilbert Frequency Shifter at `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sr: 1.0,
            ch: [HilbertChannel::default(); 2],
            phase: 0.0,
            buf: [Vec::new(), Vec::new()],
            mask: 0,
            write: 0,
            cur_d: 1.0,
            filled: 0,
            blur_phase: 0.0,
            last_notes: 0,
            r_sign: 1.0,
            bal: 0.0,
        };
        s.prepare(sample_rate);
        s
    }

    /// Update sample rate, size the delay lines and reset state.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        let need = (((MAX_DELAY_S + 2.0 * BLUR_S) * self.sr) as usize + 8).next_power_of_two();
        for b in &mut self.buf {
            b.resize(need, 0.0);
        }
        self.mask = need - 1;
        self.reset();
    }

    /// Reset Hilbert filter states and oscillator phase.
    pub fn reset(&mut self) {
        self.ch[0].reset();
        self.ch[1].reset();
        self.phase = 0.0;
        self.cur_d = 1.0;
        self.filled = 0;
        self.last_notes = 0;
        self.r_sign = 1.0;
        self.bal = 0.0;
        self.blur_phase = 0.0;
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
        if p.note_count != self.last_notes {
            self.last_notes = p.note_count;
            if p.retrig {
                self.phase = 0.0;
            }
        }
        let delay_s = if p.sync {
            let beats = SYNC_DIV_BEATS[p.div_idx.min(SYNC_DIV_BEATS.len() - 1)] as f32;
            (beats * 60.0 / p.bpm.clamp(20.0, 300.0)).min(MAX_DELAY_S)
        } else {
            p.delay_s.clamp(0.0, MAX_DELAY_S)
        };
        let target_d = (delay_s * self.sr).max(1.0);
        // The plain loop is a one-sample delay: the extended loop runs while a delay, its glide
        // back, the balance or the opposite stereo (incl. its ramp) needs it. Retrig is a hard
        // restart of the oscillator, as on a Bode shifter.
        if target_d > 1.0 || self.cur_d > 1.0 || p.balance > 0.0 || self.bal > 0.0 || p.opposite || self.r_sign != 1.0 {
            self.process_ext(l, r, p, inc, fb, target_d);
            return;
        }
        let mask = self.mask;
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
            // Keep the delay lines' history current, so a delay switched on glides through it.
            self.buf[0][self.write] = wl;
            self.buf[1][self.write] = wr;
            self.write = (self.write + 1) & mask;

            self.phase = (self.phase + inc).rem_euclid(1.0);
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        self.filled = (self.filled + l.len()).min(mask);
        self.ch[0].flush_denormals();
        self.ch[1].flush_denormals();
    }

    /// The loop with the up/down balance, opposite stereo and the feedback delay with blur.
    #[inline(never)]
    fn process_ext(&mut self, l: &mut [f32], r: &mut [f32], p: FreqShiftParams, inc: f64, fb: f32, target_d: f32) {
        let mix = p.mix.clamp(0.0, 1.0);
        let dry = 1.0 - mix;
        let mask = self.mask;
        let bal_to = p.balance.clamp(0.0, 1.0);
        let bal_step = (bal_to - self.bal) / l.len().max(1) as f32;
        let mut bal = self.bal;
        let blur_max = BLUR_S * self.sr;
        let max_d = (mask - 4) as f32 - 2.0 * blur_max;
        let target_d = target_d.min(max_d);
        if self.filled == 0 {
            // Nothing to glide through right after a reset.
            self.cur_d = target_d;
        }
        // Blur wobbles the delay only: it fades in with the delay, so a one-sample loop never
        // wobbles (and turning on balance or Opposite never jumps the loop length).
        let blur = p.blur.clamp(0.0, 1.0) * blur_max * ((self.cur_d - 1.0) / blur_max).clamp(0.0, 1.0);
        let smooth_c = 1.0 - (-1.0 / (0.04 * self.sr)).exp();
        let sign_to = if p.opposite { -1.0 } else { 1.0 };
        let sign_step = 2.0 / (DIR_FADE_S * self.sr);
        // Blur LFO as a rotating phasor, re-seeded each block (no sin per sample).
        let (mut bs, mut bc) = (self.blur_phase * TAU).sin_cos();
        let (rs, rc) = (BLUR_HZ / self.sr * TAU).sin_cos();

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            let ang = (self.phase * TAU as f64) as f32;
            let (sin_p, cos_p) = ang.sin_cos();
            // Glide toward the target; a minimum step lands it exactly (then the plain loop resumes).
            let step = smooth_c * (target_d - self.cur_d);
            self.cur_d = if (target_d - self.cur_d).abs() <= 1e-3 {
                target_d
            } else if step.abs() < 1e-3 {
                self.cur_d + (target_d - self.cur_d).clamp(-1e-3, 1e-3)
            } else {
                self.cur_d + step
            };
            let d = (self.cur_d + blur * (1.0 + bs)).max(1.0);
            let r_sign = self.r_sign;
            if r_sign != sign_to {
                self.r_sign =
                    if r_sign < sign_to { (r_sign + sign_step).min(1.0) } else { (r_sign - sign_step).max(-1.0) };
            }
            (bs, bc) = (bs * rc + bc * rs, bc * rc - bs * rs);

            let w = self.write;
            // History older than the last reset reads as silence.
            let back = if (d as usize) < self.filled {
                [read_linear(&self.buf[0], w, mask, d), read_linear(&self.buf[1], w, mask, d)]
            } else {
                [0.0; 2]
            };
            let (re_l, im_l) = self.ch[0].analytic((in_l + back[0] * fb).clamp(-4.0, 4.0));
            let (re_r, im_r) = self.ch[1].analytic((in_r + back[1] * fb).clamp(-4.0, 4.0));
            // Up = re·cos − im·sin, its mirror = re·cos + im·sin; balance blends the two.
            let (up_l, dn_l) = (re_l * cos_p - im_l * sin_p, re_l * cos_p + im_l * sin_p);
            let (up_r, dn_r) = (re_r * cos_p - r_sign * im_r * sin_p, re_r * cos_p + r_sign * im_r * sin_p);
            bal += bal_step;
            let wl = up_l + bal * (dn_l - up_l);
            let wr = up_r + bal * (dn_r - up_r);
            self.ch[0].fb = wl;
            self.ch[1].fb = wr;
            self.buf[0][w] = wl;
            self.buf[1][w] = wr;
            self.write = (w + 1) & mask;
            self.filled = (self.filled + 1).min(mask);

            self.phase = (self.phase + inc).rem_euclid(1.0);
            *sl = dry * in_l + mix * wl;
            *sr_s = dry * in_r + mix * wr;
        }
        self.bal = bal_to;
        self.blur_phase = (self.blur_phase + BLUR_HZ / self.sr * l.len() as f32).fract();
        self.ch[0].flush_denormals();
        self.ch[1].flush_denormals();
    }
}

#[inline]
fn read_linear(buf: &[f32], write_idx: usize, mask: usize, delay_samples: f32) -> f32 {
    let di = delay_samples as usize;
    let frac = delay_samples - di as f32;
    let i0 = write_idx.wrapping_sub(di);
    let a = buf[i0 & mask];
    let b = buf[i0.wrapping_sub(1) & mask];
    a + (b - a) * frac
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    #[allow(dead_code)]
    fn noise(t: usize) -> f32 {
        let x = (t as u32).wrapping_mul(2_654_435_761).rotate_left(13).wrapping_mul(2_246_822_519);
        (x >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }

    /// Wet render of `input` (both channels) for `blocks` 32-sample blocks.
    fn render(p: FreqShiftParams, blocks: usize, input: impl Fn(usize) -> f32) -> (Vec<f32>, Vec<f32>) {
        let mut fs = FreqShifter::new(SR);
        let (mut ol, mut or) = (Vec::new(), Vec::new());
        for b in 0..blocks {
            let mut l: Vec<f32> = (0..32).map(|i| input(b * 32 + i)).collect();
            let mut r = l.clone();
            fs.process(&mut l, &mut r, p);
            ol.extend(l);
            or.extend(r);
        }
        (ol, or)
    }

    /// Magnitude of `x` at `f` Hz (single-bin DFT over the second half).
    fn mag(x: &[f32], f: f32) -> f32 {
        let h = &x[x.len() / 2..];
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, &v) in h.iter().enumerate() {
            let a = (TAU * f * i as f32 / SR) as f64;
            re += v as f64 * a.cos();
            im += v as f64 * a.sin();
        }
        (2.0 * (re * re + im * im).sqrt() / h.len() as f64) as f32
    }

    #[test]
    // The hash depends on the platform's libm (sin_cos), so it is pinned on Linux x86-64 only.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn defaults_render_bit_exact_as_before() {
        // Hash rendered by the shifter before #70 (commit 144cc26).
        let mut fs = FreqShifter::new(SR);
        let p = FreqShiftParams { shift_hz: 170.0, fine_hz: 2.5, feedback: 0.6, mix: 0.8, ..Default::default() };
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in 0..400 {
            let mut l: [f32; 32] = std::array::from_fn(|i| noise(b * 32 + i));
            let mut r = l.map(|v| v * -0.5);
            fs.process(&mut l, &mut r, p);
            for x in l.iter().chain(r.iter()) {
                h = (h ^ x.to_bits() as u64).wrapping_mul(0x0100_0000_01b3);
            }
        }
        assert_eq!(h, 0xac2d_48ce_7624_0b79);
    }

    #[test]
    fn balance_and_direction_pick_the_sideband() {
        let tone = |t: usize| (TAU * 1000.0 * t as f32 / SR).sin();
        let p = FreqShiftParams { shift_hz: 200.0, ..Default::default() };
        let (l, _) = render(p, 400, tone);
        // The shifter has always moved a positive shift down (kept for existing presets).
        assert!(mag(&l, 800.0) > 0.8 && mag(&l, 1200.0) < 0.1, "as set");
        let (l, _) = render(FreqShiftParams { balance: 1.0, ..p }, 400, tone);
        assert!(mag(&l, 1200.0) > 0.8 && mag(&l, 800.0) < 0.1, "mirror");
        let (l, _) = render(FreqShiftParams { balance: 0.5, ..p }, 400, tone);
        assert!(mag(&l, 800.0) > 0.35 && mag(&l, 1200.0) > 0.35, "both");
        let (l, r) = render(FreqShiftParams { opposite: true, ..p }, 400, tone);
        assert!(mag(&l, 800.0) > 0.8 && mag(&r, 1200.0) > 0.8, "opposite");
    }

    #[test]
    fn feedback_delay_makes_shifted_echoes() {
        // A 1 kHz burst shifted by 100 Hz (down, see above) echoes 50 ms later shifted twice.
        let burst = |t: usize| if t < 2400 { (TAU * 1000.0 * t as f32 / SR).sin() } else { 0.0 };
        let p = FreqShiftParams { shift_hz: 100.0, feedback: 0.5, delay_s: 0.05, mix: 1.0, ..Default::default() };
        let mut fs = FreqShifter::new(SR);
        // Let the delay glide from the plain loop to 50 ms first.
        for _ in 0..1200 {
            let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
            fs.process(&mut l, &mut r, p);
        }
        let mut out = Vec::new();
        for b in 0..300 {
            let mut l: Vec<f32> = (0..32).map(|i| burst(b * 32 + i)).collect();
            let mut r = l.clone();
            fs.process(&mut l, &mut r, p);
            out.extend(l);
        }
        let echo = &out[2400 + 200..4800 + 200];
        let e = |f: f32| mag(&[echo, echo].concat(), f);
        assert!(e(800.0) > 3.0 * e(900.0), "echo is shifted twice: {} vs {}", e(800.0), e(900.0));
    }

    #[test]
    fn retrig_restarts_the_oscillator() {
        let mut fs = FreqShifter::new(SR);
        let mut p = FreqShiftParams { shift_hz: 37.0, retrig: true, ..Default::default() };
        for _ in 0..10 {
            let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
            fs.process(&mut l, &mut r, p);
        }
        assert!(fs.phase > 0.0);
        p.note_count = 1;
        let (mut l, mut r) = ([0.0f32; 1], [0.0f32; 1]);
        fs.process(&mut l, &mut r, p);
        assert!((fs.phase - 37.0 / SR as f64).abs() < 1e-9, "restarted at 0, now one step in");
    }

    #[test]
    fn delay_after_reset_reads_only_new_history() {
        let p = FreqShiftParams { shift_hz: 60.0, feedback: 0.8, delay_s: 0.3, mix: 1.0, ..Default::default() };
        let burst = |fs: &mut FreqShifter| {
            let mut out = Vec::new();
            for b in 0..1500 {
                let mut l: Vec<f32> = (0..32).map(|i| if b * 32 + i < 64 { 0.5 } else { 0.0 }).collect();
                let mut r = l.clone();
                fs.process(&mut l, &mut r, p);
                out.extend(l);
            }
            out
        };
        // A shifter that played a loud tone and was then reset (like a lane rejoin) must sound
        // like a fresh one: nothing of the old lines comes back.
        let mut used = FreqShifter::new(SR);
        for b in 0..400 {
            let mut l: Vec<f32> = (0..32).map(|i| (TAU * 500.0 * (b * 32 + i) as f32 / SR).sin()).collect();
            let mut r = l.clone();
            used.process(&mut l, &mut r, p);
        }
        used.reset();
        let a = burst(&mut used);
        let b = burst(&mut FreqShifter::new(SR));
        let diff = a.iter().zip(&b).fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
        assert!(diff < 1e-6, "differs from a fresh shifter by {diff}");
    }

    #[test]
    fn direction_and_balance_changes_do_not_click() {
        let steps = |mode: u8| {
            let mut fs = FreqShifter::new(SR);
            let (mut last, mut max) = (0.0f32, 0.0f32);
            for b in 0..300 {
                let on = mode == 2 || (mode == 1 && (b / 50) % 2 == 1);
                let p = FreqShiftParams {
                    shift_hz: 97.0,
                    blur: 1.0,
                    opposite: on,
                    balance: if on { 0.3 } else { 0.0 },
                    ..Default::default()
                };
                let mut l: Vec<f32> = (0..32).map(|i| 0.5 * (TAU * 300.0 * (b * 32 + i) as f32 / SR).sin()).collect();
                let mut r = l.clone();
                fs.process(&mut l, &mut r, p);
                for v in r {
                    if b > 20 {
                        max = max.max((v - last).abs());
                    }
                    last = v;
                }
            }
            max
        };
        let (with, steady) = (steps(1), steps(0).max(steps(2)));
        assert!(with < 1.2 * steady, "step {with} vs {steady}");
    }

    #[test]
    fn switching_the_delay_on_does_not_click() {
        let steps = |switch: bool| {
            let mut fs = FreqShifter::new(SR);
            let (mut last, mut max) = (0.0f32, 0.0f32);
            for b in 0..300 {
                let delay_s = if switch && b >= 100 { 0.03 } else { 0.0 };
                let p = FreqShiftParams { shift_hz: 50.0, feedback: 0.4, delay_s, ..Default::default() };
                let mut l: Vec<f32> = (0..32).map(|i| 0.5 * (TAU * 300.0 * (b * 32 + i) as f32 / SR).sin()).collect();
                let mut r = l.clone();
                fs.process(&mut l, &mut r, p);
                for v in l {
                    if b > 50 {
                        max = max.max((v - last).abs());
                    }
                    last = v;
                }
            }
            max
        };
        let (with, without) = (steps(true), steps(false));
        assert!(with < 1.5 * without, "step {with} vs {without}");
    }
}

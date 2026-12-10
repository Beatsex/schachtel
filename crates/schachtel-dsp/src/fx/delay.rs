//! Stereo / Ping-Pong / Tape / Tap > Delay with optional tempo sync, separate L/R times, feedback
//! damping, a band-pass in the loop, and wow/flutter.

use std::f32::consts::TAU;

use super::modulation::read_hermite;
use crate::lfo::SYNC_DIV_BEATS;

/// Delay routing and character mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DelayMode {
    /// Independent stereo delay lines.
    #[default]
    Stereo = 0,
    /// Cross-fed ping-pong delay (L → R → L).
    PingPong = 1,
    /// Tape-style delay with gentle wow/flutter and soft feedback saturation.
    Tape = 2,
    /// Mono, in series: one tap at the left time without feedback, then a normal delay at the
    /// right time.
    TapDelay = 3,
}

impl DelayMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::PingPong,
            2 => Self::Tape,
            3 => Self::TapDelay,
            _ => Self::Stereo,
        }
    }
}

/// Control parameters for [`Delay`].
#[derive(Clone, Copy, Debug)]
pub struct DelayParams {
    /// Delay topology (`Stereo`, `PingPong`, `Tape`).
    pub mode: DelayMode,
    /// Sync delay time to host tempo when `true`.
    pub sync: bool,
    /// Free delay time in seconds (`0.005..2.0`).
    pub time_s: f32,
    /// Tempo-sync musical division index into [`SYNC_DIV_BEATS`] when `sync` is `true`.
    pub div_idx: usize,
    /// Host tempo in BPM (`20..300`).
    pub bpm: f32,
    /// Feedback amount (`0..0.95`).
    pub feedback: f32,
    /// Feedback lowpass damping cutoff in Hz (`500..18000`).
    pub damp_hz: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
    /// Time scale of the left / right line (`0.5..2`, 1 = the base time).
    pub offset: [f32; 2],
    /// Right line follows the left time (offset R ignored).
    pub link: bool,
    /// Band-pass in the delay loop on/off.
    pub bp_on: bool,
    /// Band-pass centre in Hz (`100..10000`).
    pub bp_hz: f32,
    /// Band-pass Q (`0.5..10`).
    pub bp_q: f32,
}

impl Default for DelayParams {
    fn default() -> Self {
        Self {
            mode: DelayMode::Stereo,
            sync: true,
            time_s: 0.375,
            div_idx: 6, // 1/8D
            bpm: 120.0,
            feedback: 0.4,
            damp_hz: 6000.0,
            mix: 0.35,
            offset: [1.0; 2],
            link: true,
            bp_on: false,
            bp_hz: 1000.0,
            bp_q: 1.0,
        }
    }
}

/// Stereo / Ping-Pong / Tape Delay line (preallocated up to 2.5 s).
pub struct Delay {
    sr: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    write: usize,
    cur_delay: f32,
    cur_delay_r: f32,
    lp_l: f32,
    lp_r: f32,
    wow_phase: f32,
    /// Band-pass SVF state per line `[ic1, ic2]`.
    bp: [[f32; 2]; 2],
    /// Band-pass blend (`0` = bypassed, `1` = filtered), ramped over [`BP_FADE_S`].
    bp_w: f32,
    /// Blend toward the Tap > Delay output (`0` = the other modes' output), ramped over
    /// [`BP_FADE_S`] so a mode change into or out of it does not click.
    tap_w: f32,
    /// The last mode other than Tap > Delay (what a Tap > Delay fade blends with).
    base_mode: DelayMode,
}

/// Fade time of the band-pass switching on or off.
const BP_FADE_S: f32 = 0.01;

impl Default for Delay {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Delay {
    /// Create a new Delay preallocated for up to 2.5 s at `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sr: sample_rate.max(1.0),
            buf_l: Vec::new(),
            buf_r: Vec::new(),
            mask: 0,
            write: 0,
            cur_delay: 0.375 * sample_rate.max(1.0),
            cur_delay_r: 0.375 * sample_rate.max(1.0),
            lp_l: 0.0,
            lp_r: 0.0,
            wow_phase: 0.0,
            bp: [[0.0; 2]; 2],
            bp_w: 0.0,
            tap_w: 0.0,
            base_mode: DelayMode::Stereo,
        };
        s.prepare(sample_rate);
        s
    }

    /// Preallocate delay memory for `sample_rate`.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        let need = ((2.5 * self.sr) as usize).max(1024).next_power_of_two();
        self.buf_l.resize(need, 0.0);
        self.buf_r.resize(need, 0.0);
        self.mask = need - 1;
        let max_d = (need - 4) as f32;
        self.cur_delay = self.cur_delay.clamp(2.0, max_d);
        self.cur_delay_r = self.cur_delay_r.clamp(2.0, max_d);
        self.reset();
    }

    /// Clear delay memory and filter states.
    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.wow_phase = 0.0;
        self.bp = [[0.0; 2]; 2];
        self.bp_w = 0.0;
        self.tap_w = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: DelayParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let target_s = if p.sync {
            let bpm = p.bpm.clamp(20.0, 300.0);
            let beats = SYNC_DIV_BEATS[p.div_idx.min(SYNC_DIV_BEATS.len() - 1)] as f32;
            (beats * 60.0 / bpm).clamp(0.005, 2.0)
        } else {
            p.time_s.clamp(0.005, 2.0)
        };
        let max_d = (self.buf_l.len().saturating_sub(4)) as f32;
        let target_d = (target_s * p.offset[0].clamp(0.5, 2.0) * self.sr).clamp(2.0, max_d);
        let target_d_r =
            if p.link { target_d } else { (target_s * p.offset[1].clamp(0.5, 2.0) * self.sr).clamp(2.0, max_d) };
        // Off, unlinked defaults and other modes keep the original single-time loop below.
        let tap = p.mode == DelayMode::TapDelay;
        if tap
            || self.tap_w > 0.0
            || target_d_r != target_d
            || self.cur_delay_r != self.cur_delay
            || p.bp_on
            || self.bp_w > 0.0
        {
            self.process_ext(l, r, p, target_d, target_d_r, max_d);
            return;
        }
        let smooth_c = 1.0 - (-1.0 / (0.04 * self.sr).max(1.0)).exp();
        let fb = p.feedback.clamp(0.0, 0.95);
        let lp_a = 1.0 - (-TAU * p.damp_hz.clamp(500.0, 0.45 * self.sr) / self.sr).exp();
        let mask = self.mask;
        let wow_inc = 0.85 / self.sr;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            self.cur_delay += smooth_c * (target_d - self.cur_delay);

            let mut d_l = self.cur_delay;
            let mut d_r = self.cur_delay;
            if p.mode == DelayMode::Tape {
                let wow = (self.wow_phase * TAU).sin() * 0.0012 * self.sr;
                d_l = (d_l + wow).clamp(2.0, max_d);
                d_r = (d_r - wow * 0.8).clamp(2.0, max_d);
                self.wow_phase += wow_inc;
                if self.wow_phase >= 1.0 {
                    self.wow_phase -= 1.0;
                }
            }

            let w = self.write;
            // 4-point Hermite: repeats keep their highs and time changes stay clean (#75).
            let rd_l = read_hermite(&self.buf_l, w, mask, d_l);
            let rd_r = read_hermite(&self.buf_r, w, mask, d_r);

            self.lp_l += lp_a * (rd_l - self.lp_l);
            self.lp_r += lp_a * (rd_r - self.lp_r);

            let (fb_l, fb_r) = match p.mode {
                DelayMode::Stereo => (in_l + self.lp_l * fb, in_r + self.lp_r * fb),
                DelayMode::PingPong => {
                    let mono = 0.5 * (in_l + in_r);
                    (mono + self.lp_r * fb, self.lp_l * fb)
                }
                // Tap > Delay always runs in `process_ext`.
                DelayMode::Tape | DelayMode::TapDelay => {
                    ((in_l + self.lp_l * fb).tanh(), (in_r + self.lp_r * fb).tanh())
                }
            };
            self.buf_l[w] = fb_l;
            self.buf_r[w] = fb_r;
            self.write = (w + 1) & mask;

            *sl = dry * in_l + mix * rd_l;
            *sr_s = dry * in_r + mix * rd_r;
        }
        self.cur_delay_r = self.cur_delay;
        if self.lp_l.abs() < 1e-24 {
            self.lp_l = 0.0;
        }
        if self.lp_r.abs() < 1e-24 {
            self.lp_r = 0.0;
        }
    }

    /// The loop with separate L/R times, the band-pass and the Tap > Delay mode.
    #[inline(never)]
    fn process_ext(
        &mut self,
        l: &mut [f32],
        r: &mut [f32],
        p: DelayParams,
        target_d: f32,
        target_d_r: f32,
        max_d: f32,
    ) {
        let mix = p.mix.clamp(0.0, 1.0);
        let dry = 1.0 - mix;
        let smooth_c = 1.0 - (-1.0 / (0.04 * self.sr).max(1.0)).exp();
        let fb = p.feedback.clamp(0.0, 0.95);
        let lp_a = 1.0 - (-TAU * p.damp_hz.clamp(500.0, 0.45 * self.sr) / self.sr).exp();
        let mask = self.mask;
        let wow_inc = 0.85 / self.sr;
        // Band-pass (TPT SVF), normalised to unity at the centre; blends in/out over BP_FADE_S.
        let g = (std::f32::consts::PI * p.bp_hz.clamp(100.0, 10_000.0).min(0.45 * self.sr) / self.sr).tan();
        let k = 1.0 / p.bp_q.clamp(0.5, 10.0);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let (a2, a3) = (g * a1, g * g * a1);
        let bp_target = if p.bp_on { 1.0 } else { 0.0 };
        let bp_step = 1.0 / (BP_FADE_S * self.sr);
        let mode = p.mode;
        // Safe to clear: the band-pass blend starts from weight 0.
        if p.bp_on && self.bp_w == 0.0 {
            self.bp = [[0.0; 2]; 2];
        }
        let tap_target = if mode == DelayMode::TapDelay { 1.0 } else { 0.0 };
        if mode != DelayMode::TapDelay {
            self.base_mode = mode;
        }
        let base = self.base_mode;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            // The f32 smoother stalls samples short of its target; a minimum step of 1e-3
            // samples lands it exactly, so a relinked right line rejoins the left (and this
            // loop hands back to the cheaper one).
            for (c, t) in [(&mut self.cur_delay, target_d), (&mut self.cur_delay_r, target_d_r)] {
                let step = smooth_c * (t - *c);
                if (t - *c).abs() <= 1e-3 {
                    *c = t;
                } else if step.abs() < 1e-3 {
                    *c += (t - *c).clamp(-1e-3, 1e-3);
                } else {
                    *c += step;
                }
            }
            let (mut d_l, mut d_r) = (self.cur_delay, self.cur_delay_r);
            if mode == DelayMode::Tape {
                let wow = (self.wow_phase * TAU).sin() * 0.0012 * self.sr;
                d_l = (d_l + wow).clamp(2.0, max_d);
                d_r = (d_r - wow * 0.8).clamp(2.0, max_d);
                self.wow_phase += wow_inc;
                if self.wow_phase >= 1.0 {
                    self.wow_phase -= 1.0;
                }
            }
            let w = self.write;
            let mut rd = [read_hermite(&self.buf_l, w, mask, d_l), read_hermite(&self.buf_r, w, mask, d_r)];
            if self.bp_w > 0.0 || p.bp_on {
                self.bp_w = if self.bp_w < bp_target {
                    (self.bp_w + bp_step).min(1.0)
                } else {
                    (self.bp_w - bp_step).max(bp_target)
                };
                for (x, st) in rd.iter_mut().zip(self.bp.iter_mut()) {
                    let v3 = *x - st[1];
                    let v1 = a1 * st[0] + a2 * v3;
                    let v2 = st[1] + a2 * st[0] + a3 * v3;
                    st[0] = 2.0 * v1 - st[0];
                    st[1] = 2.0 * v2 - st[1];
                    *x += self.bp_w * (k * v1 - *x);
                }
            }
            let [rd_l, rd_r] = rd;
            self.lp_l += lp_a * (rd_l - self.lp_l);
            self.lp_r += lp_a * (rd_r - self.lp_r);

            let (mut fb_l, mut fb_r) = match base {
                DelayMode::PingPong => {
                    let mono = 0.5 * (in_l + in_r);
                    (mono + self.lp_r * fb, self.lp_l * fb)
                }
                DelayMode::Tape => ((in_l + self.lp_l * fb).tanh(), (in_r + self.lp_r * fb).tanh()),
                _ => (in_l + self.lp_l * fb, in_r + self.lp_r * fb),
            };
            let (mut wet_l, mut wet_r) = (rd_l, rd_r);
            if self.tap_w > 0.0 || tap_target > 0.0 {
                // Tap > Delay blends in over BP_FADE_S, writes and output alike (no step later
                // when the rewritten lines come round).
                self.tap_w = if self.tap_w < tap_target {
                    (self.tap_w + bp_step).min(1.0)
                } else {
                    (self.tap_w - bp_step).max(0.0)
                };
                let tw = self.tap_w;
                // Left line = the tap (no feedback); its damped output feeds the right line.
                let (tl, tr) = (0.5 * (in_l + in_r), self.lp_l + self.lp_r * fb);
                fb_l += tw * (tl - fb_l);
                fb_r += tw * (tr - fb_r);
                let tap_wet = std::f32::consts::FRAC_1_SQRT_2 * (rd_l + rd_r);
                wet_l += tw * (tap_wet - wet_l);
                wet_r += tw * (tap_wet - wet_r);
            }
            self.buf_l[w] = fb_l;
            self.buf_r[w] = fb_r;
            self.write = (w + 1) & mask;

            *sl = dry * in_l + mix * wet_l;
            *sr_s = dry * in_r + mix * wet_r;
        }
        for v in [&mut self.lp_l, &mut self.lp_r].into_iter().chain(self.bp.iter_mut().flatten()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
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

    /// Wet-only render of `input` for `blocks` 32-sample blocks.
    fn render(p: DelayParams, blocks: usize, input: impl Fn(usize) -> f32) -> (Vec<f32>, Vec<f32>) {
        let mut d = Delay::new(SR);
        let p = DelayParams { mix: 1.0, sync: false, ..p };
        let (mut ol, mut or) = (Vec::new(), Vec::new());
        for b in 0..blocks {
            let mut l: Vec<f32> = (0..32).map(|i| input(b * 32 + i)).collect();
            let mut r = l.clone();
            d.process(&mut l, &mut r, p);
            ol.extend(l);
            or.extend(r);
        }
        (ol, or)
    }

    /// Index of the first sample above `thr` at or after `from`.
    fn first_above(x: &[f32], from: usize, thr: f32) -> usize {
        from + x[from..].iter().position(|v| v.abs() > thr).unwrap_or(x.len())
    }

    #[test]
    // The hashes depend on the platform's libm (exp/sin/tanh), so they are pinned on Linux x86-64.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn defaults_render_pinned() {
        // Hashes of the default loop (Stereo sync, Ping-Pong free, Tape sync), pinned when the
        // reads moved to Hermite interpolation (#75); before that they matched commit 144cc26.
        let want = [0xde58_3407_4cdd_b9ed_u64, 0xc9c4_5659_e59a_92b3, 0x01c2_0880_d5fe_77cf];
        for (mode, want) in want.into_iter().enumerate() {
            let mut d = Delay::new(SR);
            let p = DelayParams {
                mode: DelayMode::from_index(mode as u32),
                sync: mode != 1,
                time_s: 0.21,
                feedback: 0.6,
                mix: 0.5,
                ..Default::default()
            };
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for b in 0..1500 {
                let mut l: [f32; 32] = std::array::from_fn(|i| if b * 32 + i < 4800 { noise(b * 32 + i) } else { 0.0 });
                let mut r = l.map(|v| v * -0.5);
                d.process(&mut l, &mut r, p);
                for x in l.iter().chain(r.iter()) {
                    h = (h ^ x.to_bits() as u64).wrapping_mul(0x0100_0000_01b3);
                }
            }
            assert_eq!(h, want, "mode {mode}");
        }
    }

    #[test]
    fn repeats_keep_their_highs() {
        // A 10 kHz burst through 8 repeats at a delay near a half sample (the worst case for the
        // interpolation; the smoother settles a little above 2400.5). Relative to the first repeat the 8th keeps 0.56 with Hermite reads and
        // 0.22 with the old linear ones (~2 dB lost per repeat); the loop's damping low-pass at
        // its top setting accounts for most of what Hermite still loses.
        let fb = 0.9f32;
        let d_samples = 2400.5;
        let p = DelayParams {
            sync: false,
            time_s: d_samples / SR,
            feedback: fb,
            mix: 1.0,
            damp_hz: 24_000.0,
            ..Default::default()
        };
        let mut d = Delay::new(SR);
        let burst = 1200;
        let tone = |t: usize| if t < burst { (TAU * 10_000.0 * t as f32 / SR).sin() * 0.25 } else { 0.0 };
        let mut out = Vec::new();
        // Let the time smoother settle on the target first (silence in).
        for _ in 0..3000 {
            let (mut l, mut r) = ([0.0f32; 32], [0.0f32; 32]);
            d.process(&mut l, &mut r, p);
        }
        for b in 0..(9 * 2400 + 2400) / 32 {
            let mut l: [f32; 32] = std::array::from_fn(|i| tone(b * 32 + i));
            let mut r = l;
            d.process(&mut l, &mut r, p);
            out.extend(l);
        }
        let rms = |k: usize| {
            let a = (k as f32 * d_samples) as usize + 200;
            (out[a..a + 800].iter().map(|x| x * x).sum::<f32>() / 800.0).sqrt()
        };
        let first = rms(1);
        let eighth = rms(8) / fb.powi(7);
        let ratio = eighth / first;
        assert!(ratio > 0.45, "8th repeat lost too much at 10 kHz: {ratio}");
    }

    #[test]
    fn offsets_and_link_set_the_left_and_right_times() {
        let click = |t: usize| if t == 0 { 1.0 } else { 0.0 };
        // Times settle from the 0.375 s start value: start the click once the smoother has landed.
        let late = |t: usize| click(t.wrapping_sub(SR as usize));
        let p = DelayParams { time_s: 0.1, feedback: 0.0, offset: [1.0, 1.5], link: false, ..Default::default() };
        let (l, r) = render(p, 2400, late);
        let t0 = SR as usize;
        let (dl, dr) = (first_above(&l, t0, 0.3) - t0, first_above(&r, t0, 0.3) - t0);
        assert!((dl as f32 - 4800.0).abs() < 3.0 && (dr as f32 - 7200.0).abs() < 3.0, "{dl} {dr}");
        let (l, r) = render(DelayParams { link: true, ..p }, 2400, late);
        assert_eq!(first_above(&l, t0, 0.3), first_above(&r, t0, 0.3), "linked: R follows L");
    }

    #[test]
    fn relinking_returns_to_the_linked_loop() {
        let mut d = Delay::new(SR);
        let mut p = DelayParams { sync: false, time_s: 0.1, offset: [1.0, 1.7], link: false, ..Default::default() };
        for b in 0..1200 {
            if b == 100 {
                p.link = true;
            }
            let (mut l, mut r) = ([0.1f32; 32], [0.1f32; 32]);
            d.process(&mut l, &mut r, p);
        }
        assert_eq!(d.cur_delay_r, d.cur_delay, "right line rejoined the left");
    }

    #[test]
    fn switching_into_and_out_of_tap_delay_does_not_click() {
        let steps = |switch: bool| {
            let mut d = Delay::new(SR);
            let (mut last, mut max) = (0.0f32, 0.0f32);
            for b in 0..400 {
                let mode = if switch && (b / 100) % 2 == 1 { DelayMode::TapDelay } else { DelayMode::Stereo };
                let p = DelayParams { mode, sync: false, time_s: 0.05, mix: 1.0, ..Default::default() };
                let mut l: Vec<f32> =
                    (0..32).map(|i| (std::f32::consts::TAU * 200.0 * (b * 32 + i) as f32 / SR).sin()).collect();
                let mut r: Vec<f32> = l.iter().map(|v| -v).collect();
                d.process(&mut l, &mut r, p);
                for v in l {
                    if b > 60 {
                        max = max.max((v - last).abs());
                    }
                    last = v;
                }
            }
            max
        };
        let (with, without) = (steps(true), steps(false));
        assert!(with < 1.3 * without, "step {with} vs {without}");
    }

    #[test]
    fn tap_delay_taps_once_then_repeats() {
        let late = |t: usize| if t == SR as usize { 1.0 } else { 0.0 };
        let p = DelayParams {
            mode: DelayMode::TapDelay,
            time_s: 0.1,
            feedback: 0.5,
            offset: [1.0, 2.0],
            link: false,
            damp_hz: 18_000.0,
            ..Default::default()
        };
        let (l, _) = render(p, 3000, late);
        let t0 = SR as usize;
        let tap = first_above(&l, t0, 0.2) - t0;
        let rep1 = first_above(&l, t0 + tap + 100, 0.1) - t0;
        let rep2 = first_above(&l, t0 + rep1 + 100, 0.05) - t0;
        assert!((tap as f32 - 4800.0).abs() < 3.0, "tap at {tap}");
        assert!((rep1 as f32 - 14_400.0).abs() < 6.0 && (rep2 as f32 - 24_000.0).abs() < 9.0, "{rep1} {rep2}");
    }

    #[test]
    fn band_pass_thins_the_repeats_and_fades() {
        let tone = |f: f32| move |t: usize| (std::f32::consts::TAU * f * t as f32 / SR).sin();
        let peak = |x: &[f32]| x[x.len() / 2..].iter().fold(0.0f32, |a, v| a.max(v.abs()));
        let p = DelayParams {
            time_s: 0.05,
            feedback: 0.0,
            bp_on: true,
            bp_hz: 1000.0,
            bp_q: 4.0,
            damp_hz: 18_000.0,
            ..Default::default()
        };
        assert!(peak(&render(p, 600, tone(1000.0)).0) > 0.9);
        assert!(peak(&render(p, 600, tone(100.0)).0) < 0.15);
        // Switching the band-pass on and off mid-tone: no step beyond the always-on/off runs.
        let steps = |on: &dyn Fn(usize) -> bool| {
            let mut d = Delay::new(SR);
            let (mut last, mut max) = (0.0f32, 0.0f32);
            for b in 0..400 {
                let q = DelayParams { bp_on: on(b), bp_hz: 300.0, mix: 1.0, sync: false, ..p };
                let mut l: Vec<f32> = (0..32).map(|i| tone(200.0)(b * 32 + i)).collect();
                let mut r = l.clone();
                d.process(&mut l, &mut r, q);
                for v in l {
                    if b > 120 {
                        max = max.max((v - last).abs());
                    }
                    last = v;
                }
            }
            max
        };
        let toggled = steps(&|b| (b / 60) % 2 == 1);
        let steady = steps(&|_| true).max(steps(&|_| false));
        assert!(toggled < 1.2 * steady, "step {toggled} vs {steady}");
    }
}

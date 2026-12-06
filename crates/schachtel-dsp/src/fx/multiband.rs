//! 3-band upward + downward multiband compressor, voiced after the classic "OTT" preset of a
//! well-known DAW's multiband dynamics device (the same voicing Xfer's free OTT plugin copies):
//! crossovers at 88.3 Hz / 2.5 kHz, +5.2 dB into every band, near-brickwall downward ratios,
//! 4:1 upward below a low threshold, soft knee, RMS detection, slow lows and fast highs, and
//! +10.3 / +5.7 / +10.3 dB of make-up. Values read from the device itself; see docs/STATUS.md.
//! Bands are split by phase-coherent 4th-order Linkwitz-Riley crossovers. The gain computer runs
//! once per control block with a linear gain ramp in between (no `log`/`exp` per sample).

use std::f32::consts::PI;

use crate::math::db_to_gain;
use crate::CONTROL_BLOCK;

/// Control parameters for [`MultibandComp`].
#[derive(Clone, Copy, Debug)]
pub struct MultibandParams {
    /// Depth (`0..1`): scales both compression directions and the preset's fixed band gains, so
    /// 0 is transparent and 1 is the full preset.
    pub amount: f32,
    /// Attack/release time multiplier (`0.1..4.0`, 1 = the preset's times).
    pub time: f32,
    /// Upward compression amount (`0..1`, scaled by `amount`).
    pub upward: f32,
    /// Downward compression amount (`0..1`, scaled by `amount`).
    pub downward: f32,
    /// Input gain in dB before detection (`-24..24`).
    pub in_gain_db: f32,
    /// Output gain in dB after the band sum (`-24..24`).
    pub out_gain_db: f32,
    /// Low band post-gain in dB (`-12..12`).
    pub low_gain_db: f32,
    /// Mid band post-gain in dB (`-12..12`).
    pub mid_gain_db: f32,
    /// High band post-gain in dB (`-12..12`).
    pub high_gain_db: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for MultibandParams {
    fn default() -> Self {
        Self {
            amount: 0.5,
            time: 1.0,
            upward: 1.0,
            downward: 1.0,
            in_gain_db: 0.0,
            out_gain_db: 0.0,
            low_gain_db: 0.0,
            mid_gain_db: 0.0,
            high_gain_db: 0.0,
            mix: 1.0,
        }
    }
}

// ---- Preset voicing, per band in the order low, mid, high ----------------------------------
/// Low/mid crossover in Hz.
const XOVER_LO_HZ: f32 = 88.3;
/// Mid/high crossover in Hz.
const XOVER_HI_HZ: f32 = 2500.0;
/// Fixed input gain into every band, dB.
const BAND_IN_DB: f32 = 5.2;
/// Fixed make-up gain per band, dB.
const BAND_OUT_DB: [f32; 3] = [10.3, 5.7, 10.3];
/// Downward ("above") thresholds, dBFS RMS.
const ABOVE_THRESH_DB: [f32; 3] = [-33.8, -30.2, -35.5];
/// Downward slope `1 - 1/ratio`: 66.7:1 on low and mid, infinite (brickwall) on high.
const ABOVE_SLOPE: [f32; 3] = [1.0 - 1.0 / 66.7, 1.0 - 1.0 / 66.7, 1.0];
/// Upward ("below") thresholds, dBFS RMS.
const BELOW_THRESH_DB: [f32; 3] = [-40.8, -41.8, -40.8];
/// Upward slope `1 - 1/ratio` at 4.17:1.
const BELOW_SLOPE: f32 = 1.0 - 1.0 / 4.17;
/// Attack / release times in seconds at Time = 1.
const ATTACK_S: [f32; 3] = [0.0478, 0.0224, 0.0135];
const RELEASE_S: [f32; 3] = [0.282, 0.282, 0.132];
/// Soft-knee width in dB (centred on each threshold).
const KNEE_DB: f32 = 6.0;
/// Upward gain is capped, and faded out below the floor, so silence and noise tails are not
/// lifted into audible hiss.
const UP_MAX_DB: f32 = 30.0;
const UP_FLOOR_DB: f32 = -80.0;
const UP_FADE_DB: f32 = 10.0;
/// Detector ceiling (mean square, +20 dBFS): far above any musical level, low enough that the
/// detector releases back to normal levels within about two seconds after an overload.
const MS_MAX: f32 = 100.0;

/// How far `x` is past a threshold `t` (both dB), with a quadratic soft knee of [`KNEE_DB`].
#[inline]
fn knee_excess(x: f32, t: f32) -> f32 {
    let d = x - t;
    if d <= -0.5 * KNEE_DB {
        0.0
    } else if d >= 0.5 * KNEE_DB {
        d
    } else {
        let k = d + 0.5 * KNEE_DB;
        k * k / (2.0 * KNEE_DB)
    }
}

/// Static gain change in dB for band `b` at RMS level `lvl_db` (input gains already applied):
/// `down` and `up` are the effective (amount-scaled) direction amounts.
#[inline]
pub(crate) fn band_gain_db(b: usize, lvl_db: f32, down: f32, up: f32) -> f32 {
    let cut = knee_excess(lvl_db, ABOVE_THRESH_DB[b]) * ABOVE_SLOPE[b];
    let lift = (knee_excess(-lvl_db, -BELOW_THRESH_DB[b]) * BELOW_SLOPE).min(UP_MAX_DB);
    let gate = ((lvl_db - UP_FLOOR_DB) / UP_FADE_DB).clamp(0.0, 1.0);
    up * lift * gate - down * cut
}

/// 2nd-order Butterworth SVF used in pairs to build 4th-order Linkwitz-Riley crossovers.
#[derive(Clone, Copy, Debug, Default)]
struct Svf2 {
    ic1: [f32; 2],
    ic2: [f32; 2],
}

impl Svf2 {
    fn reset(&mut self) {
        self.ic1 = [0.0; 2];
        self.ic2 = [0.0; 2];
    }

    #[inline]
    fn process(&mut self, ch: usize, x: f32, g: f32, a1: f32, a2: f32, a3: f32) -> (f32, f32) {
        let v3 = x - self.ic2[ch];
        let v1 = a1 * self.ic1[ch] + a2 * v3;
        let v2 = self.ic2[ch] + a2 * self.ic1[ch] + a3 * v3;
        self.ic1[ch] = 2.0 * v1 - self.ic1[ch];
        self.ic2[ch] = 2.0 * v2 - self.ic2[ch];
        let lp = v2;
        let hp = x - std::f32::consts::SQRT_2 * v1 - v2;
        let _ = g;
        (lp, hp)
    }

    fn flush_denormals(&mut self) {
        for v in self.ic1.iter_mut().chain(self.ic2.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

/// 4th-order Linkwitz-Riley crossover pair (LP + HP sum flat with 0 dB ripple).
#[derive(Clone, Copy, Debug, Default)]
struct Lr4 {
    lp1: Svf2,
    lp2: Svf2,
    hp1: Svf2,
    hp2: Svf2,
}

impl Lr4 {
    fn reset(&mut self) {
        self.lp1.reset();
        self.lp2.reset();
        self.hp1.reset();
        self.hp2.reset();
    }

    #[inline]
    fn coefs(sr: f32, freq: f32) -> (f32, f32, f32, f32) {
        let fc = freq.clamp(20.0, 0.45 * sr);
        let g = (PI * fc / sr).tan();
        let k = std::f32::consts::SQRT_2;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        (g, a1, a2, a3)
    }

    #[inline]
    fn split(&mut self, ch: usize, x: f32, c: (f32, f32, f32, f32)) -> (f32, f32) {
        let (l1, _) = self.lp1.process(ch, x, c.0, c.1, c.2, c.3);
        let (lp, _) = self.lp2.process(ch, l1, c.0, c.1, c.2, c.3);
        let (_, h1) = self.hp1.process(ch, x, c.0, c.1, c.2, c.3);
        let (_, hp) = self.hp2.process(ch, h1, c.0, c.1, c.2, c.3);
        (lp, hp)
    }

    fn flush_denormals(&mut self) {
        self.lp1.flush_denormals();
        self.lp2.flush_denormals();
        self.hp1.flush_denormals();
        self.hp2.flush_denormals();
    }
}

/// 3-band upward + downward stereo multiband compressor.
#[derive(Clone, Copy, Debug)]
pub struct MultibandComp {
    sr: f32,
    xover_lo: Lr4,
    xover_hi: Lr4,
    ap_lo: Lr4,
    /// Per-band RMS envelope (mean square).
    env: [f32; 3],
    /// Per-band linear gain reached at the end of the last control block.
    gain: [f32; 3],
}

impl Default for MultibandComp {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl MultibandComp {
    /// Create a new 3-band multiband compressor at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0),
            xover_lo: Lr4::default(),
            xover_hi: Lr4::default(),
            ap_lo: Lr4::default(),
            env: [0.0; 3],
            gain: [1.0; 3],
        }
    }

    /// Update sample rate and clear states.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Reset crossover filters and envelope followers.
    pub fn reset(&mut self) {
        self.xover_lo.reset();
        self.xover_hi.reset();
        self.ap_lo.reset();
        self.env = [0.0; 3];
        self.gain = [1.0; 3];
    }

    /// Clear only the crossover filters (the detector keeps its state), for the overload test.
    #[cfg(test)]
    fn reset_filters_for_test(&mut self) {
        self.xover_lo.reset();
        self.xover_hi.reset();
        self.ap_lo.reset();
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: MultibandParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let amt = p.amount.clamp(0.0, 1.0);
        let down = amt * p.downward.clamp(0.0, 1.0);
        let up = amt * p.upward.clamp(0.0, 1.0);
        let tscale = p.time.clamp(0.1, 4.0);
        let c_lo = Lr4::coefs(self.sr, XOVER_LO_HZ);
        let c_hi = Lr4::coefs(self.sr, XOVER_HI_HZ);
        let atk_c = ATTACK_S.map(|t| (-1.0 / (t * tscale * self.sr).max(1.0)).exp());
        let rel_c = RELEASE_S.map(|t| (-1.0 / (t * tscale * self.sr).max(1.0)).exp());

        // Gains that do not depend on the level: input drive (also shifts detection), make-up and
        // the user's band trims. The fixed preset gains scale with Amount so Amount 0 is neutral.
        let in_db = p.in_gain_db.clamp(-24.0, 24.0) + amt * BAND_IN_DB;
        let trim = [p.low_gain_db, p.mid_gain_db, p.high_gain_db].map(|g| g.clamp(-12.0, 12.0));
        let static_db: [f32; 3] = core::array::from_fn(|b| in_db + amt * BAND_OUT_DB[b] + trim[b]);
        let out_g = db_to_gain(p.out_gain_db.clamp(-24.0, 24.0));

        let n = l.len().min(r.len());
        let mut pos = 0;
        while pos < n {
            let len = (n - pos).min(CONTROL_BLOCK);
            let (cl, cr) = (&mut l[pos..pos + len], &mut r[pos..pos + len]);
            // Gain computer once per control block, from the envelope at its start.
            let mut target = [1.0f32; 3];
            for b in 0..3 {
                let lvl_db = 10.0 * (self.env[b] + 1e-12).log10() + in_db;
                target[b] = db_to_gain(band_gain_db(b, lvl_db, down, up) + static_db[b]) * out_g;
            }
            let inv = 1.0 / len as f32;
            let step: [f32; 3] = core::array::from_fn(|b| (target[b] - self.gain[b]) * inv);
            let mut g = self.gain;

            for (sl, sr_s) in cl.iter_mut().zip(cr.iter_mut()) {
                let (in_l, in_r) = (*sl, *sr_s);
                let (lo_l, rest_l) = self.xover_lo.split(0, in_l, c_lo);
                let (lo_r, rest_r) = self.xover_lo.split(1, in_r, c_lo);
                let (mid_l, hi_l) = self.xover_hi.split(0, rest_l, c_hi);
                let (mid_r, hi_r) = self.xover_hi.split(1, rest_r, c_hi);
                // Phase-align the low band through an allpass equivalent (LP + HP of c_hi).
                let (ap_l1, ap_l2) = self.ap_lo.split(0, lo_l, c_hi);
                let (ap_r1, ap_r2) = self.ap_lo.split(1, lo_r, c_hi);
                let bands_l = [ap_l1 + ap_l2, mid_l, hi_l];
                let bands_r = [ap_r1 + ap_r2, mid_r, hi_r];

                let mut sum_l = 0.0f32;
                let mut sum_r = 0.0f32;
                for b in 0..3 {
                    // Clamped (+20 dBFS) so a blown-up input cannot leave the detector at inf.
                    let ms = (0.5 * (bands_l[b] * bands_l[b] + bands_r[b] * bands_r[b])).min(MS_MAX);
                    let c = if ms > self.env[b] { atk_c[b] } else { rel_c[b] };
                    self.env[b] = ms + c * (self.env[b] - ms);
                    g[b] += step[b];
                    sum_l += bands_l[b] * g[b];
                    sum_r += bands_r[b] * g[b];
                }
                *sl = dry * in_l + mix * sum_l;
                *sr_s = dry * in_r + mix * sum_r;
            }
            self.gain = target;
            pos += len;
        }
        for e in &mut self.env {
            if *e < 1e-20 {
                *e = 0.0;
            }
        }
        self.xover_lo.flush_denormals();
        self.xover_hi.flush_denormals();
        self.ap_lo.flush_denormals();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(sr: f32, hz: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n).map(|i| amp * (2.0 * PI * hz * i as f32 / sr).sin()).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Render `x` (mono, sent to both channels) through the compressor; returns the left output.
    fn run(x: &[f32], p: MultibandParams) -> Vec<f32> {
        let mut c = MultibandComp::new(48_000.0);
        let (mut l, mut r) = (x.to_vec(), x.to_vec());
        for (bl, br) in l.chunks_mut(128).zip(r.chunks_mut(128)) {
            c.process(bl, br, p);
        }
        l
    }

    fn params(amount: f32) -> MultibandParams {
        MultibandParams { amount, ..Default::default() }
    }

    #[test]
    fn amount_zero_is_transparent() {
        let x = sine(48_000.0, 440.0, 0.3, 48_000);
        let y = run(&x, params(0.0));
        // Linkwitz-Riley sum is allpass: same level, phase may differ.
        let (a, b) = (rms(&x[24_000..]), rms(&y[24_000..]));
        assert!((20.0 * (b / a).log10()).abs() < 0.1, "{a} vs {b}");
    }

    #[test]
    fn loud_input_is_held_down_and_quiet_input_lifted() {
        let loud = sine(48_000.0, 1000.0, 0.9, 48_000);
        let quiet = sine(48_000.0, 1000.0, 0.003, 48_000);
        let yl = run(&loud, params(1.0));
        let yq = run(&quiet, params(1.0));
        let (in_l, out_l) = (rms(&loud[24_000..]), rms(&yl[24_000..]));
        let (in_q, out_q) = (rms(&quiet[24_000..]), rms(&yq[24_000..]));
        let range_in = 20.0 * (in_l / in_q).log10();
        let range_out = 20.0 * (out_l / out_q).log10();
        // ~50 dB in, squashed to well under half of that out: the "over the top" sound.
        assert!(range_out < 0.4 * range_in, "in {range_in:.1} dB, out {range_out:.1} dB");
        assert!(out_q > in_q * 4.0, "quiet input not lifted: {in_q} -> {out_q}");
        assert!(out_l.is_finite() && yl.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn upward_and_downward_act_separately() {
        let quiet = sine(48_000.0, 1000.0, 0.001, 48_000);
        let loud = sine(48_000.0, 1000.0, 0.9, 48_000);
        let no_up = MultibandParams { amount: 1.0, upward: 0.0, ..Default::default() };
        let no_down = MultibandParams { amount: 1.0, downward: 0.0, ..Default::default() };
        let full = params(1.0);
        assert!(rms(&run(&quiet, no_up)[24_000..]) < 0.5 * rms(&run(&quiet, full)[24_000..]));
        assert!(rms(&run(&loud, no_down)[24_000..]) > 2.0 * rms(&run(&loud, full)[24_000..]));
    }

    #[test]
    fn silence_stays_silent() {
        let y = run(&vec![0.0; 9600], params(1.0));
        assert!(y.iter().all(|v| *v == 0.0));
        // A -100 dBFS signal is below the upward floor: not lifted into audible hiss.
        let tiny = sine(48_000.0, 1000.0, 1e-5, 48_000);
        let yt = run(&tiny, params(1.0));
        assert!(rms(&yt[24_000..]) < 1e-3);
    }

    #[test]
    fn gain_is_continuous_across_control_blocks() {
        // A level jump must not produce a gain step: largest sample-to-sample change stays small.
        let mut x = sine(48_000.0, 200.0, 0.01, 24_000);
        x.extend(sine(48_000.0, 200.0, 0.8, 24_000));
        let y = run(&x, params(1.0));
        let max_jump = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        // A 200 Hz sine at the output's peak level changes by ~0.03 per sample at 48 kHz.
        let peak = y.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(max_jump < peak * 2.0 * PI * 200.0 / 48_000.0 * 3.0, "jump {max_jump}, peak {peak}");
    }

    #[test]
    fn recovers_after_a_blown_up_input() {
        for p in [params(1.0), params(0.0), MultibandParams { amount: 1.0, downward: 0.0, ..Default::default() }] {
            let mut c = MultibandComp::new(48_000.0);
            let (mut l, mut r) = (vec![1e30f32; 64], vec![1e30f32; 64]);
            c.process(&mut l, &mut r, p);
            c.reset_filters_for_test();
            let x = sine(48_000.0, 1000.0, 0.3, 144_000);
            let y = {
                let (mut l, mut r) = (x.clone(), x.clone());
                for (bl, br) in l.chunks_mut(128).zip(r.chunks_mut(128)) {
                    c.process(bl, br, p);
                }
                l
            };
            assert!(y.iter().all(|v| v.is_finite()), "NaN/inf after a huge input");
            assert!(rms(&y[120_000..]) > 0.01, "stuck silent after a huge input");
        }
    }

    #[test]
    fn knee_is_continuous() {
        for b in 0..3 {
            let mut prev = band_gain_db(b, -100.0, 1.0, 1.0);
            let mut x = -100.0;
            while x < 6.0 {
                x += 0.01;
                let g = band_gain_db(b, x, 1.0, 1.0);
                assert!((g - prev).abs() < 0.05, "band {b} jumps at {x} dB: {prev} -> {g}");
                prev = g;
            }
        }
    }
}

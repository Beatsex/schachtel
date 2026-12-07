//! Parallel Splitter slot: splits stereo audio into two parallel lanes
//! (Low/High band via 4th-order Linkwitz-Riley, Left/Right, or Mid/Side) or three
//! (Low/Mid/High via two LR4 crossovers) and sums them back cleanly.

use std::f32::consts::PI;

/// Parallel split topology.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SplitMode {
    /// 4th-order Linkwitz-Riley Low (Lane A) / High (Lane B) crossover.
    #[default]
    LowHigh = 0,
    /// Left channel (Lane A) / Right channel (Lane B).
    LeftRight = 1,
    /// Mid (Lane A) / Side (Lane B).
    MidSide = 2,
    /// Three LR4 bands: Low (Lane A) / Mid (Lane B) / High (Lane C); flat sum (allpass).
    LowMidHigh = 3,
}

impl SplitMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::LeftRight,
            2 => Self::MidSide,
            3 => Self::LowMidHigh,
            _ => Self::LowHigh,
        }
    }
}

/// Control parameters for [`Splitter`].
#[derive(Clone, Copy, Debug)]
pub struct SplitterParams {
    /// Split topology (`LowHigh`, `LeftRight`, `MidSide`).
    pub mode: SplitMode,
    /// Crossover frequency in Hz for `LowHigh` mode (`60..8000`).
    pub freq_hz: f32,
    /// Lane A gain in dB (`-24..12`).
    pub gain_a_db: f32,
    /// Lane B gain in dB (`-24..12`).
    pub gain_b_db: f32,
    /// Second crossover frequency in Hz for `LowMidHigh` (`120..16000`; at or below `freq_hz` the Mid lane is empty).
    pub freq2_hz: f32,
    /// Lane C gain in dB (`-24..12`, `LowMidHigh` only).
    pub gain_c_db: f32,
    /// Lane A/B/C bypass: a bypassed lane skips its modules (its band passes through unchanged).
    pub bypass: [bool; 3],
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for SplitterParams {
    fn default() -> Self {
        Self {
            mode: SplitMode::LowHigh,
            freq_hz: 500.0,
            gain_a_db: 0.0,
            gain_b_db: 0.0,
            freq2_hz: 2500.0,
            gain_c_db: 0.0,
            bypass: [false; 3],
            mix: 1.0,
        }
    }
}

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
    fn process(&mut self, ch: usize, x: f32, a1: f32, a2: f32, a3: f32) -> (f32, f32) {
        let v3 = x - self.ic2[ch];
        let v1 = a1 * self.ic1[ch] + a2 * v3;
        let v2 = self.ic2[ch] + a2 * self.ic1[ch] + a3 * v3;
        self.ic1[ch] = 2.0 * v1 - self.ic1[ch];
        self.ic2[ch] = 2.0 * v2 - self.ic2[ch];
        (v2, x - std::f32::consts::SQRT_2 * v1 - v2)
    }

    fn flush_denormals(&mut self) {
        for v in self.ic1.iter_mut().chain(self.ic2.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

/// Parallel two-lane splitter & summer.
#[derive(Clone, Copy, Debug)]
pub struct Splitter {
    sr: f32,
    lp1: Svf2,
    lp2: Svf2,
    hp1: Svf2,
    hp2: Svf2,
    /// Second LR4 crossover (on the high band) and the low band's allpass at that frequency.
    lp3: Svf2,
    lp4: Svf2,
    hp3: Svf2,
    hp4: Svf2,
    ap: Svf2,
    /// Mode of the previous `split` call; a change clears every crossover (stale state).
    prev_mode: SplitMode,
    /// The previous Low/Mid/High call had `freq2 <= freq` (Mid empty, second stage idle).
    prev_collapsed: bool,
}

impl Default for Splitter {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Splitter {
    /// Create a new Splitter at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0),
            lp1: Svf2::default(),
            lp2: Svf2::default(),
            hp1: Svf2::default(),
            hp2: Svf2::default(),
            lp3: Svf2::default(),
            lp4: Svf2::default(),
            hp3: Svf2::default(),
            hp4: Svf2::default(),
            ap: Svf2::default(),
            prev_mode: SplitMode::LowHigh,
            prev_collapsed: false,
        }
    }

    /// Update sample rate and clear states.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Clear crossover states.
    pub fn reset(&mut self) {
        self.lp1.reset();
        self.lp2.reset();
        self.hp1.reset();
        self.hp2.reset();
        self.lp3.reset();
        self.lp4.reset();
        self.hp3.reset();
        self.hp4.reset();
        self.ap.reset();
        self.prev_mode = SplitMode::LowHigh;
        self.prev_collapsed = false;
    }

    /// Clear the second crossover stage (Mid/High split and the low band's allpass).
    fn reset_second_stage(&mut self) {
        self.lp3.reset();
        self.lp4.reset();
        self.hp3.reset();
        self.hp4.reset();
        self.ap.reset();
    }

    /// Split stereo `input` into two parallel stereo lanes `lane_a` and `lane_b`.
    pub fn split(
        &mut self,
        input: (&[f32], &[f32]),
        lane_a: (&mut [f32], &mut [f32]),
        lane_b: (&mut [f32], &mut [f32]),
        lane_c: (&mut [f32], &mut [f32]),
        p: SplitterParams,
    ) {
        let (in_l, in_r) = input;
        let (al, ar) = lane_a;
        let (bl, br) = lane_b;
        let (cl, cr) = lane_c;
        let len = in_l.len();
        // Coming back to a mode, its filters hold state from the last time it ran: start clean
        // (the caller fades the output in around a mode change).
        if p.mode != self.prev_mode {
            self.reset();
            self.prev_mode = p.mode;
        }
        match p.mode {
            SplitMode::LowHigh => {
                let fc = p.freq_hz.clamp(60.0, 8000.0).min(0.45 * self.sr);
                let g = (PI * fc / self.sr).tan();
                let a1 = 1.0 / (1.0 + g * (g + std::f32::consts::SQRT_2));
                let a2 = g * a1;
                let a3 = g * a2;
                for i in 0..len {
                    let (l1, _) = self.lp1.process(0, in_l[i], a1, a2, a3);
                    let (lp_l, _) = self.lp2.process(0, l1, a1, a2, a3);
                    let (_, h1) = self.hp1.process(0, in_l[i], a1, a2, a3);
                    let (_, hp_l) = self.hp2.process(0, h1, a1, a2, a3);

                    let (r1, _) = self.lp1.process(1, in_r[i], a1, a2, a3);
                    let (lp_r, _) = self.lp2.process(1, r1, a1, a2, a3);
                    let (_, hr1) = self.hp1.process(1, in_r[i], a1, a2, a3);
                    let (_, hp_r) = self.hp2.process(1, hr1, a1, a2, a3);

                    al[i] = lp_l;
                    ar[i] = lp_r;
                    bl[i] = hp_l;
                    br[i] = hp_r;
                }
                self.lp1.flush_denormals();
                self.lp2.flush_denormals();
                self.hp1.flush_denormals();
                self.hp2.flush_denormals();
            }
            SplitMode::LowMidHigh => {
                let f1 = p.freq_hz.clamp(60.0, 8000.0).min(0.45 * self.sr);
                let f2 = p.freq2_hz.clamp(120.0, 16_000.0).min(0.45 * self.sr);
                // Second crossover at or below the first: Mid is empty, the two outer bands are a
                // plain LR4 split (Low + High sum allpass-flat).
                let collapsed = f2 <= f1;
                if collapsed != self.prev_collapsed {
                    self.reset_second_stage();
                    self.prev_collapsed = collapsed;
                }
                let coef = |fc: f32| {
                    let g = (PI * fc / self.sr).tan();
                    let a1 = 1.0 / (1.0 + g * (g + std::f32::consts::SQRT_2));
                    let a2 = g * a1;
                    (a1, a2, g * a2)
                };
                let (a1, a2, a3) = coef(f1);
                let (b1, b2, b3) = coef(f2);
                for i in 0..len {
                    for ch in 0..2 {
                        let x = if ch == 0 { in_l[i] } else { in_r[i] };
                        let (l1, _) = self.lp1.process(ch, x, a1, a2, a3);
                        let (low, _) = self.lp2.process(ch, l1, a1, a2, a3);
                        let (_, h1) = self.hp1.process(ch, x, a1, a2, a3);
                        let (_, high) = self.hp2.process(ch, h1, a1, a2, a3);
                        if collapsed {
                            if ch == 0 {
                                (al[i], bl[i], cl[i]) = (low, 0.0, high);
                            } else {
                                (ar[i], br[i], cr[i]) = (low, 0.0, high);
                            }
                            continue;
                        }
                        // The mid/high crossover on the high band.
                        let (m1, _) = self.lp3.process(ch, high, b1, b2, b3);
                        let (mid, _) = self.lp4.process(ch, m1, b1, b2, b3);
                        let (_, t1) = self.hp3.process(ch, high, b1, b2, b3);
                        let (_, top) = self.hp4.process(ch, t1, b1, b2, b3);
                        // Low band: LR4 lp + hp at f2 sums to a 2nd-order allpass, 2 * (lp + hp) - x
                        // of one Butterworth SVF reproduces it, so the three bands sum allpass-flat.
                        let (ap_lp, ap_hp) = self.ap.process(ch, low, b1, b2, b3);
                        let low_c = 2.0 * (ap_lp + ap_hp) - low;
                        if ch == 0 {
                            al[i] = low_c;
                            bl[i] = mid;
                            cl[i] = top;
                        } else {
                            ar[i] = low_c;
                            br[i] = mid;
                            cr[i] = top;
                        }
                    }
                }
                for f in [
                    &mut self.lp1,
                    &mut self.lp2,
                    &mut self.hp1,
                    &mut self.hp2,
                    &mut self.lp3,
                    &mut self.lp4,
                    &mut self.hp3,
                    &mut self.hp4,
                    &mut self.ap,
                ] {
                    f.flush_denormals();
                }
            }
            SplitMode::LeftRight => {
                for i in 0..len {
                    al[i] = in_l[i];
                    ar[i] = 0.0;
                    bl[i] = 0.0;
                    br[i] = in_r[i];
                }
            }
            SplitMode::MidSide => {
                for i in 0..len {
                    let m = 0.5 * (in_l[i] + in_r[i]);
                    let s = 0.5 * (in_l[i] - in_r[i]);
                    al[i] = m;
                    ar[i] = m;
                    bl[i] = s;
                    br[i] = -s;
                }
            }
        }
    }

    /// Sum processed lanes `lane_a` and `lane_b` back into `out` with per-lane gains and mix.
    pub fn sum(
        dry_in: (&[f32], &[f32]),
        lane_a: (&[f32], &[f32]),
        lane_b: (&[f32], &[f32]),
        lane_c: (&[f32], &[f32]),
        out: (&mut [f32], &mut [f32]),
        p: SplitterParams,
    ) {
        let (dry_l, dry_r) = dry_in;
        let (al, ar) = lane_a;
        let (bl, br) = lane_b;
        let (cl, cr) = lane_c;
        let (out_l, out_r) = out;
        let mix = p.mix.clamp(0.0, 1.0);
        let dry = 1.0 - mix;
        let ga = 10.0f32.powf(p.gain_a_db.clamp(-24.0, 12.0) / 20.0);
        let gb = 10.0f32.powf(p.gain_b_db.clamp(-24.0, 12.0) / 20.0);
        if p.mode == SplitMode::LowMidHigh {
            let gc = 10.0f32.powf(p.gain_c_db.clamp(-24.0, 12.0) / 20.0);
            for i in 0..out_l.len() {
                let wl = al[i] * ga + bl[i] * gb + cl[i] * gc;
                let wr = ar[i] * ga + br[i] * gb + cr[i] * gc;
                out_l[i] = dry * dry_l[i] + mix * wl;
                out_r[i] = dry * dry_r[i] + mix * wr;
            }
            return;
        }
        for i in 0..out_l.len() {
            let wl = al[i] * ga + bl[i] * gb;
            let wr = ar[i] * ga + br[i] * gb;
            out_l[i] = dry * dry_l[i] + mix * wl;
            out_r[i] = dry * dry_r[i] + mix * wr;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;
    const N: usize = 16_384;

    fn sine(f: f32, phase_l: f32) -> (Vec<f32>, Vec<f32>) {
        let w = 2.0 * PI * f / SR;
        let l = (0..N).map(|i| (w * i as f32 + phase_l).sin()).collect();
        let r = (0..N).map(|i| 0.7 * (w * i as f32).cos()).collect();
        (l, r)
    }

    /// RMS over the second half (filters settled), left channel.
    fn rms(x: &[f32]) -> f32 {
        let t = &x[N / 2..];
        (t.iter().map(|v| v * v).sum::<f32>() / t.len() as f32).sqrt()
    }

    fn lmh(f1: f32, f2: f32) -> SplitterParams {
        SplitterParams { mode: SplitMode::LowMidHigh, freq_hz: f1, freq2_hz: f2, ..Default::default() }
    }

    type Lanes = [(Vec<f32>, Vec<f32>); 3];

    fn split_all(input: &(Vec<f32>, Vec<f32>), p: SplitterParams) -> Lanes {
        let mut sp = Splitter::new(SR);
        let mut lanes: Lanes = std::array::from_fn(|_| (vec![0.0; N], vec![0.0; N]));
        let [a, b, c] = &mut lanes;
        sp.split((&input.0, &input.1), (&mut a.0, &mut a.1), (&mut b.0, &mut b.1), (&mut c.0, &mut c.1), p);
        lanes
    }

    #[test]
    fn three_band_sum_is_allpass_flat_within_a_tenth_of_a_db() {
        let p = lmh(500.0, 4_000.0);
        for f in [40.0, 100.0, 300.0, 500.0, 800.0, 1_500.0, 3_000.0, 4_000.0, 6_000.0, 12_000.0] {
            let input = sine(f, 0.0);
            let [a, b, c] = split_all(&input, p);
            let mut out = vec![0.0; N];
            let mut out_r = vec![0.0; N];
            Splitter::sum((&input.0, &input.1), (&a.0, &a.1), (&b.0, &b.1), (&c.0, &c.1), (&mut out, &mut out_r), p);
            let db = 20.0 * (rms(&out) / rms(&input.0)).log10();
            assert!(db.abs() < 0.1, "sum at {f} Hz is {db:.3} dB");
        }
    }

    #[test]
    fn each_band_passes_only_its_range() {
        let p = lmh(500.0, 4_000.0);
        let energy = |f: f32| {
            let lanes = split_all(&sine(f, 0.0), p);
            [rms(&lanes[0].0), rms(&lanes[1].0), rms(&lanes[2].0)]
        };
        let low = energy(60.0);
        assert!(low[0] > 30.0 * low[1].max(low[2]), "60 Hz: {low:?}");
        let mid = energy(1_500.0);
        assert!(mid[1] > 30.0 * mid[0].max(mid[2]), "1.5 kHz: {mid:?}");
        let high = energy(14_000.0);
        assert!(high[2] > 30.0 * high[0].max(high[1]), "14 kHz: {high:?}");
    }

    #[test]
    fn second_crossover_below_the_first_collapses_the_mid_band_and_stays_flat() {
        let p = lmh(2_000.0, 200.0);
        let input = sine(1_000.0, 0.3);
        let [a, b, c] = split_all(&input, p);
        assert!(20.0 * (rms(&b.0).max(1e-9) / rms(&input.0)).log10() < -30.0, "Mid not silent");
        let sum: Vec<f32> = (0..N).map(|i| a.0[i] + b.0[i] + c.0[i]).collect();
        assert!((20.0 * (rms(&sum) / rms(&input.0)).log10()).abs() < 0.1);
    }

    #[test]
    fn mode_switch_keeps_output_finite() {
        let mut sp = Splitter::new(SR);
        let input = sine(220.0, 0.0);
        let mut lanes: Lanes = std::array::from_fn(|_| (vec![0.0; N], vec![0.0; N]));
        for mode in [SplitMode::LowMidHigh, SplitMode::LowHigh, SplitMode::LowMidHigh, SplitMode::MidSide] {
            let [a, b, c] = &mut lanes;
            let p = SplitterParams { mode, ..lmh(500.0, 4_000.0) };
            sp.split((&input.0, &input.1), (&mut a.0, &mut a.1), (&mut b.0, &mut b.1), (&mut c.0, &mut c.1), p);
            assert!(lanes.iter().all(|l| l.0.iter().chain(&l.1).all(|v| v.is_finite())));
        }
    }
}

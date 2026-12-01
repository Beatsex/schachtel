//! Parallel Splitter slot: splits stereo audio into two parallel lanes
//! (Low/High band via 4th-order Linkwitz-Riley, Left/Right, or Mid/Side)
//! and sums them back cleanly.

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
}

impl SplitMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::LeftRight,
            2 => Self::MidSide,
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
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for SplitterParams {
    fn default() -> Self {
        Self { mode: SplitMode::LowHigh, freq_hz: 500.0, gain_a_db: 0.0, gain_b_db: 0.0, mix: 1.0 }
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
    }

    /// Split stereo `input` into two parallel stereo lanes `lane_a` and `lane_b`.
    pub fn split(
        &mut self,
        input: (&[f32], &[f32]),
        lane_a: (&mut [f32], &mut [f32]),
        lane_b: (&mut [f32], &mut [f32]),
        p: SplitterParams,
    ) {
        let (in_l, in_r) = input;
        let (al, ar) = lane_a;
        let (bl, br) = lane_b;
        let len = in_l.len();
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
        out: (&mut [f32], &mut [f32]),
        p: SplitterParams,
    ) {
        let (dry_l, dry_r) = dry_in;
        let (al, ar) = lane_a;
        let (bl, br) = lane_b;
        let (out_l, out_r) = out;
        let mix = p.mix.clamp(0.0, 1.0);
        let dry = 1.0 - mix;
        let ga = 10.0f32.powf(p.gain_a_db.clamp(-24.0, 12.0) / 20.0);
        let gb = 10.0f32.powf(p.gain_b_db.clamp(-24.0, 12.0) / 20.0);
        for i in 0..out_l.len() {
            let wl = al[i] * ga + bl[i] * gb;
            let wr = ar[i] * ga + br[i] * gb;
            out_l[i] = dry * dry_l[i] + mix * wl;
            out_r[i] = dry * dry_r[i] + mix * wr;
        }
    }
}

//! Wavetable oscillator engine: band-limited mipmaps, frame morph, unison, f64 phase.

use std::sync::Arc;

#[cfg(test)]
use schachtel_dsp::interp::linear;
use schachtel_dsp::interp::{hermite, InterpMode};
use schachtel_dsp::math::fast_exp2;
use schachtel_dsp::pan::pan_gains;
use schachtel_dsp::phase_warp::{
    apply_block, apply_phase_warp, default_remap_lut, effective_freq_scale, hard_clip_ad, ExtAmp, ExtPhase,
    PhaseWarpSlot, PreparedExt, PreparedWarp, REMAP_POINTS,
};
use schachtel_dsp::rng::XorShift32;
use schachtel_dsp::wavetable::{max_harmonic, FrameId, FrameRef, SpectralWarpMode, Wavetable, FRAME_SIZE};
use schachtel_dsp::{CONTROL_BLOCK, MAX_UNISON, MAX_VOICES};
use wide::f32x8;

use crate::engine::{Engine, ModFrame};
use crate::wt_warp::{amount_to_step_f, WtWarpCache};

/// Unison pitch-stacking preset (`oscN_uni_stack` registry enum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum UnisonStack {
    /// All unison lanes at fundamental pitch.
    #[default]
    Off = 0,
    /// Outer lanes alternate `0 / +12 st` (octave up).
    Octave = 1,
    /// Outer lanes alternate `0 / +7 st` (fifth stack).
    Fifth = 2,
    /// Outer lanes cycle `0 / +12 / -12 st`.
    OctUpDown = 3,
    /// Power-chord stack: `0 / +7 / +12 / -12 st`.
    Power = 4,
}

impl UnisonStack {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Octave,
            2 => Self::Fifth,
            3 => Self::OctUpDown,
            4 => Self::Power,
            _ => Self::Off,
        }
    }

    #[inline]
    pub(crate) fn semitones(self, lane: usize, count: usize) -> f32 {
        if count <= 1 || lane == 0 {
            return 0.0;
        }
        match self {
            Self::Off => 0.0,
            Self::Octave => {
                if lane & 1 == 1 {
                    12.0
                } else {
                    0.0
                }
            }
            Self::Fifth => {
                if lane & 1 == 1 {
                    7.0
                } else {
                    0.0
                }
            }
            Self::OctUpDown => match lane % 3 {
                1 => 12.0,
                2 => -12.0,
                _ => 0.0,
            },
            Self::Power => match lane % 4 {
                1 => 7.0,
                2 => 12.0,
                3 => -12.0,
                _ => 0.0,
            },
        }
    }
}

/// Unison detune distribution curve (`oscN_uni_curve` registry enum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum UnisonCurve {
    /// Evenly spaced detune across `[-1, +1]`.
    #[default]
    Linear = 0,
    /// Exponential detune (`sign(x) * |x|^1.8`): tighter center, wider outer lanes.
    Exp = 1,
}

impl UnisonCurve {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Exp,
            _ => Self::Linear,
        }
    }
}

/// How the unison lanes are spread in pitch (`oscN_uni_mode` registry enum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum UnisonMode {
    /// Spacing follows [`UnisonCurve`].
    #[default]
    Curve = 0,
    /// Tight center, far outer lanes (`sign(x) * |x|^3`).
    Super = 1,
    /// Outer lanes bunched near the full detune, spread center (`sign(x) * |x|^0.5`).
    Inverse = 2,
    /// Each lane gets a random detune in `[-1, +1]` of the range, new for every note.
    Random = 3,
}

impl UnisonMode {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Super,
            2 => Self::Inverse,
            3 => Self::Random,
            _ => Self::Curve,
        }
    }
}

/// Peak per-lane pitch wander of `drift` = 1, in cents.
pub const LANE_DRIFT_CENTS: f32 = 8.0;
/// Mean rate at which a lane's drift picks a new random target, in Hz.
const LANE_DRIFT_HZ: f32 = 0.8;
/// Time constant of the glide toward the target, in seconds.
const LANE_DRIFT_GLIDE_S: f32 = 0.25;

/// Slot-level unison extras (M5c). Defaults match pre-M5c behavior bit-identically.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnisonSettings {
    /// Octave / fifth pitch stack for outer unison lanes.
    pub stack: UnisonStack,
    /// Detune spacing curve (Linear or Exp).
    pub curve: UnisonCurve,
    /// Center-vs-sides level blend (`0.0` = center only, `0.5` = uniform, `1.0` = sides only).
    pub blend: f32,
    /// Random start-phase spread on unison lanes `1..N` (`0.0` = phase-locked, `1.0` = full random).
    pub rand_phase: f32,
    /// Start phase of lane 0 at note-on, `0..1` of a cycle; the other lanes keep their offsets around it.
    pub start_phase: f32,
    /// Detune distribution (overrides `curve` unless [`UnisonMode::Curve`]).
    pub mode: UnisonMode,
    /// Independent slow pitch wander of every unison lane, `0..1` (0 = off, costs nothing).
    pub drift: f32,
    /// Phase memory: a new note starts at the phase the last rendered note reached instead of `start_phase`.
    pub phase_mem: bool,
}

impl Default for UnisonSettings {
    fn default() -> Self {
        Self {
            stack: UnisonStack::Off,
            curve: UnisonCurve::Linear,
            blend: 0.5,
            rand_phase: 1.0,
            start_phase: 0.0,
            mode: UnisonMode::Curve,
            drift: 0.0,
            phase_mem: false,
        }
    }
}

/// Per-voice oscillator state: one phase per unison lane, in table samples [0, FRAME_SIZE).
/// Opaque outside this module (see [`WavetableEngine::voice_state`]).
#[derive(Clone, Copy, Debug)]
pub struct WtVoice {
    phase: [f64; MAX_UNISON],
    /// Per-lane state of the stateful extended warp stages (Downsample, Low Pass, High Pass).
    lane_st: [LaneState; MAX_UNISON],
    /// Extended amp stage active on the last rendered block per slot (resets filter priming on switch).
    last_amp: [ExtAmp; 2],
    /// Unison count rendered last block (0 = none yet); a change crossfades old → new lanes.
    count: u8,
    /// Mipmap level rendered last block ([`NO_LEVEL`] = none yet); a change crossfades.
    level: u8,
    /// Random lane detune of this note in `[-1, 1]` ([`UnisonMode::Random`]).
    rand: [f32; MAX_UNISON],
    /// Per-lane drift of this note.
    drift: LaneDrift,
}

/// Slow random pitch wander of every unison lane of one voice, advanced at control rate.
#[derive(Clone, Copy, Debug)]
struct LaneDrift {
    rng: XorShift32,
    /// Current wander per lane, `[-1, 1]`.
    val: [f32; MAX_UNISON],
    target: [f32; MAX_UNISON],
    /// Seconds until the lane picks a new target.
    left: [f32; MAX_UNISON],
}

impl LaneDrift {
    fn new(seed: u32) -> Self {
        let mut rng = XorShift32::new(seed);
        let target = std::array::from_fn(|_| rng.next_bipolar());
        let left = std::array::from_fn(|_| (0.25 + rng.next_unipolar()) / LANE_DRIFT_HZ);
        Self { rng, val: [0.0; MAX_UNISON], target, left }
    }

    /// Advance by `n` samples at `sr` Hz.
    fn advance(&mut self, n: usize, sr: f32) {
        let n = n as f32;
        let coef = 1.0 - (-n / (LANE_DRIFT_GLIDE_S * sr)).exp();
        let (dt, mean) = (n / sr, 1.0 / LANE_DRIFT_HZ);
        for i in 0..MAX_UNISON {
            self.left[i] -= dt;
            if self.left[i] <= 0.0 {
                self.target[i] = self.rng.next_bipolar();
                self.left[i] = mean * (0.5 + self.rng.next_unipolar());
            }
            self.val[i] += (self.target[i] - self.val[i]) * coef;
        }
    }
}

/// State of one unison lane's extended warp stages, one entry per warp slot.
#[derive(Clone, Copy, Debug, Default)]
struct LaneState {
    /// One-pole low-pass state (Low Pass and High Pass).
    lp: [f32; 2],
    /// Whether `lp` has been primed with the lane's first active sample.
    primed: [bool; 2],
    /// Held sample (Downsample).
    hold: [f32; 2],
    /// Samples left to hold (Downsample); 0 = capture the next sample.
    left: [u32; 2],
}

/// No mipmap level rendered yet.
const NO_LEVEL: u8 = u8::MAX;
/// Switch to a richer mipmap only when the top harmonic sits this far below Nyquist (hysteresis,
/// so vibrato around an octave boundary doesn't toggle levels every block).
const RICHER_MARGIN: f32 = 0.97;

impl Default for WtVoice {
    fn default() -> Self {
        Self {
            phase: [0.0; MAX_UNISON],
            lane_st: [LaneState::default(); MAX_UNISON],
            last_amp: [ExtAmp::None; 2],
            count: 0,
            level: NO_LEVEL,
            rand: [0.0; MAX_UNISON],
            drift: LaneDrift::new(1),
        }
    }
}

/// Mipmap level for fundamental `f` with hysteresis against the previous level.
fn choose_level(f: f32, sample_rate: f32, prev: u8) -> usize {
    let l = Wavetable::level_for(f, sample_rate);
    if prev != NO_LEVEL && l < prev as usize {
        // Going richer (pitch fell): only if clearly below Nyquist. Otherwise take the next poorer
        // level, which never aliases here, but no poorer than the previous one: after a fall of
        // several octaves in one block, staying on `prev` would keep a far too dark mipmap.
        if max_harmonic(l) as f32 * f > RICHER_MARGIN * 0.5 * sample_rate {
            return (l + 1).min(prev as usize);
        }
    }
    l
}

/// Per-lane detune ratios and pan gains, rebuilt only when unison settings change.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lanes {
    key: (u8, f32, f32, f32, UnisonStack, UnisonCurve, f32, UnisonMode),
    pub(crate) count: usize,
    pub(crate) ratio: [f32; MAX_UNISON],
    max_ratio: f32,
    pub(crate) gl: [f32; MAX_UNISON],
    pub(crate) gr: [f32; MAX_UNISON],
    /// Gain of every lane in the mono (modulator) sum: 1/count, pan-independent, so the
    /// modulator never exceeds the table's peak however the unison phases line up.
    gm: f32,
}

impl Lanes {
    pub(crate) fn new() -> Self {
        let mut l = Self {
            key: (0, f32::NAN, f32::NAN, f32::NAN, UnisonStack::Off, UnisonCurve::Linear, f32::NAN, UnisonMode::Curve),
            count: 1,
            ratio: [1.0; MAX_UNISON],
            max_ratio: 1.0,
            gl: [0.0; MAX_UNISON],
            gr: [0.0; MAX_UNISON],
            gm: 1.0,
        };
        l.update(1, 0.0, 0.0, 0.0, UnisonSettings::default());
        l
    }

    /// Lanes for the given settings (control rate; only used when the unison count changes).
    fn with(unison: u8, detune: f32, width: f32, pan: f32, extra: UnisonSettings) -> Self {
        let mut l = Self::new();
        l.update(unison, detune, width, pan, extra);
        l
    }

    /// Control rate: recompute lanes if unison parameters changed.
    pub(crate) fn update(&mut self, unison: u8, detune: f32, width: f32, pan: f32, extra: UnisonSettings) {
        let blend = extra.blend.clamp(0.0, 1.0);
        let key = (unison, detune, width, pan, extra.stack, extra.curve, blend, extra.mode);
        if key == self.key {
            return;
        }
        self.key = key;
        let n = (unison as usize).clamp(1, MAX_UNISON);
        self.count = n;
        self.gm = 1.0 / n as f32;
        self.max_ratio = 1.0;

        // Per-lane weights for center-vs-sides blend (exact 1.0 for all lanes at default blend=0.5).
        let default_blend = (blend - 0.5).abs() < 1e-5 || n == 1;
        let mut weights = [1.0f32; MAX_UNISON];
        let mut energy = n as f32;
        if !default_blend {
            let center_w = (1.0 - (blend - 0.5).max(0.0) * 2.0).clamp(0.0, 1.0);
            let side_w = (blend * 2.0).clamp(0.0, 1.0);
            energy = 0.0;
            for (u, w_out) in weights.iter_mut().enumerate().take(n) {
                let spread = 2.0 * u as f32 / (n - 1) as f32 - 1.0;
                let a = spread.abs();
                let w = center_w + (side_w - center_w) * a;
                *w_out = w;
                energy += w * w;
            }
            energy = energy.max(1e-6);
        }
        let norm = 1.0 / energy.sqrt();

        for (u, &weight) in weights.iter().enumerate().take(n) {
            let spread = if n == 1 { 0.0 } else { 2.0 * u as f32 / (n - 1) as f32 - 1.0 };
            let curved = match (extra.mode, extra.curve) {
                (UnisonMode::Curve, UnisonCurve::Linear) | (UnisonMode::Random, _) => spread,
                (UnisonMode::Curve, UnisonCurve::Exp) => spread.signum() * spread.abs().powf(1.8),
                (UnisonMode::Super, _) => spread.signum() * spread.abs().powi(3),
                (UnisonMode::Inverse, _) => spread.signum() * spread.abs().sqrt(),
            };
            let stack_semis = extra.stack.semitones(u, n);
            self.ratio[u] = fast_exp2((curved * detune) / 1200.0 + stack_semis / 12.0);
            self.max_ratio = self.max_ratio.max(self.ratio[u]);
            let (l, r) = pan_gains(pan + spread * width);
            let g = weight * norm;
            self.gl[u] = l * g;
            self.gr[u] = r * g;
        }
    }
}

/// Band-limited wavetable oscillator for one osc slot (all voices).
pub struct WavetableEngine {
    warp: WtWarpCache,
    warp_amt: [f32; 2],
    voice_warp_mod: [[f32; 2]; MAX_VOICES],
    phase_warps: [PhaseWarpSlot; 2],
    voice_pw_mod: [[f32; 2]; MAX_VOICES],
    remap_lut: [f32; REMAP_POINTS],
    unison_settings: UnisonSettings,
    /// Lane 0 phase (table samples) after the last rendered block of any voice, for phase memory.
    mem_phase: f64,
    sample_rate: f32,
    voices: [WtVoice; MAX_VOICES],
    lanes: Lanes,
    /// Scratch: the current voice's lanes in Random mode or with lane drift (see [`Plan`]).
    voice_lanes: Lanes,
}

impl WavetableEngine {
    /// New engine reading `table`.
    pub fn new(table: Arc<Wavetable>) -> Self {
        Self {
            warp: WtWarpCache::new(table),
            warp_amt: [0.0; 2],
            voice_warp_mod: [[0.0; 2]; MAX_VOICES],
            phase_warps: [PhaseWarpSlot::default(); 2],
            voice_pw_mod: [[0.0; 2]; MAX_VOICES],
            remap_lut: default_remap_lut(),
            unison_settings: UnisonSettings::default(),
            mem_phase: 0.0,
            sample_rate: 48_000.0,
            voices: [WtVoice::default(); MAX_VOICES],
            lanes: Lanes::new(),
            voice_lanes: Lanes::new(),
        }
    }

    /// Enable synchronous offline warp builds (for `schachtel-render` and deterministic tests).
    pub fn set_offline(&mut self, offline: bool) {
        self.warp.set_offline(offline);
    }

    /// Set the slot's spectral warp mode and base amount ramp (`[-1, 1]`). Control rate.
    pub fn set_warp(&mut self, mode: SpectralWarpMode, amt: [f32; 2]) {
        self.warp.set_mode(mode);
        self.warp_amt = [amt[0].clamp(-1.0, 1.0), amt[1].clamp(-1.0, 1.0)];
    }

    /// Set per-voice additive spectral warp amount modulation (`[-1, 1]`, start/end of block).
    #[inline]
    pub fn set_voice_warp_mod(&mut self, voice: usize, amt: [f32; 2]) {
        if let Some(m) = self.voice_warp_mod.get_mut(voice) {
            *m = amt;
        }
    }

    /// Set the two phase-domain warp slots for this wavetable oscillator.
    #[inline]
    pub fn set_phase_warps(&mut self, slots: [PhaseWarpSlot; 2]) {
        self.phase_warps = slots;
    }

    /// Set per-voice additive modulation for phase-warp slots 1 & 2 (`[-1, 1]`).
    #[inline]
    pub fn set_voice_phase_warp_mod(&mut self, voice: usize, mod_amts: [f32; 2]) {
        if let Some(m) = self.voice_pw_mod.get_mut(voice) {
            *m = mod_amts;
        }
    }

    /// Set the 17-point drawable curve for [`PhaseWarpMode::Remap`].
    pub fn set_remap_lut(&mut self, lut: [f32; REMAP_POINTS]) {
        self.remap_lut = lut;
    }

    /// Set unison stack, detune curve, blend, and random start phase.
    #[inline]
    pub fn set_unison_settings(&mut self, settings: UnisonSettings) {
        self.unison_settings = settings;
    }

    /// Effective phase-warp slots for `voice` (base + per-voice mod).
    #[inline]
    fn effective_phase_warps(&self, voice: usize) -> [PhaseWarpSlot; 2] {
        let m = self.voice_pw_mod[voice];
        [
            PhaseWarpSlot { amount: (self.phase_warps[0].amount + m[0]).clamp(0.0, 1.0), ..self.phase_warps[0] },
            PhaseWarpSlot { amount: (self.phase_warps[1].amount + m[1]).clamp(0.0, 1.0), ..self.phase_warps[1] },
        ]
    }

    /// True when either extended warp slot introduces DC offset on `voice` (Rectify, Tube, Diode).
    #[inline]
    pub fn has_dc_warp(&self, voice: usize) -> bool {
        let pw = self.effective_phase_warps(voice.min(MAX_VOICES - 1));
        PreparedExt::new(pw[0]).has_dc() || PreparedExt::new(pw[1]).has_dc()
    }

    /// Current base table.
    pub fn table(&self) -> &Arc<Wavetable> {
        self.warp.base()
    }

    /// Swap in a new base table; returns the old one so the caller can drop it off the audio thread.
    pub fn swap_table(&mut self, table: Arc<Wavetable>) -> Arc<Wavetable> {
        self.warp.swap_base(table)
    }
}

/// Scalar reference for [`render_lane_simd`] (kept to test the SIMD path against).
/// Renders one unison lane into the stereo temp buffers; `phase` in table samples.
#[cfg(test)]
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn render_lane<const HERMITE: bool, const MORPH: bool>(
    fa: FrameRef,
    fb: FrameRef,
    phase: &mut f64,
    inc: f64,
    dinc: f64,
    m0: f32,
    dm: f32,
    gl: f32,
    gr: f32,
    tl: &mut [f32],
    tr: &mut [f32],
) {
    const N: f64 = FRAME_SIZE as f64;
    let mut p = *phase;
    let mut inc = inc;
    let mut m = m0;
    for (l, r) in tl.iter_mut().zip(tr.iter_mut()) {
        let (i, t) = fa.locate(p);
        let a =
            if HERMITE { hermite(fa[i], fa[i + 1], fa[i + 2], fa[i + 3], t) } else { linear(fa[i + 1], fa[i + 2], t) };
        let s = if MORPH {
            let b = if HERMITE {
                hermite(fb[i], fb[i + 1], fb[i + 2], fb[i + 3], t)
            } else {
                linear(fb[i + 1], fb[i + 2], t)
            };
            let s = a + (b - a) * m;
            m += dm;
            s
        } else {
            a
        };
        *l += s * gl;
        *r += s * gr;
        p += inc;
        inc += dinc;
        p -= (p * (1.0 / N)).floor() * N;
    }
    *phase = p;
}

/// SIMD variant of [`render_lane`]: 8 consecutive samples per step in `f32x8` lanes. Phases are
/// computed in f64 in closed form (`p + j·inc + dinc·j(j-1)/2`, the increment ramps linearly by
/// `dinc` per sample for pitch glides; `RAMP = false` requires `dinc == 0`), taps gathered scalar,
/// interpolation/morph/pan in SIMD. With `MONO`, the lane is also added to `tm` with gain `gm`
/// (the pan-independent modulator signal).
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn render_lane_simd<const HERMITE: bool, const MORPH: bool, const RAMP: bool, const MONO: bool>(
    fa: FrameRef,
    fb: FrameRef,
    phase: &mut f64,
    inc: f64,
    dinc: f64,
    m0: f32,
    dm: f32,
    gl: f32,
    gr: f32,
    gm: f32,
    tl: &mut [f32],
    tr: &mut [f32],
    tm: &mut [f32],
) {
    const N: f64 = FRAME_SIZE as f64;
    const INV_N: f64 = 1.0 / FRAME_SIZE as f64;
    const STEPS: f32x8 = f32x8::new([0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
    let n = tl.len().min(tr.len());
    let p = *phase;
    let (vgl, vgr) = (f32x8::splat(gl), f32x8::splat(gr));
    let vdm = f32x8::splat(dm);
    let mut start = 0;
    while start < n {
        let cnt = (n - start).min(8);
        let mut t = [0.0f32; 8];
        let (mut a0, mut a1, mut a2, mut a3) = ([0.0f32; 8], [0.0f32; 8], [0.0f32; 8], [0.0f32; 8]);
        let (mut b0, mut b1, mut b2, mut b3) = ([0.0f32; 8], [0.0f32; 8], [0.0f32; 8], [0.0f32; 8]);
        for k in 0..8 {
            let j = (start + k) as f64;
            // The pitch-ramp term costs two multiplies per sample and lane: only when bending.
            let pk = if RAMP { p + j * inc + dinc * (j * (j - 1.0) * 0.5) } else { p + j * inc };
            let pk = pk - (pk * INV_N).floor() * N;
            let (i, tk) = fa.locate(pk);
            t[k] = tk;
            let ta = fa.taps(i);
            a0[k] = ta[0];
            a1[k] = ta[1];
            a2[k] = ta[2];
            a3[k] = ta[3];
            if MORPH {
                let tb = fb.taps(i);
                b0[k] = tb[0];
                b1[k] = tb[1];
                b2[k] = tb[2];
                b3[k] = tb[3];
            }
        }
        let vt = f32x8::from(t);
        let interp = |x0: [f32; 8], x1: [f32; 8], x2: [f32; 8], x3: [f32; 8]| {
            let (xm1, x0, x1, x2) = (f32x8::from(x0), f32x8::from(x1), f32x8::from(x2), f32x8::from(x3));
            if HERMITE {
                let half = f32x8::splat(0.5);
                let c1 = half * (x1 - xm1);
                let c2 = xm1 - f32x8::splat(2.5) * x0 + f32x8::splat(2.0) * x1 - half * x2;
                let c3 = half * (x2 - xm1) + f32x8::splat(1.5) * (x0 - x1);
                ((c3 * vt + c2) * vt + c1) * vt + x0
            } else {
                x0 + (x1 - x0) * vt
            }
        };
        let a = interp(a0, a1, a2, a3);
        let s = if MORPH {
            let b = interp(b0, b1, b2, b3);
            let m = f32x8::splat(m0) + vdm * (STEPS + f32x8::splat(start as f32));
            a + (b - a) * m
        } else {
            a
        };
        let (sl, sr) = ((s * vgl).to_array(), (s * vgr).to_array());
        for k in 0..cnt {
            tl[start + k] += sl[k];
            tr[start + k] += sr[k];
        }
        if MONO {
            let sm = (s * f32x8::splat(gm)).to_array();
            for (o, x) in tm[start..start + cnt].iter_mut().zip(sm) {
                *o += x;
            }
        }
        start += cnt;
    }
    let nn = n as f64;
    let pe = p + nn * inc + dinc * (nn * (nn - 1.0) * 0.5);
    *phase = pe - (pe * INV_N).floor() * N;
}

/// Phase-modulated lane (scalar, Hermite or linear, always morphing). `pm` in radians, one value per
/// sample (`pm.len()` samples are rendered). `MONO` as in [`render_lane_simd`].
#[allow(clippy::too_many_arguments)]
fn render_lane_pm<const HERMITE: bool, const MONO: bool>(
    fa: FrameRef,
    fb: FrameRef,
    phase: &mut f64,
    inc: f64,
    dinc: f64,
    m0: f32,
    dm: f32,
    gl: f32,
    gr: f32,
    gm: f32,
    pm: &[f32],
    tl: &mut [f32],
    tr: &mut [f32],
    tm: &mut [f32],
) {
    const N: f64 = FRAME_SIZE as f64;
    const RAD_TO_SAMPLES: f64 = FRAME_SIZE as f64 / std::f64::consts::TAU;
    let mut p = *phase;
    let mut inc = inc;
    let mut m = m0;
    for (j, ((l, r), &pmv)) in tl.iter_mut().zip(tr.iter_mut()).zip(pm).enumerate() {
        let pe = p + pmv as f64 * RAD_TO_SAMPLES;
        let pe = pe - (pe * (1.0 / N)).floor() * N;
        let (i, t) = fa.locate(pe);
        let tap = |f: FrameRef| {
            if HERMITE {
                {
                    let [a, b, c, d] = f.taps(i);
                    hermite(a, b, c, d, t)
                }
            } else {
                f[i + 1] + (f[i + 2] - f[i + 1]) * t
            }
        };
        let a = tap(fa);
        let s = a + (tap(fb) - a) * m;
        m += dm;
        *l += s * gl;
        *r += s * gr;
        if MONO {
            tm[j] += s * gm;
        }
        p += inc;
        inc += dinc;
        p -= (p * (1.0 / N)).floor() * N;
    }
    *phase = p;
}

/// Phase-warped lane kernel (runs inside phase→table lookup when either warp slot is active).
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn render_lane_warped<const HERMITE: bool, const MORPH: bool, const MONO: bool>(
    fa: FrameRef,
    fb: FrameRef,
    phase: &mut f64,
    inc: f64,
    dinc: f64,
    m0: f32,
    dm: f32,
    gl: f32,
    gr: f32,
    gm: f32,
    pm: Option<&[f32]>,
    warps: [PreparedWarp; 2],
    remap_lut: &[f32; REMAP_POINTS],
    tl: &mut [f32],
    tr: &mut [f32],
    tm: &mut [f32],
) {
    const N: f64 = FRAME_SIZE as f64;
    const INV_N: f32 = 1.0 / FRAME_SIZE as f32;
    const RAD_TO_SAMPLES: f64 = FRAME_SIZE as f64 / std::f64::consts::TAU;
    let mut p = *phase;
    let mut inc = inc;
    let mut m = m0;
    // Phases first, then one warp at a time over the whole block, then the table taps.
    debug_assert!(tl.len() <= CONTROL_BLOCK);
    let n = tl.len().min(CONTROL_BLOCK);
    let mut wu = [0.0f32; CONTROL_BLOCK];
    let mut sg = [1.0f32; CONTROL_BLOCK];
    for (j, u) in wu[..n].iter_mut().enumerate() {
        let pe = if let Some(pm_buf) = pm {
            let x = p + pm_buf[j] as f64 * RAD_TO_SAMPLES;
            x - (x * (1.0 / N)).floor() * N
        } else {
            p
        };
        *u = (pe as f32 * INV_N).clamp(0.0, 0.999_999);
        p += inc;
        inc += dinc;
        p -= (p * (1.0 / N)).floor() * N;
    }
    for w in warps {
        apply_block(w, &mut wu[..n], &mut sg[..n], remap_lut);
    }
    for (j, (l, r)) in tl.iter_mut().zip(tr.iter_mut()).enumerate().take(n) {
        let (i, t) = fa.locate_unit(wu[j]);
        let tap = |f: FrameRef| {
            if HERMITE {
                {
                    let [a, b, c, d] = f.taps(i);
                    hermite(a, b, c, d, t)
                }
            } else {
                f[i + 1] + (f[i + 2] - f[i + 1]) * t
            }
        };
        let a = tap(fa);
        let s = if MORPH {
            let s = a + (tap(fb) - a) * m;
            m += dm;
            s
        } else {
            a
        } * sg[j];
        *l += s * gl;
        *r += s * gr;
        if MONO {
            tm[j] += s * gm;
        }
    }
    *phase = p;
}

/// Table lookup + morph for extended phase-warp kernels at normalized phase `wu` in `[0, 1)`.
#[inline(always)]
fn lookup_ext<const HERMITE: bool>(fa: FrameRef, fb: FrameRef, morph: bool, m: f32, wu: f32) -> f32 {
    let (i, t) = fa.locate_unit(wu);
    let tap = |f: FrameRef| {
        if HERMITE {
            {
                let [a, b, c, d] = f.taps(i);
                hermite(a, b, c, d, t)
            }
        } else {
            f[i + 1] + (f[i + 2] - f[i + 1]) * t
        }
    };
    let a = tap(fa);
    if morph {
        a + (tap(fb) - a) * m
    } else {
        a
    }
}

/// Phase-stage warp chain (slot 1 then slot 2), table lookup/morph, and sign multiplication at
/// wrapped table phase `pe` in `[0, FRAME_SIZE)`.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn eval_ext_phase_and_tap<const HERMITE: bool>(
    fa: FrameRef,
    fb: FrameRef,
    morph: bool,
    m: f32,
    pe: f64,
    warps: &[PreparedWarp; 2],
    ext: &[PreparedExt; 2],
    remap_lut: &[f32; REMAP_POINTS],
) -> f32 {
    const INV_N: f32 = 1.0 / FRAME_SIZE as f32;
    let mut u = (pe as f32 * INV_N).clamp(0.0, 0.999_999);
    let mut sign = 1.0f32;
    for slot in 0..2 {
        match ext[slot].phase_kind() {
            ExtPhase::None => {
                let (w, sg) = warps[slot].apply(u, remap_lut);
                u = w;
                sign *= sg;
            }
            ExtPhase::Cubic => u = ext[slot].warp_cubic(u),
            ExtPhase::PdSelf => u = ext[slot].warp_pd(u, lookup_ext::<HERMITE>(fa, fb, morph, m, u)),
        }
    }
    lookup_ext::<HERMITE>(fa, fb, morph, m, u) * sign
}

/// Apply one extended amp stage (stateful filters/sample-and-hold or memoryless waveshaping) on a
/// single sample `s` of one unison lane.
#[inline(always)]
fn apply_ext_amp(e: PreparedExt, k: f32, st: &mut LaneState, slot: usize, s: f32) -> f32 {
    match e.amp_kind() {
        ExtAmp::None => s,
        ExtAmp::HardClip => {
            let z = e.drive() * s;
            let ad = hard_clip_ad(z);
            if !st.primed[slot] {
                st.lp[slot] = z;
                st.hold[slot] = ad;
                st.primed[slot] = true;
                return z.clamp(-1.0, 1.0);
            }
            let prev_z = st.lp[slot];
            let prev_ad = st.hold[slot];
            st.lp[slot] = z;
            st.hold[slot] = ad;
            let dz = z - prev_z;
            if dz.abs() > 1e-3 * z.abs().max(1.0) {
                (ad - prev_ad) / dz
            } else {
                (0.5 * (z + prev_z)).clamp(-1.0, 1.0)
            }
        }
        ExtAmp::Downsample => {
            let hold = e.hold_len();
            if st.left[slot] == 0 {
                st.hold[slot] = s;
                st.left[slot] = hold;
            } else if st.left[slot] > hold {
                st.left[slot] = hold;
            }
            st.left[slot] -= 1;
            st.hold[slot]
        }
        ExtAmp::LowPass => {
            if !st.primed[slot] {
                st.lp[slot] = s;
                st.primed[slot] = true;
            } else {
                st.lp[slot] += k * (s - st.lp[slot]);
            }
            let w = e.wet();
            if w < 1.0 {
                s + w * (st.lp[slot] - s)
            } else {
                st.lp[slot]
            }
        }
        ExtAmp::HighPass => {
            if !st.primed[slot] {
                st.lp[slot] = s;
                st.primed[slot] = true;
            } else {
                st.lp[slot] += k * (s - st.lp[slot]);
            }
            let hp = s - st.lp[slot];
            let w = e.wet();
            if w < 1.0 {
                s + w * (hp - s)
            } else {
                hp
            }
        }
        _ => e.amp_pure(s),
    }
}

/// Phase-warped lane kernel with the extended modes (phase stages before the table tap, amp stages
/// and per-lane filters after it). Order: slot 1 phase, slot 2 phase, tap and morph, slot 1 amp,
/// slot 2 amp. `k` holds the per-slot one-pole coefficients of the filter stages.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn render_lane_warped_ext<const HERMITE: bool, const MORPH: bool, const MONO: bool>(
    fa: FrameRef,
    fb: FrameRef,
    phase: &mut f64,
    inc: f64,
    dinc: f64,
    m0: f32,
    dm: f32,
    gl: f32,
    gr: f32,
    gm: f32,
    pm: Option<&[f32]>,
    warps: [PreparedWarp; 2],
    ext: [PreparedExt; 2],
    k: [f32; 2],
    remap_lut: &[f32; REMAP_POINTS],
    st: &mut LaneState,
    tl: &mut [f32],
    tr: &mut [f32],
    tm: &mut [f32],
) {
    const N: f64 = FRAME_SIZE as f64;
    const RAD_TO_SAMPLES: f64 = FRAME_SIZE as f64 / std::f64::consts::TAU;
    let mut p = *phase;
    let mut inc = inc;
    let mut m = m0;
    for (j, (l, r)) in tl.iter_mut().zip(tr.iter_mut()).enumerate() {
        let pe = if let Some(pm_buf) = pm {
            let x = p + pm_buf[j] as f64 * RAD_TO_SAMPLES;
            x - (x * (1.0 / N)).floor() * N
        } else {
            p
        };
        let mut s = eval_ext_phase_and_tap::<HERMITE>(fa, fb, MORPH, m, pe, &warps, &ext, remap_lut);
        if MORPH {
            m += dm;
        }
        s = apply_ext_amp(ext[0], k[0], st, 0, s);
        s = apply_ext_amp(ext[1], k[1], st, 1, s);
        *l += s * gl;
        *r += s * gr;
        if MONO {
            tm[j] += s * gm;
        }
        p += inc;
        inc += dinc;
        p -= (p * (1.0 / N)).floor() * N;
    }
    *phase = p;
}

/// Per-block inputs shared by every unison lane.
struct LaneParams<'a> {
    fa: FrameRef<'a>,
    fb: FrameRef<'a>,
    base_inc: f64,
    /// Per-sample change of `base_inc` (linear pitch ramp across the block).
    dbase: f64,
    m0: f32,
    dm: f32,
    hermite: bool,
    morph: bool,
    pm: Option<&'a [f32]>,
    /// Phase-warp slots, prepared once per block.
    warps: [PreparedWarp; 2],
    /// Extended warp modes of both slots, prepared once per block.
    ext: [PreparedExt; 2],
    /// Sample rate in Hz (filter coefficients of the extended modes).
    sr: f32,
    remap_lut: &'a [f32; REMAP_POINTS],
}

/// Add all lanes of `lanes` into `tl`/`tr` (and the mono modulator sum into `tm`, if given). The
/// kernel is chosen once per block.
fn render_lanes(
    lanes: &Lanes,
    phases: &mut [f64; MAX_UNISON],
    lane_st: &mut [LaneState; MAX_UNISON],
    p: &LaneParams,
    tl: &mut [f32],
    tr: &mut [f32],
    mut tm: Option<&mut [f32]>,
) {
    let (fa, fb, m0, dm, gm) = (p.fa, p.fb, p.m0, p.dm, lanes.gm);
    let n = lanes.count;
    let warped = p.warps[0].is_active() || p.warps[1].is_active();
    let ext_on = p.ext[0].is_active() || p.ext[1].is_active();
    // Lane frequency per unit of base increment (table samples per sample -> Hz), for the filters.
    let hz_per_inc = p.sr as f64 / FRAME_SIZE as f64;
    let mid_inc = p.base_inc + p.dbase * 0.5 * tl.len() as f64;
    for ((((ph, ratio), gl), gr), ls) in phases[..n]
        .iter_mut()
        .zip(&lanes.ratio[..n])
        .zip(&lanes.gl[..n])
        .zip(&lanes.gr[..n])
        .zip(lane_st[..n].iter_mut())
    {
        let inc = p.base_inc * *ratio as f64;
        let di = p.dbase * *ratio as f64;
        let (gl, gr) = (*gl, *gr);
        let tm = tm.as_deref_mut();
        if ext_on {
            let lane_hz = (mid_inc * *ratio as f64 * hz_per_inc) as f32;
            let k = p.ext.map(|e| match e.amp_kind() {
                ExtAmp::LowPass | ExtAmp::HighPass => e.filter_coef(lane_hz, p.sr),
                _ => 0.0,
            });
            macro_rules! ek {
                ($h:literal, $m:literal, $mono:literal, $tm:expr) => {
                    render_lane_warped_ext::<$h, $m, $mono>(
                        fa,
                        fb,
                        ph,
                        inc,
                        di,
                        m0,
                        dm,
                        gl,
                        gr,
                        gm,
                        p.pm,
                        p.warps,
                        p.ext,
                        k,
                        p.remap_lut,
                        ls,
                        tl,
                        tr,
                        $tm,
                    )
                };
            }
            macro_rules! edispatch {
                ($mono:literal, $tm:expr) => {
                    match (p.hermite, p.morph) {
                        (true, true) => ek!(true, true, $mono, $tm),
                        (true, false) => ek!(true, false, $mono, $tm),
                        (false, true) => ek!(false, true, $mono, $tm),
                        (false, false) => ek!(false, false, $mono, $tm),
                    }
                };
            }
            match tm {
                Some(tm) => edispatch!(true, tm),
                None => edispatch!(false, &mut []),
            }
            continue;
        }
        if warped {
            macro_rules! wk {
                ($h:literal, $m:literal, $mono:literal, $tm:expr) => {
                    render_lane_warped::<$h, $m, $mono>(
                        fa,
                        fb,
                        ph,
                        inc,
                        di,
                        m0,
                        dm,
                        gl,
                        gr,
                        gm,
                        p.pm,
                        p.warps,
                        p.remap_lut,
                        tl,
                        tr,
                        $tm,
                    )
                };
            }
            macro_rules! wdispatch {
                ($mono:literal, $tm:expr) => {
                    match (p.hermite, p.morph) {
                        (true, true) => wk!(true, true, $mono, $tm),
                        (true, false) => wk!(true, false, $mono, $tm),
                        (false, true) => wk!(false, true, $mono, $tm),
                        (false, false) => wk!(false, false, $mono, $tm),
                    }
                };
            }
            match tm {
                Some(tm) => wdispatch!(true, tm),
                None => wdispatch!(false, &mut []),
            }
            continue;
        }
        macro_rules! simd {
            ($h:literal, $m:literal, $mono:literal, $tm:expr) => {
                if p.dbase == 0.0 {
                    render_lane_simd::<$h, $m, false, $mono>(fa, fb, ph, inc, di, m0, dm, gl, gr, gm, tl, tr, $tm)
                } else {
                    render_lane_simd::<$h, $m, true, $mono>(fa, fb, ph, inc, di, m0, dm, gl, gr, gm, tl, tr, $tm)
                }
            };
        }
        macro_rules! kernels {
            ($mono:literal, $tm:expr) => {
                match (p.pm, p.hermite, p.morph) {
                    (Some(pm), true, _) => {
                        render_lane_pm::<true, $mono>(fa, fb, ph, inc, di, m0, dm, gl, gr, gm, pm, tl, tr, $tm)
                    }
                    (Some(pm), false, _) => {
                        render_lane_pm::<false, $mono>(fa, fb, ph, inc, di, m0, dm, gl, gr, gm, pm, tl, tr, $tm)
                    }
                    (None, true, true) => simd!(true, true, $mono, $tm),
                    (None, true, false) => simd!(true, false, $mono, $tm),
                    (None, false, true) => simd!(false, true, $mono, $tm),
                    (None, false, false) => simd!(false, false, $mono, $tm),
                }
            };
        }
        match tm {
            Some(tm) => kernels!(true, tm),
            None => kernels!(false, &mut []),
        }
    }
}

/// Apply a voice's random lane detune ([`UnisonMode::Random`]) and lane drift to `lanes`.
fn personalise(lanes: &mut Lanes, v: &WtVoice, extra: &UnisonSettings, detune_cents: f32) {
    let n = lanes.count;
    let random = extra.mode == UnisonMode::Random;
    let wander = extra.drift.clamp(0.0, 1.0) * LANE_DRIFT_CENTS;
    lanes.max_ratio = 1.0;
    for u in 0..n {
        let drift_cents = v.drift.val[u] * wander;
        lanes.ratio[u] = if random && n > 1 {
            let stack = extra.stack.semitones(u, n);
            fast_exp2((v.rand[u] * detune_cents + drift_cents) / 1200.0 + stack / 12.0)
        } else {
            lanes.ratio[u] * fast_exp2(drift_cents / 1200.0)
        };
        lanes.max_ratio = lanes.max_ratio.max(lanes.ratio[u]);
    }
}

/// What a control block of one voice renders: the frame pair and mipmap level at its end, and
/// the old setup to crossfade from when unison count, level or frame pair changed.
#[derive(Clone, Copy)]
struct Plan {
    level: usize,
    i1: usize,
    /// Morph start, morph change per sample, morphing at all (new setup).
    morph: (f32, f32, bool),
    xfade: bool,
    old_level: usize,
    i0: usize,
    old_morph: (f32, f32, bool),
    old_lanes: Lanes,
    /// The lanes of this voice differ from the shared ones (random / drifting detune): they are
    /// in `WavetableEngine::voice_lanes`.
    personal: bool,
    base_inc: f64,
    dbase: f64,
    hermite: bool,
}

impl WavetableEngine {
    /// Plan the next `n`-sample block of `voice` (updates the voice's level / unison memory).
    fn plan(&mut self, voice: usize, mf: &ModFrame, n: usize) -> Plan {
        let extra = self.unison_settings;
        self.lanes.update(mf.unison, mf.detune_cents, mf.width, mf.pan, extra);
        let pw = self.effective_phase_warps(voice);
        let warp_scale = effective_freq_scale(pw[0], pw[1]);
        // Random mode and lane drift make the lanes differ per voice; otherwise the shared lanes
        // are used untouched (bit-identical to before, no extra work).
        let per_voice = extra.mode == UnisonMode::Random || extra.drift > 0.0;
        if per_voice {
            if extra.drift > 0.0 {
                self.voices[voice].drift.advance(n, self.sample_rate);
            }
            self.voice_lanes = self.lanes;
            personalise(&mut self.voice_lanes, &self.voices[voice], &extra, mf.detune_cents);
        }
        let lanes = if per_voice { &self.voice_lanes } else { &self.lanes };
        let table = self.warp.base();
        let sr = self.sample_rate;
        let f0 = mf.freq_hz[0].clamp(0.0, 0.45 * sr);
        let f1 = mf.freq_hz[1].clamp(0.0, 0.45 * sr);

        // Frame pairs at block start (i0) and end (i1), each with its morph ramp. Within one pair
        // the morph ramps exactly; when the position leaves the pair during the block (fast sweeps,
        // slide), the block crossfades from the start pair to the end pair, so the position is
        // exact at both block edges and never stalls or jumps.
        let nf = table.num_frames();
        let last = (nf - 1) as f32;
        let fpos0 = mf.position[0].clamp(0.0, 1.0) * last;
        let fpos1 = mf.position[1].clamp(0.0, 1.0) * last;
        let i0 = (fpos0 as usize).min(nf.saturating_sub(2));
        let i1 = (fpos1 as usize).min(nf.saturating_sub(2));
        let morph_ramp = |i: usize| {
            let m0 = (fpos0 - i as f32).clamp(0.0, 1.0);
            let m1 = (fpos1 - i as f32).clamp(0.0, 1.0);
            (m0, (m1 - m0) / n as f32, nf > 1 && !(m0 == 0.0 && m1 == 0.0))
        };
        let v = &mut self.voices[voice];
        // FM/PM and phase warps raise the instantaneous frequency: pick the band limit from its peak.
        let level = choose_level(f0.max(f1) * lanes.max_ratio * warp_scale + mf.fm_hz.max(0.0), sr, v.level);
        let old_count = v.count as usize;
        let old_level = v.level;
        v.count = lanes.count as u8;
        v.level = level as u8;
        let count_changed = old_count != 0 && old_count != lanes.count;
        let level_changed = old_level != NO_LEVEL && old_level as usize != level;
        // Clear newly added unison lanes so stale hold/filter state never leaks in.
        if old_count > 0 && lanes.count > old_count {
            v.lane_st[old_count..lanes.count].fill(LaneState::default());
        }
        let ext_amps = [PreparedExt::new(pw[0]).amp_kind(), PreparedExt::new(pw[1]).amp_kind()];
        for (slot, &amp) in ext_amps.iter().enumerate() {
            if amp != v.last_amp[slot] {
                for ls in v.lane_st.iter_mut() {
                    ls.primed[slot] = false;
                    ls.lp[slot] = 0.0;
                    ls.left[slot] = 0;
                }
                v.last_amp[slot] = amp;
            }
        }
        let to_inc = FRAME_SIZE as f64 / sr as f64;
        let base_inc = f0 as f64 * to_inc;
        Plan {
            level,
            i1,
            morph: morph_ramp(i1),
            xfade: count_changed || level_changed || i0 != i1,
            old_level: if level_changed { old_level as usize } else { level },
            i0,
            old_morph: morph_ramp(i0),
            old_lanes: if count_changed {
                let mut old = Lanes::with(old_count as u8, mf.detune_cents, mf.width, mf.pan, extra);
                if per_voice {
                    personalise(&mut old, &self.voices[voice], &extra, mf.detune_cents);
                }
                old
            } else {
                *lanes
            },
            personal: per_voice,
            base_inc,
            dbase: (f1 as f64 * to_inc - base_inc) / n as f64,
            hermite: mf.interp == InterpMode::Hermite,
        }
    }

    /// Start rendering `n` (≤ 32) samples of `voice` one sample at a time (the interleaved FM
    /// path, where each sample's phase modulation depends on other oscillators' last output).
    /// Call [`step`](Self::step) `n` times, then [`end_steps`](Self::end_steps).
    pub fn begin_steps(&mut self, voice: usize, mf: &ModFrame, n: usize) -> WtSteps {
        debug_assert!(voice < MAX_VOICES);
        let voice = voice.min(MAX_VOICES - 1);
        let n = n.clamp(1, CONTROL_BLOCK);
        let p = self.plan(voice, mf, n);
        let amt = (self.warp_amt[1] + self.voice_warp_mod[voice][1]).clamp(-1.0, 1.0);
        let (warp_step, _) = self.warp.resolve_indices(amt);
        let phase = self.voices[voice].phase;
        let lane_st = self.voices[voice].lane_st;
        let pw = self.effective_phase_warps(voice);
        let warps = [PreparedWarp::new(pw[0]), PreparedWarp::new(pw[1])];
        let ext = [PreparedExt::new(pw[0]), PreparedExt::new(pw[1])];
        let warped = warps[0].is_active() || warps[1].is_active();
        let ext_on = ext[0].is_active() || ext[1].is_active();
        let sr = self.sample_rate;
        let hz_per_inc = sr as f64 / FRAME_SIZE as f64;
        let mid_inc = p.base_inc + p.dbase * 0.5 * n as f64;
        let lane_ks = |lanes: &Lanes| {
            let mut ks = [[0.0f32; 2]; MAX_UNISON];
            if ext_on {
                for (k_slot, &ratio) in ks[..lanes.count].iter_mut().zip(&lanes.ratio[..lanes.count]) {
                    let lane_hz = (mid_inc * ratio as f64 * hz_per_inc) as f32;
                    *k_slot = ext.map(|e| match e.amp_kind() {
                        ExtAmp::LowPass | ExtAmp::HighPass => e.filter_coef(lane_hz, sr),
                        _ => 0.0,
                    });
                }
            }
            ks
        };
        let table = self.warp.table_at(warp_step);
        let setup = |level: usize, frame: usize, m: (f32, f32, bool), lanes: Lanes| StepSetup {
            fa: table.frame_id(level, frame),
            fb: table.frame_id(level, frame + 1),
            m0: m.0,
            dm: m.1,
            morph: m.2,
            k: lane_ks(&lanes),
            lanes,
            phase,
            lane_st,
        };
        WtSteps {
            voice,
            warp_step,
            new: setup(p.level, p.i1, p.morph, if p.personal { self.voice_lanes } else { self.lanes }),
            old: setup(p.old_level, p.i0, p.old_morph, p.old_lanes),
            xfade: p.xfade,
            xstep: 1.0 / n as f32,
            warps,
            ext,
            step_fn: pick_step(p.hermite, warped, ext_on),
            sync_fn: pick_sync(p.hermite, warped, ext_on),
            base_inc: p.base_inc,
            dbase: p.dbase,
            g0: mf.level[0],
            dg: (mf.level[1] - mf.level[0]) / n as f32,
            j: 0,
        }
    }

    /// Render the next sample: `pm` is the phase offset in radians. Returns left and right
    /// (with level and pan) and the mono modulator signal (before level).
    #[inline]
    pub fn step(&self, st: &mut WtSteps, pm: f32) -> [f32; 3] {
        let j = st.j as f32;
        let inc = st.base_inc + st.dbase * st.j as f64;
        let pm = pm as f64 * (FRAME_SIZE as f64 / std::f64::consts::TAU);
        let frames = self.warp.table_at(st.warp_step).samples();
        let (warps, ext, lut) = (&st.warps, &st.ext, &self.remap_lut);
        let step_fn = st.step_fn;
        let sample = |s: &mut StepSetup| step_fn(frames, s, j, inc, pm, warps, ext, lut);
        let [mut l, mut r, mut m] = sample(&mut st.new);
        if st.xfade {
            let [ol, or, om] = sample(&mut st.old);
            let x = (j + 1.0) * st.xstep;
            l = ol + (l - ol) * x;
            r = or + (r - or) * x;
            m = om + (m - om) * x;
        }
        let g = st.g0 + st.dg * j;
        st.j += 1;
        [l * g, r * g, m]
    }

    /// Hard sync after the sample just rendered by [`step`](Self::step): the master wrapped `t`
    /// (0..1] samples after it. Every lane restarts at phase 0 at that instant (`pm` = phase
    /// offset in radians). Returns the jump (new − old waveform at the reset) left / right with
    /// level and pan, and mono before level, for the caller's band-limiting (PolyBLEP).
    pub fn sync_reset(&self, st: &mut WtSteps, t: f32, pm: f32) -> [f32; 3] {
        let j = st.j.saturating_sub(1);
        let jf = j as f32;
        let inc = st.base_inc + st.dbase * j as f64;
        let pm = pm as f64 * (FRAME_SIZE as f64 / std::f64::consts::TAU);
        let frames = self.warp.table_at(st.warp_step).samples();
        let (warps, ext, lut) = (&st.warps, &st.ext, &self.remap_lut);
        let sync_fn = st.sync_fn;
        let reset = |s: &mut StepSetup| sync_fn(frames, s, jf, inc, pm, t, warps, ext, lut);
        let [mut l, mut r, mut m] = reset(&mut st.new);
        if st.xfade {
            let [ol, or, om] = reset(&mut st.old);
            let x = (jf + 1.0) * st.xstep;
            l = ol + (l - ol) * x;
            r = or + (r - or) * x;
            m = om + (m - om) * x;
        }
        let g = st.g0 + st.dg * jf;
        [l * g, r * g, m]
    }

    /// Snapshot of `voice`'s state, to render a block twice (e.g. a crossfade between two
    /// rendering paths) and restore it in between.
    pub fn voice_state(&self, voice: usize) -> WtVoice {
        self.voices[voice.min(MAX_VOICES - 1)]
    }

    /// Restore a snapshot taken with [`voice_state`](Self::voice_state).
    pub fn set_voice_state(&mut self, voice: usize, state: WtVoice) {
        self.voices[voice.min(MAX_VOICES - 1)] = state;
    }

    /// Finish a stepped block: the voice keeps the phases and per-lane filter/hold states of the new setup.
    pub fn end_steps(&mut self, st: &WtSteps) {
        let v = &mut self.voices[st.voice];
        v.phase = st.new.phase;
        v.lane_st = st.new.lane_st;
        if self.unison_settings.phase_mem {
            self.mem_phase = self.voices[st.voice].phase[0];
        }
    }
}

/// One setup of a stepped block: frame pair, morph ramp, unison lanes, phases, and ext lane state.
#[derive(Clone, Copy)]
struct StepSetup {
    /// Indices into the table's frames of the pair (see [`Wavetable::frame_index`]).
    fa: FrameId,
    fb: FrameId,
    m0: f32,
    dm: f32,
    morph: bool,
    k: [[f32; 2]; MAX_UNISON],
    lanes: Lanes,
    phase: [f64; MAX_UNISON],
    lane_st: [LaneState; MAX_UNISON],
}

/// Per-sample rendering state of one voice for one control block (see
/// [`WavetableEngine::begin_steps`]).
#[derive(Clone, Copy)]
pub struct WtSteps {
    voice: usize,
    warp_step: usize,
    new: StepSetup,
    old: StepSetup,
    xfade: bool,
    xstep: f32,
    /// Phase-warp slots of this block (same as the block kernel's), used by the warp kernel.
    warps: [PreparedWarp; 2],
    /// Extended warp slots of this block (same as the block kernel's), used by `K_EXT`.
    ext: [PreparedExt; 2],
    /// Per-sample kernels, chosen once per block in `begin_steps` (interpolation x kernel).
    step_fn: StepFn,
    sync_fn: SyncFn,
    base_inc: f64,
    dbase: f64,
    g0: f32,
    dg: f32,
    j: usize,
}

impl WtSteps {
    /// Advance every phase by `radians` (offset continuity when the modulation mode changes).
    pub fn shift_phase(&mut self, radians: f64) {
        let d = radians * (FRAME_SIZE as f64 / std::f64::consts::TAU);
        for s in [&mut self.new, &mut self.old] {
            for p in s.phase.iter_mut() {
                *p = wrap_phase(*p + d);
            }
        }
    }
}

/// Stepped-kernel variants (const generic `KERNEL`): how the wrapped phase maps to a table
/// position and post-tap stages. Chosen once per block via [`pick_step`] / [`pick_sync`].
const K_PLAIN: u8 = 0;
/// Phase goes through the legacy phase-warp slots first.
const K_WARP: u8 = 1;
/// Extended phase-warp stages (phase + amp/per-lane filter) run alongside legacy slots.
const K_EXT: u8 = 2;

type StepFn =
    fn(&[f32], &mut StepSetup, f32, f64, f64, &[PreparedWarp; 2], &[PreparedExt; 2], &[f32; REMAP_POINTS]) -> [f32; 3];
type SyncFn = fn(
    &[f32],
    &mut StepSetup,
    f32,
    f64,
    f64,
    f32,
    &[PreparedWarp; 2],
    &[PreparedExt; 2],
    &[f32; REMAP_POINTS],
) -> [f32; 3];

fn pick_step(hermite: bool, warped: bool, ext_on: bool) -> StepFn {
    match (hermite, ext_on, warped) {
        (true, true, _) => step_setup::<true, K_EXT>,
        (false, true, _) => step_setup::<false, K_EXT>,
        (true, false, false) => step_setup::<true, K_PLAIN>,
        (false, false, false) => step_setup::<false, K_PLAIN>,
        (true, false, true) => step_setup::<true, K_WARP>,
        (false, false, true) => step_setup::<false, K_WARP>,
    }
}

fn pick_sync(hermite: bool, warped: bool, ext_on: bool) -> SyncFn {
    match (hermite, ext_on, warped) {
        (true, true, _) => sync_setup::<true, K_EXT>,
        (false, true, _) => sync_setup::<false, K_EXT>,
        (true, false, false) => sync_setup::<true, K_PLAIN>,
        (false, false, false) => sync_setup::<false, K_PLAIN>,
        (true, false, true) => sync_setup::<true, K_WARP>,
        (false, false, true) => sync_setup::<false, K_WARP>,
    }
}

/// Waveform of setup `s` at table phase `p` (table samples) and morph `m`.
#[inline(always)]
fn sample_at<const HERMITE: bool, const KERNEL: u8>(
    frames: &[f32],
    s: &StepSetup,
    p: f64,
    m: f32,
    warps: &[PreparedWarp; 2],
    ext: &[PreparedExt; 2],
    lut: &[f32; REMAP_POINTS],
) -> f32 {
    let (fa, fb) = (FrameRef::new(frames, s.fa), FrameRef::new(frames, s.fb));
    let pe = wrap_phase(p);
    if KERNEL == K_EXT {
        let mut x = eval_ext_phase_and_tap::<HERMITE>(fa, fb, s.morph, m, pe, warps, ext, lut);
        x = ext[0].amp_pure(x);
        return ext[1].amp_pure(x);
    }
    let (i, t, sign) = tap_pos::<KERNEL>(fa, pe, warps, lut);
    let tap = |f: FrameRef| {
        if HERMITE {
            {
                let [a, b, c, d] = f.taps(i);
                hermite(a, b, c, d, t)
            }
        } else {
            f[i + 1] + (f[i + 2] - f[i + 1]) * t
        }
    };
    let a = tap(fa);
    let x = if s.morph { a + (tap(fb) - a) * m } else { a };
    x * sign
}

/// Table position of wrapped phase `pe` (table samples): integer index, fraction and amplitude
/// sign. With `K_WARP` the phase goes through the phase-warp slots exactly as in
/// `render_lane_warped`; without it the sign is 1 and the position is the plain phase.
#[inline(always)]
fn tap_pos<const KERNEL: u8>(
    fa: FrameRef,
    pe: f64,
    warps: &[PreparedWarp; 2],
    lut: &[f32; REMAP_POINTS],
) -> (usize, f32, f32) {
    if KERNEL == K_WARP {
        const INV_N: f32 = 1.0 / FRAME_SIZE as f32;
        let u = (pe as f32 * INV_N).clamp(0.0, 0.999_999);
        let (wu, sign) = apply_phase_warp(u, *warps, lut);
        let (i, t) = fa.locate_unit(wu);
        (i, t, sign)
    } else {
        let (i, t) = fa.locate(pe);
        (i, t, 1.0)
    }
}

/// Hard-sync reset of every lane of `s` (see [`WavetableEngine::sync_reset`]): the phases were
/// already advanced past sample `j`; the reset happened `t` samples after it. Returns the
/// jumps (left, right, mono) before level.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn sync_setup<const HERMITE: bool, const KERNEL: u8>(
    frames: &[f32],
    s: &mut StepSetup,
    j: f32,
    inc: f64,
    pm: f64,
    t: f32,
    warps: &[PreparedWarp; 2],
    ext: &[PreparedExt; 2],
    lut: &[f32; REMAP_POINTS],
) -> [f32; 3] {
    let m = s.m0 + s.dm * (j + t);
    let lanes = s.lanes;
    let n = lanes.count;
    let (mut l, mut r, mut mono) = (0.0f32, 0.0f32, 0.0f32);
    let after = 1.0 - t as f64;
    for u in 0..n {
        let li = inc * lanes.ratio[u] as f64;
        // Phase at the reset instant without sync, and the restarted phase one sample later.
        let old = s.phase[u] - after * li;
        let jump = sample_at::<HERMITE, KERNEL>(frames, s, pm, m, warps, ext, lut)
            - sample_at::<HERMITE, KERNEL>(frames, s, old + pm, m, warps, ext, lut);
        s.phase[u] = wrap_phase(after * li);
        l += jump * lanes.gl[u];
        r += jump * lanes.gr[u];
        mono += jump;
    }
    [l, r, mono * lanes.gm]
}

#[inline(always)]
fn wrap_phase(x: f64) -> f64 {
    const N: f64 = FRAME_SIZE as f64;
    x - (x * (1.0 / N)).floor() * N
}

/// One sample of all lanes of `s`; advances their phases by `inc` (table samples, before the
/// lane's detune ratio). `pm` in table samples.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn step_setup<const HERMITE: bool, const KERNEL: u8>(
    frames: &[f32],
    s: &mut StepSetup,
    j: f32,
    inc: f64,
    pm: f64,
    warps: &[PreparedWarp; 2],
    ext: &[PreparedExt; 2],
    lut: &[f32; REMAP_POINTS],
) -> [f32; 3] {
    let (fa, fb) = (FrameRef::new(frames, s.fa), FrameRef::new(frames, s.fb));
    let m = s.m0 + s.dm * j;
    let lanes = &s.lanes;
    let n = lanes.count;
    let (mut l, mut r, mut mono) = (0.0f32, 0.0f32, 0.0f32);
    if KERNEL == K_EXT {
        for u in 0..n {
            let pe = wrap_phase(s.phase[u] + pm);
            let mut x = eval_ext_phase_and_tap::<HERMITE>(fa, fb, s.morph, m, pe, warps, ext, lut);
            let k = s.k[u];
            let ls = &mut s.lane_st[u];
            x = apply_ext_amp(ext[0], k[0], ls, 0, x);
            x = apply_ext_amp(ext[1], k[1], ls, 1, x);
            l += x * lanes.gl[u];
            r += x * lanes.gr[u];
            mono += x;
            s.phase[u] = wrap_phase(s.phase[u] + inc * lanes.ratio[u] as f64);
        }
        return [l, r, mono * lanes.gm];
    }
    if KERNEL == K_WARP {
        const INV_N: f32 = 1.0 / FRAME_SIZE as f32;
        let mut wu = [0.0f32; MAX_UNISON];
        let mut sg = [1.0f32; MAX_UNISON];
        for (u, ph) in wu[..n].iter_mut().zip(&s.phase[..n]) {
            *u = (wrap_phase(*ph + pm) as f32 * INV_N).clamp(0.0, 0.999_999);
        }
        for w in warps {
            apply_block(*w, &mut wu[..n], &mut sg[..n], lut);
        }
        for u in 0..n {
            let (i, t) = fa.locate_unit(wu[u]);
            let tap = |f: FrameRef| {
                if HERMITE {
                    {
                        let [a, b, c, d] = f.taps(i);
                        hermite(a, b, c, d, t)
                    }
                } else {
                    f[i + 1] + (f[i + 2] - f[i + 1]) * t
                }
            };
            let a = tap(fa);
            let x = if s.morph { a + (tap(fb) - a) * m } else { a } * sg[u];
            l += x * lanes.gl[u];
            r += x * lanes.gr[u];
            mono += x;
            s.phase[u] = wrap_phase(s.phase[u] + inc * lanes.ratio[u] as f64);
        }
        return [l, r, mono * lanes.gm];
    }
    for (((ph, ratio), gl), gr) in
        s.phase[..n].iter_mut().zip(&lanes.ratio[..n]).zip(&lanes.gl[..n]).zip(&lanes.gr[..n])
    {
        let pe = wrap_phase(*ph + pm);
        let (i, t, sign) = tap_pos::<KERNEL>(fa, pe, warps, lut);
        let tap = |f: FrameRef| {
            if HERMITE {
                {
                    let [a, b, c, d] = f.taps(i);
                    hermite(a, b, c, d, t)
                }
            } else {
                f[i + 1] + (f[i + 2] - f[i + 1]) * t
            }
        };
        let a = tap(fa);
        let x = if s.morph { a + (tap(fb) - a) * m } else { a } * sign;
        l += x * gl;
        r += x * gr;
        mono += x;
        *ph = wrap_phase(*ph + inc * *ratio as f64);
    }
    [l, r, mono * lanes.gm]
}

impl Engine for WavetableEngine {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
    }

    fn note_on(&mut self, voice: usize, _note: u8, _velocity: f32, seed: u32) {
        let Some(v) = self.voices.get_mut(voice) else { return };
        // Lane 0 starts at the start phase (defined attack); other lanes add random offsets scaled by
        // rand_phase. Phase 0 keeps the exact previous values (start = 0.0, no wrap).
        let mut rng = XorShift32::new(seed);
        let spread = self.unison_settings.rand_phase.clamp(0.0, 1.0) as f64;
        let size = FRAME_SIZE as f64;
        let start = self.unison_settings.start_phase.clamp(0.0, 1.0) as f64 * size;
        let start = if start >= size { 0.0 } else { start };
        let start = if self.unison_settings.phase_mem { self.mem_phase.clamp(0.0, size - 1e-6) } else { start };
        v.phase[0] = start;
        for p in v.phase.iter_mut().skip(1) {
            let ph = start + rng.next_unipolar() as f64 * spread * size;
            *p = if ph >= size { ph - size } else { ph };
        }
        // Drawn after the phases so those keep their previous values.
        for r in v.rand.iter_mut() {
            *r = rng.next_bipolar();
        }
        v.drift = LaneDrift::new(rng.next_u32());
        v.lane_st = [LaneState::default(); MAX_UNISON];
        v.last_amp = [ExtAmp::None; 2];
        v.count = 0;
        v.level = NO_LEVEL;
    }

    fn note_off(&mut self, _voice: usize) {}

    fn process(
        &mut self,
        voice: usize,
        out: [&mut [f32]; 2],
        mf: &ModFrame,
        pm: Option<&[f32]>,
        mono: Option<&mut [f32]>,
    ) {
        let [out_l, out_r] = out;
        let mut n = out_l.len().min(out_r.len()).min(CONTROL_BLOCK);
        if let Some(pm) = pm {
            n = n.min(pm.len());
        }
        if n == 0 || voice >= MAX_VOICES {
            return;
        }
        let plan = self.plan(voice, mf, n);
        let amt0 = (self.warp_amt[0] + self.voice_warp_mod[voice][0]).clamp(-1.0, 1.0);
        let amt1 = (self.warp_amt[1] + self.voice_warp_mod[voice][1]).clamp(-1.0, 1.0);
        let (lo_idx, hi_opt) = self.warp.resolve_indices(amt1);
        let pw = self.effective_phase_warps(voice);
        let remap_lut = &self.remap_lut;
        let lanes = if plan.personal { &self.voice_lanes } else { &self.lanes };
        let table = self.warp.table_at(lo_idx);
        let table_hi = hi_opt.map(|(hi_idx, frac1)| {
            let s0 = amount_to_step_f(amt0);
            let frac0 = (s0 - lo_idx as f32).clamp(0.0, 1.0);
            (self.warp.table_at(hi_idx), frac0, frac1)
        });
        let v = &mut self.voices[voice];
        let mut tl = [0.0f32; CONTROL_BLOCK];
        let mut tr = [0.0f32; CONTROL_BLOCK];
        let mut tm = [0.0f32; CONTROL_BLOCK];
        let (tl, tr) = (&mut tl[..n], &mut tr[..n]);
        let want_mono = mono.is_some();
        let tm = &mut tm[..if want_mono { n } else { 0 }];
        let (m0, dm, morph) = plan.morph;
        let pm_slice = pm.map(|x| &x[..n.min(x.len())]);
        let render_with_table = |tab: &Wavetable,
                                 phase: &mut [f64; MAX_UNISON],
                                 lane_st: &mut [LaneState; MAX_UNISON],
                                 dst_l: &mut [f32],
                                 dst_r: &mut [f32],
                                 dst_m: &mut [f32]| {
            let p = LaneParams {
                fa: tab.frame(plan.level, plan.i1),
                fb: tab.frame(plan.level, plan.i1 + 1),
                base_inc: plan.base_inc,
                dbase: plan.dbase,
                m0,
                dm,
                hermite: plan.hermite,
                morph,
                pm: pm_slice,
                warps: [PreparedWarp::new(pw[0]), PreparedWarp::new(pw[1])],
                ext: [PreparedExt::new(pw[0]), PreparedExt::new(pw[1])],
                sr: self.sample_rate,
                remap_lut,
            };
            if plan.xfade {
                // Unison count, mipmap level or frame pair changed: render the old setup
                // (block-start pair) and the new one from the same phases and crossfade over this
                // block, so neither adding/removing lanes, a band-limit switch during a pitch
                // glide nor a fast position sweep ever clicks.
                let old = plan.old_lanes;
                let (om0, odm, omorph) = plan.old_morph;
                let po = LaneParams {
                    fa: tab.frame(plan.old_level, plan.i0),
                    fb: tab.frame(plan.old_level, plan.i0 + 1),
                    m0: om0,
                    dm: odm,
                    morph: omorph,
                    ..p
                };
                let saved = *phase;
                let mut ol = [0.0f32; CONTROL_BLOCK];
                let mut or = [0.0f32; CONTROL_BLOCK];
                let mut om = [0.0f32; CONTROL_BLOCK];
                let (ol, or) = (&mut ol[..n], &mut or[..n]);
                let om = &mut om[..dst_m.len()];
                let mut old_st = *lane_st;
                render_lanes(&old, phase, &mut old_st, &po, ol, or, want_mono.then_some(&mut *om));
                *phase = saved;
                render_lanes(lanes, phase, lane_st, &p, dst_l, dst_r, want_mono.then_some(&mut *dst_m));
                let step = 1.0 / n as f32;
                let mut x = 0.0f32;
                for ((l, r), (a, b)) in dst_l.iter_mut().zip(dst_r.iter_mut()).zip(ol.iter().zip(or.iter())) {
                    x += step;
                    *l = *a + (*l - *a) * x;
                    *r = *b + (*r - *b) * x;
                }
                let mut x = 0.0f32;
                for (m, a) in dst_m.iter_mut().zip(om.iter()) {
                    x += step;
                    *m = *a + (*m - *a) * x;
                }
            } else {
                render_lanes(lanes, phase, lane_st, &p, dst_l, dst_r, want_mono.then_some(&mut *dst_m));
            }
        };

        if let Some((tab_hi, frac0, frac1)) = table_hi {
            let saved = (v.phase, v.lane_st);
            render_with_table(table, &mut v.phase, &mut v.lane_st, tl, tr, tm);
            (v.phase, v.lane_st) = saved;
            let mut hl = [0.0f32; CONTROL_BLOCK];
            let mut hr = [0.0f32; CONTROL_BLOCK];
            let mut hm = [0.0f32; CONTROL_BLOCK];
            let (hl, hr) = (&mut hl[..n], &mut hr[..n]);
            let hm = &mut hm[..tm.len()];
            render_with_table(tab_hi, &mut v.phase, &mut v.lane_st, hl, hr, hm);
            let df = (frac1 - frac0) / n as f32;
            let mut f = frac0;
            for ((l, r), (a, b)) in tl.iter_mut().zip(tr.iter_mut()).zip(hl.iter().zip(hr.iter())) {
                *l += (*a - *l) * f;
                *r += (*b - *r) * f;
                f += df;
            }
            let mut f = frac0;
            for (m, a) in tm.iter_mut().zip(hm.iter()) {
                *m += (*a - *m) * f;
                f += df;
            }
        } else {
            render_with_table(table, &mut v.phase, &mut v.lane_st, tl, tr, tm);
        }
        if let Some(mo) = mono {
            let k = n.min(mo.len());
            mo[..k].copy_from_slice(&tm[..k]);
        }

        // Output level ramp.
        let g0 = mf.level[0];
        let dg = (mf.level[1] - g0) / n as f32;
        let mut g = g0;
        for ((ol, or), (l, r)) in out_l[..n].iter_mut().zip(out_r[..n].iter_mut()).zip(tl.iter().zip(tr.iter())) {
            *ol += l * g;
            *or += r * g;
            g += dg;
        }
        if self.unison_settings.phase_mem {
            self.mem_phase = self.voices[voice].phase[0];
        }
    }

    fn shift_phase(&mut self, voice: usize, radians: f64) {
        const N: f64 = FRAME_SIZE as f64;
        let Some(v) = self.voices.get_mut(voice) else { return };
        let d = radians * (N / std::f64::consts::TAU);
        for p in v.phase.iter_mut() {
            let x = *p + d;
            *p = x - (x * (1.0 / N)).floor() * N;
        }
    }

    fn reset(&mut self) {
        self.voices = [WtVoice::default(); MAX_VOICES];
        self.voice_warp_mod = [[0.0; 2]; MAX_VOICES];
        self.voice_pw_mod = [[0.0; 2]; MAX_VOICES];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use schachtel_dsp::phase_warp::PhaseWarpMode;
    use schachtel_dsp::wavetable::basic_shapes;

    fn mf(freq: f32, pos: [f32; 2]) -> ModFrame {
        ModFrame {
            freq_hz: [freq, freq],
            level: [1.0, 1.0],
            pan: 0.0,
            position: pos,
            unison: 1,
            detune_cents: 0.0,
            width: 0.0,
            interp: InterpMode::Hermite,
            fm_hz: 0.0,
        }
    }

    fn render(e: &mut WavetableEngine, m: &ModFrame, blocks: usize, pm: bool) -> Vec<f32> {
        let mut outl = vec![];
        let zeros = [0.0f32; CONTROL_BLOCK];
        for _ in 0..blocks {
            let mut l = [0.0f32; CONTROL_BLOCK];
            let mut r = [0.0f32; CONTROL_BLOCK];
            e.process(0, [&mut l, &mut r], m, if pm { Some(&zeros) } else { None }, None);
            outl.extend_from_slice(&l);
        }
        outl
    }

    /// Saw frame of Basic Shapes (frame 31 of 64).
    const SAW_POS: f32 = 31.0 / 63.0;

    #[test]
    fn saw_at_midi_108_stays_alias_free() {
        let table = Arc::new(basic_shapes());
        let mut e = WavetableEngine::new(table);
        e.prepare(48_000.0, 128);
        e.note_on(0, 108, 1.0, 1);
        let f = 440.0 * 2f64.powf((108.0 - 69.0) / 12.0);
        let out = render(&mut e, &mf(f as f32, [SAW_POS, SAW_POS]), 1200, false);
        let db = schachtel_dsp::spectrum::alias_ratio_db(&out[4800..4800 + (1 << 15)], f, 48_000.0);
        assert!(db < -60.0, "alias {db} dB");
    }

    /// Energy of `x` above `hz`, in dB re the whole signal.
    fn energy_above_db(x: &[f32], hz: f64, sr: f64) -> f32 {
        let m = schachtel_dsp::spectrum::bh_magnitudes(x);
        let bin_hz = sr / x.len() as f64;
        let (mut hi, mut all) = (0.0f64, 1e-30f64);
        for (k, v) in m.iter().enumerate() {
            let p = (*v as f64).powi(2);
            all += p;
            if k as f64 * bin_hz > hz {
                hi += p;
            }
        }
        (10.0 * (hi.max(1e-30) / all).log10()) as f32
    }

    #[test]
    fn saw_keeps_content_above_18k_where_it_fits() {
        let sr = 48_000.0;
        // Old layout: A1 (55 Hz) was cut at 14 kHz, C5 (523 Hz) at ~16.7 kHz; now both keep a
        // top harmonic above 18 kHz (and nothing above Nyquist, checked by the alias test).
        for f in [55.0f32, 110.0, 261.63, 523.25, 880.0] {
            let table = Arc::new(basic_shapes());
            let mut e = WavetableEngine::new(table);
            e.prepare(sr, 128);
            e.note_on(0, 60, 1.0, 1);
            let out = render(&mut e, &mf(f, [SAW_POS, SAW_POS]), 1200, false);
            let hi = energy_above_db(&out[4800..4800 + (1 << 15)], 17_500.0, sr as f64);
            // A 1/k saw has ~ -50 dB above 17.5 kHz at 55 Hz and less higher up; a table cut
            // at 14 kHz would be below -90 dB there.
            assert!(hi > -75.0, "f={f}: only {hi} dB above 17.5 kHz");
        }
    }

    #[test]
    fn pitch_sweep_across_mip_levels_has_no_clicks() {
        let sr = 48_000.0f32;
        let table = Arc::new(basic_shapes());
        let mut e = WavetableEngine::new(table);
        e.prepare(sr, 128);
        e.note_on(0, 36, 1.0, 1);
        // Two octaves up and down in small steps: crosses ~12 level boundaries each way.
        let blocks = 4000;
        let mut out = vec![];
        let mut levels = std::collections::BTreeSet::new();
        let freq_at = |b: usize| {
            let x = b as f32 / blocks as f32;
            let tri = if x < 0.5 { x * 2.0 } else { 2.0 - x * 2.0 };
            80.0 * 2.0f32.powf(tri * 4.0)
        };
        for b in 0..blocks {
            let m = ModFrame { freq_hz: [freq_at(b), freq_at(b + 1)], ..mf(0.0, [SAW_POS, SAW_POS]) };
            levels.insert(Wavetable::level_for(freq_at(b), sr));
            out.extend(render(&mut e, &m, 1, false));
        }
        assert!(levels.len() >= 12, "sweep crossed only {} levels", levels.len());
        // Band-limited saw: the wrap jump is ≤ ~2; a level switch click would add on top of it.
        let max_step = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step < 2.2, "step {max_step}");
        // No NaN/Inf and bounded.
        assert!(out.iter().all(|v| v.is_finite() && v.abs() < 1.6));
    }

    #[test]
    fn saw_alias_floor_across_the_keyboard() {
        // The v0.2.0 floor was about -88 dB (Hermite); decimated mipmaps must not raise it
        // noticeably, with the linear (Eco) reader too.
        for (interp, limit) in [(InterpMode::Hermite, -78.0f32), (InterpMode::Linear, -68.0)] {
            for note in (48..=108).step_by(2) {
                let table = Arc::new(basic_shapes());
                let mut e = WavetableEngine::new(table);
                e.prepare(48_000.0, 128);
                e.note_on(0, note as u8, 1.0, 1);
                let f = 440.0 * 2f64.powf((note as f64 - 69.0) / 12.0);
                let m = ModFrame { interp, ..mf(f as f32, [SAW_POS, SAW_POS]) };
                let out = render(&mut e, &m, 1200, false);
                let db = schachtel_dsp::spectrum::alias_ratio_db(&out[4800..4800 + (1 << 15)], f, 48_000.0);
                eprintln!("ALIAS {interp:?} {note} {db:.1}");
                assert!(db < limit, "{interp:?} note {note}: alias {db} dB");
            }
        }
    }

    #[test]
    fn sine_frame_is_sine_at_pitch() {
        let table = Arc::new(basic_shapes());
        // Table-wide normalization makes the sine frame's amplitude slightly below 1.
        let amp = table.frame(0, 0)[1 + FRAME_SIZE / 4];
        let mut e = WavetableEngine::new(table);
        e.prepare(48_000.0, 128);
        e.note_on(0, 69, 1.0, 1);
        let out = render(&mut e, &mf(440.0, [0.0, 0.0]), 100, false);
        let gl = pan_gains(0.0).0 * amp;
        for (i, v) in out.iter().enumerate() {
            let s = (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 48_000.0).sin() as f32 * gl;
            assert!((v - s).abs() < 1e-3, "i={i} {v} vs {s}");
        }
    }

    #[test]
    fn simd_lane_matches_scalar_lane() {
        let t = basic_shapes();
        let (fa, fb) = (t.frame(2, 20), t.frame(2, 21));
        for (inc, len) in [(17.3, 32usize), (901.7, 32), (0.37, 13), (250.0, 5)] {
            let (mut p1, mut p2) = (100.25f64, 100.25f64);
            let (mut l1, mut r1, mut l2, mut r2) = ([0.0f32; 32], [0.0f32; 32], [0.0f32; 32], [0.0f32; 32]);
            for block in 0..50 {
                // Alternate constant pitch and a pitch ramp (dinc ≠ 0).
                let dinc = if block % 2 == 0 { 0.0 } else { inc * 1e-3 };
                let inc_b = inc * (1.0 + 1e-3 * (block / 2) as f64 * len as f64);
                let (a, b) = (&mut l1[..len], &mut r1[..len]);
                render_lane::<true, true>(fa, fb, &mut p1, inc_b, dinc, 0.2, 0.01, 0.7, 0.3, a, b);
                let (a, b) = (&mut l2[..len], &mut r2[..len]);
                render_lane_simd::<true, true, true, false>(
                    fa,
                    fb,
                    &mut p2,
                    inc_b,
                    dinc,
                    0.2,
                    0.01,
                    0.7,
                    0.3,
                    1.0,
                    a,
                    b,
                    &mut [],
                );
            }
            assert!((p1 - p2).abs() < 1e-6, "phase drift {p1} {p2}");
            for i in 0..len {
                assert!((l1[i] - l2[i]).abs() < 1e-3 && (r1[i] - r2[i]).abs() < 1e-3, "inc {inc} i {i}");
            }
        }
    }

    #[test]
    fn mipmap_hysteresis_never_stays_far_too_dark() {
        let sr = 48_000.0;
        // Pitch fell from level 8 (≈ 5 kHz) to ≈ 46 Hz in one block, inside the hysteresis band of
        // level 0 (top harmonic between 0.97·Nyquist and Nyquist): take level 1, not stay on 8.
        let f = 0.985 * 0.5 * sr / max_harmonic(0) as f32;
        assert_eq!(Wavetable::level_for(f, sr), 0);
        assert_eq!(choose_level(f, sr, 8), 1);
        // Small vibrato across the boundary still keeps the poorer level.
        assert_eq!(choose_level(f, sr, 1), 1);
        // Clearly below the band: go richer.
        assert_eq!(choose_level(0.9 * f, sr, 8), 0);
    }

    #[test]
    fn ramp_kernel_with_zero_ramp_matches_constant_kernel() {
        let t = basic_shapes();
        let (fa, fb) = (t.frame(1, 10), t.frame(1, 11));
        let (mut p1, mut p2) = (3.5f64, 3.5f64);
        let (mut l1, mut r1, mut l2, mut r2) = ([0.0f32; 32], [0.0f32; 32], [0.0f32; 32], [0.0f32; 32]);
        for _ in 0..20 {
            render_lane_simd::<true, true, false, false>(
                fa,
                fb,
                &mut p1,
                37.1,
                0.0,
                0.1,
                0.02,
                0.6,
                0.4,
                1.0,
                &mut l1,
                &mut r1,
                &mut [],
            );
            render_lane_simd::<true, true, true, false>(
                fa,
                fb,
                &mut p2,
                37.1,
                0.0,
                0.1,
                0.02,
                0.6,
                0.4,
                1.0,
                &mut l2,
                &mut r2,
                &mut [],
            );
        }
        assert_eq!(p1, p2);
        assert_eq!((l1, r1), (l2, r2));
    }

    #[test]
    fn fast_position_sweep_follows_the_position_without_jumps() {
        // Sweep the whole 64-frame table in 8 blocks (≈ 8 frames per block). Reference: the same
        // sweep rendered one sample at a time at the exact position of each sample.
        let table = Arc::new(basic_shapes());
        let (mut a, mut b) = (WavetableEngine::new(table.clone()), WavetableEngine::new(table));
        a.note_on(0, 40, 1.0, 1);
        b.note_on(0, 40, 1.0, 1);
        let f = 110.0;
        let total = 8 * CONTROL_BLOCK;
        let pos = |i: usize| i as f32 / total as f32;
        let (mut blk, mut refx) = (vec![], vec![]);
        for k in 0..8 {
            let s0 = k * CONTROL_BLOCK;
            let mut l = [0.0f32; CONTROL_BLOCK];
            let mut r = [0.0f32; CONTROL_BLOCK];
            a.process(0, [&mut l, &mut r], &mf(f, [pos(s0), pos(s0 + CONTROL_BLOCK)]), None, None);
            blk.extend_from_slice(&l);
            for i in s0..s0 + CONTROL_BLOCK {
                let (mut l1, mut r1) = ([0.0f32; 1], [0.0f32; 1]);
                b.process(0, [&mut l1, &mut r1], &mf(f, [pos(i), pos(i)]), None, None);
                refx.push(l1[0]);
            }
        }
        let err = blk.iter().zip(&refx).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        let peak = refx.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(err < 0.02 * peak, "max error {err} vs peak {peak}");
    }

    #[test]
    fn stepped_rendering_matches_block_rendering() {
        // Unison 3 → 2, a position sweep across frame pairs (crossfade path), a pitch sweep across
        // two mipmap boundaries (375 and 750 Hz at 48 kHz), phase modulation, Hermite and linear:
        // the per-sample stepper (interleaved FM path) renders what the block kernels render,
        // also with phase warps (the stepper applies the same slots to the same phase).
        let slot = |mode, amount| PhaseWarpSlot { mode, amount, ..Default::default() };
        let off = slot(PhaseWarpMode::Off, 0.0);
        let combos = [
            [off, off],
            [slot(PhaseWarpMode::BendPlus, 0.5), slot(PhaseWarpMode::Sync, 0.3)],
            [slot(PhaseWarpMode::Mirror, 0.6), off],
            [slot(PhaseWarpMode::Flip, 0.6), slot(PhaseWarpMode::Remap, 0.4)],
            [slot(PhaseWarpMode::Quantize, 0.6), slot(PhaseWarpMode::Pwm, 0.5)],
        ];
        // Sync / Quantize / Flip have jumps, so a rounding difference between the kernels could
        // land one sample on the other side of a jump; measured here: no sample differs by more
        // than 2e-4 in any combo, so the check is strict.
        for (ci, warps) in combos.into_iter().enumerate() {
            for interp in [InterpMode::Hermite, InterpMode::Linear] {
                for with_pm in [false, true] {
                    let mut off_count = 0;
                    let table = Arc::new(basic_shapes());
                    let (mut a, mut b) = (WavetableEngine::new(table.clone()), WavetableEngine::new(table));
                    a.set_phase_warps(warps);
                    b.set_phase_warps(warps);
                    a.note_on(3, 60, 1.0, 7);
                    b.note_on(3, 60, 1.0, 7);
                    for k in 0..40 {
                        let x = k as f32 / 40.0;
                        let m = ModFrame {
                            freq_hz: [300.0 + 600.0 * x, 300.0 + 600.0 * (x + 0.025)],
                            level: [0.5, 0.6],
                            pan: 0.2,
                            position: [x, x + 0.025],
                            unison: if k < 20 { 3 } else { 2 },
                            detune_cents: 15.0,
                            width: 0.7,
                            interp,
                            fm_hz: 0.0,
                        };
                        let pm: [f32; CONTROL_BLOCK] =
                            std::array::from_fn(
                                |j| if with_pm { 2.0 * ((k * 32 + j) as f32 * 0.05).sin() } else { 0.0 },
                            );
                        let (mut l, mut r, mut mo) =
                            ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                        a.process(3, [&mut l, &mut r], &m, with_pm.then_some(&pm[..]), Some(&mut mo));
                        let mut st = b.begin_steps(3, &m, CONTROL_BLOCK);
                        for j in 0..CONTROL_BLOCK {
                            let [sl, sr, sm] = b.step(&mut st, pm[j]);
                            let close = |p: f32, q: f32| (p - q).abs() < 2e-4;
                            if !(close(l[j], sl) && close(r[j], sr) && close(mo[j], sm)) {
                                off_count += 1;
                            }
                        }
                        b.end_steps(&st);
                    }
                    assert!(off_count == 0, "combo {ci} {interp:?} pm {with_pm}: {off_count} samples differ");
                }
            }
        }
    }

    #[test]
    fn stepped_ext_rendering_matches_block_rendering() {
        use schachtel_dsp::phase_warp::PhaseWarpExt;
        let slot = |ext, amount| PhaseWarpSlot { mode: PhaseWarpMode::Off, amount, ext };
        let leg = |mode, amount| PhaseWarpSlot { mode, amount, ext: PhaseWarpExt::Classic };
        let combos = [
            [slot(PhaseWarpExt::PdSelf, 0.6), slot(PhaseWarpExt::HardClip, 0.7)],
            [slot(PhaseWarpExt::AsymBi, 0.8), slot(PhaseWarpExt::Diode, 0.6)],
            [slot(PhaseWarpExt::Tube, 0.7), slot(PhaseWarpExt::SineFold, 0.5)],
            [slot(PhaseWarpExt::LinearFold, 0.6), slot(PhaseWarpExt::Rectify, 0.5)],
            [slot(PhaseWarpExt::ZeroSquare, 0.7), slot(PhaseWarpExt::Downsample, 0.4)],
            [slot(PhaseWarpExt::LowPass, 0.8), slot(PhaseWarpExt::HighPass, 0.6)],
            [leg(PhaseWarpMode::BendPlus, 0.4), slot(PhaseWarpExt::LowPass, 0.5)],
        ];
        for (ci, warps) in combos.into_iter().enumerate() {
            for interp in [InterpMode::Hermite, InterpMode::Linear] {
                for with_pm in [false, true] {
                    let mut off_count = 0;
                    let table = Arc::new(basic_shapes());
                    let (mut a, mut b) = (WavetableEngine::new(table.clone()), WavetableEngine::new(table));
                    a.set_phase_warps(warps);
                    b.set_phase_warps(warps);
                    a.note_on(3, 60, 1.0, 7);
                    b.note_on(3, 60, 1.0, 7);
                    for k in 0..40 {
                        let x = k as f32 / 40.0;
                        let m = ModFrame {
                            freq_hz: [300.0 + 600.0 * x, 300.0 + 600.0 * (x + 0.025)],
                            level: [0.5, 0.6],
                            pan: 0.2,
                            position: [x, x + 0.025],
                            unison: if k < 15 {
                                3
                            } else if k < 28 {
                                2
                            } else {
                                4
                            },
                            detune_cents: 15.0,
                            width: 0.7,
                            interp,
                            fm_hz: 0.0,
                        };
                        let pm: [f32; CONTROL_BLOCK] =
                            std::array::from_fn(
                                |j| {
                                    if with_pm {
                                        2.0 * ((k * 32 + j) as f32 * 0.05).sin()
                                    } else {
                                        0.0
                                    }
                                },
                            );
                        let (mut l, mut r, mut mo) =
                            ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                        a.process(3, [&mut l, &mut r], &m, with_pm.then_some(&pm[..]), Some(&mut mo));
                        let mut st = b.begin_steps(3, &m, CONTROL_BLOCK);
                        for j in 0..CONTROL_BLOCK {
                            let [sl, sr, sm] = b.step(&mut st, pm[j]);
                            let close = |p: f32, q: f32| (p - q).abs() < 2e-4;
                            if !(close(l[j], sl) && close(r[j], sr) && close(mo[j], sm)) {
                                off_count += 1;
                            }
                        }
                        b.end_steps(&st);
                    }
                    assert!(off_count == 0, "ext combo {ci} {interp:?} pm {with_pm}: {off_count} samples differ");
                }
            }
        }
    }

    #[test]
    fn high_pass_ext_respects_step_and_sine_bounds() {
        use schachtel_dsp::phase_warp::PhaseWarpExt;
        let t = Arc::new(basic_shapes());
        for (label, pos, limit) in [("sine", 0.0f32, 1.05f32), ("saw", 0.5f32, 2.0f32)] {
            let mut eng = WavetableEngine::new(t.clone());
            eng.set_phase_warps([
                PhaseWarpSlot { mode: PhaseWarpMode::Off, amount: 0.9, ext: PhaseWarpExt::HighPass },
                PhaseWarpSlot::default(),
            ]);
            eng.note_on(0, 60, 1.0, 1);
            let m = ModFrame {
                freq_hz: [220.0, 220.0],
                level: [1.0, 1.0],
                pan: 0.0,
                position: [pos, pos],
                unison: 1,
                detune_cents: 0.0,
                width: 0.0,
                interp: InterpMode::Hermite,
                fm_hz: 0.0,
            };
            let mut l = [0.0f32; CONTROL_BLOCK];
            let mut r = [0.0f32; CONTROL_BLOCK];
            let mut peak = 0.0f32;
            for _ in 0..40 {
                l.fill(0.0);
                r.fill(0.0);
                eng.process(0, [&mut l, &mut r], &m, None, None);
                for &x in l.iter().chain(&r) {
                    assert!(x.is_finite());
                    peak = peak.max(x.abs());
                }
            }
            assert!(peak <= limit, "{label} high_pass peak {peak} > {limit}");
        }
    }

    #[test]
    fn downsample_ext_is_chunk_size_invariant() {
        use schachtel_dsp::phase_warp::PhaseWarpExt;
        let t = Arc::new(basic_shapes());
        let run = |chunk: usize| {
            let mut eng = WavetableEngine::new(t.clone());
            eng.set_phase_warps([
                PhaseWarpSlot { mode: PhaseWarpMode::Off, amount: 0.75, ext: PhaseWarpExt::Downsample },
                PhaseWarpSlot::default(),
            ]);
            eng.note_on(0, 60, 1.0, 1);
            let m = mf(220.0, [0.5, 0.5]);
            let total = 2048;
            let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
            let mut pos = 0;
            while pos < total {
                let end = (pos + chunk).min(total);
                eng.process(0, [&mut l[pos..end], &mut r[pos..end]], &m, None, None);
                pos = end;
            }
            l
        };
        let ref_32 = run(32);
        assert_eq!(run(13), ref_32);
    }

    #[test]
    fn zero_pm_matches_fast_path() {
        let t = Arc::new(basic_shapes());
        let mut a = WavetableEngine::new(t.clone());
        let mut b = WavetableEngine::new(t);
        a.note_on(0, 60, 1.0, 1);
        b.note_on(0, 60, 1.0, 1);
        let m = mf(261.6, [0.3, 0.3]);
        let x = render(&mut a, &m, 50, false);
        let y = render(&mut b, &m, 50, true);
        for (p, q) in x.iter().zip(&y) {
            assert!((p - q).abs() < 1e-5);
        }
    }

    fn uni_engine(settings: UnisonSettings, seed: u32) -> WavetableEngine {
        let mut e = WavetableEngine::new(Arc::new(basic_shapes()));
        e.prepare(48_000.0, 128);
        e.set_unison_settings(settings);
        e.note_on(0, 60, 1.0, seed);
        e
    }

    fn uni_frame() -> ModFrame {
        ModFrame { unison: 7, detune_cents: 40.0, width: 0.5, ..mf(220.0, [0.3, 0.3]) }
    }

    #[test]
    fn default_mode_and_zero_drift_are_bit_identical() {
        let base = UnisonSettings { curve: UnisonCurve::Exp, ..UnisonSettings::default() };
        let explicit = UnisonSettings { mode: UnisonMode::Curve, drift: 0.0, ..base };
        let a = render(&mut uni_engine(base, 5), &uni_frame(), 40, false);
        let b = render(&mut uni_engine(explicit, 5), &uni_frame(), 40, false);
        assert_eq!(a, b);
    }

    #[test]
    fn super_and_inverse_spread_lanes_differently() {
        let ratios = |mode| {
            let mut l = Lanes::new();
            l.update(7, 40.0, 0.0, 0.0, UnisonSettings { mode, ..UnisonSettings::default() });
            l.ratio
        };
        let (lin, sup, inv) = (ratios(UnisonMode::Curve), ratios(UnisonMode::Super), ratios(UnisonMode::Inverse));
        // Lane 1 sits at spread -2/3: Super pulls it toward the center, Inverse pushes it out.
        let cents = |r: f32| (r.log2() * 1200.0).abs();
        assert!(cents(sup[1]) < cents(lin[1]) && cents(lin[1]) < cents(inv[1]));
        // The outermost lanes always reach the full detune.
        for r in [sup, inv, lin] {
            assert!((cents(r[0]) - 40.0).abs() < 0.1 && (cents(r[6]) - 40.0).abs() < 0.1);
        }
    }

    #[test]
    fn random_mode_is_deterministic_per_seed_and_differs_between_notes() {
        let s = UnisonSettings { mode: UnisonMode::Random, ..UnisonSettings::default() };
        let a = render(&mut uni_engine(s, 11), &uni_frame(), 40, false);
        let b = render(&mut uni_engine(s, 11), &uni_frame(), 40, false);
        let c = render(&mut uni_engine(s, 12), &uni_frame(), 40, false);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.iter().all(|x| x.is_finite()));
    }

    #[test]
    fn random_lanes_stay_within_the_detune_range() {
        let s = UnisonSettings { mode: UnisonMode::Random, ..UnisonSettings::default() };
        for seed in 1..50 {
            let e = uni_engine(s, seed);
            let mut l = Lanes::new();
            l.update(16, 40.0, 0.0, 0.0, s);
            personalise(&mut l, &e.voices[0], &s, 40.0);
            for u in 0..16 {
                assert!((l.ratio[u].log2() * 1200.0).abs() <= 40.01, "seed {seed} lane {u}");
            }
        }
    }

    #[test]
    fn lane_drift_moves_lanes_independently_and_stays_bounded() {
        let s = UnisonSettings { drift: 1.0, ..UnisonSettings::default() };
        let mut e = uni_engine(s, 3);
        let (mut lo, mut hi) = (0.0f32, 0.0f32);
        let mut spread_seen = false;
        for _ in 0..2000 {
            e.voices[0].drift.advance(CONTROL_BLOCK, 48_000.0);
            let v = &e.voices[0].drift.val;
            for &x in v {
                assert!(x.abs() <= 1.0);
                lo = lo.min(x);
                hi = hi.max(x);
            }
            spread_seen |= (v[0] - v[1]).abs() > 0.2;
        }
        assert!(lo < -0.4 && hi > 0.4, "no wander: {lo}..{hi}");
        assert!(spread_seen, "lanes move together");
        let on = render(&mut uni_engine(s, 3), &uni_frame(), 40, false);
        let off = render(&mut uni_engine(UnisonSettings::default(), 3), &uni_frame(), 40, false);
        assert_ne!(on, off);
    }

    #[test]
    fn random_mode_with_one_voice_is_not_detuned() {
        let s = UnisonSettings { mode: UnisonMode::Random, ..UnisonSettings::default() };
        let e = uni_engine(s, 9);
        let mut l = Lanes::new();
        l.update(1, 40.0, 0.0, 0.0, s);
        personalise(&mut l, &e.voices[0], &s, 40.0);
        assert_eq!(l.ratio[0], 1.0);
    }
}

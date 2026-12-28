//! Granular oscillator engine: preallocated 256-grain pool shared across all 16 voices of one
//! oscillator slot, reading either from the slot's [`SampleMap`] (with key/velocity zones and
//! root note) or from its band-limited [`Wavetable`] (mipmap per grain pitch, frame morph from
//! position + spray).
//!
//! Per grain: ten window shapes with amount and skew (each with per-grain randomization), random
//! offset, direction, pitch, length, pan and level. Per slot: free / tempo-synced / constant-count
//! density, free / synced / percent-of-period length, jump start, a per-voice grain limit, scan
//! range, reverse, key tracking and tempo lock, a scan loop region with optional looping grains,
//! and grain unison with spawn patterns.
//!
//! Real-time rules: zero allocations, locks, or `Arc` drops on the audio thread. Sample-map swaps
//! fade active sample grains out over ~2 ms before retiring the old `Arc<SampleMap>` to the worker
//! thread, while wavetable grains continue undisturbed.

use std::sync::Arc;

use schachtel_dsp::interp::{hermite, linear, InterpMode};
use schachtel_dsp::lfo::SYNC_DIV_BEATS;
use schachtel_dsp::pan::pan_gains;
use schachtel_dsp::rng::{hash_seed, XorShift32};
use schachtel_dsp::sample::SampleData;
use schachtel_dsp::wavetable::{FrameRef, Wavetable, FRAME_SIZE};
use schachtel_dsp::window::{GrainWindows, WindowShape, WINDOW_LEN};
use schachtel_dsp::{CONTROL_BLOCK, MAX_UNISON, MAX_VOICES};

use crate::engine::{Engine, ModFrame};
use crate::sampler::SampleMap;
use crate::wavetable::{UnisonCurve, UnisonStack};

/// Maximum grains in one oscillator slot's preallocated pool (shared across all 16 voices).
pub const MAX_GRAINS: usize = 256;

/// Maximum sample playback increment per output sample (~16× speed = +4 octaves).
const MAX_INC: f64 = 16.0;

/// Most spawn events one voice schedules per control block (bounds the work of dense clouds).
const MAX_SPAWNS_PER_BLOCK: usize = 32;

/// Fastest spawn rate per voice in events/second.
const MAX_DENSITY_HZ: f32 = 2000.0;

/// Shortest and longest grain in seconds (synced and percent lengths are clamped to these).
const MIN_LEN_S: f32 = 0.005;
const MAX_LEN_S: f32 = 2.0;

/// Shortest loop region in sample frames for looping grains (shorter loops are ignored).
const MIN_LOOP_FRAMES: f64 = 64.0;

/// Source material read by newly spawned grains. Order matches `oscN_gr_src` registry enum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GranularSource {
    /// Slot's [`SampleMap`] (key/vel zones + root note; ping-pong at sample boundaries).
    Sample,
    /// Slot's band-limited [`Wavetable`] (mipmap from grain pitch, frame morph from position).
    #[default]
    Wavetable,
}

impl GranularSource {
    /// From the registry's option index (`0` = Sample, `1` = Wavetable).
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            0 => GranularSource::Sample,
            _ => GranularSource::Wavetable,
        }
    }
}

/// How the spawn rate is set (`oscN_gr_dens_mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DensityMode {
    /// Grains per second from `density`.
    #[default]
    Free,
    /// One spawn per tempo division (`density_div`).
    Sync,
    /// Spawn rate follows the grain length so `grains` grains overlap at any time.
    Grains,
}

impl DensityMode {
    /// From the registry option index.
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Sync,
            2 => Self::Grains,
            _ => Self::Free,
        }
    }
}

/// How the grain length is set (`oscN_gr_len_mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LengthMode {
    /// Seconds from `size_s`.
    #[default]
    Free,
    /// One tempo division (`length_div`).
    Sync,
    /// `length_pct` times the spawn period (acts like Free in [`DensityMode::Grains`]).
    Percent,
}

impl LengthMode {
    /// From the registry option index.
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Sync,
            2 => Self::Percent,
            _ => Self::Free,
        }
    }
}

/// How the scan speed is set (`oscN_gr_scan_mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanMode {
    /// `scan` × range, in source lengths per source length (1 = original speed).
    #[default]
    Free,
    /// Like Free, scaled by host tempo / 120 BPM.
    TempoLock,
    /// One pass through the scanned region per tempo division (`scan_div`).
    LengthToBpm,
}

impl ScanMode {
    /// From the registry option index.
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::TempoLock,
            2 => Self::LengthToBpm,
            _ => Self::Free,
        }
    }
}

/// Scan loop region behaviour (`oscN_gr_loop`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GrainLoop {
    /// Scan wraps across the whole source.
    #[default]
    Off,
    /// Scan wraps inside `loop_start..loop_end`.
    Forward,
    /// Scan bounces between `loop_start` and `loop_end`.
    PingPong,
}

impl GrainLoop {
    /// From the registry option index.
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Forward,
            2 => Self::PingPong,
            _ => Self::Off,
        }
    }
}

/// When the unison grains of one spawn start within the spawn period (`oscN_gr_uni_spawn`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpawnPattern {
    /// All lanes at once.
    #[default]
    Together,
    /// Lanes spread evenly over the period.
    Even,
    /// Gaps between lanes grow over the period.
    Exp,
    /// Lanes at random points of the period.
    Random,
}

impl SpawnPattern {
    /// From the registry option index.
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Even,
            2 => Self::Exp,
            3 => Self::Random,
            _ => Self::Together,
        }
    }
}

/// Slot-level granular parameters (updated from `Synth` at control rate).
/// Base grain position (with MPE Slide offset) arrives per control block via `ModFrame::position`.
#[derive(Clone, Copy, Debug)]
pub struct GranularSettings {
    /// Sample or Wavetable source for new grains.
    pub source: GranularSource,
    /// Grain window shape.
    pub window: WindowShape,
    /// Position & trigger timing scatter (`0..1`). `0` = periodic trigger, exact position.
    pub spray: f32,
    /// Grain duration in seconds (`0.005..0.5`) in [`LengthMode::Free`].
    pub size_s: f32,
    /// Grain spawn rate per active voice in grains/second (`0..200`; `0` = silence) in [`DensityMode::Free`].
    pub density: f32,
    /// Automatic position scan speed (`-2..+2`; `0` = freeze, `1` = original sample speed).
    pub scan: f32,
    /// Random pitch spread per grain at spawn in semitones (`0..12`, ±spread).
    pub pitch_spread: f32,
    /// Random stereo pan spread per grain at spawn (`0..1`).
    pub pan_spread: f32,
    /// Probability that a newly spawned grain plays backwards (`0..1`).
    pub reverse: f32,
    /// Slot root note offset (`0..127`, `60` = zone's recorded pitch, same as `oscN_root`).
    pub root: f32,
    /// Global quality index (`0` Eco = 32 grains, `1` Normal = 96, `2` High = 128, 256 with unison).
    pub quality: u32,
    /// Window influence (`0..1`; `1` = full shape, `0` = rectangular).
    pub win_amt: f32,
    /// Per-grain random window amount (`0..1`, ± around `win_amt`).
    pub win_amt_rand: f32,
    /// Window skew (`-1..1`; moves the window peak toward the start or end).
    pub win_skew: f32,
    /// Per-grain random skew (`0..1`, ± around `win_skew`).
    pub win_skew_rand: f32,
    /// Per-grain random length (`0..1`; `1` = ×0.5 .. ×2).
    pub len_rand: f32,
    /// Per-grain random level cut (`0..1`; `1` = anywhere from silent to full).
    pub level_rand: f32,
    /// Flip the direction of every grain.
    pub reverse_all: bool,
    /// Density mode.
    pub density_mode: DensityMode,
    /// Tempo division index into [`SYNC_DIV_BEATS`] for [`DensityMode::Sync`].
    pub density_div: usize,
    /// Overlapping grains for [`DensityMode::Grains`] (`1..64`).
    pub grains: f32,
    /// Spawn the full cloud at note start instead of building it up.
    pub jump_start: bool,
    /// Most grains one voice may play at once, unison lanes included (`1..256`).
    pub max_grains: u32,
    /// Length mode.
    pub length_mode: LengthMode,
    /// Tempo division index into [`SYNC_DIV_BEATS`] for [`LengthMode::Sync`].
    pub length_div: usize,
    /// Grain length as a multiple of the spawn period for [`LengthMode::Percent`] (`0.01..10`).
    pub length_pct: f32,
    /// Scan knob range multiplier (`1`, `2` or `4` for ±200 / 400 / 800 %).
    pub scan_range: f32,
    /// Reverse the scan direction.
    pub scan_reverse: bool,
    /// Scale the scan speed with the note (`×2` per octave above C4).
    pub scan_keytrack: bool,
    /// Scan mode.
    pub scan_mode: ScanMode,
    /// Manual: no scan; grains come from the position alone (automation, modulation, MPE).
    pub manual: bool,
    /// Equal slices the position snaps to the start of (`0`/`1` = off, smooth).
    pub slices: u8,
    /// Tempo division index into [`SYNC_DIV_BEATS`] for [`ScanMode::LengthToBpm`].
    pub scan_div: usize,
    /// Scan loop region behaviour.
    pub loop_mode: GrainLoop,
    /// Loop region start and end (`0..1` of the source; end before start reverses the scan).
    pub loop_start: f32,
    pub loop_end: f32,
    /// Looping-grain crossfade (`0..0.5` of the loop length).
    pub crossfade: f32,
    /// Sample grains wrap inside the loop region instead of bouncing at the sample ends.
    pub loop_grains: bool,
    /// Unison pitch stack (shared with the other engines' unison).
    pub uni_stack: UnisonStack,
    /// Unison detune curve.
    pub uni_curve: UnisonCurve,
    /// Unison centre-vs-sides blend (`0..1`, `0.5` = equal).
    pub uni_blend: f32,
    /// Random position offset per unison lane, drawn at note-on (`0..1`).
    pub uni_start: f32,
    /// Fixed position spread across the unison lanes (`0..1`).
    pub uni_span: f32,
    /// When unison grains start within the spawn period.
    pub spawn: SpawnPattern,
}

impl Default for GranularSettings {
    fn default() -> Self {
        Self {
            source: GranularSource::Wavetable,
            window: WindowShape::Hann,
            spray: 0.15,
            size_s: 0.08,
            density: 20.0,
            scan: 0.0,
            pitch_spread: 0.15,
            pan_spread: 0.5,
            reverse: 0.0,
            root: 60.0,
            quality: 1,
            win_amt: 1.0,
            win_amt_rand: 0.0,
            win_skew: 0.0,
            win_skew_rand: 0.0,
            len_rand: 0.0,
            level_rand: 0.0,
            reverse_all: false,
            density_mode: DensityMode::Free,
            density_div: 2,
            grains: 8.0,
            jump_start: false,
            max_grains: MAX_GRAINS as u32,
            length_mode: LengthMode::Free,
            length_div: 0,
            length_pct: 2.0,
            scan_range: 1.0,
            scan_reverse: false,
            scan_keytrack: false,
            scan_mode: ScanMode::Free,
            manual: false,
            slices: 0,
            scan_div: 11,
            loop_mode: GrainLoop::Off,
            loop_start: 0.0,
            loop_end: 1.0,
            crossfade: 0.0,
            loop_grains: false,
            uni_stack: UnisonStack::Off,
            uni_curve: UnisonCurve::Linear,
            uni_blend: 0.5,
            uni_start: 0.0,
            uni_span: 0.0,
            spawn: SpawnPattern::Together,
        }
    }
}

impl GranularSettings {
    /// Active grain pool cap for the current quality setting and `lanes` unison lanes
    /// (`32 / 96 / 128`; High opens the full 256-grain pool for unison, so presets without
    /// unison keep the 128-grain cloud they were made with).
    #[inline]
    pub fn grain_cap(&self, lanes: usize) -> usize {
        match self.quality {
            0 => 32,
            1 => 96,
            _ if lanes > 1 => MAX_GRAINS,
            _ => 128,
        }
    }
}

/// 256-bit grain set (one bit per pool slot).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Mask([u128; 2]);

impl Mask {
    const EMPTY: Self = Self([0; 2]);

    #[inline(always)]
    fn set(&mut self, i: usize) {
        self.0[i >> 7] |= 1u128 << (i & 127);
    }

    #[inline(always)]
    fn clear(&mut self, i: usize) {
        self.0[i >> 7] &= !(1u128 << (i & 127));
    }

    #[cfg(test)]
    fn is_empty(self) -> bool {
        (self.0[0] | self.0[1]) == 0
    }

    #[inline(always)]
    fn count(self) -> usize {
        (self.0[0].count_ones() + self.0[1].count_ones()) as usize
    }

    /// Remove and return the lowest set bit.
    #[inline(always)]
    fn pop(&mut self) -> Option<usize> {
        if self.0[0] != 0 {
            let i = self.0[0].trailing_zeros() as usize;
            self.0[0] &= self.0[0] - 1;
            Some(i)
        } else if self.0[1] != 0 {
            let i = self.0[1].trailing_zeros() as usize;
            self.0[1] &= self.0[1] - 1;
            Some(128 + i)
        } else {
            None
        }
    }

    /// Lowest clear bit (`256` when full).
    #[inline(always)]
    fn first_zero(self) -> usize {
        if self.0[0] != u128::MAX {
            (!self.0[0]).trailing_zeros() as usize
        } else {
            128 + (!self.0[1]).trailing_zeros() as usize
        }
    }

    /// Bits `0..cap`.
    #[inline]
    fn below(cap: usize) -> Self {
        let part = |c: usize| if c >= 128 { u128::MAX } else { (1u128 << c) - 1 };
        Self([part(cap), part(cap.saturating_sub(128))])
    }

    #[inline(always)]
    fn and(self, o: Self) -> Self {
        Self([self.0[0] & o.0[0], self.0[1] & o.0[1]])
    }

    #[inline(always)]
    fn or(self, o: Self) -> Self {
        Self([self.0[0] | o.0[0], self.0[1] | o.0[1]])
    }
}

/// Per-grain window warp: the LUT is read at a skewed position and blended toward flat.
#[derive(Clone, Copy, Debug)]
struct WinShape {
    /// Peak position in LUT units (`WINDOW_LEN / 2` = no skew).
    wc: f32,
    /// LUT read slope before and after the peak.
    ka: f32,
    kb: f32,
    /// `w' = w * amt + off` (`amt = 1, off = 0` = plain window).
    amt: f32,
    off: f32,
}

impl WinShape {
    const PLAIN: Self = Self { wc: WINDOW_LEN as f32 * 0.5, ka: 1.0, kb: 1.0, amt: 1.0, off: 0.0 };

    fn new(amount: f32, skew: f32) -> Self {
        let a = amount.clamp(0.0, 1.0);
        let c = 0.5 + 0.45 * skew.clamp(-1.0, 1.0);
        Self { wc: c * WINDOW_LEN as f32, ka: 0.5 / c, kb: 0.5 / (1.0 - c), amt: a, off: 1.0 - a }
    }
}

/// One preallocated grain in the pool.
#[derive(Clone, Copy)]
struct Grain {
    active: bool,
    voice: u8,
    source: GranularSource,
    window: WindowShape,
    reverse: bool,
    zone: u16,
    /// Samples (at the render rate) before the grain starts sounding (spawn offset in the block,
    /// or unison spawn pattern delay).
    delay: u32,
    /// Read head: sample frames in `[0, len - 1]` (Sample) or wavetable phase in `[0, FRAME_SIZE)` (Wavetable).
    pos: f64,
    /// Normalized position in `[0, 1]` for live cloud visualization.
    norm_pos: f32,
    /// Wavetable frame morph position in `[0, 1]` fixed at grain spawn.
    wt_frame: f32,
    /// Per-grain pitch multiplier (random spread × unison lane), fixed at spawn.
    pitch_ratio: f64,
    /// Window phase in `[0, 1)`.
    win_pos: f32,
    /// Native-rate window phase increment per sample (`1 / (size_s * sample_rate)`).
    win_inc: f32,
    /// Window skew / amount.
    shape: WinShape,
    /// Stereo pan in `[-1, 1]` (for visualization).
    pan: f32,
    /// Left/right grain gains (pan × zone gain × lane gain, scaled for mono/wt vs stereo parity).
    gain_l: f32,
    gain_r: f32,
    /// Monotonic spawn counter for oldest-grain tie-breaking.
    age: u32,
    /// Last rendered stereo sample (pre-norm) for click-free stealing declick residual.
    last_l: f32,
    last_r: f32,
    /// Swap fade progress (samples faded since swap started; 0 = untouched).
    swap_faded: u32,
}

impl Default for Grain {
    fn default() -> Self {
        Self {
            active: false,
            voice: 0,
            source: GranularSource::Wavetable,
            window: WindowShape::Hann,
            reverse: false,
            zone: 0,
            delay: 0,
            pos: 0.0,
            norm_pos: 0.0,
            wt_frame: 0.0,
            pitch_ratio: 1.0,
            win_pos: 0.0,
            win_inc: 0.0,
            shape: WinShape::PLAIN,
            pan: 0.0,
            gain_l: 0.0,
            gain_r: 0.0,
            age: 0,
            last_l: 0.0,
            last_r: 0.0,
            swap_faded: 0,
        }
    }
}

/// Per-voice granular scheduler and scan state.
#[derive(Clone, Copy, Debug)]
pub struct GranularVoice {
    active: bool,
    /// First block after note-on still to come (jump start).
    fresh: bool,
    note: u8,
    vel: u8,
    zone: u16,
    /// Accumulated scan offset in `0..1` (added to `position + slide` and wrapped).
    scan_offset: f64,
    /// Samples remaining until the next grain spawn (`0.0` at note-on = immediate first grain).
    sched: f64,
    rng: XorShift32,
    /// Smoothed equal-power overlap normalization gain.
    norm_gain: f32,
    /// Exponentially decaying residual from stolen mid-window grains (prevents clicks).
    declick_l: f32,
    declick_r: f32,
    /// Random position offset per unison lane (`-1..1`, scaled by `uni_start`), drawn at note-on.
    lane_off: [f32; MAX_UNISON],
}

impl Default for GranularVoice {
    fn default() -> Self {
        Self {
            active: false,
            fresh: false,
            note: 60,
            vel: 100,
            zone: 0,
            scan_offset: 0.0,
            sched: 0.0,
            rng: XorShift32::new(1),
            norm_gain: 1.0,
            declick_l: 0.0,
            declick_r: 0.0,
            lane_off: [0.0; MAX_UNISON],
        }
    }
}

/// Unison lane table (pitch ratio, pan offset, gain, position spread), rebuilt when it changes.
#[derive(Clone, Copy, Debug)]
struct Lanes {
    key: (u8, f32, f32, UnisonStack, UnisonCurve, f32),
    count: usize,
    ratio: [f64; MAX_UNISON],
    pan: [f32; MAX_UNISON],
    gain: [f32; MAX_UNISON],
    /// Lane position in `-1..1` (for the fixed span).
    spread: [f32; MAX_UNISON],
}

impl Lanes {
    fn new() -> Self {
        let mut l = Self {
            key: (0, f32::NAN, f32::NAN, UnisonStack::Off, UnisonCurve::Linear, f32::NAN),
            count: 1,
            ratio: [1.0; MAX_UNISON],
            pan: [0.0; MAX_UNISON],
            gain: [1.0; MAX_UNISON],
            spread: [0.0; MAX_UNISON],
        };
        l.update(1, 0.0, 0.0, UnisonStack::Off, UnisonCurve::Linear, 0.5);
        l
    }

    /// Control rate: rebuild if the unison settings changed. Gains have unit total power.
    fn update(&mut self, unison: u8, detune: f32, width: f32, stack: UnisonStack, curve: UnisonCurve, blend: f32) {
        let blend = blend.clamp(0.0, 1.0);
        let key = (unison, detune, width, stack, curve, blend);
        if key == self.key {
            return;
        }
        self.key = key;
        let n = (unison as usize).clamp(1, MAX_UNISON);
        self.count = n;
        if n == 1 {
            self.ratio[0] = 1.0;
            self.pan[0] = 0.0;
            self.gain[0] = 1.0;
            self.spread[0] = 0.0;
            return;
        }
        let center_w = (1.0 - (blend - 0.5).max(0.0) * 2.0).clamp(0.0, 1.0);
        let side_w = (blend * 2.0).clamp(0.0, 1.0);
        let mut energy = 0.0f32;
        for u in 0..n {
            let spread = 2.0 * u as f32 / (n - 1) as f32 - 1.0;
            let curved = match curve {
                UnisonCurve::Linear => spread,
                UnisonCurve::Exp => spread.signum() * spread.abs().powf(1.8),
            };
            let semis = curved * detune / 100.0 + stack.semitones(u, n);
            self.ratio[u] = (semis as f64 / 12.0).exp2();
            self.pan[u] = spread * width;
            self.spread[u] = spread;
            let w = center_w + (side_w - center_w) * spread.abs();
            self.gain[u] = w;
            energy += w * w;
        }
        let norm = 1.0 / energy.max(1e-6).sqrt();
        for g in &mut self.gain[..n] {
            *g *= norm;
        }
    }
}

/// Slot timing resolved for the current tempo: spawn events per second and grain length.
#[derive(Clone, Copy, Debug)]
struct Timing {
    density_hz: f32,
    len_s: f32,
}

/// Loop region of a sample grain in frames. Forward grains crossfade over `xf_f` frames before
/// `le` into the audio `jump_f` frames earlier and wrap by `jump_f`; reverse grains mirror that at
/// `ls`. The jump is the loop length when there is audio outside the loop to fade from, else the
/// loop length minus the fade (the fade then stays inside the loop).
#[derive(Clone, Copy, Debug, Default)]
struct LoopSpan {
    on: bool,
    ls: f64,
    le: f64,
    xf_f: f64,
    xf_r: f64,
    jump_f: f64,
    jump_r: f64,
}

/// Preallocated scratch snapshot (owned on the heap inside [`GranularEngine`]) for rolling back a
/// voice's 1× trial render when entering 2× oversampling mid-note without stack bloat or corrupting
/// other voices' stolen-grain declick residuals.
struct GranularSnapshot {
    voice_idx: usize,
    voice: GranularVoice,
    grains: [Grain; MAX_GRAINS],
    voice_grains: [Mask; MAX_VOICES],
    active_count: usize,
    age_seq: u32,
    declick: [(f32, f32); MAX_VOICES],
}

impl Default for GranularSnapshot {
    fn default() -> Self {
        Self {
            voice_idx: 0,
            voice: GranularVoice::default(),
            grains: [Grain::default(); MAX_GRAINS],
            voice_grains: [Mask::EMPTY; MAX_VOICES],
            active_count: 0,
            age_seq: 0,
            declick: [(0.0, 0.0); MAX_VOICES],
        }
    }
}

#[inline(always)]
fn read_win(lut: &[f32; WINDOW_LEN + 1], wx: f32) -> f32 {
    let i = (wx as usize).min(WINDOW_LEN - 1);
    let f = wx - i as f32;
    lut[i] + f * (lut[i + 1] - lut[i])
}

/// Window gain at LUT phase `wx` with the grain's skew and amount.
#[inline(always)]
fn shaped_win(lut: &[f32; WINDOW_LEN + 1], wx: f32, sh: &WinShape) -> f32 {
    let x = if wx < sh.wc { wx * sh.ka } else { WINDOW_LEN as f32 * 0.5 + (wx - sh.wc) * sh.kb };
    read_win(lut, x) * sh.amt + sh.off
}

#[inline(always)]
fn read_sample_at<const HERMITE: bool>(buf: &[f32], i: usize, t: f32) -> f32 {
    let w = &buf[i..i + 4];
    if HERMITE {
        hermite(w[0], w[1], w[2], w[3], t)
    } else {
        linear(w[1], w[2], t)
    }
}

#[inline(always)]
fn read_wt<const HERMITE: bool, const MORPH: bool>(f0: FrameRef, f1: FrameRef, frac: f32, p: f64) -> f32 {
    let (i, t) = f0.locate(p);
    let a = if HERMITE { hermite(f0[i], f0[i + 1], f0[i + 2], f0[i + 3], t) } else { linear(f0[i + 1], f0[i + 2], t) };
    if !MORPH {
        return a;
    }
    let b = if HERMITE { hermite(f1[i], f1[i + 1], f1[i + 2], f1[i + 3], t) } else { linear(f1[i + 1], f1[i + 2], t) };
    a + (b - a) * frac
}

/// Pack `(pos 0..1, pan -1..1, amp 0..1)` into one `u32` (3 × 10 bits) for lock-free viz transfer.
#[inline]
pub fn pack_grain_point(pos: f32, pan: f32, amp: f32) -> u32 {
    let p = (pos.clamp(0.0, 1.0) * 1023.0).round() as u32;
    let pn = ((pan.clamp(-1.0, 1.0) * 0.5 + 0.5) * 1023.0).round() as u32;
    let a = (amp.clamp(0.0, 1.0) * 1023.0).round() as u32;
    p | (pn << 10) | (a << 20)
}

/// Unpack a value from [`pack_grain_point`] into `(pos 0..1, pan -1..1, amp 0..1)`.
#[inline]
pub fn unpack_grain_point(packed: u32) -> (f32, f32, f32) {
    let p = (packed & 0x3FF) as f32 / 1023.0;
    let pn = ((packed >> 10) & 0x3FF) as f32 / 1023.0 * 2.0 - 1.0;
    let a = ((packed >> 20) & 0x3FF) as f32 / 1023.0;
    (p, pn, a)
}

/// Fold `x` into the region `lo..lo + len` (forward wrap or ping-pong).
#[inline]
fn fold_region(x: f64, lo: f64, len: f64, ping_pong: bool) -> f64 {
    if ping_pong {
        let t = (x - lo).rem_euclid(2.0 * len);
        lo + if t < len { t } else { 2.0 * len - t }
    } else {
        lo + (x - lo).rem_euclid(len)
    }
}

/// Granular synthesizer for one oscillator slot (all 16 voices share the 256-grain pool).
/// Per-voice mod-matrix offsets, applied to that voice's blocks: its spawn rate, grain length
/// and every grain it starts. All zero = the settings unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GranularVoiceMod {
    /// Density (and grain count) in octaves, `±3` (×1/8..×8).
    pub density_oct: f32,
    /// Grain size in octaves, `±2` (×1/4..×4).
    pub size_oct: f32,
    /// Additive spray, `±1`.
    pub spray: f32,
    /// Additive reverse probability, `±1`.
    pub reverse: f32,
    /// Additive pitch spread in semitones, `±12`.
    pub pitch_spread_st: f32,
    /// Additive pan spread, `±1`.
    pub pan_spread: f32,
    /// Additive window amount, `±1`.
    pub win_amt: f32,
    /// Additive window skew, `±2`.
    pub win_skew: f32,
    /// Additive grain length randomness, `±1`.
    pub len_rand: f32,
    /// Additive grain level randomness, `±1`.
    pub level_rand: f32,
    /// Additive window amount randomness, `±1`.
    pub win_amt_rand: f32,
    /// Additive window skew randomness, `±1`.
    pub win_skew_rand: f32,
}

impl GranularVoiceMod {
    /// `s` with these offsets applied, each clamped to its parameter's range.
    fn apply(&self, s: &GranularSettings) -> GranularSettings {
        let mut o = *s;
        if self.density_oct != 0.0 {
            let k = self.density_oct.clamp(-3.0, 3.0).exp2();
            o.density = (s.density * k).clamp(0.0, 200.0);
            o.grains = (s.grains * k).clamp(1.0, 64.0);
        }
        if self.size_oct != 0.0 {
            o.size_s = (s.size_s * self.size_oct.clamp(-2.0, 2.0).exp2()).clamp(0.005, 0.5);
        }
        let add = |base: f32, m: f32, lo: f32, hi: f32| if m != 0.0 { (base + m).clamp(lo, hi) } else { base };
        o.spray = add(s.spray, self.spray, 0.0, 1.0);
        o.reverse = add(s.reverse, self.reverse, 0.0, 1.0);
        o.pitch_spread = add(s.pitch_spread, self.pitch_spread_st, 0.0, 12.0);
        o.pan_spread = add(s.pan_spread, self.pan_spread, 0.0, 1.0);
        o.win_amt = add(s.win_amt, self.win_amt, 0.0, 1.0);
        o.win_skew = add(s.win_skew, self.win_skew, -1.0, 1.0);
        o.len_rand = add(s.len_rand, self.len_rand, 0.0, 1.0);
        o.level_rand = add(s.level_rand, self.level_rand, 0.0, 1.0);
        o.win_amt_rand = add(s.win_amt_rand, self.win_amt_rand, 0.0, 1.0);
        o.win_skew_rand = add(s.win_skew_rand, self.win_skew_rand, 0.0, 1.0);
        o
    }
}

pub struct GranularEngine {
    table: Arc<Wavetable>,
    map: Arc<SampleMap>,
    /// Map waiting to replace `map` once active sample grains have faded out (~2 ms).
    next_map: Option<Arc<SampleMap>>,
    swap_left: u32,
    swap_len: u32,
    settings: GranularSettings,
    windows: Box<GrainWindows>,
    sample_rate: f32,
    /// Host tempo in BPM (synced density, length and scan).
    tempo_bpm: f32,
    /// `1.0` at native rate, `0.5` when rendering inside a 2× oversampled voice block.
    rate_scale: f32,
    declick_coef: f32,
    declick_coef_2x: f32,
    norm_coef: f32,
    age_seq: u32,
    lanes: Lanes,
    // Boxed: inline they made the engine (and so every `OscEngine`) ~68 KB, which overflowed
    // the small stack a host may give the thread that creates the plugin.
    voices: Box<[GranularVoice; MAX_VOICES]>,
    grains: Box<[Grain; MAX_GRAINS]>,
    /// Bit `gi` set iff `grains[gi].active && grains[gi].voice == v`.
    voice_grains: [Mask; MAX_VOICES],
    /// Total active grains across all voices (`0..=MAX_GRAINS`).
    active_count: usize,
    /// Preallocated scratch space for 2× oversampling entry rollback.
    snapshot: Box<GranularSnapshot>,
    /// Per-voice mod-matrix offsets ([`GranularEngine::set_voice_mod`]).
    voice_mod: [GranularVoiceMod; MAX_VOICES],
}

impl GranularEngine {
    /// New engine reading `table` (Wavetable mode) and `map` (Sample mode). Allocates LUTs and
    /// rollback scratch space once off the audio thread.
    pub fn new(table: Arc<Wavetable>, map: Arc<SampleMap>) -> Self {
        let mut e = Self {
            table,
            map,
            next_map: None,
            swap_left: 0,
            swap_len: 96,
            settings: GranularSettings::default(),
            windows: Box::new(GrainWindows::new()),
            sample_rate: 48_000.0,
            tempo_bpm: 120.0,
            rate_scale: 1.0,
            declick_coef: 0.98,
            declick_coef_2x: 0.99,
            norm_coef: 0.04,
            age_seq: 0,
            lanes: Lanes::new(),
            voices: Box::new([GranularVoice::default(); MAX_VOICES]),
            grains: Box::new([Grain::default(); MAX_GRAINS]),
            voice_grains: [Mask::EMPTY; MAX_VOICES],
            active_count: 0,
            snapshot: Box::new(GranularSnapshot::default()),
            voice_mod: [GranularVoiceMod::default(); MAX_VOICES],
        };
        e.prepare(48_000.0, CONTROL_BLOCK);
        e
    }

    #[inline]
    fn activate_grain(&mut self, slot: usize, grain: Grain) {
        let old = self.grains[slot];
        if old.active {
            if (old.voice as usize) < MAX_VOICES {
                self.voice_grains[old.voice as usize].clear(slot);
            }
            self.active_count = self.active_count.saturating_sub(1);
        }
        self.grains[slot] = grain;
        if grain.active && (grain.voice as usize) < MAX_VOICES {
            self.voice_grains[grain.voice as usize].set(slot);
            self.active_count += 1;
        }
    }

    #[inline]
    fn deactivate_grain(&mut self, slot: usize) {
        let g = &mut self.grains[slot];
        if g.active {
            g.active = false;
            if (g.voice as usize) < MAX_VOICES {
                self.voice_grains[g.voice as usize].clear(slot);
            }
            self.active_count = self.active_count.saturating_sub(1);
        }
    }

    /// Update granular settings for following control blocks.
    pub fn set_settings(&mut self, s: GranularSettings) {
        self.settings = s;
    }

    /// Current settings.
    pub fn settings(&self) -> &GranularSettings {
        &self.settings
    }

    /// Mod-matrix offsets of `voice` for its next blocks (control rate).
    pub fn set_voice_mod(&mut self, voice: usize, m: GranularVoiceMod) {
        if let Some(v) = self.voice_mod.get_mut(voice) {
            *v = m;
        }
    }

    /// Host tempo in BPM for synced density, length and scan (control rate; `20..400`).
    #[inline]
    pub fn set_tempo(&mut self, bpm: f32) {
        self.tempo_bpm = if bpm.is_finite() { bpm.clamp(20.0, 400.0) } else { 120.0 };
    }

    /// Scale factor matching `OscCtx::freq_scale` (`1.0` at 1×, `0.5` inside 2× oversampled voices).
    #[inline]
    pub fn set_rate_scale(&mut self, scale: f32) {
        self.rate_scale = scale.clamp(0.25, 1.0);
    }

    /// Swap the wavetable immediately and return the old one to drop off the audio thread.
    pub fn swap_table(&mut self, table: Arc<Wavetable>) -> Arc<Wavetable> {
        std::mem::replace(&mut self.table, table)
    }

    /// Replace the sample map without clicks: if any active grain reads the old map, fade sample
    /// grains out over ~2 ms first; wavetable grains continue undisturbed. Real-time safe.
    pub fn begin_swap(&mut self, map: Arc<SampleMap>) -> Option<Arc<SampleMap>> {
        if let Some(waiting) = self.next_map.as_mut() {
            return Some(std::mem::replace(waiting, map));
        }
        let any_sample_grain =
            self.active_count > 0 && self.grains.iter().any(|g| g.active && g.source == GranularSource::Sample);
        if !any_sample_grain {
            let old = std::mem::replace(&mut self.map, map);
            for v in self.voices.iter_mut() {
                if v.active {
                    v.zone = self.map.pick(v.note, v.vel) as u16;
                }
            }
            return Some(old);
        }
        self.next_map = Some(map);
        self.swap_left = self.swap_len;
        for g in self.grains.iter_mut() {
            g.swap_faded = 0;
        }
        None
    }

    /// Advance a pending sample-map swap by `n` samples. When the fade finishes and `can_retire`,
    /// installs the new map and returns the old one for the worker thread.
    pub fn advance_swap(&mut self, n: usize, can_retire: bool) -> Option<Arc<SampleMap>> {
        self.next_map.as_ref()?;
        self.swap_left = self.swap_left.saturating_sub(n as u32);
        if self.swap_left > 0 || !can_retire {
            return None;
        }
        for gi in 0..MAX_GRAINS {
            if self.grains[gi].active && self.grains[gi].source == GranularSource::Sample {
                self.deactivate_grain(gi);
            }
        }
        let next = self.next_map.take()?;
        let old = std::mem::replace(&mut self.map, next);
        for v in self.voices.iter_mut() {
            if v.active {
                v.zone = self.map.pick(v.note, v.vel) as u16;
            }
        }
        Some(old)
    }

    /// Whether a sample-map swap is currently fading out.
    pub fn swapping(&self) -> bool {
        self.next_map.is_some()
    }

    /// Silence `voice` and release its grains (called when its amp envelope finished or it switched
    /// to another engine).
    pub fn stop_voice(&mut self, voice: usize) {
        if let Some(v) = self.voices.get_mut(voice) {
            v.active = false;
            v.declick_l = 0.0;
            v.declick_r = 0.0;
        }
        if voice < MAX_VOICES {
            let mut mask = self.voice_grains[voice];
            while let Some(gi) = mask.pop() {
                self.deactivate_grain(gi);
            }
        }
    }

    /// Save `voice`'s state (plus pool & all voices' declick residuals) into the preallocated
    /// scratch snapshot before a 1× trial render on 2× oversampling entry.
    pub fn save_voice_state(&mut self, voice: usize) {
        let v = voice.min(MAX_VOICES - 1);
        let snap = &mut *self.snapshot;
        snap.voice_idx = v;
        snap.voice = self.voices[v];
        snap.grains = *self.grains;
        snap.voice_grains = self.voice_grains;
        snap.active_count = self.active_count;
        snap.age_seq = self.age_seq;
        for (dst, src) in snap.declick.iter_mut().zip(self.voices.iter()) {
            *dst = (src.declick_l, src.declick_r);
        }
    }

    /// Restore the snapshot saved by [`save_voice_state`](Self::save_voice_state).
    pub fn restore_voice_state(&mut self) {
        let snap = &*self.snapshot;
        self.voices[snap.voice_idx] = snap.voice;
        *self.grains = snap.grains;
        self.voice_grains = snap.voice_grains;
        self.active_count = snap.active_count;
        self.age_seq = snap.age_seq;
        for (dst, &(dl, dr)) in self.voices.iter_mut().zip(&snap.declick) {
            dst.declick_l = dl;
            dst.declick_r = dr;
        }
    }

    /// Number of currently active grains across all voices of this slot.
    #[inline]
    pub fn active_grains(&self) -> usize {
        self.active_count
    }

    /// Snapshot up to `out.len()` active grains as packed points `(pos, pan, amp)`.
    /// Returns `(total_active_grains, grain_cap, written_points)`. O(1) when silent.
    pub fn cloud_snapshot(&self, out: &mut [u32]) -> (usize, usize, usize) {
        let cap = self.settings.grain_cap(self.lanes.count);
        if self.active_count == 0 {
            return (0, cap, 0);
        }
        let mut all = Mask::EMPTY;
        for &m in &self.voice_grains {
            all = all.or(m);
        }
        let mut written = 0usize;
        let max_out = out.len();
        while written < max_out {
            let Some(gi) = all.pop() else { break };
            let g = &self.grains[gi];
            let amp = if g.delay > 0 { 0.0 } else { self.windows.sample(g.window, g.win_pos) };
            out[written] = pack_grain_point(g.norm_pos, g.pan, amp);
            written += 1;
        }
        (self.active_count, cap, written)
    }

    /// Spawn rate and grain length for the current settings and tempo.
    fn timing(&self) -> Timing {
        let s = &self.settings;
        let beat_s = 60.0 / self.tempo_bpm;
        let div_s = |i: usize| SYNC_DIV_BEATS[i.min(SYNC_DIV_BEATS.len() - 1)] as f32 * beat_s;
        let free_len = s.size_s.clamp(MIN_LEN_S, 0.5);
        let set_len = match s.length_mode {
            LengthMode::Sync => div_s(s.length_div),
            _ => free_len,
        };
        let (density_hz, len_s) = match s.density_mode {
            DensityMode::Grains => {
                let len = set_len.clamp(MIN_LEN_S, MAX_LEN_S);
                (s.grains.clamp(1.0, 64.0) / len, len)
            }
            mode => {
                let d = if mode == DensityMode::Sync { 1.0 / div_s(s.density_div) } else { s.density.max(0.0) };
                let len = if s.length_mode == LengthMode::Percent {
                    s.length_pct.clamp(0.01, 10.0) / d.max(1e-3)
                } else {
                    set_len
                };
                (d, len)
            }
        };
        Timing { density_hz: density_hz.min(MAX_DENSITY_HZ), len_s: len_s.clamp(MIN_LEN_S, MAX_LEN_S) }
    }

    #[inline]
    fn target_norm(&self, t: Timing) -> f32 {
        let s = &self.settings;
        let active_voices = self.voices.iter().filter(|v| v.active).count().max(1);
        let per_voice =
            (s.grain_cap(self.lanes.count) as f32 / active_voices as f32).min(s.max_grains.max(1) as f32).max(1.0);
        let per_lane = (per_voice / self.lanes.count as f32).max(1.0);
        let concurrent = (t.density_hz * t.len_s).min(per_lane);
        let overlap = concurrent * self.windows.energy_with_amount(s.window, s.win_amt);
        1.0 / overlap.max(1.0).sqrt()
    }

    /// Pick a grain slot in `0..cap`:
    /// 1. Free slot first (O(1) bit scan).
    /// 2. If `voice` is below its fair per-voice quota, steal from the voice holding the most
    ///    grains (preferring decay-half `win_pos >= 0.5` quietest/oldest, else most-progressed).
    /// 3. If `voice` already holds at least its fair quota, only steal one of its own grains in
    ///    late decay (`win_pos >= 0.7`, quietest/oldest); if all are still in their attack/body,
    ///    return `None` so active grains reach full window amplitude instead of being aborted early.
    fn alloc_grain_slot(&mut self, voice: usize, cap: usize) -> Option<usize> {
        let cap = cap.clamp(1, MAX_GRAINS);
        let mut used = Mask::EMPTY;
        for &m in &self.voice_grains {
            used = used.or(m);
        }
        let free = used.first_zero();
        if free < cap {
            return Some(free);
        }
        let cm = Mask::below(cap);
        let mut counts = [0u16; MAX_VOICES];
        for (vi, &m) in self.voice_grains.iter().enumerate() {
            counts[vi] = m.and(cm).count() as u16;
        }
        let active_voices = self.voices.iter().filter(|v| v.active).count().max(1);
        let min_per_voice = (cap / active_voices).max(1) as u16;
        let self_steal = counts[voice] >= min_per_voice;
        let victim_voice = if self_steal {
            voice
        } else {
            counts.iter().enumerate().max_by_key(|&(_, &c)| c).map(|(vi, _)| vi).unwrap_or(voice)
        };

        let decay_min = if self_steal { 0.7 } else { 0.5 };
        let mut m = self.voice_grains[victim_voice].and(cm);
        // Pass 1: grains in their decay tail (`win_pos >= decay_min`), quietest then oldest.
        let mut best_decay: Option<(usize, f32, u32)> = None;
        // Pass 2 fallback (cross-voice quota only): most progressed / oldest grain.
        let mut best_oldest: Option<(usize, f32, u32)> = None;
        while let Some(i) = m.pop() {
            let g = &self.grains[i];
            if g.win_pos >= decay_min {
                let w = self.windows.sample(g.window, g.win_pos);
                let better = match best_decay {
                    None => true,
                    Some((_, bw, ba)) => w < bw - 1e-4 || ((w - bw).abs() <= 1e-4 && g.age < ba),
                };
                if better {
                    best_decay = Some((i, w, g.age));
                }
            }
            if !self_steal {
                let better = match best_oldest {
                    None => true,
                    Some((_, bp, ba)) => g.win_pos > bp + 1e-4 || ((g.win_pos - bp).abs() <= 1e-4 && g.age < ba),
                };
                if better {
                    best_oldest = Some((i, g.win_pos, g.age));
                }
            }
        }
        let best_i = best_decay.map(|(i, _, _)| i).or_else(|| best_oldest.map(|(i, _, _)| i))?;

        // Fold the stolen grain's last sample into its owner voice's declick residual (no click).
        let stolen = self.grains[best_i];
        if stolen.active && (stolen.voice as usize) < MAX_VOICES {
            let ov = &mut self.voices[stolen.voice as usize];
            ov.declick_l += stolen.last_l;
            ov.declick_r += stolen.last_r;
        }
        Some(best_i)
    }

    /// Spawn one grain per unison lane for `voice` at block offset `at` (render-rate samples).
    /// `period` is the spawn period in render-rate samples (spawn pattern spacing), `win_start`
    /// the initial window phase (jump start). Returns how many grains started.
    fn spawn_event(&mut self, voice: usize, origin: f32, at: u32, period: f64, len_s: f32, win_start: f32) -> usize {
        let s = self.settings;
        if s.source == GranularSource::Sample && self.next_map.is_some() {
            return 0;
        }
        let cap = s.grain_cap(self.lanes.count);
        let lane_n = self.lanes.count;
        let mut started = 0;
        for u in 0..lane_n {
            let (lane_spread, lane_ratio, lane_pan, lane_gain) =
                (self.lanes.spread[u], self.lanes.ratio[u], self.lanes.pan[u], self.lanes.gain[u]);
            if self.voice_grains[voice].count() >= s.max_grains.max(1) as usize {
                break;
            }
            let Some(slot) = self.alloc_grain_slot(voice, cap) else { break };
            let v = &mut self.voices[voice];
            let spray_off = s.spray * 0.5 * v.rng.next_bipolar();
            let lane_pos =
                if lane_n > 1 { 0.5 * (lane_spread * s.uni_span + v.lane_off[u] * s.uni_start) } else { 0.0 };
            let norm_pos = (origin + spray_off + lane_pos).clamp(0.0, 1.0);
            let pitch_st = s.pitch_spread * v.rng.next_bipolar();
            let pitch_ratio = 2f64.powf(pitch_st as f64 / 12.0) * lane_ratio;
            let pan = (s.pan_spread * v.rng.next_bipolar() + lane_pan).clamp(-1.0, 1.0);
            let reverse = (s.reverse > 0.0 && v.rng.next_unipolar() < s.reverse) != s.reverse_all;
            let len_mul = if s.len_rand > 0.0 { (s.len_rand * v.rng.next_bipolar()).exp2() } else { 1.0 };
            let level = if s.level_rand > 0.0 { 1.0 - s.level_rand * v.rng.next_unipolar() } else { 1.0 };
            let shape = if s.win_amt < 1.0 || s.win_skew != 0.0 || s.win_amt_rand > 0.0 || s.win_skew_rand > 0.0 {
                let a = s.win_amt + if s.win_amt_rand > 0.0 { s.win_amt_rand * v.rng.next_bipolar() } else { 0.0 };
                let k = s.win_skew + if s.win_skew_rand > 0.0 { s.win_skew_rand * v.rng.next_bipolar() } else { 0.0 };
                WinShape::new(a, k)
            } else {
                WinShape::PLAIN
            };
            let delay = match (s.spawn, u) {
                (_, 0) | (SpawnPattern::Together, _) => 0.0,
                (SpawnPattern::Even, _) => period * u as f64 / lane_n as f64,
                (SpawnPattern::Exp, _) => {
                    let x = u as f64 / lane_n as f64;
                    period * x * x
                }
                (SpawnPattern::Random, _) => period * v.rng.next_unipolar() as f64,
            };
            let len_samples = ((len_s * len_mul).clamp(MIN_LEN_S, MAX_LEN_S) * self.sample_rate).max(8.0);
            let win_inc = 1.0 / len_samples;
            let gain = lane_gain * level;
            let (gl, gr) = pan_gains(pan);
            let (pos, zone, gain_l, gain_r, wt_frame) = match s.source {
                GranularSource::Sample => {
                    let z = self.map.zone(v.zone as usize);
                    let hi = (z.sample.len().saturating_sub(1)) as f64;
                    let mut p = (norm_pos as f64 * hi).clamp(0.0, hi);
                    if s.loop_grains {
                        let (a, b) =
                            (s.loop_start.min(s.loop_end) as f64 * hi, s.loop_start.max(s.loop_end) as f64 * hi);
                        if b - a >= MIN_LOOP_FRAMES {
                            p = p.clamp(a, b);
                        }
                    }
                    let stereo = z.sample.channels() == 2;
                    let (gain_l, gain_r) = if stereo {
                        // Stereo sample: balance pan (unity at centre, matches SamplerEngine).
                        (
                            (gl * std::f32::consts::SQRT_2).min(1.0) * z.gain * gain,
                            (gr * std::f32::consts::SQRT_2).min(1.0) * z.gain * gain,
                        )
                    } else {
                        // Mono sample: equal-power scaled by SQRT_2 so voice equal-power pan gives
                        // unity power at both centre (0.707, 0.707) and hard pan (1.0, 0.0) and
                        // mono FM tap 0.5*(l+r) is 0 dB at pan_spread = 0.
                        (gl * std::f32::consts::SQRT_2 * z.gain * gain, gr * std::f32::consts::SQRT_2 * z.gain * gain)
                    };
                    (p, v.zone, gain_l, gain_r, 0.0)
                }
                GranularSource::Wavetable => {
                    // Random start phase so overlapping wavetable grains sum incoherently (equal power).
                    let p = v.rng.next_unipolar() as f64 * FRAME_SIZE as f64;
                    (p, 0, gl * std::f32::consts::SQRT_2 * gain, gr * std::f32::consts::SQRT_2 * gain, norm_pos)
                }
            };
            self.age_seq = self.age_seq.wrapping_add(1);
            let grain = Grain {
                active: true,
                voice: voice as u8,
                source: s.source,
                window: s.window,
                reverse,
                zone,
                delay: (at as f64 + delay).min(u32::MAX as f64) as u32,
                pos,
                norm_pos,
                wt_frame,
                pitch_ratio,
                win_pos: win_start,
                win_inc,
                shape,
                pan,
                gain_l,
                gain_r,
                age: self.age_seq,
                last_l: 0.0,
                last_r: 0.0,
                swap_faded: 0,
            };
            self.activate_grain(slot, grain);
            started += 1;
        }
        started
    }

    /// Loop region for sample grains of a zone with `len` frames.
    fn loop_span(&self, len: usize) -> LoopSpan {
        let s = &self.settings;
        if !s.loop_grains || len < 2 {
            return LoopSpan::default();
        }
        let hi = (len - 1) as f64;
        let ls = s.loop_start.min(s.loop_end).clamp(0.0, 1.0) as f64 * hi;
        let le = s.loop_start.max(s.loop_end).clamp(0.0, 1.0) as f64 * hi;
        let l = le - ls;
        if l < MIN_LOOP_FRAMES {
            return LoopSpan::default();
        }
        let xf = (s.crossfade.clamp(0.0, 0.5) as f64 * l).floor();
        let jump_f = if ls >= xf { l } else { l - xf };
        let jump_r = if hi - le >= xf { l } else { l - xf };
        LoopSpan { on: true, ls, le, xf_f: xf, xf_r: xf, jump_f, jump_r }
    }

    /// Interior run of a sample grain (no boundary, seam or swap fade inside): plain window when
    /// the grain has no skew or amount, so the default path costs what it did before shaping.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn sample_run<const HERMITE: bool, const STEREO: bool, const REV: bool>(
        lut: &[f32; WINDOW_LEN + 1],
        sh: &WinShape,
        bl: &[f32],
        br: &[f32],
        gl: f32,
        gr: f32,
        p: &mut f64,
        inc: &mut f64,
        dinc: f64,
        wx: &mut f32,
        dwx: f32,
        ol: &mut [f32],
        or: &mut [f32],
    ) -> (f32, f32) {
        let plain = sh.amt == 1.0 && sh.ka == 1.0 && sh.kb == 1.0;
        let (mut pp, mut ii, mut xx) = (*p, *inc, *wx);
        let (mut last_l, mut last_r) = (0.0, 0.0);
        for (l_out, r_out) in ol.iter_mut().zip(or.iter_mut()) {
            let w = if plain { read_win(lut, xx) } else { shaped_win(lut, xx, sh) };
            let idx = pp as usize;
            let t = (pp - idx as f64) as f32;
            let raw_l = read_sample_at::<HERMITE>(bl, idx, t) * w;
            let l = raw_l * gl;
            let r = if STEREO { read_sample_at::<HERMITE>(br, idx, t) * w * gr } else { raw_l * gr };
            *l_out += l;
            *r_out += r;
            last_l = l;
            last_r = r;
            if REV {
                pp -= ii;
            } else {
                pp += ii;
            }
            ii += dinc;
            xx += dwx;
        }
        *p = pp;
        *inc = ii;
        *wx = xx;
        (last_l, last_r)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_sample_grain<const HERMITE: bool, const STEREO: bool>(
        lut: &[f32; WINDOW_LEN + 1],
        sample: &SampleData,
        g: &mut Grain,
        inc0: f64,
        dinc: f64,
        win_scale: f32,
        swap_fade: Option<(u32, u32)>,
        lp: LoopSpan,
        sl: &mut [f32],
        sr: &mut [f32],
    ) {
        let (bl, br) = (sample.guarded(0), sample.guarded(1));
        let len = sample.len();
        let hi = (len.saturating_sub(1)) as f64;
        let n = sl.len().min(sr.len());
        if n == 0 || !g.active {
            return;
        }
        let gl = g.gain_l;
        let gr = g.gain_r;
        let wi = g.win_inc * win_scale;
        if gl == 0.0 && gr == 0.0 {
            g.win_pos += wi * n as f32;
            if g.win_pos >= 1.0 {
                g.active = false;
            }
            return;
        }
        let sh = g.shape;
        let mut inc = inc0;
        let mut wp = g.win_pos;
        let mut wx = wp * WINDOW_LEN as f32;
        let dwx = wi * WINDOW_LEN as f32;
        let mut p = g.pos.clamp(0.0, hi);
        let mut rev = g.reverse;
        let mut last_l = 0.0f32;
        let mut last_r = 0.0f32;
        let (swap_f0, swap_len) = swap_fade.unwrap_or((0, 0));

        if len <= 1 {
            wp += wi * n as f32;
            g.win_pos = wp;
            if wp >= 1.0 {
                g.active = false;
            }
            return;
        }

        let inc_max = inc0.max(inc0 + dinc * n as f64);
        let mut i = 0usize;
        while i < n && wp < 1.0 {
            let win_steps = (((1.0 - wp) / wi).ceil() as usize).max(1).min(n - i);
            let interior = if swap_len == 0 && inc_max > 0.0 {
                let dist = match (lp.on, rev) {
                    (false, true) => p,
                    (false, false) => hi - p,
                    (true, true) => p - (lp.ls + lp.xf_r),
                    (true, false) => (lp.le - lp.xf_f) - p,
                };
                ((dist.max(0.0) / inc_max).floor() as usize).min(win_steps)
            } else if swap_len == 0 && inc_max <= 0.0 {
                win_steps
            } else {
                0
            };
            if interior > 0 {
                let (ol, or) = (&mut sl[i..i + interior], &mut sr[i..i + interior]);
                let (ll, lr) = if rev {
                    Self::sample_run::<HERMITE, STEREO, true>(
                        lut, &sh, bl, br, gl, gr, &mut p, &mut inc, dinc, &mut wx, dwx, ol, or,
                    )
                } else {
                    Self::sample_run::<HERMITE, STEREO, false>(
                        lut, &sh, bl, br, gl, gr, &mut p, &mut inc, dinc, &mut wx, dwx, ol, or,
                    )
                };
                last_l = ll;
                last_r = lr;
                wp += wi * interior as f32;
                i += interior;
                continue;
            }
            // Boundary, loop-crossfade or swap-fade sample.
            let mut w = shaped_win(lut, wx, &sh);
            if swap_len > 0 {
                let sg = (1.0 - swap_f0.saturating_add(i as u32 + 1) as f32 / swap_len as f32).max(0.0);
                w *= sg;
            }
            let read = |q: f64| -> (f32, f32) {
                let q = q.clamp(0.0, hi);
                let idx = q as usize;
                let t = (q - idx as f64) as f32;
                let l = read_sample_at::<HERMITE>(bl, idx, t);
                (l, if STEREO { read_sample_at::<HERMITE>(br, idx, t) } else { l })
            };
            let (mut raw_l, mut raw_r) = read(p);
            if lp.on {
                // Equal-power crossfade into the audio one jump away before the seam.
                let (fade, other) = if !rev && lp.xf_f > 0.0 && p > lp.le - lp.xf_f {
                    (((p - (lp.le - lp.xf_f)) / lp.xf_f).min(1.0) as f32, p - lp.jump_f)
                } else if rev && lp.xf_r > 0.0 && p < lp.ls + lp.xf_r {
                    ((((lp.ls + lp.xf_r) - p) / lp.xf_r).min(1.0) as f32, p + lp.jump_r)
                } else {
                    (0.0, p)
                };
                if fade > 0.0 {
                    let (ol, or) = read(other);
                    let (a, b) = ((1.0 - fade).sqrt(), fade.sqrt());
                    raw_l = raw_l * a + ol * b;
                    raw_r = raw_r * a + or * b;
                }
            }
            let l = raw_l * w * gl;
            let r = raw_r * w * gr;
            sl[i] += l;
            sr[i] += r;
            last_l = l;
            last_r = r;
            let mut np = if rev { p - inc } else { p + inc };
            inc += dinc;
            if lp.on {
                // Looping grain: wrap at the seam (the crossfade already blended toward it).
                if !rev && np >= lp.le {
                    np -= lp.jump_f;
                } else if rev && np <= lp.ls {
                    np += lp.jump_r;
                }
                if !(lp.ls..=lp.le).contains(&np) {
                    np = fold_region(np, lp.ls, lp.le - lp.ls, false);
                }
            } else if np > hi {
                // Ping-pong reflection at sample boundaries (no hard jump).
                let over = (np - hi) % (2.0 * hi);
                if over <= hi {
                    np = hi - over;
                    rev = true;
                } else {
                    np = over - hi;
                    rev = false;
                }
            } else if np < 0.0 {
                let over = (-np) % (2.0 * hi);
                if over <= hi {
                    np = over;
                    rev = false;
                } else {
                    np = 2.0 * hi - over;
                    rev = true;
                }
            }
            p = np.clamp(0.0, hi);
            wp += wi;
            wx += dwx;
            i += 1;
        }
        g.pos = p;
        g.norm_pos = if hi > 0.0 { (p / hi) as f32 } else { 0.0 };
        g.reverse = rev;
        g.win_pos = wp;
        g.last_l = last_l;
        g.last_r = last_r;
        if swap_len > 0 {
            g.swap_faded = swap_f0.saturating_add(n as u32).min(swap_len);
        }
        if wp >= 1.0 {
            g.active = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_wt_grain<const HERMITE: bool, const MORPH: bool>(
        lut: &[f32; WINDOW_LEN + 1],
        f0: FrameRef,
        f1: FrameRef,
        frac: f32,
        g: &mut Grain,
        inc0: f64,
        dinc: f64,
        win_scale: f32,
        sl: &mut [f32],
        sr: &mut [f32],
    ) {
        let n = sl.len().min(sr.len());
        if n == 0 || !g.active {
            return;
        }
        let gl = g.gain_l;
        let gr = g.gain_r;
        let wi = g.win_inc * win_scale;
        if gl == 0.0 && gr == 0.0 {
            g.win_pos += wi * n as f32;
            if g.win_pos >= 1.0 {
                g.active = false;
            }
            return;
        }
        let sh = g.shape;
        let mut p = g.pos;
        let mut inc = inc0;
        let mut wp = g.win_pos;
        let mut wx = wp * WINDOW_LEN as f32;
        let dwx = wi * WINDOW_LEN as f32;
        let fsize = FRAME_SIZE as f64;
        let mut last_l = 0.0f32;
        let mut last_r = 0.0f32;
        let steps = (((1.0 - wp) / wi).ceil() as usize).max(1).min(n);
        let plain = sh.amt == 1.0 && sh.ka == 1.0 && sh.kb == 1.0;

        if g.reverse {
            for (l_out, r_out) in sl[..steps].iter_mut().zip(sr[..steps].iter_mut()) {
                let w = if plain { read_win(lut, wx) } else { shaped_win(lut, wx, &sh) };
                let s = read_wt::<HERMITE, MORPH>(f0, f1, frac, p) * w;
                let l = s * gl;
                let r = s * gr;
                *l_out += l;
                *r_out += r;
                last_l = l;
                last_r = r;
                p -= inc;
                if p < 0.0 {
                    p += fsize;
                    if p < 0.0 {
                        p = p.rem_euclid(fsize);
                    }
                }
                inc += dinc;
                wx += dwx;
            }
        } else {
            for (l_out, r_out) in sl[..steps].iter_mut().zip(sr[..steps].iter_mut()) {
                let w = if plain { read_win(lut, wx) } else { shaped_win(lut, wx, &sh) };
                let s = read_wt::<HERMITE, MORPH>(f0, f1, frac, p) * w;
                let l = s * gl;
                let r = s * gr;
                *l_out += l;
                *r_out += r;
                last_l = l;
                last_r = r;
                p += inc;
                if p >= fsize {
                    p -= fsize;
                    if p >= fsize {
                        p = p.rem_euclid(fsize);
                    }
                }
                inc += dinc;
                wx += dwx;
            }
        }
        wp += wi * steps as f32;
        g.pos = p;
        g.win_pos = wp;
        g.last_l = last_l;
        g.last_r = last_r;
        if wp >= 1.0 {
            g.active = false;
        }
    }

    /// Render one sample grain with the right interpolation / channel variant.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_sample(
        hermite_on: bool,
        stereo: bool,
        lut: &[f32; WINDOW_LEN + 1],
        sample: &SampleData,
        g: &mut Grain,
        inc0: f64,
        dinc: f64,
        win_scale: f32,
        swap_fade: Option<(u32, u32)>,
        lp: LoopSpan,
        sl: &mut [f32],
        sr: &mut [f32],
    ) {
        match (hermite_on, stereo) {
            (true, false) => {
                Self::render_sample_grain::<true, false>(lut, sample, g, inc0, dinc, win_scale, swap_fade, lp, sl, sr)
            }
            (true, true) => {
                Self::render_sample_grain::<true, true>(lut, sample, g, inc0, dinc, win_scale, swap_fade, lp, sl, sr)
            }
            (false, false) => {
                Self::render_sample_grain::<false, false>(lut, sample, g, inc0, dinc, win_scale, swap_fade, lp, sl, sr)
            }
            (false, true) => {
                Self::render_sample_grain::<false, true>(lut, sample, g, inc0, dinc, win_scale, swap_fade, lp, sl, sr)
            }
        }
    }

    /// Render one wavetable grain with the right interpolation / morph variant.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_wt(
        hermite_on: bool,
        lut: &[f32; WINDOW_LEN + 1],
        f0: FrameRef,
        f1: FrameRef,
        frac: f32,
        g: &mut Grain,
        inc0: f64,
        dinc: f64,
        win_scale: f32,
        sl: &mut [f32],
        sr: &mut [f32],
    ) {
        match (hermite_on, frac > 0.0) {
            (true, true) => Self::render_wt_grain::<true, true>(lut, f0, f1, frac, g, inc0, dinc, win_scale, sl, sr),
            (true, false) => Self::render_wt_grain::<true, false>(lut, f0, f1, 0.0, g, inc0, dinc, win_scale, sl, sr),
            (false, true) => Self::render_wt_grain::<false, true>(lut, f0, f1, frac, g, inc0, dinc, win_scale, sl, sr),
            (false, false) => Self::render_wt_grain::<false, false>(lut, f0, f1, 0.0, g, inc0, dinc, win_scale, sl, sr),
        }
    }

    /// Scan speed of `voice` in normalized units per second, and whether it scales with the
    /// source length (`false` for [`ScanMode::LengthToBpm`]).
    fn scan_speed(&self, voice: usize) -> (f64, bool) {
        let s = &self.settings;
        let (base, per_source) = match s.scan_mode {
            ScanMode::Free => (s.scan * s.scan_range, true),
            ScanMode::TempoLock => (s.scan * s.scan_range * self.tempo_bpm / 120.0, true),
            ScanMode::LengthToBpm => {
                let beats = SYNC_DIV_BEATS[s.scan_div.min(SYNC_DIV_BEATS.len() - 1)] as f32;
                (self.tempo_bpm / 60.0 / beats, false)
            }
        };
        if base == 0.0 {
            return (0.0, per_source);
        }
        let dir = if s.scan_reverse { -1.0 } else { 1.0 };
        let kt = if s.scan_keytrack { ((self.voices[voice].note as f32 - 60.0) / 12.0).exp2() } else { 1.0 };
        ((base * dir * kt) as f64, per_source)
    }
}

impl Engine for GranularEngine {
    fn prepare(&mut self, sr: f32, _max_block: usize) {
        self.sample_rate = sr.max(1.0);
        self.swap_len = ((0.002 * self.sample_rate).round() as u32).max(16);
        // ~1.5 ms exponential decay for stolen-grain declick residual (1× and 2× OS).
        self.declick_coef = (-1.0 / (0.0015 * self.sample_rate)).exp();
        self.declick_coef_2x = (-1.0 / (0.0015 * 2.0 * self.sample_rate)).exp();
        // ~15 ms smoothing per control block for equal-power density normalization.
        self.norm_coef = 1.0 - (-(CONTROL_BLOCK as f32) / (0.015 * self.sample_rate)).exp();
    }

    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32) {
        if voice >= MAX_VOICES {
            return;
        }
        // Clear any leftover grains from a previous note on this voice.
        let mut mask = self.voice_grains[voice];
        while let Some(gi) = mask.pop() {
            self.deactivate_grain(gi);
        }
        let vel = (velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
        let zone = self.map.pick(note, vel) as u16;
        // Lane offsets come from their own stream so the grain stream stays as before.
        let mut lane_rng = XorShift32::new(hash_seed(seed ^ 0x5bd1_e995, (voice as u32) << 16 | note as u32));
        let mut lane_off = [0.0f32; MAX_UNISON];
        for o in lane_off.iter_mut().skip(1) {
            *o = lane_rng.next_bipolar();
        }
        self.voices[voice] = GranularVoice {
            active: true,
            fresh: true,
            note,
            vel,
            zone,
            scan_offset: 0.0,
            sched: 0.0,
            rng: XorShift32::new(hash_seed(seed, (voice as u32) << 16 | note as u32)),
            norm_gain: 1.0,
            declick_l: 0.0,
            declick_r: 0.0,
            lane_off,
        };
        // Compute target_norm after marking the voice active so polyphony share includes this voice.
        self.voices[voice].norm_gain = self.target_norm(self.timing());
    }

    fn note_off(&mut self, _voice: usize) {}

    fn process(
        &mut self,
        voice: usize,
        out: [&mut [f32]; 2],
        mf: &ModFrame,
        _pm: Option<&[f32]>,
        mono: Option<&mut [f32]>,
    ) {
        let [out_l, out_r] = out;
        let n = out_l.len().min(out_r.len()).min(CONTROL_BLOCK);
        if n == 0 || voice >= MAX_VOICES {
            return;
        }
        if !self.voices[voice].active {
            if let Some(m) = mono {
                let k = n.min(m.len());
                m[..k].fill(0.0);
            }
            return;
        }

        // This voice's modulation applies to everything the block reads from the settings
        // (timing, spawning); restored at the end of the block.
        let vm = self.voice_mod[voice];
        let saved = if vm != GranularVoiceMod::default() {
            let base = self.settings;
            self.settings = vm.apply(&base);
            Some(base)
        } else {
            None
        };
        let s = self.settings;
        self.lanes.update(mf.unison, mf.detune_cents, mf.width, s.uni_stack, s.uni_curve, s.uni_blend);
        let timing = self.timing();
        let eff_sr = self.sample_rate / self.rate_scale;
        let (scan, scan_per_source) = if s.manual {
            // Manual: the position alone places the grains; a scan in progress is dropped.
            self.voices[voice].scan_offset = 0.0;
            (0.0, true)
        } else {
            self.scan_speed(voice)
        };

        // Scan region: the whole source, or the loop region (end before start reverses the scan).
        let (region_lo, region_len, scan) = if s.loop_mode == GrainLoop::Off {
            (0.0, 1.0, scan)
        } else {
            let (a, b) = (s.loop_start.clamp(0.0, 1.0) as f64, s.loop_end.clamp(0.0, 1.0) as f64);
            let flip = if b < a { -1.0 } else { 1.0 };
            (a.min(b), (a - b).abs().max(1e-4), scan * flip)
        };

        // MPE Slide offsets mf.position relative to base position; combine with scan_offset.
        let slide_pos = mf.position[0] as f64;
        let origin = match s.loop_mode {
            GrainLoop::Off if scan != 0.0 => (slide_pos + self.voices[voice].scan_offset).rem_euclid(1.0) as f32,
            GrainLoop::Off => slide_pos.clamp(0.0, 1.0) as f32,
            // Position 0..1 spans the loop region.
            mode => fold_region(
                region_lo + slide_pos.clamp(0.0, 1.0) * region_len + self.voices[voice].scan_offset,
                region_lo,
                region_len,
                mode == GrainLoop::PingPong,
            ) as f32,
        };

        // Slicing: the grain origin jumps to the start of its slice.
        let origin = if s.slices >= 2 {
            let n = s.slices as f32;
            (origin * n).floor().min(n - 1.0) / n
        } else {
            origin
        };

        // Advance scan offset for the next block.
        if scan != 0.0 {
            let dt = n as f64 / eff_sr as f64;
            let step = if scan_per_source {
                let dur_s = match s.source {
                    GranularSource::Sample => {
                        let smp = &*self.map.zone(self.voices[voice].zone as usize).sample;
                        (smp.len() as f64 / smp.rate().max(1.0) as f64).max(0.01)
                    }
                    GranularSource::Wavetable => 1.0,
                };
                scan * dt / dur_s
            } else {
                scan * dt * region_len
            };
            let wrap = match s.loop_mode {
                GrainLoop::Off => 1.0,
                GrainLoop::Forward => region_len,
                GrainLoop::PingPong => 2.0 * region_len,
            };
            self.voices[voice].scan_offset = (self.voices[voice].scan_offset + step).rem_euclid(wrap);
        }

        // Sample-accurate grain scheduler: pause while a sample swap fades out so deferred notes
        // trigger their first grain immediately once the new map installs (no full-period delay).
        // Each grain carries its start offset in `delay`.
        let swap_blocking = s.source == GranularSource::Sample && self.next_map.is_some();
        if timing.density_hz > 0.0 && !swap_blocking {
            let period = eff_sr as f64 / timing.density_hz as f64;
            if self.voices[voice].fresh && s.jump_start {
                // Jump start: this voice's share of the cloud at once, window phases staggered as
                // in steady state.
                let active_voices = self.voices.iter().filter(|v| v.active).count().max(1);
                let per_voice =
                    (s.grain_cap(self.lanes.count) as f32 / active_voices as f32).min(s.max_grains.max(1) as f32);
                let per_lane = (per_voice / self.lanes.count as f32).max(1.0);
                let k = (timing.density_hz * timing.len_s).min(per_lane).round().max(1.0) as usize;
                for j in 1..k {
                    self.spawn_event(voice, origin, 0, period, timing.len_s, j as f32 / k as f32);
                }
            }
            // Cleared only once the note really started spawning, so a swap-blocked or silent
            // first block still gets its jump start later.
            self.voices[voice].fresh = false;
            let mut events = 0usize;
            while self.voices[voice].sched < n as f64 {
                let spawn_at = (self.voices[voice].sched.max(0.0) as usize).min(n - 1) as u32;
                self.spawn_event(voice, origin, spawn_at, period, timing.len_s, 0.0);
                let jitter = 1.0 + s.spray as f64 * 0.5 * self.voices[voice].rng.next_bipolar() as f64;
                self.voices[voice].sched += (period * jitter.max(0.1)).max(1.0);
                events += 1;
                if events >= MAX_SPAWNS_PER_BLOCK {
                    self.voices[voice].sched = self.voices[voice].sched.max(n as f64);
                    break;
                }
            }
            self.voices[voice].sched -= n as f64;
        }

        let mut sl = [0.0f32; CONTROL_BLOCK];
        let mut sr = [0.0f32; CONTROL_BLOCK];
        let (sl, sr) = (&mut sl[..n], &mut sr[..n]);

        // Smooth equal-power overlap normalization across the block (scaled for sub-blocks & 2×).
        let norm0 = self.voices[voice].norm_gain;
        let norm_target = self.target_norm(timing);
        let norm_step = (self.norm_coef * (n as f32 / CONTROL_BLOCK as f32) * self.rate_scale).min(1.0);
        let norm1 = norm0 + norm_step * (norm_target - norm0);
        self.voices[voice].norm_gain = norm1;

        // Render only active grains belonging to `voice` via its bitmask.
        let hermite_on = mf.interp == InterpMode::Hermite;
        let swapping = self.next_map.is_some();
        let swap_elapsed = self.swap_len.saturating_sub(self.swap_left);
        let f0_hz = mf.freq_hz[0].max(0.0) as f64;
        let f1_hz = mf.freq_hz[1].max(0.0) as f64;
        let win_scale = self.rate_scale;
        let inv_n = 1.0 / n as f64;
        let wt_base_k = FRAME_SIZE as f64 / self.sample_rate as f64;
        let nf = self.table.num_frames();

        // Hoist sample zone & root_hz once per voice (all sample grains of a voice share its zone).
        let voice_zone_idx = self.voices[voice].zone as usize;
        let mut cached_zone: Option<(u16, f64, bool, LoopSpan)> = None;

        let mut mask = self.voice_grains[voice];
        while let Some(gi) = mask.pop() {
            // A grain spawned mid-block (or delayed by the spawn pattern) starts at its offset.
            let start_j = {
                let g = &mut self.grains[gi];
                if g.delay as usize >= n {
                    g.delay -= n as u32;
                    continue;
                }
                let d = g.delay as usize;
                g.delay = 0;
                d
            };
            let len_j = n - start_j;
            if len_j == 0 {
                continue;
            }
            let source = self.grains[gi].source;
            let finished = match source {
                GranularSource::Sample => {
                    let z_idx = self.grains[gi].zone;
                    let (base_k, stereo, lp) = match cached_zone {
                        Some((zi, k, st, lp)) if zi == z_idx => (k, st, lp),
                        _ => {
                            let zone = self.map.zone(z_idx as usize);
                            let root = s.root as f64 + zone.root as f64 - 60.0 - zone.tune as f64 / 100.0;
                            let root_hz = 440.0 * 2f64.powf((root - 69.0) / 12.0);
                            let k = zone.sample.rate() as f64 / self.sample_rate as f64 / root_hz;
                            let st = zone.sample.channels() == 2;
                            let lp = self.loop_span(zone.sample.len());
                            cached_zone = Some((z_idx, k, st, lp));
                            (k, st, lp)
                        }
                    };
                    let sample = &*self.map.zone(z_idx as usize).sample;
                    let g = &mut self.grains[gi];
                    let lut = self.windows.lut(g.window);
                    let k = base_k * g.pitch_ratio;
                    let inc0 = (f0_hz * k).min(MAX_INC);
                    let inc1 = (f1_hz * k).min(MAX_INC);
                    let dinc = (inc1 - inc0) * inv_n;
                    let inc_start = inc0 + dinc * start_j as f64;
                    let fade = if swapping { Some(g.swap_faded.max(swap_elapsed)) } else { None };
                    match fade {
                        Some(f0) if f0 >= self.swap_len => {
                            g.swap_faded = self.swap_len;
                            g.win_pos += g.win_inc * win_scale * len_j as f32;
                            if g.win_pos >= 1.0 {
                                g.active = false;
                            }
                        }
                        _ => Self::dispatch_sample(
                            hermite_on,
                            stereo,
                            lut,
                            sample,
                            g,
                            inc_start,
                            dinc,
                            win_scale,
                            fade.map(|f0| (f0, self.swap_len)),
                            lp,
                            &mut sl[start_j..],
                            &mut sr[start_j..],
                        ),
                    }
                    !g.active
                }
                GranularSource::Wavetable => {
                    let g = &mut self.grains[gi];
                    let lut = self.windows.lut(g.window);
                    let k = wt_base_k * g.pitch_ratio;
                    let inc0 = (f0_hz * k).min(FRAME_SIZE as f64 * 0.45);
                    let inc1 = (f1_hz * k).min(FRAME_SIZE as f64 * 0.45);
                    let dinc = (inc1 - inc0) * inv_n;
                    let inc_start = inc0 + dinc * start_j as f64;
                    let peak_hz = (f0_hz.max(f1_hz) * g.pitch_ratio) as f32;
                    let level = Wavetable::level_for(peak_hz, self.sample_rate);
                    let fpos = g.wt_frame.clamp(0.0, 1.0) * (nf.saturating_sub(1)) as f32;
                    let fi0 = (fpos as usize).min(nf - 1);
                    let fi1 = (fi0 + 1).min(nf - 1);
                    let frac = if fi1 > fi0 { fpos - fi0 as f32 } else { 0.0 };
                    let f0 = self.table.frame(level, fi0);
                    let f1 = self.table.frame(level, fi1);
                    Self::dispatch_wt(
                        hermite_on,
                        lut,
                        f0,
                        f1,
                        frac,
                        g,
                        inc_start,
                        dinc,
                        win_scale,
                        &mut sl[start_j..],
                        &mut sr[start_j..],
                    );
                    !g.active
                }
            };
            if finished {
                self.voice_grains[voice].clear(gi);
                self.active_count = self.active_count.saturating_sub(1);
            }
        }

        // Apply stolen-grain declick decay residual (if any).
        let v = &mut self.voices[voice];
        if v.declick_l.abs() > 1e-7 || v.declick_r.abs() > 1e-7 {
            let c = if self.rate_scale < 0.75 { self.declick_coef_2x } else { self.declick_coef };
            let (mut dl, mut dr) = (v.declick_l, v.declick_r);
            for (l, r) in sl.iter_mut().zip(sr.iter_mut()) {
                dl *= c;
                dr *= c;
                *l += dl;
                *r += dr;
            }
            v.declick_l = if dl.abs() > 1e-7 { dl } else { 0.0 };
            v.declick_r = if dr.abs() > 1e-7 { dr } else { 0.0 };
        }

        // Apply equal-power density normalization ramp.
        let dn = (norm1 - norm0) / n as f32;
        let mut ng = norm0;
        for (l, r) in sl.iter_mut().zip(sr.iter_mut()) {
            *l *= ng;
            *r *= ng;
            ng += dn;
        }

        if let Some(m) = mono {
            for ((m, l), r) in m.iter_mut().zip(sl.iter()).zip(sr.iter()) {
                *m = 0.5 * (l + r);
            }
        }

        // Voice level ramp and pan: balance pan for stereo samples (unity at centre), equal-power
        // pan for mono samples & wavetables (unity power at both centre and hard pan).
        let stereo_voice = s.source == GranularSource::Sample && self.map.zone(voice_zone_idx).sample.channels() == 2;
        let (gl, gr) = pan_gains(mf.pan);
        let (gl, gr) = if stereo_voice {
            ((gl * std::f32::consts::SQRT_2).min(1.0), (gr * std::f32::consts::SQRT_2).min(1.0))
        } else {
            (gl, gr)
        };
        let (l0, l1) = (mf.level[0], mf.level[1]);
        let dl = (l1 - l0) / n as f32;
        let mut g = l0;
        for ((ol, or), (&l, &r)) in out_l[..n].iter_mut().zip(&mut out_r[..n]).zip(sl.iter().zip(sr.iter())) {
            *ol += l * g * gl;
            *or += r * g * gr;
            g += dl;
        }
        if let Some(base) = saved {
            self.settings = base;
        }
    }

    fn shift_phase(&mut self, _voice: usize, _radians: f64) {}

    fn reset(&mut self) {
        *self.voices = [GranularVoice::default(); MAX_VOICES];
        self.voice_mod = [GranularVoiceMod::default(); MAX_VOICES];
        for g in self.grains.iter_mut() {
            g.active = false;
        }
        self.voice_grains = [Mask::EMPTY; MAX_VOICES];
        self.active_count = 0;
        self.swap_left = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use schachtel_dsp::wavetable::basic_shapes;

    const SR: f32 = 48_000.0;

    fn mf(freq: f32, pos: f32) -> ModFrame {
        ModFrame {
            freq_hz: [freq; 2],
            level: [1.0; 2],
            pan: 0.0,
            position: [pos; 2],
            unison: 1,
            detune_cents: 0.0,
            width: 0.0,
            interp: InterpMode::Hermite,
            fm_hz: 0.0,
        }
    }

    fn sine_sample(hz: f32, rate: f32, secs: f32) -> Arc<SampleData> {
        let n = (rate * secs) as usize;
        let v: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * hz * i as f32 / rate).sin()).collect();
        Arc::new(SampleData::from_channels(&[&v], rate).unwrap())
    }

    fn render_stereo(
        e: &mut GranularEngine,
        voices: usize,
        freq: f32,
        pos: f32,
        frames: usize,
    ) -> (Vec<f32>, Vec<f32>) {
        let (mut out_l, mut out_r) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
        let m = mf(freq, pos);
        while out_l.len() < frames {
            let mut l = [0.0f32; CONTROL_BLOCK];
            let mut r = [0.0f32; CONTROL_BLOCK];
            for v in 0..voices {
                e.process(v, [&mut l, &mut r], &m, None, None);
            }
            out_l.extend_from_slice(&l);
            out_r.extend_from_slice(&r);
        }
        out_l.truncate(frames);
        out_r.truncate(frames);
        (out_l, out_r)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn density_zero_produces_exact_silence() {
        let mut e =
            GranularEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(sine_sample(440.0, SR, 1.0))));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(GranularSettings { density: 0.0, ..Default::default() });
        e.note_on(0, 69, 1.0, 42);
        let (l, r) = render_stereo(&mut e, 1, 440.0, 0.25, 24_000);
        assert!(l.iter().chain(&r).all(|&x| x == 0.0));
        assert_eq!(e.active_grains(), 0);
    }

    #[test]
    fn pool_exhaustion_never_panics_and_respects_quality_caps() {
        let mut e =
            GranularEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(sine_sample(220.0, SR, 1.0))));
        e.prepare(SR, CONTROL_BLOCK);
        for (q, cap) in [(0, 32), (1, 96), (2, 128)] {
            e.reset();
            e.set_settings(GranularSettings {
                source: GranularSource::Sample,
                density: 200.0,
                size_s: 0.5,
                quality: q,
                reverse: 0.5,
                spray: 0.5,
                pitch_spread: 6.0,
                pan_spread: 1.0,
                ..Default::default()
            });
            for v in 0..MAX_VOICES {
                e.note_on(v, 48 + v as u8, 1.0, v as u32 + 1);
            }
            let (l, r) = render_stereo(&mut e, MAX_VOICES, 220.0, 0.5, 24_000);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "quality {q} finite");
            assert!(e.active_grains() <= cap, "quality {q}: {} > {cap}", e.active_grains());
            assert!(rms(&l[4_800..]) > 0.05, "quality {q} produces sound");
        }
    }

    /// Regression test (DSP review #1): under pool saturation, stealing prefers decay-half / oldest
    /// grains rather than cannibalizing newborn `win_pos ≈ 0` grains.
    #[test]
    fn pool_saturation_does_not_cannibalize_newborn_grains() {
        let mut e =
            GranularEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(sine_sample(440.0, SR, 1.0))));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(GranularSettings {
            source: GranularSource::Wavetable,
            density: 200.0,
            size_s: 0.5,
            quality: 0, // Eco cap = 32 -> saturates quickly (200 * 0.5 = 100 > 32)
            spray: 0.0,
            pitch_spread: 0.0,
            pan_spread: 0.0,
            ..Default::default()
        });
        e.note_on(0, 69, 1.0, 1);
        // Run 0.5 s at pos = 0.0 to saturate pool completely.
        render_stereo(&mut e, 1, 440.0, 0.0, 24_000);
        // Move position to 1.0 and run 0.4 s (> 0.7 × 0.5 s grain duration): old grains enter
        // late decay and are replaced by newborn grains that survive intact at pos = 1.0.
        render_stereo(&mut e, 1, 440.0, 1.0, 19_200);
        let at_new_pos = e.grains[..32].iter().filter(|g| g.active && g.wt_frame > 0.9).count();
        assert!(at_new_pos >= 24, "newborn grains were cannibalized: only {at_new_pos}/32 reached new position");
    }

    /// Regression test (DSP review #2): save_voice_state / restore_voice_state rolls back
    /// cross-voice declick residuals if a trial render steals another voice's grain.
    #[test]
    fn snapshot_restore_rolls_back_cross_voice_declick() {
        let mut e =
            GranularEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(sine_sample(440.0, SR, 1.0))));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(GranularSettings {
            source: GranularSource::Wavetable,
            density: 200.0,
            size_s: 0.5,
            quality: 0, // cap 32
            ..Default::default()
        });
        // Voice 0 fills the entire 32-grain pool.
        e.note_on(0, 60, 1.0, 1);
        render_stereo(&mut e, 1, 261.63, 0.5, 16_000);
        assert_eq!(e.active_grains(), 32);
        // Voice 1 starts and will steal from voice 0 during trial render.
        e.note_on(1, 67, 1.0, 2);
        let before_v0_declick = (e.voices[0].declick_l, e.voices[0].declick_r);
        e.save_voice_state(1);
        let (mut l, mut r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
        e.process(1, [&mut l, &mut r], &mf(392.0, 0.5), None, None);
        e.restore_voice_state();
        assert_eq!((e.voices[0].declick_l, e.voices[0].declick_r), before_v0_declick);
        assert_eq!(e.active_grains(), 32);
    }

    /// Regression test (DSP review #3): level stays consistent across Eco / Normal / High caps
    /// under saturation.
    #[test]
    fn level_stays_roughly_constant_across_density_and_caps() {
        let wt = Arc::new(basic_shapes());
        let smp = Arc::new(SampleMap::single(sine_sample(440.0, SR, 2.0)));
        for src in [GranularSource::Sample, GranularSource::Wavetable] {
            let mut levels = Vec::new();
            for density in [20.0, 60.0, 180.0] {
                let mut e = GranularEngine::new(wt.clone(), smp.clone());
                e.prepare(SR, CONTROL_BLOCK);
                e.set_settings(GranularSettings {
                    source: src,
                    window: WindowShape::Hann,
                    size_s: 0.15,
                    density,
                    spray: 0.4,
                    pitch_spread: 0.2,
                    pan_spread: 0.0,
                    quality: 2,
                    ..Default::default()
                });
                e.note_on(0, 69, 1.0, 7);
                let (l, _) = render_stereo(&mut e, 1, 440.0, 0.5, 48_000);
                levels.push(rms(&l[12_000..]));
            }
            let lo = levels.iter().copied().fold(f32::MAX, f32::min);
            let hi = levels.iter().copied().fold(0.0f32, f32::max);
            let ratio_db = 20.0 * (hi / lo.max(1e-6)).log10();
            assert!(ratio_db < 4.5, "{src:?} level spread across 20..180/s too wide: {levels:?} ({ratio_db:.1} dB)");
        }
        // Eco (32) vs High (128) at heavy saturation (200/s × 0.5 s = 100 expected).
        let mut cap_levels = Vec::new();
        for q in [0u32, 2] {
            let mut e = GranularEngine::new(wt.clone(), smp.clone());
            e.prepare(SR, CONTROL_BLOCK);
            e.set_settings(GranularSettings {
                source: GranularSource::Wavetable,
                density: 200.0,
                size_s: 0.5,
                spray: 0.3,
                pitch_spread: 0.2,
                pan_spread: 0.0,
                quality: q,
                ..Default::default()
            });
            e.note_on(0, 69, 1.0, 9);
            let (l, _) = render_stereo(&mut e, 1, 440.0, 0.25, 48_000);
            cap_levels.push(rms(&l[16_000..]));
        }
        let ratio_db = 20.0 * (cap_levels[1] / cap_levels[0].max(1e-6)).abs().log10();
        assert!(ratio_db.abs() < 3.5, "Eco vs High saturated level drifted: {cap_levels:?} ({ratio_db:.1} dB)");
    }

    /// Regression test (DSP review #4): hard-panning mono/wavetable preserves equal power, and
    /// mono FM tap is at unity relative to stereo power.
    #[test]
    fn hard_pan_preserves_equal_power_and_mono_tap_is_unity() {
        let wt = Arc::new(basic_shapes());
        let smp = Arc::new(SampleMap::single(sine_sample(440.0, SR, 1.0)));
        let run = |pan: f32| -> (f32, f32, f32) {
            let mut e = GranularEngine::new(wt.clone(), smp.clone());
            e.prepare(SR, CONTROL_BLOCK);
            e.set_settings(GranularSettings {
                source: GranularSource::Wavetable,
                density: 25.0,
                size_s: 0.1,
                spray: 0.0,
                pitch_spread: 0.0,
                pan_spread: 0.0,
                ..Default::default()
            });
            e.note_on(0, 69, 1.0, 5);
            let mut m = mf(440.0, 0.0);
            m.pan = pan;
            let (mut ol, mut or, mut om) = (Vec::new(), Vec::new(), Vec::new());
            for _ in 0..400 {
                let (mut l, mut r, mut mo) = ([0.0; CONTROL_BLOCK], [0.0; CONTROL_BLOCK], [0.0; CONTROL_BLOCK]);
                e.process(0, [&mut l, &mut r], &m, None, Some(&mut mo));
                ol.extend_from_slice(&l);
                or.extend_from_slice(&r);
                om.extend_from_slice(&mo);
            }
            (rms(&ol[3_200..]), rms(&or[3_200..]), rms(&om[3_200..]))
        };
        let (cl, cr, cm) = run(0.0);
        let (ll, lr, lm) = run(-1.0);
        let p_center = cl * cl + cr * cr;
        let p_left = ll * ll + lr * lr;
        assert!((p_left / p_center - 1.0).abs() < 0.02, "hard pan lost power: center={p_center} left={p_left}");
        assert!(lr < 1e-6);
        assert!(
            (cm / p_center.sqrt() - 1.0).abs() < 0.02,
            "mono tap should match unity: mono={cm} stereo={}",
            p_center.sqrt()
        );
        assert!((lm - cm).abs() < 1e-5, "mono tap should be pre-pan");
    }

    #[test]
    fn sample_swap_fades_out_sample_grains_and_deferred_note_starts_immediately() {
        let wt = Arc::new(basic_shapes());
        let s1 = Arc::new(SampleMap::single(sine_sample(220.0, SR, 1.0)));
        let s2 = Arc::new(SampleMap::single(sine_sample(330.0, SR, 1.0)));
        let mut e = GranularEngine::new(wt, s1);
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(GranularSettings {
            source: GranularSource::Sample,
            density: 2.0, // very low density (500 ms period) to test deferred note immediacy!
            size_s: 0.2,
            ..Default::default()
        });
        e.note_on(0, 60, 1.0, 1);
        render_stereo(&mut e, 1, 220.0, 0.25, 2_048);
        assert!(e.active_grains() > 0);

        // Begin swap -> fades out over ~2 ms.
        assert!(e.begin_swap(s2).is_none());
        assert!(e.swapping());
        // Start voice 1 during the 2 ms swap!
        e.note_on(1, 64, 1.0, 2);
        let mut retired = None;
        for _ in 0..10 {
            let (mut l, mut r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
            e.process(0, [&mut l, &mut r], &mf(220.0, 0.25), None, None);
            e.process(1, [&mut l, &mut r], &mf(261.63, 0.25), None, None);
            if let Some(old) = e.advance_swap(CONTROL_BLOCK, true) {
                retired = Some(old);
            }
        }
        assert!(retired.is_some(), "old map retired after 2 ms fade");
        assert!(!e.swapping());
        // On the very next block after swap completion, voice 1 must spawn its first grain
        // immediately instead of waiting 500 ms; over ~10 ms its Hann window opens to audible RMS.
        let mut out = Vec::new();
        for b in 0..16 {
            let (mut l, mut r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
            e.process(1, [&mut l, &mut r], &mf(261.63, 0.25), None, None);
            if b == 0 {
                assert!(!e.voice_grains[1].is_empty(), "deferred note during swap failed to spawn immediately");
            }
            out.extend_from_slice(&l);
        }
        assert!(rms(&out) > 0.005, "deferred note should sound immediately after swap (rms={})", rms(&out));
    }

    #[test]
    fn reverse_and_scan_and_cloud_packing() {
        let p = pack_grain_point(0.375, -0.5, 0.8);
        let (pos, pan, amp) = unpack_grain_point(p);
        assert!((pos - 0.375).abs() < 0.002);
        assert!((pan - (-0.5)).abs() < 0.003);
        assert!((amp - 0.8).abs() < 0.002);

        // Ramp sample: forward vs reverse grains produce opposite slopes.
        let n = 48_000;
        let ramp: Vec<f32> = (0..n).map(|i| (i as f32 / n as f32) * 2.0 - 1.0).collect();
        let smp = Arc::new(SampleMap::single(Arc::new(SampleData::from_channels(&[&ramp], SR).unwrap())));
        let mut e = GranularEngine::new(Arc::new(basic_shapes()), smp);
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(GranularSettings {
            source: GranularSource::Sample,
            window: WindowShape::Tukey,
            density: 10.0,
            size_s: 0.1,
            spray: 0.0,
            scan: 1.0,
            reverse: 1.0,
            pitch_spread: 0.0,
            pan_spread: 0.0,
            ..Default::default()
        });
        e.note_on(0, 60, 1.0, 99);
        let (l, _) = render_stereo(&mut e, 1, 261.625_58, 0.5, 12_000);
        assert!(rms(&l) > 0.01);
        let mut pts = [0u32; 32];
        let (active, cap, written) = e.cloud_snapshot(&mut pts);
        assert!(active > 0 && cap == 96 && written > 0);
        assert!(e.voices[0].scan_offset > 0.1, "scan offset advanced: {}", e.voices[0].scan_offset);
    }

    fn ramp_engine(settings: GranularSettings) -> GranularEngine {
        let n = 96_000;
        let ramp: Vec<f32> = (0..n).map(|i| (i as f32 / n as f32) * 2.0 - 1.0).collect();
        let smp = Arc::new(SampleMap::single(Arc::new(SampleData::from_channels(&[&ramp], SR).unwrap())));
        let mut e = GranularEngine::new(Arc::new(basic_shapes()), smp);
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(settings);
        e
    }

    fn quiet(source: GranularSource) -> GranularSettings {
        GranularSettings { source, spray: 0.0, pitch_spread: 0.0, pan_spread: 0.0, quality: 2, ..Default::default() }
    }

    /// Envelope of a single grain: one spawn, then render its full life.
    fn single_grain_env(win_amt: f32, win_skew: f32, window: WindowShape) -> Vec<f32> {
        let mut e = GranularEngine::new(
            Arc::new(basic_shapes()),
            Arc::new(SampleMap::single(Arc::new(SampleData::from_channels(&[&vec![1.0f32; 48_000]], SR).unwrap()))),
        );
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(GranularSettings {
            density: 1.0,
            size_s: 0.1,
            win_amt,
            win_skew,
            window,
            ..quiet(GranularSource::Sample)
        });
        e.note_on(0, 60, 1.0, 3);
        let (l, _) = render_stereo(&mut e, 1, 261.625_58, 0.5, 4_800);
        l
    }

    #[test]
    fn window_amount_and_skew_shape_each_grain() {
        let plain = single_grain_env(1.0, 0.0, WindowShape::Hann);
        let peak_at = |x: &[f32]| x.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert!((peak_at(&plain) as i32 - 2_400).abs() < 60, "Hann peaks mid-grain");
        let late = single_grain_env(1.0, 1.0, WindowShape::Hann);
        assert!(peak_at(&late) > 4_200, "skew +1 moves the peak late: {}", peak_at(&late));
        let early = single_grain_env(1.0, -1.0, WindowShape::Hann);
        assert!(peak_at(&early) < 600, "skew -1 moves the peak early: {}", peak_at(&early));
        // Amount 0 = rectangular: flat from the first to the last sample of the grain.
        let rect = single_grain_env(0.0, 0.0, WindowShape::Hann);
        let body = &rect[10..4_700];
        let (lo, hi) = body.iter().fold((f32::MAX, 0.0f32), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(hi - lo < 1e-3 && lo > 0.1, "rectangular grain is flat: {lo}..{hi}");
        // Exp Dec peaks at the start.
        let dec = single_grain_env(1.0, 0.0, WindowShape::ExpDec);
        assert!(peak_at(&dec) < 100);
    }

    #[test]
    fn density_and_length_modes_follow_tempo_and_grain_count() {
        let mut e = ramp_engine(GranularSettings {
            density_mode: DensityMode::Sync,
            density_div: 2, // 1/16 = 0.25 beats
            length_mode: LengthMode::Sync,
            length_div: 0, // 1/32 = 0.125 beats
            ..quiet(GranularSource::Sample)
        });
        e.set_tempo(120.0);
        let t = e.timing();
        assert!((t.density_hz - 8.0).abs() < 1e-3, "1/16 at 120 BPM = 8 Hz: {}", t.density_hz);
        assert!((t.len_s - 0.0625).abs() < 1e-4);
        e.set_tempo(60.0);
        assert!((e.timing().density_hz - 4.0).abs() < 1e-3);

        e.set_settings(GranularSettings {
            density: 50.0,
            length_mode: LengthMode::Percent,
            length_pct: 3.0,
            ..quiet(GranularSource::Sample)
        });
        assert!((e.timing().len_s - 0.06).abs() < 1e-4, "300 % of a 20 ms period");

        // Grains mode keeps that many grains playing.
        e.set_settings(GranularSettings {
            density_mode: DensityMode::Grains,
            grains: 12.0,
            size_s: 0.1,
            ..quiet(GranularSource::Sample)
        });
        e.note_on(0, 60, 1.0, 1);
        render_stereo(&mut e, 1, 261.6, 0.5, 24_000);
        let a = e.active_grains();
        assert!((10..=14).contains(&a), "about 12 grains playing: {a}");
    }

    #[test]
    fn jump_start_fills_the_cloud_and_max_grains_caps_it() {
        let base = GranularSettings { density: 100.0, size_s: 0.2, ..quiet(GranularSource::Wavetable) };
        let mut e = ramp_engine(GranularSettings { jump_start: true, ..base });
        e.note_on(0, 60, 1.0, 1);
        render_stereo(&mut e, 1, 261.6, 0.5, CONTROL_BLOCK);
        assert!(e.active_grains() >= 18, "jump start spawns ~20 grains at once: {}", e.active_grains());
        let mut e = ramp_engine(base);
        e.note_on(0, 60, 1.0, 1);
        render_stereo(&mut e, 1, 261.6, 0.5, CONTROL_BLOCK);
        assert!(e.active_grains() <= 2, "without jump start the cloud builds up");

        let mut e = ramp_engine(GranularSettings { max_grains: 5, ..base });
        e.note_on(0, 60, 1.0, 1);
        let (l, _) = render_stereo(&mut e, 1, 261.6, 0.5, 24_000);
        assert!(e.active_grains() <= 5);
        assert!(rms(&l[12_000..]) > 0.01);
    }

    #[test]
    fn scan_range_reverse_keytrack_and_bpm_length() {
        let run = |s: GranularSettings, note: u8, tempo: f32| -> f64 {
            let mut e = ramp_engine(s);
            e.set_tempo(tempo);
            e.note_on(0, note, 1.0, 1);
            render_stereo(&mut e, 1, 261.6, 0.0, 4_800); // 0.1 s
            e.voices[0].scan_offset
        };
        // Wavetable source scans 1 table per second at scan 1.
        let base = GranularSettings { scan: 1.0, ..quiet(GranularSource::Wavetable) };
        let one = run(base, 60, 120.0);
        assert!((one - 0.1).abs() < 0.01, "{one}");
        assert!((run(GranularSettings { scan_range: 4.0, ..base }, 60, 120.0) - 0.4).abs() < 0.01);
        assert!((run(GranularSettings { scan_reverse: true, ..base }, 60, 120.0) - 0.9).abs() < 0.01);
        assert!((run(GranularSettings { scan_keytrack: true, ..base }, 72, 120.0) - 0.2).abs() < 0.01);
        assert!((run(GranularSettings { scan_mode: ScanMode::TempoLock, ..base }, 60, 60.0) - 0.05).abs() < 0.01);
        // Length to BPM: one pass per bar (4 beats = 2 s at 120 BPM).
        let bpm = GranularSettings { scan_mode: ScanMode::LengthToBpm, scan_div: 11, ..base };
        assert!((run(bpm, 60, 120.0) - 0.05).abs() < 0.01);
    }

    #[test]
    fn loop_region_bounds_the_scan_and_looping_grains_stay_inside() {
        let mut e = ramp_engine(GranularSettings {
            scan: 2.0,
            scan_range: 4.0,
            loop_mode: GrainLoop::Forward,
            loop_start: 0.4,
            loop_end: 0.6,
            loop_grains: true,
            crossfade: 0.2,
            size_s: 0.3,
            density: 40.0,
            ..quiet(GranularSource::Sample)
        });
        e.note_on(0, 72, 1.0, 1);
        let mut l_all = Vec::new();
        for _ in 0..40 {
            let (l, _) = render_stereo(&mut e, 1, 523.25, 0.1, 1_200);
            l_all.extend_from_slice(&l);
            for g in e.grains.iter().filter(|g| g.active && g.delay == 0) {
                assert!(g.norm_pos > 0.39 && g.norm_pos < 0.61, "grain left the loop: {}", g.norm_pos);
            }
        }
        // The ramp sample maps position to value: everything stays within the region's values.
        let peak = l_all.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.0 && l_all.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn unison_multiplies_grains_and_spawn_pattern_delays_lanes() {
        let base = GranularSettings { density: 10.0, size_s: 0.05, ..quiet(GranularSource::Wavetable) };
        let mut m = mf(261.6, 0.5);
        m.unison = 4;
        m.detune_cents = 20.0;
        m.width = 1.0;
        let mut e = ramp_engine(base);
        e.note_on(0, 60, 1.0, 1);
        let (mut l, mut r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
        e.process(0, [&mut l, &mut r], &m, None, None);
        assert_eq!(e.active_grains(), 4, "one grain per lane");
        let pitches: Vec<f64> = e.grains.iter().filter(|g| g.active).map(|g| g.pitch_ratio).collect();
        assert!(pitches.iter().any(|&p| p > 1.001) && pitches.iter().any(|&p| p < 0.999));
        assert!(e.grains.iter().filter(|g| g.active).all(|g| g.delay == 0));

        let mut e = ramp_engine(GranularSettings { spawn: SpawnPattern::Even, ..base });
        e.note_on(0, 60, 1.0, 1);
        e.process(0, [&mut l, &mut r], &m, None, None);
        let mut delays: Vec<u32> = e.grains.iter().filter(|g| g.active).map(|g| g.delay).collect();
        delays.sort_unstable();
        // Period 4800 samples, 4 lanes: 0, 1200, 2400, 3600 (minus the block just rendered).
        assert_eq!(delays.len(), 4);
        assert!(delays[1] > 1_000 && delays[3] > 3_400, "{delays:?}");
    }

    #[test]
    fn reverse_all_flips_every_grain() {
        let mut e = ramp_engine(GranularSettings { reverse_all: true, density: 50.0, ..quiet(GranularSource::Sample) });
        e.note_on(0, 60, 1.0, 1);
        render_stereo(&mut e, 1, 261.6, 0.5, 2_400);
        assert!(e.grains.iter().filter(|g| g.active).all(|g| g.reverse));
        // Random length and level stay finite and audible.
        let mut e = ramp_engine(GranularSettings {
            len_rand: 1.0,
            level_rand: 1.0,
            win_amt_rand: 1.0,
            win_skew_rand: 1.0,
            density: 80.0,
            ..quiet(GranularSource::Sample)
        });
        e.note_on(0, 60, 1.0, 1);
        let (l, r) = render_stereo(&mut e, 1, 261.6, 0.7, 24_000);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        assert!(rms(&l[4_800..]) > 0.01);
    }

    #[test]
    fn looping_grains_crossfade_the_seam_inside_and_outside_the_loop() {
        // Largest step between neighbouring samples of one long grain looping over a ramp.
        let max_step = |loop_start: f32, loop_end: f32, crossfade: f32| -> f32 {
            let mut e = ramp_engine(GranularSettings {
                density: 1.0,
                size_s: 0.5,
                win_amt: 0.0,
                loop_grains: true,
                loop_start,
                loop_end,
                crossfade,
                ..quiet(GranularSource::Sample)
            });
            e.note_on(0, 60, 1.0, 1);
            let pos = loop_start + 0.2 * (loop_end - loop_start);
            let (l, _) = render_stereo(&mut e, 1, 261.625_58, pos, 22_000);
            l[200..21_800].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
        };
        // Audio before the loop (fade reads outside) and none (loop from the start: fade inside).
        for (a, b) in [(0.3, 0.35), (0.0, 0.05)] {
            let hard = max_step(a, b, 0.0);
            let soft = max_step(a, b, 0.3);
            assert!(hard > 0.05, "{a}..{b}: the seam jumps without a fade ({hard})");
            assert!(soft < hard * 0.25, "{a}..{b}: the fade smooths the seam ({soft} vs {hard})");
        }
    }

    /// Two voices, voice 0 with `m`: both voices' output, rendered separately.
    fn two_voices(base: GranularSettings, m: GranularVoiceMod) -> [Vec<f32>; 2] {
        let mut e =
            GranularEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(sine_sample(220.0, SR, 1.0))));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(base);
        e.note_on(0, 57, 1.0, 7);
        e.note_on(1, 64, 1.0, 9);
        e.set_voice_mod(0, m);
        let m0 = mf(220.0, 0.3);
        let m1 = mf(330.0, 0.6);
        let mut out = [Vec::new(), Vec::new()];
        for _ in 0..600 {
            for (v, mm) in [(0, &m0), (1, &m1)] {
                let (mut l, mut r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                e.process(v, [&mut l, &mut r], mm, None, None);
                out[v].extend_from_slice(&l);
                out[v].extend_from_slice(&r);
            }
        }
        out
    }

    #[test]
    fn voice_mod_equals_the_same_settings_and_stays_on_its_voice() {
        let base = GranularSettings {
            source: GranularSource::Sample,
            density: 20.0,
            size_s: 0.04,
            spray: 0.25,
            pitch_spread: 2.0,
            win_skew: -0.5,
            ..Default::default()
        };
        let m = GranularVoiceMod {
            density_oct: 1.0,
            size_oct: 1.0,
            spray: 0.25,
            pitch_spread_st: 1.0,
            win_skew: 0.75,
            level_rand: 0.5,
            ..Default::default()
        };
        let modded = two_voices(base, m);
        let direct = two_voices(
            GranularSettings {
                density: 40.0,
                size_s: 0.08,
                spray: 0.5,
                pitch_spread: 3.0,
                win_skew: 0.25,
                level_rand: 0.5,
                ..base
            },
            GranularVoiceMod::default(),
        );
        let plain = two_voices(base, GranularVoiceMod::default());
        // Same grains (same random draws); only the overlap normalisation starts from the
        // unmodulated density at note-on and settles within a few hundred blocks.
        let tail = modded[0].len() - 200 * CONTROL_BLOCK;
        let worst = modded[0][tail..].iter().zip(&direct[0][tail..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-5, "constant mod = the parameter moved by it (differs by {worst})");
        assert!(modded[0] != plain[0]);
        // Voice 1 keeps the plain settings (grain normalisation counts both voices either way).
        assert!(modded[1] == plain[1], "modulating voice 0 leaves voice 1 alone");
    }

    #[test]
    fn voice_mod_clamps_to_the_parameter_ranges() {
        let s = GranularSettings { density: 150.0, size_s: 0.3, spray: 0.9, win_skew: 0.5, ..Default::default() };
        let m = GranularVoiceMod { density_oct: 3.0, size_oct: -2.0, spray: 1.0, win_skew: -2.0, ..Default::default() };
        let o = m.apply(&s);
        assert_eq!((o.density, o.size_s, o.spray, o.win_skew), (200.0, 0.075, 1.0, -1.0));
        let same = GranularVoiceMod::default().apply(&s);
        assert_eq!(format!("{same:?}"), format!("{s:?}"), "no mod: settings untouched");
    }

    #[test]
    fn manual_mode_ignores_the_scan_and_toggling_back_resumes_it() {
        let run = |scan: f32, manual: bool| {
            let mut e =
                GranularEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(sine_sample(220.0, SR, 2.0))));
            e.prepare(SR, CONTROL_BLOCK);
            e.set_settings(GranularSettings { source: GranularSource::Sample, scan, manual, ..Default::default() });
            e.note_on(0, 69, 1.0, 3);
            let out = render_stereo(&mut e, 1, 440.0, 0.4, 24_000);
            (out, e)
        };
        let (a, _) = run(0.5, true);
        let (b, _) = run(0.0, true);
        let (still, _) = run(0.0, false);
        assert!(a == b, "manual: the scan speed has no effect");
        assert!(a == still, "manual = scan 0 (grains from the position alone)");
        let (_, mut e) = run(0.5, true);
        assert_eq!(e.voices[0].scan_offset, 0.0);
        e.set_settings(GranularSettings { source: GranularSource::Sample, scan: 0.5, ..Default::default() });
        render_stereo(&mut e, 1, 440.0, 0.4, 4_800);
        assert!(e.voices[0].scan_offset > 0.01, "manual off: scanning resumes ({})", e.voices[0].scan_offset);
    }

    #[test]
    fn slices_snap_the_position_to_slice_starts() {
        let cloud = |pos: f32, slices: u8| {
            let mut e =
                GranularEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(sine_sample(220.0, SR, 2.0))));
            e.prepare(SR, CONTROL_BLOCK);
            e.set_settings(GranularSettings {
                source: GranularSource::Sample,
                scan: 0.0,
                slices,
                ..Default::default()
            });
            e.note_on(0, 69, 1.0, 3);
            render_stereo(&mut e, 1, 440.0, pos, 4_800);
            let mut pts = [0u32; 256];
            let (n, _, _) = e.cloud_snapshot(&mut pts);
            pts[..n].iter().map(|p| unpack_grain_point(*p).0).collect::<Vec<f32>>()
        };
        let free = cloud(0.37, 0);
        assert!(!free.is_empty() && free.iter().all(|p| (p - 0.37).abs() < 0.2), "smooth: grains near 0.37");
        let sliced = cloud(0.37, 4);
        assert!(!sliced.is_empty());
        assert!(sliced.iter().all(|p| (p - 0.25).abs() < 0.1), "4 slices: 0.37 -> slice start 0.25 ({sliced:?})");
        assert_eq!(cloud(0.37, 1), free, "1 slice = off");
    }
}

//! Spectral oscillator engine: real-time STFT phase-vocoder resynthesis (`FFT_SIZE = 2048`,
//! `realfft`, COLA-exact `sqrt-Hann` windows, Eco 2× / Normal 4× / High 8× overlap) reading either
//! the slot's [`SampleMap`] (with key/velocity zones and `oscN_root`) or its band-limited
//! [`Wavetable`].
//!
//! Features:
//! - Independent time (`Speed`, −200..+200 %) and pitch (Osc pitch + MIDI note + MPE Pitch) via
//!   peak-locked Identity Phase Locking phase vocoder with parabolic log-magnitude peak
//!   interpolation (sub-cent pitch accuracy even at `Speed = 0 %` or on hop 0).
//! - `Freeze` (latches magnitudes, skips analysis FFT, advances harmonic phases continuously).
//! - `Blur` (hop- and sample-rate-invariant temporal magnitude smoothing across hops, with a zero-trig
//!   Cartesian fast path when only Blur + EQ are active), `Bin Shift` (−500..+500 Hz linear
//!   inharmonic shift), `Tilt` (−12..+12 dB/oct around 1 kHz), `Lo Cut` / `Hi Cut` (24 dB/oct
//!   4th-order Butterworth spectral filter), `Phase` (0 % vocoder lock ↔ 100 % randomized diffuse
//!   stereo phase).
//! - Real-time rules: all FFT plans, scratch buffers, per-voice OLA/phase slabs and 2× rollback
//!   snapshot are allocated once on the heap in `new()`; zero audio-thread allocations, locks,
//!   panics or `Arc` drops.

use std::f32::consts::{FRAC_PI_2, PI, SQRT_2, TAU};
use std::sync::Arc;

use schachtel_dsp::interp::{hermite, linear, InterpMode};
use schachtel_dsp::pan::pan_gains;
use schachtel_dsp::rng::{hash_seed, XorShift32};
use schachtel_dsp::sample::SampleData;
use schachtel_dsp::stft::{
    spectrum_to_bands, Complex, StftOverlap, StftPlan, FFT_SIZE, SPECTRAL_LATENCY, SPECTRUM_BANDS, SPECTRUM_BINS,
};
use schachtel_dsp::wavetable::{FrameRef, Wavetable, FRAME_SIZE, GUARD_PRE};
use schachtel_dsp::{CONTROL_BLOCK, MAX_VOICES};

use crate::engine::{Engine, ModFrame};
use crate::granular::{GrainLoop, ScanMode};
use crate::sampler::SampleMap;
use crate::wavetable::{Lanes, UnisonMode, UnisonSettings};
use schachtel_dsp::lfo::SYNC_DIV_BEATS;

/// Maximum sample playback pitch ratio (~16× = +4 octaves).
const MAX_RATIO: f64 = 16.0;
const MIN_RATIO: f64 = 0.0625;

/// Source material read by [`SpectralEngine`]. Order matches `oscN_sp_src` registry enum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpectralSource {
    /// Slot's [`SampleMap`] (key/vel zones + root note; ping-pong at sample boundaries).
    Sample,
    /// Slot's band-limited [`Wavetable`] (resampled at note pitch, frame morph from `Pos` + `Speed`).
    #[default]
    Wavetable,
}

impl SpectralSource {
    /// From the registry's option index (`0` = Sample, `1` = Wavetable).
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            0 => SpectralSource::Sample,
            _ => SpectralSource::Wavetable,
        }
    }
}

/// Number of control points interpolated across FFT bins for Spectral Motion.
const MOTION_CTRL_POINTS: usize = 16;

/// Cross-oscillator spectral modulator source (`oscN_sp_mod_src` registry enum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SpectralModSource {
    /// Disabled (0 CPU cost).
    #[default]
    Off = 0,
    /// Oscillator 1 mono audio.
    Osc1 = 1,
    /// Oscillator 2 mono audio.
    Osc2 = 2,
    /// Oscillator 3 mono audio.
    Osc3 = 3,
    /// Sub oscillator mono audio.
    Sub = 4,
    /// Noise generator mono audio.
    Noise = 5,
}

impl SpectralModSource {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Osc1,
            2 => Self::Osc2,
            3 => Self::Osc3,
            4 => Self::Sub,
            5 => Self::Noise,
            _ => Self::Off,
        }
    }

    /// Modulator bus index in `Synth`'s `mods[0..5]` (`0..=2` Osc 1..3, `3` Sub, `4` Noise).
    #[inline]
    pub const fn bus_index(self) -> Option<usize> {
        match self {
            Self::Off => None,
            Self::Osc1 => Some(0),
            Self::Osc2 => Some(1),
            Self::Osc3 => Some(2),
            Self::Sub => Some(3),
            Self::Noise => Some(4),
        }
    }
}

/// Cross-oscillator spectral modulation mode (`oscN_sp_mod_mode` registry enum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SpectralModMode {
    /// Envelope vocoder: carrier phases & harmonics shaped by modulator's band-smoothed envelope.
    #[default]
    Vocode = 0,
    /// Magnitude morph: linearly interpolate carrier and modulator bin magnitudes.
    Morph = 1,
    /// Spectral gate / AM: modulator bin energy gates carrier bins.
    Gate = 2,
}

impl SpectralModMode {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Morph,
            2 => Self::Gate,
            _ => Self::Vocode,
        }
    }
}

/// Spectral filter mask shape (`oscN_sp_flt_mode` registry enum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpectralFilterMode {
    /// No mask (0 CPU).
    #[default]
    Off,
    /// Low-pass mask above the cutoff.
    LowPass,
    /// High-pass mask below the cutoff.
    HighPass,
    /// Band around the cutoff (width from sharpness).
    BandPass,
    /// Notch around the cutoff.
    Notch,
    /// Harmonic comb: peaks at multiples of the cutoff.
    Comb,
    /// Three formant peaks at 1×, 2.4× and 4.3× the cutoff.
    Formant,
    /// The harmonic magnitudes of the slot's wavetable frame, harmonic `h` at `h × cutoff`.
    Wavetable,
}

impl SpectralFilterMode {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::LowPass,
            2 => Self::HighPass,
            3 => Self::BandPass,
            4 => Self::Notch,
            5 => Self::Comb,
            6 => Self::Formant,
            7 => Self::Wavetable,
            _ => Self::Off,
        }
    }
}

/// Harmonics of the wavetable frame used as a filter mask.
const WT_MASK_HARMONICS: usize = 64;

/// Maximum spectral unison lanes (each lane is a full STFT voice: `1` = off, costs nothing).
pub const UNI_MAX: usize = 8;
/// Voice slots: `MAX_VOICES` primary voices plus `UNI_MAX - 1` lane slots each (lane `u` of voice `v` is slot `v + u * MAX_VOICES`).
const NSLOT: usize = MAX_VOICES * UNI_MAX;
const _: () = assert!(MAX_VOICES.is_power_of_two());

/// Voice a slot belongs to (lane slots share their voice's modulation state).
#[inline(always)]
const fn pv(slot: usize) -> usize {
    slot & (MAX_VOICES - 1)
}

/// Spectral warp slot mode (`oscN_sp_warp{1,2}_mode`; one choice index each, never grows).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SpWarpMode {
    /// Bypass.
    #[default]
    Off = 0,
    /// Linear frequency shift of all bins (amount ±1 = ±500 Hz), added to `Bin Shift`.
    Shift = 1,
    /// Spectral stretch: bin `k` moves to `k × 2^amount` (±1 = ±1 octave), keeps pitch-relative shape.
    Stretch = 2,
    /// Smear magnitudes across neighbouring bins (`|amount|` = 0..24 bins of box blur).
    Smear = 3,
    /// Harmonic comb at the note's pitch (`+` keeps the harmonics, `−` keeps what is between them).
    Comb = 4,
}

impl SpWarpMode {
    /// From registry choice index.
    #[inline]
    pub const fn from_index(i: u32) -> Self {
        match i {
            1 => Self::Shift,
            2 => Self::Stretch,
            3 => Self::Smear,
            4 => Self::Comb,
            _ => Self::Off,
        }
    }
}

/// Bin shift of a `Shift` warp at amount ±1, in Hz.
const WARP_SHIFT_HZ: f32 = 500.0;
/// Box-blur radius of a `Smear` warp at amount ±1, in bins.
const WARP_SMEAR_BINS: f32 = 24.0;

/// Per-voice mod-matrix offsets applied once per STFT hop (frame rate).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpectralVoiceMod {
    /// Additive scan speed offset (`±2.0`).
    pub speed: f32,
    /// Additive temporal blur offset (`±1.0`).
    pub blur: f32,
    /// Additive bin shift offset in Hz (`±500.0`).
    pub bin_shift_hz: f32,
    /// Additive spectral tilt offset in dB/oct (`±12.0`).
    pub tilt_db: f32,
    /// Lo-cut cutoff offset in octaves (`±4.0`).
    pub lo_cut_oct: f32,
    /// Hi-cut cutoff offset in octaves (`±4.0`).
    pub hi_cut_oct: f32,
    /// Additive phase randomization offset (`±1.0`).
    pub phase_rand: f32,
    /// Additive cross-osc spectral mod amount offset (`±1.0`).
    pub mod_amt: f32,
    /// Additive spectral motion depth offset (`±1.0`).
    pub motion_depth: f32,
    /// Additive warp 1 / warp 2 amount offsets (`±1.0`).
    pub warp_amt: [f32; 2],
    /// Spectral filter cutoff offset in octaves (`±4.0`).
    pub flt_cut_oct: f32,
    /// Additive spectral filter wet/dry offset (`±1.0`).
    pub flt_mix: f32,
}

impl SpectralVoiceMod {
    /// True if any EQ parameter (tilt, lo-cut, hi-cut) is modulated for this voice.
    #[inline]
    pub fn has_eq_mod(&self) -> bool {
        self.tilt_db.abs() > 1e-4
            || self.lo_cut_oct.abs() > 1e-4
            || self.hi_cut_oct.abs() > 1e-4
            || self.flt_cut_oct.abs() > 1e-4
            || self.flt_mix.abs() > 1e-4
    }
}

/// Slot-level spectral parameters (updated from `Synth` at control rate).
/// Base position (with MPE Slide offset) arrives per control block via `ModFrame::position`.
#[derive(Clone, Copy, Debug)]
pub struct SpectralSettings {
    /// Sample or Wavetable source.
    pub source: SpectralSource,
    /// Freeze magnitudes (skips analysis FFT, advances phases continuously).
    pub freeze: bool,
    /// Time-stretch / scan speed knob (`-2..+2`; `0` = freeze position, `1` = original sample
    /// speed); scan range, key track and tempo modes scale it up to `±64`.
    pub speed: f32,
    /// Temporal magnitude blur (`0..1`).
    pub blur: f32,
    /// Linear frequency bin shift in Hz (`-500..+500`).
    pub bin_shift_hz: f32,
    /// Spectral tilt in dB/octave around 1 kHz (`-12..+12`).
    pub tilt_db: f32,
    /// Spectral highpass cutoff in Hz (`20..20000`; `20` = bypass).
    pub lo_cut_hz: f32,
    /// Spectral lowpass cutoff in Hz (`20..20000`; `20000` = bypass).
    pub hi_cut_hz: f32,
    /// Phase randomization (`0` = phase-vocoder lock, `1` = diffuse random phases).
    pub phase_rand: f32,
    /// Cross-oscillator spectral modulator source (`Off` = bypass).
    pub mod_src: SpectralModSource,
    /// Cross-oscillator spectral modulation mode (`Vocode` / `Morph` / `Gate`).
    pub mod_mode: SpectralModMode,
    /// Cross-oscillator spectral modulation depth (`0..1`).
    pub mod_amt: f32,
    /// Per-bin spectral motion field depth (`0..1`; `0` = bypass).
    pub motion_depth: f32,
    /// Spectral motion evolution rate in Hz (`0.05..20.0`).
    pub motion_rate_hz: f32,
    /// Slot root note offset (`0..127`, `60` = zone's recorded pitch, same as `oscN_root`).
    pub root: f32,
    /// Global quality index (`0` Eco 2×, `1` Normal 4×, `2` High 8× overlap).
    pub quality: u32,
    /// Speed knob range multiplier (`1`, `2` or `4` for ±200 / 400 / 800 %).
    pub scan_range: f32,
    /// Reverse the scan direction.
    pub scan_reverse: bool,
    /// Scale the scan speed with the note (`×2` per octave above C4).
    pub scan_keytrack: bool,
    /// Scan mode (Free, tempo lock, one pass per tempo division).
    pub scan_mode: ScanMode,
    /// Tempo division index into [`SYNC_DIV_BEATS`] for [`ScanMode::LengthToBpm`].
    pub scan_div: usize,
    /// Sample read loop (Off = bounce at the sample ends as before).
    pub loop_mode: GrainLoop,
    /// Loop region start and end (`0..1` of the sample; end before start reverses the scan).
    pub loop_start: f32,
    pub loop_end: f32,
    /// Forward-loop crossfade (`0..0.5` of the loop length).
    pub crossfade: f32,
    /// Reset phases on detected onsets so drums stay crisp when stretched.
    pub transients: bool,
    /// Spectral filter mask shape.
    pub flt_mode: SpectralFilterMode,
    /// Spectral filter cutoff in Hz (`20..20000`).
    pub flt_cut_hz: f32,
    /// Spectral filter sharpness (`0..1`).
    pub flt_sharp: f32,
    /// Spectral filter wet/dry (`0..1`).
    pub flt_mix: f32,
    /// Wavetable position of the frame used by [`SpectralFilterMode::Wavetable`] (`0..1`).
    pub flt_wt_pos: f32,
    /// Warp slot modes.
    pub warp_mode: [SpWarpMode; 2],
    /// Warp slot amounts (`-1..+1`).
    pub warp_amt: [f32; 2],
    /// Spectral unison on (`oscN_sp_uni_on`); lanes, detune, width, blend and mode come from the
    /// osc's generic unison parameters. Off = one lane, the engine runs exactly as without it.
    pub uni_on: bool,
    /// Unison extras: curve, mode and blend (the other fields are unused here).
    pub uni: UnisonSettings,
    /// Fixed position offset between unison lanes (`0..1`; ±25 % of the table / sample at 1).
    pub uni_span: f32,
    /// Warp 1 / warp 2 amount spread across unison lanes (`0..1`).
    pub uni_warp: [f32; 2],
    /// Resolved per hop from the warp slots and mod offsets (not set by the front end):
    /// spectral stretch ratio (`1` = off), smear amount (`0..1`) and comb depth (`-1..+1`).
    pub stretch: f32,
    pub smear: f32,
    pub comb: f32,
}

impl Default for SpectralSettings {
    fn default() -> Self {
        Self {
            source: SpectralSource::Wavetable,
            freeze: false,
            speed: 0.0,
            blur: 0.15,
            bin_shift_hz: 0.0,
            tilt_db: 0.0,
            lo_cut_hz: 20.0,
            hi_cut_hz: 20_000.0,
            phase_rand: 0.0,
            mod_src: SpectralModSource::Off,
            mod_mode: SpectralModMode::Vocode,
            mod_amt: 0.5,
            motion_depth: 0.0,
            motion_rate_hz: 0.8,
            root: 60.0,
            quality: 1,
            scan_range: 1.0,
            scan_reverse: false,
            scan_keytrack: false,
            scan_mode: ScanMode::Free,
            scan_div: 11,
            loop_mode: GrainLoop::Off,
            loop_start: 0.0,
            loop_end: 1.0,
            crossfade: 0.0,
            transients: false,
            flt_mode: SpectralFilterMode::Off,
            flt_cut_hz: 1000.0,
            flt_sharp: 0.5,
            flt_mix: 1.0,
            flt_wt_pos: 0.0,
            warp_mode: [SpWarpMode::Off; 2],
            warp_amt: [0.0; 2],
            uni_on: false,
            uni: UnisonSettings::default(),
            uni_span: 0.0,
            uni_warp: [0.0; 2],
            stretch: 1.0,
            smear: 0.0,
            comb: 0.0,
        }
    }
}

/// Small per-voice scalar state (large OLA & phase-vocoder arrays live in flat heap slabs).
#[derive(Clone, Copy, Debug)]
pub struct SpectralVoice {
    active: bool,
    /// Note started while a sample-map swap fade was running (stays silent until swap completes).
    deferred: bool,
    note: u8,
    vel: u8,
    zone: u16,
    /// Latched per-voice STFT overlap (keeps COLA exact across mid-note `Quality` changes).
    overlap: StftOverlap,
    /// Accumulated scan offset from `Speed` (frames for Sample, 0..1 cycles for Wavetable).
    scan_offset: f64,
    /// Sample frame position read on the previous hop (`-inf` before hop 0; unfolded in a
    /// Forward loop).
    last_read_pos: f64,
    /// Continuous wavetable phase across hops (`0..FRAME_SIZE`).
    wt_phase: f64,
    read_rev: bool,
    /// Current read position in the voice's `FFT_SIZE` OLA ring buffers.
    ola_pos: usize,
    /// Native-rate samples remaining until next STFT hop.
    hop_rem: usize,
    /// Whether full polar phase-vocoder state (`blur_mag`/`prev_ana`/`prev_syn`/`true_freq`) is valid.
    has_prev: bool,
    /// Whether `blur_mag` has been initialized in Cartesian blur mode.
    has_blur: bool,
    /// Whether frozen magnitudes are latched.
    frozen_latched: bool,
    /// True for one hop after unfreezing so `prev_ana` re-syncs without a bogus phase-diff spike.
    unfreeze_pending: bool,
    /// Whether the last synthesized hop produced distinct stereo L/R (`true` for stereo sample or
    /// `phase_rand > 0`).
    stereo_out: bool,
    /// True when the active zone in Sample mode has 2 channels (used for smooth pan compensation).
    true_stereo_sample: bool,
    /// Smooth crossfade counter when leaving diffuse stereo (`phase_rand` → 0) on a mono source.
    stereo_drain: u16,
    /// 2× oversampling half-rate toggle + current native sample (previous emitted at odd step).
    /// Position within the oversampling cycle (0 = pull a native sample), and the native samples
    /// the cycle interpolates between (2× or 4×).
    os_phase: u8,
    os_prev_l: f32,
    os_prev_r: f32,
    os_cur_l: f32,
    os_cur_r: f32,
    /// Elapsed samples of swap fade-out on this voice.
    swap_faded: u32,
    /// Per-voice Spectral Motion control-point LFO phases & irrational rate multipliers.
    motion_phase: [f32; MOTION_CTRL_POINTS],
    motion_mul: [f32; MOTION_CTRL_POINTS],
    /// Hops left before another onset may trigger (transient hold-off, ~40 ms).
    tr_hold: u16,
    /// Onset decision of the current hop (made on channel 0, reused for channel 1).
    tr_now: bool,
    /// Unison lanes running for this voice (`1` = just the voice itself; primary slot only).
    uni_n: u8,
    /// Lane position in `[-1, 1]` (`0` for the voice itself), spreads warp amounts and span.
    uni_spread: f32,
    /// Random lane detune in `[-1, 1]` for [`UnisonMode::Random`].
    uni_rand: f32,
    rng: XorShift32,
}

impl Default for SpectralVoice {
    fn default() -> Self {
        Self {
            active: false,
            deferred: false,
            note: 60,
            vel: 100,
            zone: 0,
            overlap: StftOverlap::Normal,
            scan_offset: 0.0,
            last_read_pos: f64::NEG_INFINITY,
            wt_phase: 0.0,
            read_rev: false,
            ola_pos: 0,
            hop_rem: 0,
            has_prev: false,
            has_blur: false,
            frozen_latched: false,
            unfreeze_pending: false,
            stereo_out: false,
            true_stereo_sample: false,
            stereo_drain: 0,
            os_phase: 0,
            os_prev_l: 0.0,
            os_prev_r: 0.0,
            os_cur_l: 0.0,
            os_cur_r: 0.0,
            swap_faded: 0,
            motion_phase: [0.0; MOTION_CTRL_POINTS],
            motion_mul: [1.0; MOTION_CTRL_POINTS],
            tr_hold: 0,
            tr_now: false,
            uni_n: 1,
            uni_spread: 0.0,
            uni_rand: 0.0,
            rng: XorShift32::new(1),
        }
    }
}

/// Preallocated heap snapshot of one voice for 2× oversampling entry rollback.
struct SpectralSnapshot {
    voice_idx: usize,
    voice: SpectralVoice,
    ola_l: Box<[f32]>,
    ola_r: Box<[f32]>,
    blur_mag: Box<[f32]>,
    prev_ana: Box<[f32]>,
    prev_syn: Box<[f32]>,
    true_freq: Box<[f32]>,
}

impl SpectralSnapshot {
    fn new() -> Self {
        Self {
            voice_idx: 0,
            voice: SpectralVoice::default(),
            ola_l: vec![0.0; FFT_SIZE].into_boxed_slice(),
            ola_r: vec![0.0; FFT_SIZE].into_boxed_slice(),
            blur_mag: vec![0.0; 2 * SPECTRUM_BINS].into_boxed_slice(),
            prev_ana: vec![0.0; 2 * SPECTRUM_BINS].into_boxed_slice(),
            prev_syn: vec![0.0; 2 * SPECTRUM_BINS].into_boxed_slice(),
            true_freq: vec![0.0; 2 * SPECTRUM_BINS].into_boxed_slice(),
        }
    }
}

#[inline(always)]
fn wrap_pi(mut x: f32) -> f32 {
    x -= (x * (1.0 / TAU)).round() * TAU;
    x
}

/// Fast branchless minimax `sin_cos` (`|err| < 2e-7` over all finite inputs, auto-vectorizable).
#[inline(always)]
fn fast_sin_cos(x: f32) -> (f32, f32) {
    let q = (x * (2.0 / PI)).round();
    let r = x - q * FRAC_PI_2;
    let r2 = r * r;
    let s = r * (1.0 + r2 * (-0.166_666_57 + r2 * (0.008_332_161 - r2 * 0.000_195_152_96)));
    let c = 1.0 + r2 * (-0.5 + r2 * (0.041_663_68 - r2 * 0.001_369_506_8));
    match (q as i32) & 3 {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// Fast branchless minimax `atan2` (`|err| < 3e-5 rad`, auto-vectorizable, returns `0.0` at origin).
#[inline(always)]
fn fast_atan2(y: f32, x: f32) -> f32 {
    let ax = x.abs();
    let ay = y.abs();
    let max_a = ax.max(ay);
    if max_a <= 1e-30 {
        return 0.0;
    }
    let min_a = ax.min(ay);
    let z = min_a / max_a;
    let z2 = z * z;
    let mut a = z
        * (0.999_977_26
            + z2 * (-0.332_623_47
                + z2 * (0.193_543_46 + z2 * (-0.116_432_87 + z2 * (0.052_653_32 - z2 * 0.011_721_2)))));
    if ay > ax {
        a = FRAC_PI_2 - a;
    }
    if x < 0.0 {
        a = PI - a;
    }
    a.copysign(y)
}

#[inline(always)]
fn read_sample<const HERMITE: bool>(buf: &[f32], p: f64) -> f32 {
    let i = p as usize;
    let t = (p - i as f64) as f32;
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

/// Reflect `p` into `[0, hi]` (ping-pong) without hard jumps.
#[inline(always)]
fn reflect_pos(p: f64, hi: f64) -> f64 {
    if hi <= 0.0 {
        return 0.0;
    }
    let period = 2.0 * hi;
    let mut r = p.rem_euclid(period);
    if r > hi {
        r = period - r;
    }
    r.clamp(0.0, hi)
}

/// Reflect `p` into `[0, hi]` and return `(pos, reversed)` for incremental ping-pong stepping.
#[inline(always)]
fn reflect_with_dir(p: f64, hi: f64) -> (f64, bool) {
    if hi <= 0.0 {
        return (0.0, false);
    }
    let period = 2.0 * hi;
    let r = p.rem_euclid(period);
    if r > hi {
        ((period - r).clamp(0.0, hi), true)
    } else {
        (r.clamp(0.0, hi), false)
    }
}

/// Sample loop region in frames (see [`SpectralEngine::loop_frames`]).
#[derive(Clone, Copy, Debug)]
struct SpLoop {
    ls: f64,
    le: f64,
    /// Forward crossfade length before `le`.
    xf: f64,
    /// Forward wrap distance (loop length, or loop length minus the fade when the fade must stay
    /// inside the loop).
    jump: f64,
    ping_pong: bool,
    /// Loop end before loop start: the scan runs backwards.
    reversed: bool,
}

/// Spectral synthesizer for one oscillator slot (shared `StftPlan` and scratch buffers, flat heap
/// slabs for all 16 voices).
pub struct SpectralEngine {
    table: Arc<Wavetable>,
    map: Arc<SampleMap>,
    next_map: Option<Arc<SampleMap>>,
    swap_left: u32,
    swap_len: u32,
    settings: SpectralSettings,
    sample_rate: f32,
    /// `1.0` at native rate, `0.5` inside a 2× oversampled voice block.
    rate_scale: f32,
    plan: StftPlan,
    /// Cached spectral EQ curve (`tilt * lo_cut * hi_cut`), rebuilt only on param/SR change.
    bin_gain: Box<[f32; SPECTRUM_BINS]>,
    gain_dirty: bool,
    /// Shared per-hop scratch buffers (reused across voices sequentially).
    frame_in: Box<[f32; FFT_SIZE]>,
    frame_out: Box<[f32; FFT_SIZE]>,
    spec_ana: Box<[Complex<f32>; SPECTRUM_BINS]>,
    spec_syn: Box<[Complex<f32>; SPECTRUM_BINS]>,
    mag_tmp: Box<[f32; SPECTRUM_BINS]>,
    phase_tmp: Box<[f32; SPECTRUM_BINS]>,
    shifted_mag: Box<[f32; SPECTRUM_BINS]>,
    shifted_freq: Box<[f32; SPECTRUM_BINS]>,
    peak_of: Box<[u16; SPECTRUM_BINS]>,
    /// Live spectrum visualization state (0 CPU when editor is closed).
    viz_enabled: bool,
    viz_dirty: bool,
    viz_mag: Box<[f32; SPECTRUM_BINS]>,
    viz_bands_cache: [u8; SPECTRUM_BANDS],
    active_count: usize,
    /// Per-voice scalar states.
    voices: Box<[SpectralVoice]>,
    /// Flat per-voice OLA ring buffers (`MAX_VOICES * FFT_SIZE`).
    ola_l: Box<[f32]>,
    ola_r: Box<[f32]>,
    /// Flat per-voice, per-channel (L=0, R=1) phase-vocoder state (`MAX_VOICES * 2 * SPECTRUM_BINS`).
    blur_mag: Box<[f32]>,
    prev_ana: Box<[f32]>,
    prev_syn: Box<[f32]>,
    true_freq: Box<[f32]>,
    /// Preallocated 2× entry rollback snapshot.
    snapshots: Box<[SpectralSnapshot]>,
    /// Lanes held by the snapshots.
    snap_n: usize,
    /// Per-voice mod-matrix offsets (applied once per STFT hop).
    voice_mod: [SpectralVoiceMod; MAX_VOICES],
    /// Per-voice circular buffer for incoming cross-osc modulator audio (`MAX_VOICES * FFT_SIZE`).
    mod_ring: Box<[f32]>,
    mod_pos: [usize; MAX_VOICES],
    /// Decimation phase of `push_mod_audio` carried between 4× sub-blocks.
    mod_skip: [u8; MAX_VOICES],
    mod_filled: [bool; MAX_VOICES],
    /// Scratch buffers for cross-osc spectral modulation & spectral motion (reused across hops).
    mod_mag: Box<[f32; SPECTRUM_BINS]>,
    mod_spec: Box<[Complex<f32>; SPECTRUM_BINS]>,
    mod_env: Box<[f32; SPECTRUM_BINS]>,
    car_env: Box<[f32; SPECTRUM_BINS]>,
    prefix_sum: Box<[f64; SPECTRUM_BINS + 1]>,
    motion_field: Box<[f32; SPECTRUM_BINS]>,
    bin_ctrl_idx: Box<[u8; SPECTRUM_BINS]>,
    bin_ctrl_frac: Box<[f32; SPECTRUM_BINS]>,
    voice_eq_gain: Box<[f32; SPECTRUM_BINS]>,
    /// Cached spectral filter mask (`1.0` everywhere when off), part of `bin_gain`.
    flt_gain: Box<[f32; SPECTRUM_BINS]>,
    /// Per-voice filter mask while the filter cutoff or mix is modulated.
    flt_tmp: Box<[f32; SPECTRUM_BINS]>,
    /// Scratch for the smear warp.
    warp_tmp: Box<[f32; SPECTRUM_BINS]>,
    /// Pitch of the voice lane being synthesized, in bins (for the comb warp).
    cur_f0_bins: f32,
    /// Unison lane layout of the current block.
    uni: Lanes,
    /// Harmonic magnitudes (peak 1) of the wavetable frame used as a filter mask.
    wt_harm: [f32; WT_MASK_HARMONICS],
    /// `(table address, frame)` that `wt_harm` was computed from.
    wt_harm_key: (usize, usize),
    /// Host tempo in BPM for synced scan.
    tempo_bpm: f32,
}

/// What one control block of a voice (or lane) renders.
#[derive(Clone, Copy)]
struct Block {
    n: usize,
    freq_hz: f32,
    origin: f32,
    hermite_on: bool,
    swapping_sample: bool,
    swap_elapsed: u32,
    oversampled: bool,
}

impl SpectralEngine {
    /// New spectral engine reading `table` (Wavetable mode) and `map` (Sample mode). Allocates all
    /// FFT plans, scratch buffers and voice slabs once off the audio thread.
    pub fn new(table: Arc<Wavetable>, map: Arc<SampleMap>) -> Self {
        let mut bin_ctrl_idx = Box::new([0u8; SPECTRUM_BINS]);
        let mut bin_ctrl_frac = Box::new([0.0f32; SPECTRUM_BINS]);
        let log_max = (SPECTRUM_BINS as f32).ln();
        let max_pt = (MOTION_CTRL_POINTS - 1) as f32;
        for k in 0..SPECTRUM_BINS {
            let t = ((k as f32 + 1.0).ln() / log_max).clamp(0.0, 1.0) * max_pt;
            let idx = (t.floor() as usize).min(MOTION_CTRL_POINTS - 2);
            bin_ctrl_idx[k] = idx as u8;
            bin_ctrl_frac[k] = (t - idx as f32).clamp(0.0, 1.0);
        }
        let mut e = Self {
            table,
            map,
            next_map: None,
            swap_left: 0,
            swap_len: 96,
            settings: SpectralSettings::default(),
            sample_rate: 48_000.0,
            rate_scale: 1.0,
            plan: StftPlan::new(),
            bin_gain: Box::new([1.0; SPECTRUM_BINS]),
            gain_dirty: true,
            frame_in: Box::new([0.0; FFT_SIZE]),
            frame_out: Box::new([0.0; FFT_SIZE]),
            spec_ana: Box::new([Complex::new(0.0, 0.0); SPECTRUM_BINS]),
            spec_syn: Box::new([Complex::new(0.0, 0.0); SPECTRUM_BINS]),
            mag_tmp: Box::new([0.0; SPECTRUM_BINS]),
            phase_tmp: Box::new([0.0; SPECTRUM_BINS]),
            shifted_mag: Box::new([0.0; SPECTRUM_BINS]),
            shifted_freq: Box::new([0.0; SPECTRUM_BINS]),
            peak_of: Box::new([0; SPECTRUM_BINS]),
            viz_enabled: false,
            viz_dirty: false,
            viz_mag: Box::new([0.0; SPECTRUM_BINS]),
            viz_bands_cache: [0; SPECTRUM_BANDS],
            active_count: 0,
            voices: vec![SpectralVoice::default(); NSLOT].into_boxed_slice(),
            ola_l: vec![0.0; NSLOT * FFT_SIZE].into_boxed_slice(),
            ola_r: vec![0.0; NSLOT * FFT_SIZE].into_boxed_slice(),
            blur_mag: vec![0.0; NSLOT * 2 * SPECTRUM_BINS].into_boxed_slice(),
            prev_ana: vec![0.0; NSLOT * 2 * SPECTRUM_BINS].into_boxed_slice(),
            prev_syn: vec![0.0; NSLOT * 2 * SPECTRUM_BINS].into_boxed_slice(),
            true_freq: vec![0.0; NSLOT * 2 * SPECTRUM_BINS].into_boxed_slice(),
            snapshots: (0..UNI_MAX).map(|_| SpectralSnapshot::new()).collect(),
            snap_n: 0,
            voice_mod: [SpectralVoiceMod::default(); MAX_VOICES],
            mod_ring: vec![0.0; MAX_VOICES * FFT_SIZE].into_boxed_slice(),
            mod_pos: [0; MAX_VOICES],
            mod_skip: [0; MAX_VOICES],
            mod_filled: [false; MAX_VOICES],
            mod_mag: Box::new([0.0; SPECTRUM_BINS]),
            mod_spec: Box::new([Complex::new(0.0, 0.0); SPECTRUM_BINS]),
            mod_env: Box::new([0.0; SPECTRUM_BINS]),
            car_env: Box::new([0.0; SPECTRUM_BINS]),
            prefix_sum: Box::new([0.0; SPECTRUM_BINS + 1]),
            motion_field: Box::new([1.0; SPECTRUM_BINS]),
            bin_ctrl_idx,
            bin_ctrl_frac,
            voice_eq_gain: Box::new([1.0; SPECTRUM_BINS]),
            flt_gain: Box::new([1.0; SPECTRUM_BINS]),
            flt_tmp: Box::new([1.0; SPECTRUM_BINS]),
            warp_tmp: Box::new([0.0; SPECTRUM_BINS]),
            cur_f0_bins: 0.0,
            uni: Lanes::new(),
            wt_harm: [0.0; WT_MASK_HARMONICS],
            wt_harm_key: (0, usize::MAX),
            tempo_bpm: 120.0,
        };
        e.prepare(48_000.0, CONTROL_BLOCK);
        e
    }

    /// Set per-voice mod-matrix offsets (applied once per STFT hop).
    #[inline]
    pub fn set_voice_mod(&mut self, voice: usize, m: SpectralVoiceMod) {
        if let Some(slot) = self.voice_mod.get_mut(voice) {
            *slot = m;
        }
    }

    /// Push mono cross-osc modulator audio for `voice` into its STFT analysis ring buffer.
    /// In 2× oversampled blocks (`rate_scale < 0.75`), decimates by 2 to match native STFT rate.
    pub fn push_mod_audio(&mut self, voice: usize, audio: &[f32]) {
        if voice >= MAX_VOICES || audio.is_empty() {
            return;
        }
        let base = voice * FFT_SIZE;
        let mut wp = self.mod_pos[voice];
        let step = if self.rate_scale < 0.375 {
            4
        } else if self.rate_scale < 0.75 {
            2
        } else {
            1
        };
        // At 4× the sub-blocks are not a multiple of 4 long: carry the decimation phase over.
        let mut i = if step == 4 { self.mod_skip[voice] as usize } else { 0 };
        while i < audio.len() {
            self.mod_ring[base + wp] = audio[i];
            wp = (wp + 1) & (FFT_SIZE - 1);
            i += step;
        }
        if step == 4 {
            self.mod_skip[voice] = (i - audio.len()) as u8;
        }
        self.mod_pos[voice] = wp;
        self.mod_filled[voice] = true;
    }

    /// Enable or disable live magnitude aggregation for editor visualization (0 CPU when `false`).
    #[inline]
    pub fn set_viz_enabled(&mut self, enabled: bool) {
        if !enabled && self.viz_enabled {
            self.viz_mag.fill(0.0);
            self.viz_bands_cache.fill(0);
            self.viz_dirty = false;
        }
        self.viz_enabled = enabled;
    }

    /// Update spectral settings for following control blocks.
    pub fn set_settings(&mut self, s: SpectralSettings) {
        let o = &self.settings;
        let eq_changed = (s.tilt_db - o.tilt_db).abs() > 1e-4
            || (s.lo_cut_hz - o.lo_cut_hz).abs() > 1e-2
            || (s.hi_cut_hz - o.hi_cut_hz).abs() > 1e-2
            || s.flt_mode != o.flt_mode
            || (s.flt_mode != SpectralFilterMode::Off
                && ((s.flt_cut_hz - o.flt_cut_hz).abs() > 1e-2
                    || (s.flt_sharp - o.flt_sharp).abs() > 1e-4
                    || (s.flt_mix - o.flt_mix).abs() > 1e-4
                    || (s.flt_mode == SpectralFilterMode::Wavetable
                        && self.wt_frame_key(s.flt_wt_pos) != self.wt_harm_key)));
        if eq_changed {
            self.gain_dirty = true;
        }
        // Loop mode switch: Off reads a folded position, Forward an unfolded one, so the previous
        // read position means nothing in the new mode; the next hop re-estimates frequencies
        // from the frame alone instead of from a bogus displacement.
        if s.loop_mode != self.settings.loop_mode {
            for v in &mut self.voices {
                v.last_read_pos = f64::NEG_INFINITY;
            }
        }
        // Source switch invalidates cached per-channel polar/frozen state and sample read tracking.
        if s.source != self.settings.source {
            for v in &mut self.voices {
                if v.active {
                    v.frozen_latched = false;
                    v.has_prev = false;
                    v.has_blur = false;
                    v.unfreeze_pending = false;
                    v.scan_offset = 0.0;
                    v.last_read_pos = f64::NEG_INFINITY;
                    v.read_rev = false;
                }
            }
        } else if s.freeze && !self.settings.freeze {
            // Freeze turned on: latch immediately on voices whose polar state is already warm.
            for v in &mut self.voices {
                if v.active && v.has_prev {
                    v.frozen_latched = true;
                    v.unfreeze_pending = false;
                }
            }
        } else if !s.freeze && self.settings.freeze {
            // Unfreezing resumes analysis without computing a phase-diff spike against stale pre-freeze phase.
            for v in &mut self.voices {
                if v.frozen_latched {
                    v.frozen_latched = false;
                    v.unfreeze_pending = true;
                }
            }
        }
        self.settings = s;
    }

    /// Current settings.
    pub fn settings(&self) -> &SpectralSettings {
        &self.settings
    }

    /// Streaming STFT pipeline latency constant (`FFT_SIZE = 2048`). Note: random-access
    /// `SpectralEngine` outputs immediately from sample 0 (zero pre-delay), so host PDC stays `0`.
    #[inline]
    pub const fn latency_samples() -> u32 {
        SPECTRAL_LATENCY as u32
    }

    /// Whether any voice of this slot is currently active in Spectral mode.
    #[inline]
    pub fn has_active_voices(&self) -> bool {
        self.active_count > 0
    }

    /// Scale factor matching `OscCtx::freq_scale` (`1.0` at 1×, `0.5` inside 2× oversampled voices).
    #[inline]
    pub fn set_rate_scale(&mut self, scale: f32) {
        self.rate_scale = scale.clamp(0.25, 1.0);
    }

    /// Swap the wavetable immediately and return the old one to drop off the audio thread.
    pub fn swap_table(&mut self, table: Arc<Wavetable>) -> Arc<Wavetable> {
        // A later table may reuse the freed address: never trust the old mask key.
        self.wt_harm_key = (0, usize::MAX);
        if self.settings.flt_mode == SpectralFilterMode::Wavetable {
            self.gain_dirty = true;
        }
        std::mem::replace(&mut self.table, table)
    }

    /// Wavetable position `0..1` for the Wavetable filter mask; rebuilds only in that mode and
    /// only when the position lands on another frame.
    #[inline]
    pub fn set_filter_wt_pos(&mut self, pos: f32) {
        self.settings.flt_wt_pos = pos;
        if self.settings.flt_mode == SpectralFilterMode::Wavetable && self.wt_frame_key(pos) != self.wt_harm_key {
            self.gain_dirty = true;
        }
    }

    /// `(table address, frame index)` that the Wavetable filter mask uses at `pos`.
    #[inline]
    fn wt_frame_key(&self, pos: f32) -> (usize, usize) {
        let nf = self.table.num_frames().max(1);
        let fi = ((pos.clamp(0.0, 1.0) * (nf - 1) as f32).round() as usize).min(nf - 1);
        (Arc::as_ptr(&self.table) as usize, fi)
    }

    /// Host tempo in BPM for synced scan (control rate; `20..400`).
    #[inline]
    pub fn set_tempo(&mut self, bpm: f32) {
        self.tempo_bpm = if bpm.is_finite() { bpm.clamp(20.0, 400.0) } else { 120.0 };
    }

    /// Replace the sample map without clicks: if any voice plays Sample mode, fade out over ~2 ms
    /// first; Wavetable voices continue undisturbed. Real-time safe.
    pub fn begin_swap(&mut self, map: Arc<SampleMap>) -> Option<Arc<SampleMap>> {
        if let Some(waiting) = self.next_map.as_mut() {
            return Some(std::mem::replace(waiting, map));
        }
        let any_sample_voice = self.active_count > 0 && self.settings.source == SpectralSource::Sample;
        if !any_sample_voice {
            let old = std::mem::replace(&mut self.map, map);
            for v in &mut self.voices {
                if v.active {
                    v.zone = self.map.pick(v.note, v.vel) as u16;
                    v.last_read_pos = f64::NEG_INFINITY;
                    v.scan_offset = 0.0;
                }
            }
            return Some(old);
        }
        self.next_map = Some(map);
        self.swap_left = self.swap_len;
        for v in &mut self.voices {
            v.swap_faded = 0;
        }
        None
    }

    /// Advance a pending sample-map swap by `n` samples.
    pub fn advance_swap(&mut self, n: usize, can_retire: bool) -> Option<Arc<SampleMap>> {
        self.next_map.as_ref()?;
        self.swap_left = self.swap_left.saturating_sub(n as u32);
        if self.swap_left > 0 || !can_retire {
            return None;
        }
        let next = self.next_map.take()?;
        let old = std::mem::replace(&mut self.map, next);
        let in_sample_mode = self.settings.source == SpectralSource::Sample;
        for (vi, v) in self.voices.iter_mut().enumerate() {
            if v.active {
                v.zone = self.map.pick(v.note, v.vel) as u16;
                v.deferred = false;
                v.swap_faded = 0;
                if in_sample_mode {
                    v.scan_offset = 0.0;
                    v.last_read_pos = f64::NEG_INFINITY;
                    v.read_rev = false;
                    v.has_prev = false;
                    v.has_blur = false;
                    v.frozen_latched = false;
                    v.unfreeze_pending = false;
                    v.hop_rem = 0;
                    v.os_cur_l = 0.0;
                    v.os_cur_r = 0.0;
                    let base = vi * FFT_SIZE;
                    self.ola_l[base..base + FFT_SIZE].fill(0.0);
                    self.ola_r[base..base + FFT_SIZE].fill(0.0);
                }
            }
        }
        Some(old)
    }

    /// Whether a sample-map swap is currently fading out.
    pub fn swapping(&self) -> bool {
        self.next_map.is_some()
    }

    /// Silence `voice` (called when its amp envelope finished or it switched engine).
    pub fn stop_voice(&mut self, voice: usize) {
        if voice >= MAX_VOICES {
            return;
        }
        self.stop_lanes(voice);
        if self.voices[voice].active {
            self.voices[voice].active = false;
            self.voices[voice].deferred = false;
            self.active_count = self.active_count.saturating_sub(1);
            if self.active_count == 0 {
                self.viz_mag.fill(0.0);
                self.viz_bands_cache.fill(0);
                self.viz_dirty = false;
            }
        }
    }

    /// Save `voice`'s full STFT state (and its unison lanes') into the preallocated heap snapshots
    /// before a 1× trial render on 2× oversampling entry.
    pub fn save_voice_state(&mut self, voice: usize) {
        let v = voice.min(MAX_VOICES - 1);
        let n = (self.voices[v].uni_n as usize).clamp(1, UNI_MAX);
        self.snap_n = n;
        for u in 0..n {
            let slot = v + u * MAX_VOICES;
            let snap = &mut self.snapshots[u];
            snap.voice_idx = slot;
            snap.voice = self.voices[slot];
            let o0 = slot * FFT_SIZE;
            snap.ola_l.copy_from_slice(&self.ola_l[o0..o0 + FFT_SIZE]);
            snap.ola_r.copy_from_slice(&self.ola_r[o0..o0 + FFT_SIZE]);
            let b0 = slot * 2 * SPECTRUM_BINS;
            let blen = 2 * SPECTRUM_BINS;
            snap.blur_mag.copy_from_slice(&self.blur_mag[b0..b0 + blen]);
            snap.prev_ana.copy_from_slice(&self.prev_ana[b0..b0 + blen]);
            snap.prev_syn.copy_from_slice(&self.prev_syn[b0..b0 + blen]);
            snap.true_freq.copy_from_slice(&self.true_freq[b0..b0 + blen]);
        }
    }

    /// Restore the snapshots saved by [`save_voice_state`](Self::save_voice_state).
    pub fn restore_voice_state(&mut self) {
        for u in 0..self.snap_n {
            let snap = &self.snapshots[u];
            let v = snap.voice_idx;
            let was_active = self.voices[v].active;
            self.voices[v] = snap.voice;
            if v < MAX_VOICES && was_active != snap.voice.active {
                self.active_count = self.voices[..MAX_VOICES].iter().filter(|x| x.active).count();
            }
            let o0 = v * FFT_SIZE;
            self.ola_l[o0..o0 + FFT_SIZE].copy_from_slice(&snap.ola_l);
            self.ola_r[o0..o0 + FFT_SIZE].copy_from_slice(&snap.ola_r);
            let b0 = v * 2 * SPECTRUM_BINS;
            let blen = 2 * SPECTRUM_BINS;
            self.blur_mag[b0..b0 + blen].copy_from_slice(&snap.blur_mag);
            self.prev_ana[b0..b0 + blen].copy_from_slice(&snap.prev_ana);
            self.prev_syn[b0..b0 + blen].copy_from_slice(&snap.prev_syn);
            self.true_freq[b0..b0 + blen].copy_from_slice(&snap.true_freq);
        }
    }

    /// Stop `voice`'s unison lanes (everything above the voice itself).
    fn stop_lanes(&mut self, voice: usize) {
        for u in 1..UNI_MAX {
            let slot = voice + u * MAX_VOICES;
            self.voices[slot].active = false;
            self.voices[slot].deferred = false;
        }
        self.voices[voice].uni_n = 1;
    }

    /// Bring `voice` to `nu` unison lanes: start the new ones from the voice's note and scan
    /// position, stop the ones above.
    fn set_lanes(&mut self, voice: usize, nu: usize) {
        let old = (self.voices[voice].uni_n as usize).clamp(1, UNI_MAX);
        for u in nu..old {
            self.voices[voice + u * MAX_VOICES].active = false;
        }
        for u in old..nu {
            let slot = voice + u * MAX_VOICES;
            let (note, vel, scan, rev) = {
                let v = &self.voices[voice];
                (v.note, v.vel, v.scan_offset, v.read_rev)
            };
            let seed = (self.voices[voice].rng.next_unipolar() * 4.0e9) as u32;
            let rand = self.voices[voice].rng.next_bipolar();
            self.init_slot(slot, note, vel as f32 / 127.0, seed);
            let v = &mut self.voices[slot];
            v.scan_offset = scan;
            v.read_rev = rev;
            v.uni_rand = rand;
        }
        for u in 0..nu {
            self.voices[voice + u * MAX_VOICES].uni_spread =
                if nu == 1 { 0.0 } else { 2.0 * u as f32 / (nu - 1) as f32 - 1.0 };
        }
        self.voices[voice].uni_n = nu as u8;
    }

    /// Snapshot 64 logarithmic spectrum bands (`0..=255`) for editor visualization.
    /// O(1) when idle or when no new STFT hop updated `viz_mag` since the last snapshot.
    pub fn spectrum_snapshot(&mut self, out: &mut [u8; SPECTRUM_BANDS]) -> bool {
        if self.active_count == 0 {
            out.fill(0);
            return false;
        }
        if self.viz_dirty {
            spectrum_to_bands(&self.viz_mag, self.sample_rate, &mut self.viz_bands_cache);
            // Gentle per-snapshot decay so chords aggregate smoothly without flickering or sticking.
            for m in self.viz_mag.iter_mut() {
                *m *= 0.72;
            }
            self.viz_dirty = false;
        }
        *out = self.viz_bands_cache;
        true
    }

    /// Compute per-bin EQ gain (`tilt * 24 dB/oct lo_cut * 24 dB/oct hi_cut`) into `dst`.
    fn compute_eq_curve(sr: f32, tilt_db: f32, lo_cut_hz: f32, hi_cut_hz: f32, dst: &mut [f32; SPECTRUM_BINS]) {
        let bin_hz = sr / FFT_SIZE as f32;
        let tilt_exp = tilt_db / 6.020_6; // 6 dB/oct = linear slope f^1
        let lo_on = lo_cut_hz > 20.5;
        let hi_on = hi_cut_hz < 19_900.0;
        let lo_f = lo_cut_hz.clamp(20.0, 20_000.0);
        let hi_f = hi_cut_hz.clamp(20.0, 20_000.0);

        dst[0] = if lo_on { 0.0 } else { 1.0 };
        for (k, out) in dst.iter_mut().enumerate().skip(1) {
            let f = k as f32 * bin_hz;
            let mut g = 1.0f32;
            if tilt_db.abs() > 1e-3 {
                // Clamp to [-36, +24] dB (0.0158 .. 15.85) for numerical safety.
                g *= (f / 1000.0).powf(tilt_exp).clamp(0.015_85, 15.85);
            }
            if lo_on {
                // 4th-order Butterworth spectral highpass (-3 dB at cutoff, -24 dB/oct slope).
                let r = (lo_f / f).min(1e4);
                let r2 = r * r;
                let r4 = r2 * r2;
                let r8 = r4 * r4;
                g *= (1.0 / (1.0 + r8)).sqrt();
            }
            if hi_on {
                // 4th-order Butterworth spectral lowpass (-3 dB at cutoff, -24 dB/oct slope).
                let r = (f / hi_f).min(1e4);
                let r2 = r * r;
                let r4 = r2 * r2;
                let r8 = r4 * r4;
                g *= (1.0 / (1.0 + r8)).sqrt();
            }
            *out = g;
        }
    }

    /// Recompute cached per-bin EQ gain (`tilt * 24 dB/oct lo_cut * 24 dB/oct hi_cut`).
    fn rebuild_bin_gain(&mut self) {
        let s = self.settings;
        Self::compute_eq_curve(self.sample_rate, s.tilt_db, s.lo_cut_hz, s.hi_cut_hz, &mut self.bin_gain);
        self.rebuild_filter_mask();
        if s.flt_mode != SpectralFilterMode::Off {
            for (g, f) in self.bin_gain.iter_mut().zip(self.flt_gain.iter()) {
                *g *= *f;
            }
        }
        self.gain_dirty = false;
    }

    /// Harmonic magnitudes of the wavetable frame at `pos` (DFT of the first harmonics; only
    /// recomputed when the table or frame changes).
    fn update_wt_harmonics(&mut self, pos: f32) {
        let key = self.wt_frame_key(pos);
        if key == self.wt_harm_key {
            return;
        }
        self.wt_harm_key = key;
        let fi = key.1;
        let mut peak = 0.0f32;
        if let Some(spec) = self.table.spectrum(fi) {
            // Stored base harmonics: O(64) instead of a 64 × 2048 DFT.
            for (h, out) in self.wt_harm.iter_mut().enumerate() {
                *out = spec.get(h + 1).map_or(0.0, |c| c.norm());
                peak = peak.max(*out);
            }
            if peak > 1e-9 {
                for m in &mut self.wt_harm {
                    *m /= peak;
                }
            }
            return;
        }
        let frame = self.table.frame(0, fi);
        let x = &frame[GUARD_PRE..GUARD_PRE + FRAME_SIZE];
        for (h, out) in self.wt_harm.iter_mut().enumerate() {
            // Rotate a unit phasor instead of calling sin/cos per sample.
            let w = TAU * (h + 1) as f32 / FRAME_SIZE as f32;
            let (sw, cw) = w.sin_cos();
            let (mut c, mut sn) = (1.0f32, 0.0f32);
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for &v in x {
                re += v * c;
                im -= v * sn;
                let nc = c * cw - sn * sw;
                sn = sn * cw + c * sw;
                c = nc;
            }
            *out = (re * re + im * im).sqrt();
            peak = peak.max(*out);
        }
        if peak > 1e-9 {
            for m in &mut self.wt_harm {
                *m /= peak;
            }
        }
    }

    /// Rebuild the spectral filter mask `flt_gain` from the settings.
    fn rebuild_filter_mask(&mut self) {
        let s = self.settings;
        if s.flt_mode == SpectralFilterMode::Wavetable {
            self.update_wt_harmonics(s.flt_wt_pos);
        }
        Self::fill_filter_mask(&s, self.sample_rate, &self.wt_harm, &mut self.flt_gain);
    }

    /// Spectral filter mask of `s` (all ones when off) into `dst`.
    fn fill_filter_mask(
        s: &SpectralSettings,
        sample_rate: f32,
        wt_harm: &[f32; WT_MASK_HARMONICS],
        dst: &mut [f32; SPECTRUM_BINS],
    ) {
        if s.flt_mode == SpectralFilterMode::Off {
            dst.fill(1.0);
            return;
        }
        let bin_hz = sample_rate / FFT_SIZE as f32;
        let cut = s.flt_cut_hz.clamp(20.0, 20_000.0);
        let sharp = s.flt_sharp.clamp(0.0, 1.0);
        let mix = s.flt_mix.clamp(0.0, 1.0);
        // Slope order 1..16 for the pass masks, band width 2 .. 1/8 octave, comb exponent 1..16.
        let order = 1.0 + 15.0 * sharp * sharp;
        let width_oct = 2.0 * (1.0 / 16.0f32).powf(sharp);
        let inv_w2 = 1.0 / (width_oct * width_oct * 0.36);
        let comb_exp = 1.0 + 15.0 * sharp;
        for (k, out) in dst.iter_mut().enumerate() {
            let f = (k as f32 * bin_hz).max(1.0);
            let x = f / cut;
            let oct = x.log2();
            let band = |o: f32| (-(o * o) * inv_w2).exp();
            let g = match s.flt_mode {
                SpectralFilterMode::Off => 1.0,
                SpectralFilterMode::LowPass => 1.0 / (1.0 + x.powf(2.0 * order)).sqrt(),
                SpectralFilterMode::HighPass => 1.0 / (1.0 + x.recip().powf(2.0 * order)).sqrt(),
                SpectralFilterMode::BandPass => band(oct),
                SpectralFilterMode::Notch => 1.0 - band(oct),
                SpectralFilterMode::Comb => (0.5 + 0.5 * (TAU * x).cos()).powf(comb_exp),
                SpectralFilterMode::Formant => (band(oct) + 0.7 * band(oct - 1.263) + 0.5 * band(oct - 2.104)).min(1.0),
                SpectralFilterMode::Wavetable => {
                    // Harmonic h (1-based) sits at h × cut; linear between harmonics.
                    let hpos = x - 1.0;
                    if hpos < 0.0 {
                        wt_harm[0] * x.clamp(0.0, 1.0)
                    } else if hpos >= (WT_MASK_HARMONICS - 1) as f32 {
                        0.0
                    } else {
                        let i = hpos as usize;
                        let t = hpos - i as f32;
                        wt_harm[i] + t * (wt_harm[i + 1] - wt_harm[i])
                    }
                }
            };
            *out = 1.0 - mix + mix * g;
        }
    }

    /// Scan speed of `voice` (in original-speed units) from the Speed knob value `knob` and the
    /// scan options. In Bars mode one pass through the sample (or loop region) takes `scan_div`.
    fn scan_speed(&self, voice: usize, knob: f32) -> f32 {
        let s = &self.settings;
        let base = match s.scan_mode {
            ScanMode::Free => knob * s.scan_range,
            ScanMode::TempoLock => knob * s.scan_range * self.tempo_bpm / 120.0,
            ScanMode::LengthToBpm => {
                let div_s = SYNC_DIV_BEATS[s.scan_div.min(SYNC_DIV_BEATS.len() - 1)] as f32 * 60.0 / self.tempo_bpm;
                let pass_s = match s.source {
                    SpectralSource::Wavetable => 1.0,
                    SpectralSource::Sample => {
                        let z = self.map.zone(self.voices[voice].zone as usize);
                        let span = match self.loop_frames((z.sample.len().saturating_sub(1)) as f64) {
                            Some(lp) if lp.ping_pong => lp.le - lp.ls,
                            Some(lp) => lp.jump,
                            None => z.sample.len() as f64,
                        };
                        (span / z.sample.rate().max(1.0) as f64) as f32
                    }
                };
                pass_s / div_s.max(1e-3)
            }
        };
        if base == 0.0 {
            return 0.0;
        }
        let dir = if s.scan_reverse { -1.0 } else { 1.0 };
        let kt = if s.scan_keytrack { ((self.voices[voice].note as f32 - 60.0) / 12.0).exp2() } else { 1.0 };
        (base * dir * kt).clamp(-64.0, 64.0)
    }

    /// Sample loop region in frames for a sample whose last frame is `hi`, or `None` when the loop
    /// is off or too short.
    fn loop_frames(&self, hi: f64) -> Option<SpLoop> {
        let s = &self.settings;
        if s.loop_mode == GrainLoop::Off || hi <= 0.0 {
            return None;
        }
        let a = s.loop_start.clamp(0.0, 1.0) as f64 * hi;
        let b = s.loop_end.clamp(0.0, 1.0) as f64 * hi;
        let (ls, le) = (a.min(b), a.max(b));
        let l = le - ls;
        if l < 64.0 {
            return None;
        }
        let xf = if s.loop_mode == GrainLoop::Forward { (s.crossfade.clamp(0.0, 0.5) as f64 * l).floor() } else { 0.0 };
        let jump = if ls >= xf { l } else { l - xf };
        Some(SpLoop { ls, le, xf, jump, ping_pong: s.loop_mode == GrainLoop::PingPong, reversed: b < a })
    }

    /// Fill `frame_in` from the looped sample signal around `read_pos` (unfolded for Forward,
    /// folded for Ping-Pong): Forward wraps by `jump` with a crossfade before `le`, Ping-Pong
    /// bounces between `ls` and `le`.
    #[allow(clippy::too_many_arguments)]
    fn fill_loop_frame(
        frame_in: &mut [f32; FFT_SIZE],
        sample: &SampleData,
        ch: usize,
        read_pos: f64,
        pitch_ratio: f64,
        gain: f32,
        hermite_on: bool,
        lp: SpLoop,
    ) {
        if sample.len() <= 1 || gain == 0.0 {
            frame_in.fill(0.0);
            return;
        }
        if hermite_on {
            Self::fill_loop_frame_run::<true>(frame_in, sample, ch, read_pos, pitch_ratio, gain, lp);
        } else {
            Self::fill_loop_frame_run::<false>(frame_in, sample, ch, read_pos, pitch_ratio, gain, lp);
        }
    }

    /// [`Self::fill_loop_frame`] monomorphized on the interpolator (no per-sample dispatch).
    fn fill_loop_frame_run<const HERMITE: bool>(
        frame_in: &mut [f32; FFT_SIZE],
        sample: &SampleData,
        ch: usize,
        read_pos: f64,
        pitch_ratio: f64,
        gain: f32,
        lp: SpLoop,
    ) {
        let buf = sample.guarded(ch);
        let hi = (sample.len().saturating_sub(1)) as f64;
        let read = |p: f64| -> f32 { read_sample::<HERMITE>(buf, p.clamp(0.0, hi)) };
        let half = (FFT_SIZE / 2) as f64;
        let start = read_pos - half * pitch_ratio;
        let len = lp.le - lp.ls;
        if lp.ping_pong {
            let period = 2.0 * len;
            let mut t = (start - lp.ls).rem_euclid(period);
            for dst in frame_in.iter_mut() {
                let x = if t < len { t } else { period - t };
                *dst = read(lp.ls + x) * gain;
                t += pitch_ratio;
                if t >= period {
                    t -= period;
                }
            }
        } else {
            let mut p = lp.ls + (start - lp.ls).rem_euclid(lp.jump);
            let fade_from = lp.le - lp.xf;
            let inv_xf = if lp.xf > 0.0 { 1.0 / lp.xf } else { 0.0 };
            for dst in frame_in.iter_mut() {
                let mut v = read(p);
                if lp.xf > 0.0 && p > fade_from {
                    // Equal-power like the granular loop: the seam material is usually only
                    // loosely correlated, where a linear fade would dip.
                    let t = ((p - fade_from) * inv_xf).min(1.0) as f32;
                    v = v * (1.0 - t).sqrt() + read(p - lp.jump) * t.sqrt();
                }
                *dst = v * gain;
                p += pitch_ratio;
                while p >= lp.le {
                    p -= lp.jump;
                }
            }
        }
    }

    /// Effective per-voice settings combining slot settings with frame-rate mod-matrix offsets.
    #[inline]
    fn effective_settings(&self, voice: usize) -> SpectralSettings {
        let mut s = self.settings;
        let m = self.voice_mod[pv(voice)];
        s.speed = self.scan_speed(voice, (s.speed + m.speed).clamp(-2.0, 2.0));
        s.blur = (s.blur + m.blur).clamp(0.0, 1.0);
        s.bin_shift_hz = (s.bin_shift_hz + m.bin_shift_hz).clamp(-500.0, 500.0);
        s.tilt_db = (s.tilt_db + m.tilt_db).clamp(-12.0, 12.0);
        if m.lo_cut_oct.abs() > 1e-4 {
            s.lo_cut_hz = (s.lo_cut_hz * (2.0f32).powf(m.lo_cut_oct)).clamp(20.0, 20_000.0);
        }
        if m.hi_cut_oct.abs() > 1e-4 {
            s.hi_cut_hz = (s.hi_cut_hz * (2.0f32).powf(m.hi_cut_oct)).clamp(20.0, 20_000.0);
        }
        s.phase_rand = (s.phase_rand + m.phase_rand).clamp(0.0, 1.0);
        s.mod_amt = (s.mod_amt + m.mod_amt).clamp(0.0, 1.0);
        s.motion_depth = (s.motion_depth + m.motion_depth).clamp(0.0, 1.0);
        if m.flt_cut_oct.abs() > 1e-4 {
            s.flt_cut_hz = (s.flt_cut_hz * (2.0f32).powf(m.flt_cut_oct)).clamp(20.0, 20_000.0);
        }
        s.flt_mix = (s.flt_mix + m.flt_mix).clamp(0.0, 1.0);
        // Warp slots: lane spread and mod offsets move the amount, then each mode folds into the
        // hop's shift / stretch / smear / comb. All of it is a no-op while both slots are Off.
        if s.warp_mode[0] != SpWarpMode::Off || s.warp_mode[1] != SpWarpMode::Off {
            let spread = self.voices[voice].uni_spread;
            for i in 0..2 {
                let amt = (s.warp_amt[i] + m.warp_amt[i] + s.uni_warp[i] * spread).clamp(-1.0, 1.0);
                match s.warp_mode[i] {
                    SpWarpMode::Off => {}
                    SpWarpMode::Shift => s.bin_shift_hz = (s.bin_shift_hz + amt * WARP_SHIFT_HZ).clamp(-1000.0, 1000.0),
                    SpWarpMode::Stretch => s.stretch *= amt.exp2(),
                    SpWarpMode::Smear => s.smear = s.smear.max(amt.abs()),
                    SpWarpMode::Comb => {
                        if amt.abs() > s.comb.abs() {
                            s.comb = amt;
                        }
                    }
                }
            }
        }
        s
    }

    /// Analyze the latest `FFT_SIZE` samples of `voice`'s cross-osc modulator ring into `self.mod_mag`.
    fn analyze_mod_ring(&mut self, voice: usize) {
        let voice = pv(voice);
        let base = voice * FFT_SIZE;
        let wp = self.mod_pos[voice];
        let first = FFT_SIZE - wp;
        self.frame_in[..first].copy_from_slice(&self.mod_ring[base + wp..base + FFT_SIZE]);
        if wp > 0 {
            self.frame_in[first..].copy_from_slice(&self.mod_ring[base..base + wp]);
        }
        self.plan.analyze(&self.frame_in, &mut self.spec_ana);
        self.mod_spec.copy_from_slice(&*self.spec_ana);
        for k in 0..SPECTRUM_BINS {
            let c = self.spec_ana[k];
            self.mod_mag[k] = (c.re * c.re + c.im * c.im).sqrt();
        }
    }

    /// Advance the 16 per-voice Spectral Motion control-point LFOs by one hop and interpolate
    /// across all `SPECTRUM_BINS` into `self.motion_field`.
    fn update_motion_field(&mut self, voice: usize, hop: usize, depth: f32, rate_hz: f32) {
        let dt = hop as f32 / self.sample_rate;
        let step = TAU * rate_hz.clamp(0.05, 20.0) * dt;
        let mut ctrl = [0.0f32; MOTION_CTRL_POINTS];
        let v = &mut self.voices[voice];
        for (i, out) in ctrl.iter_mut().enumerate() {
            let mut ph = v.motion_phase[i] + step * v.motion_mul[i];
            if ph >= TAU {
                ph -= (ph / TAU).floor() * TAU;
            }
            v.motion_phase[i] = ph;
            *out = fast_sin_cos(ph).0;
        }
        let scale = depth.clamp(0.0, 1.0) * 0.75;
        for k in 0..SPECTRUM_BINS {
            let idx = self.bin_ctrl_idx[k] as usize;
            let f = self.bin_ctrl_frac[k];
            let val = ctrl[idx] + (ctrl[idx + 1] - ctrl[idx]) * f;
            self.motion_field[k] = (1.0 + scale * val).max(0.0);
        }
    }

    /// O(N) log-band spectral envelope smoother via `f64` prefix sums.
    fn smooth_envelope(
        src: &[f32; SPECTRUM_BINS],
        prefix: &mut [f64; SPECTRUM_BINS + 1],
        dst: &mut [f32; SPECTRUM_BINS],
    ) {
        prefix[0] = 0.0;
        for k in 0..SPECTRUM_BINS {
            prefix[k + 1] = prefix[k] + src[k] as f64;
        }
        for (k, out) in dst.iter_mut().enumerate() {
            let r = (k / 16).clamp(2, 24);
            let lo = k.saturating_sub(r);
            let hi = (k + r + 1).min(SPECTRUM_BINS);
            *out = ((prefix[hi] - prefix[lo]) / (hi - lo) as f64) as f32;
        }
    }

    /// Apply cross-osc spectral modulation (`Vocode` / `Morph` / `Gate`) and Spectral Motion field
    /// in-place to `mags` at STFT frame rate.
    #[allow(clippy::too_many_arguments)]
    fn apply_mod_and_motion(
        mode: SpectralModMode,
        mod_active: bool,
        mod_amt: f32,
        motion_active: bool,
        mod_mag: &[f32; SPECTRUM_BINS],
        mod_env: &mut [f32; SPECTRUM_BINS],
        car_env: &mut [f32; SPECTRUM_BINS],
        prefix: &mut [f64; SPECTRUM_BINS + 1],
        motion_field: &[f32; SPECTRUM_BINS],
        mags: &mut [f32; SPECTRUM_BINS],
    ) {
        if mod_active {
            let amt = mod_amt.clamp(0.0, 1.0);
            match mode {
                SpectralModMode::Vocode => {
                    Self::smooth_envelope(mags, prefix, car_env);
                    Self::smooth_envelope(mod_mag, prefix, mod_env);
                    for k in 0..SPECTRUM_BINS {
                        let car = mags[k];
                        let ce = car_env[k];
                        let me = mod_env[k];
                        let voc = if ce > 1e-6 { car * (me / ce).min(8.0) } else { me };
                        mags[k] = car + (voc - car) * amt;
                    }
                }
                SpectralModMode::Morph => {
                    for k in 0..SPECTRUM_BINS {
                        mags[k] += (mod_mag[k] - mags[k]) * amt;
                    }
                }
                SpectralModMode::Gate => {
                    let peak = mod_mag.iter().fold(0.0f32, |m, &v| m.max(v));
                    let thresh = (peak * 0.35).max(1e-6);
                    let inv_thresh = 1.0 / thresh;
                    for k in 0..SPECTRUM_BINS {
                        let g = if peak > 1e-6 {
                            let r = (mod_mag[k] * inv_thresh).min(1.0);
                            r * r
                        } else {
                            0.0
                        };
                        mags[k] *= 1.0 - amt + amt * g;
                    }
                }
            }
        }
        if motion_active {
            for k in 0..SPECTRUM_BINS {
                mags[k] *= motion_field[k];
            }
        }
    }

    /// Fill `self.frame_in` from Wavetable at `origin` & `freq_hz`, advancing `wt_phase` by `hop`.
    fn fill_wavetable_frame(&mut self, voice: usize, origin: f32, freq_hz: f32, hop: usize, hermite_on: bool) {
        let nf = self.table.num_frames();
        let fpos = origin.clamp(0.0, 1.0) * (nf.saturating_sub(1)) as f32;
        let fi0 = (fpos as usize).min(nf - 1);
        let fi1 = (fi0 + 1).min(nf - 1);
        let frac = if fi1 > fi0 { fpos - fi0 as f32 } else { 0.0 };
        let level = Wavetable::level_for(freq_hz, self.sample_rate);
        let f0 = self.table.frame(level, fi0);
        let f1 = self.table.frame(level, fi1);
        let inc = (freq_hz as f64 * FRAME_SIZE as f64 / self.sample_rate as f64).min(FRAME_SIZE as f64 * 0.45);
        let fsize = FRAME_SIZE as f64;
        let mut p = self.voices[voice].wt_phase;
        let morph = frac > 0.0;
        // Bandlimited mipmaps (≥ 256 samples per cycle) keep linear interpolation well below the
        // Hermite image floor except on the poorest levels; reserve
        // Hermite for High quality to keep 16-voice CPU well within budget.
        let use_hermite = hermite_on && self.voices[voice].overlap == StftOverlap::High;
        match (use_hermite, morph) {
            (true, true) => {
                for dst in self.frame_in.iter_mut() {
                    *dst = read_wt::<true, true>(f0, f1, frac, p);
                    p += inc;
                    if p >= fsize {
                        p -= fsize;
                    }
                }
            }
            (true, false) => {
                for dst in self.frame_in.iter_mut() {
                    *dst = read_wt::<true, false>(f0, f1, 0.0, p);
                    p += inc;
                    if p >= fsize {
                        p -= fsize;
                    }
                }
            }
            (false, true) => {
                for dst in self.frame_in.iter_mut() {
                    *dst = read_wt::<false, true>(f0, f1, frac, p);
                    p += inc;
                    if p >= fsize {
                        p -= fsize;
                    }
                }
            }
            (false, false) => {
                for dst in self.frame_in.iter_mut() {
                    *dst = read_wt::<false, false>(f0, f1, 0.0, p);
                    p += inc;
                    if p >= fsize {
                        p -= fsize;
                    }
                }
            }
        }
        // Advance phase by exactly `hop` samples so consecutive windows overlap coherently.
        self.voices[voice].wt_phase = (self.voices[voice].wt_phase + inc * hop as f64).rem_euclid(fsize);
    }

    /// Fill `self.frame_in` from `sample` channel `ch` centered on `read_pos` at `pitch_ratio`.
    fn fill_sample_frame(
        frame_in: &mut [f32; FFT_SIZE],
        sample: &SampleData,
        ch: usize,
        read_pos: f64,
        pitch_ratio: f64,
        gain: f32,
        hermite_on: bool,
    ) {
        let len = sample.len();
        if len <= 1 || gain == 0.0 {
            frame_in.fill(0.0);
            return;
        }
        let hi = (len - 1) as f64;
        let buf = sample.guarded(ch);
        let half = (FFT_SIZE / 2) as f64;
        let start = read_pos - half * pitch_ratio;
        let end = start + (FFT_SIZE - 1) as f64 * pitch_ratio;
        if start >= 0.0 && end <= hi {
            // Branch-free interior fast path (no boundary reflection needed).
            let mut p = start;
            if hermite_on {
                for dst in frame_in.iter_mut() {
                    *dst = read_sample::<true>(buf, p) * gain;
                    p += pitch_ratio;
                }
            } else {
                for dst in frame_in.iter_mut() {
                    *dst = read_sample::<false>(buf, p) * gain;
                    p += pitch_ratio;
                }
            }
        } else {
            // Incremental ping-pong step (no per-sample `rem_euclid` division).
            let (mut p, mut rev) = reflect_with_dir(start, hi);
            let mut step = if rev { -pitch_ratio } else { pitch_ratio };
            if hermite_on {
                for dst in frame_in.iter_mut() {
                    *dst = read_sample::<true>(buf, p) * gain;
                    p += step;
                    while p > hi || p < 0.0 {
                        if p > hi {
                            p = 2.0 * hi - p;
                            rev = !rev;
                            step = -step;
                        } else if p < 0.0 {
                            p = -p;
                            rev = !rev;
                            step = -step;
                        }
                    }
                }
            } else {
                for dst in frame_in.iter_mut() {
                    *dst = read_sample::<false>(buf, p) * gain;
                    p += step;
                    while p > hi || p < 0.0 {
                        if p > hi {
                            p = 2.0 * hi - p;
                            rev = !rev;
                            step = -step;
                        } else if p < 0.0 {
                            p = -p;
                            rev = !rev;
                            step = -step;
                        }
                    }
                }
            }
        }
    }

    /// Assign each bin `0..SPECTRUM_BINS` to its nearest local magnitude peak in `mags`,
    /// writing peak indices into `self.peak_of`.
    fn find_peaks(mags: &[f32; SPECTRUM_BINS], peak_of: &mut [u16; SPECTRUM_BINS]) {
        let mut last_peak = 0usize;
        for k in 0..SPECTRUM_BINS {
            let m = mags[k];
            let is_peak = k > 0 && k + 1 < SPECTRUM_BINS && m > mags[k - 1] && m >= mags[k + 1] && m > 0.0;
            if is_peak {
                // First peak claims lower-skirt bins `1..=k`; subsequent peaks split midway.
                let start = if last_peak == 0 { 1 } else { (last_peak + k) / 2 + 1 };
                for p in &mut peak_of[start..=k] {
                    *p = k as u16;
                }
                last_peak = k;
            }
            peak_of[k] = last_peak as u16;
        }
    }

    /// Estimate instantaneous bin frequencies from a single frame's magnitude spectrum via 3-bin
    /// parabolic log-magnitude interpolation around local peaks (sub-cent accuracy at `Speed = 0`
    /// and hop 0, avoiding the 23.4 Hz FFT bin-grid quantization).
    fn estimate_parabolic_freqs(
        mags: &[f32; SPECTRUM_BINS],
        peak_of: &mut [u16; SPECTRUM_BINS],
        inv_n: f32,
        out_freq: &mut [f32],
    ) {
        Self::find_peaks(mags, peak_of);
        out_freq[0] = 0.0;
        out_freq[SPECTRUM_BINS - 1] = PI;
        for k in 1..(SPECTRUM_BINS - 1) {
            if peak_of[k] as usize == k {
                let m0 = (mags[k - 1] + 1e-12).ln();
                let m1 = (mags[k] + 1e-12).ln();
                let m2 = (mags[k + 1] + 1e-12).ln();
                let denom = m0 - 2.0 * m1 + m2;
                let delta = if denom < -1e-6 { (0.5 * (m0 - m2) / denom).clamp(-0.5, 0.5) } else { 0.0 };
                out_freq[k] = ((k as f32 + delta) * inv_n).clamp(0.0, PI);
            }
        }
        for k in 1..(SPECTRUM_BINS - 1) {
            let p = peak_of[k] as usize;
            if p != k {
                out_freq[k] = if p > 0 { out_freq[p] } else { k as f32 * inv_n };
            }
        }
    }

    /// Smear (box blur across bins) and Comb (harmonic comb at the voice's pitch) on `shifted_mag`.
    #[allow(clippy::needless_range_loop)]
    fn apply_mag_warps(
        mag: &mut [f32; SPECTRUM_BINS],
        tmp: &mut [f32; SPECTRUM_BINS],
        f0_bins: f32,
        smear: f32,
        comb: f32,
        stretch: f32,
    ) {
        if smear > 1e-3 {
            let r = (smear.min(1.0) * WARP_SMEAR_BINS).round() as usize;
            if r > 0 {
                let (m, t) = (&mut *mag, &mut *tmp);
                let w = (2 * r + 1) as f32;
                let mut acc = 0.0f32;
                for &v in m.iter().take(r.min(SPECTRUM_BINS)) {
                    acc += v;
                }
                for k in 0..SPECTRUM_BINS {
                    if k + r < SPECTRUM_BINS {
                        acc += m[k + r];
                    }
                    if k > r {
                        acc -= m[k - r - 1];
                    }
                    t[k] = acc / w;
                }
                let a = smear.min(1.0);
                for k in 0..SPECTRUM_BINS {
                    m[k] += a * (t[k] - m[k]);
                }
            }
        }
        let depth = comb.abs().min(1.0);
        let period = f0_bins * stretch;
        if depth > 1e-3 && period > 2.0 {
            let phi = if comb < 0.0 { PI } else { 0.0 };
            let w = TAU / period;
            for k in 1..SPECTRUM_BINS {
                let (_, c) = fast_sin_cos(wrap_pi(k as f32 * w + phi));
                mag[k] *= 1.0 - depth + depth * (0.5 + 0.5 * c);
            }
        }
    }

    /// Process one channel (`ch` = 0 or 1) of one STFT hop for `voice`.
    /// Returns `(ran_polar, ran_blur)` so `run_hop` updates voice state accurately.
    #[allow(clippy::too_many_arguments, clippy::needless_range_loop)]
    fn process_hop_channel(
        &mut self,
        voice: usize,
        ch: usize,
        s: SpectralSettings,
        hop: usize,
        scale: f32,
        eff_ana_hop: f32,
        update_viz: bool,
        mod_active: bool,
        motion_active: bool,
        use_voice_eq: bool,
    ) -> (bool, bool) {
        let bin_off = (voice * 2 + ch) * SPECTRUM_BINS;
        let bin_end = bin_off + SPECTRUM_BINS;
        let frozen_active = s.freeze && self.voices[voice].frozen_latched;
        let had_prev = self.voices[voice].has_prev;
        let unfreeze_pending = self.voices[voice].unfreeze_pending;
        let shift_bins = s.bin_shift_hz * FFT_SIZE as f32 / self.sample_rate;
        let stretch = s.stretch.clamp(0.25, 4.0);
        let has_shift = shift_bins.abs() > 0.05 || (stretch - 1.0).abs() > 1e-3;
        let has_warp_mag = s.smear > 1e-3 || s.comb.abs() > 1e-3;
        let has_blur = s.blur > 1e-4;
        let time_stretched = (eff_ana_hop - hop as f32).abs() > 0.5;
        let do_viz = update_viz && self.viz_enabled;

        // 1. Analysis FFT (skipped when frozen after first frame is latched -> 50% FFT savings).
        if !frozen_active {
            self.plan.analyze(&self.frame_in, &mut self.spec_ana);
        }

        // Stay in polar mode once entered (avoids incoherent phase jump back to raw analysis phases).
        let need_polar =
            had_prev || s.freeze || frozen_active || has_shift || has_warp_mag || s.phase_rand > 1e-4 || time_stretched;
        let has_mag_fx = mod_active || motion_active;
        let eq = if use_voice_eq { &*self.voice_eq_gain } else { &*self.bin_gain };

        // Fast bypass path: no polar vocoder, no blur, and no cross-osc/motion FX -> pure complex multiply.
        if !need_polar && !has_blur && !has_mag_fx {
            if do_viz {
                for k in 0..SPECTRUM_BINS {
                    let c = self.spec_ana[k] * eq[k];
                    self.spec_syn[k] = c;
                    let m = (c.re * c.re + c.im * c.im).sqrt();
                    if m > self.viz_mag[k] {
                        self.viz_mag[k] = m;
                    }
                }
                self.viz_dirty = true;
            } else {
                for k in 0..SPECTRUM_BINS {
                    self.spec_syn[k] = self.spec_ana[k] * eq[k];
                }
            }
            self.plan.synthesize(&self.spec_syn, scale, &mut self.frame_out);
            self.add_ola(voice, ch);
            return (false, false);
        }

        // Hop- and sample-rate-invariant Blur pole (reference: 48 kHz, hop = 512).
        let blur_alpha = if has_blur {
            let ref_pole = s.blur.powf(0.35) * 0.985;
            let hop_ratio = (hop as f32 / 512.0) * (48_000.0 / self.sample_rate);
            1.0 - ref_pole.powf(hop_ratio)
        } else {
            1.0
        };

        // Cartesian fast path: Blur, cross-osc mod, spectral motion, and/or EQ without polar vocoder.
        // Zero `atan2` and zero `sin_cos`!
        if !need_polar {
            let has_blur_prev = self.voices[voice].has_blur;
            let blur_slice = &mut self.blur_mag[bin_off..bin_end];
            for k in 0..SPECTRUM_BINS {
                let c = self.spec_ana[k];
                let raw_m = (c.re * c.re + c.im * c.im).sqrt();
                self.mag_tmp[k] = raw_m;
                let bm = if has_blur && has_blur_prev {
                    blur_slice[k] + blur_alpha * (raw_m - blur_slice[k])
                } else {
                    raw_m
                };
                blur_slice[k] = bm;
                self.shifted_mag[k] = bm;
            }
            if has_mag_fx {
                Self::apply_mod_and_motion(
                    s.mod_mode,
                    mod_active,
                    s.mod_amt,
                    motion_active,
                    &self.mod_mag,
                    &mut self.mod_env,
                    &mut self.car_env,
                    &mut self.prefix_sum,
                    &self.motion_field,
                    &mut self.shifted_mag,
                );
            }
            let eq = if use_voice_eq { &*self.voice_eq_gain } else { &*self.bin_gain };
            for k in 0..SPECTRUM_BINS {
                let c = self.spec_ana[k];
                let raw_m = self.mag_tmp[k];
                let out_m = self.shifted_mag[k] * eq[k];
                let use_mod_phase = mod_active
                    && s.mod_mode == SpectralModMode::Morph
                    && self.mod_mag[k] > 1e-12
                    && (raw_m <= 1e-12 || (s.mod_amt > 0.5 && raw_m < self.mod_mag[k] * 0.1));
                self.spec_syn[k] = if use_mod_phase {
                    self.mod_spec[k] * (out_m / self.mod_mag[k])
                } else if raw_m > 1e-12 {
                    c * (out_m / raw_m)
                } else {
                    Complex::new(0.0, 0.0)
                };
                if do_viz && out_m > self.viz_mag[k] {
                    self.viz_mag[k] = out_m;
                }
            }
            if do_viz {
                self.viz_dirty = true;
            }
            self.plan.synthesize(&self.spec_syn, scale, &mut self.frame_out);
            self.add_ola(voice, ch);
            return (false, has_blur);
        }

        let inv_n = TAU / FFT_SIZE as f32;
        let hop_f = hop as f32;

        // 2. Polar magnitude + instantaneous frequency estimation (or reuse frozen state).
        let mut transient = false;
        if !frozen_active {
            for k in 0..SPECTRUM_BINS {
                let c = self.spec_ana[k];
                self.mag_tmp[k] = (c.re * c.re + c.im * c.im).sqrt();
                self.phase_tmp[k] = fast_atan2(c.im, c.re);
            }
            let has_mag_prev = had_prev || self.voices[voice].has_blur;
            if s.transients && had_prev {
                if ch == 0 {
                    // Onset: positive spectral flux well above the previous frame's energy,
                    // at most one per ~40 ms so swells under heavy blur do not chatter.
                    let v = &mut self.voices[voice];
                    if v.tr_hold > 0 {
                        v.tr_hold -= 1;
                    } else {
                        let prev = &self.blur_mag[bin_off..bin_end];
                        let (mut rise, mut total) = (0.0f32, 0.0f32);
                        for k in 1..SPECTRUM_BINS {
                            rise += (self.mag_tmp[k] - prev[k]).max(0.0);
                            total += prev[k];
                        }
                        transient = rise > 0.6 * total + 1e-4;
                        if transient {
                            let hop_s = hop as f32 / self.sample_rate.max(1.0);
                            v.tr_hold = (0.04 / hop_s.max(1e-6)).ceil().min(u16::MAX as f32) as u16;
                        }
                    }
                    self.voices[voice].tr_now = transient;
                } else {
                    // Stereo: both channels follow channel 0 so the image stays put at onsets.
                    transient = self.voices[voice].tr_now;
                }
            }
            // An onset skips the blur so the attack is not smeared.
            let eff_blur_alpha = if has_blur && has_mag_prev && !transient { blur_alpha } else { 1.0 };
            let use_phase_diff = had_prev && !unfreeze_pending && eff_ana_hop.abs() >= 1.0;

            let blur_slice = &mut self.blur_mag[bin_off..bin_end];
            let prev_ana_slice = &mut self.prev_ana[bin_off..bin_end];
            let true_freq_slice = &mut self.true_freq[bin_off..bin_end];

            if use_phase_diff {
                let inv_ana = 1.0 / eff_ana_hop;
                for k in 0..SPECTRUM_BINS {
                    let m = self.mag_tmp[k];
                    blur_slice[k] = if has_mag_prev { blur_slice[k] + eff_blur_alpha * (m - blur_slice[k]) } else { m };
                    let ph = self.phase_tmp[k];
                    let omega_k = k as f32 * inv_n;
                    let expected = omega_k * eff_ana_hop;
                    let dev = wrap_pi(ph - prev_ana_slice[k] - expected);
                    true_freq_slice[k] = (omega_k + dev * inv_ana).clamp(0.0, PI);
                    prev_ana_slice[k] = ph;
                }
            } else {
                for k in 0..SPECTRUM_BINS {
                    let m = self.mag_tmp[k];
                    blur_slice[k] = if has_mag_prev { blur_slice[k] + eff_blur_alpha * (m - blur_slice[k]) } else { m };
                    prev_ana_slice[k] = self.phase_tmp[k];
                }
                // Parabolic log-magnitude peak interpolation avoids 23.4 Hz bin-grid pitch
                // quantization on hop 0, at Speed = 0%, and on the first unfrozen hop.
                Self::estimate_parabolic_freqs(&self.mag_tmp, &mut self.peak_of, inv_n, true_freq_slice);
            }
            if !had_prev {
                self.prev_syn[bin_off..bin_end].copy_from_slice(&self.phase_tmp[..]);
            }
        }

        // 3. Linear Bin Shift (in Hz -> fractional bins).
        let blur_slice = &self.blur_mag[bin_off..bin_end];
        let freq_slice = &self.true_freq[bin_off..bin_end];
        if has_shift {
            self.shifted_mag.fill(0.0);
            for k in 0..SPECTRUM_BINS {
                self.shifted_freq[k] = k as f32 * inv_n;
            }
            let shift_omega = shift_bins * inv_n;
            for dst in 1..(SPECTRUM_BINS - 1) {
                let src_f = (dst as f32 - shift_bins) / stretch;
                if src_f >= 1.0 && src_f < (SPECTRUM_BINS - 2) as f32 {
                    let s0 = src_f as usize;
                    let f = src_f - s0 as f32;
                    let w0 = freq_slice[s0] * stretch + shift_omega;
                    let w1 = freq_slice[s0 + 1] * stretch + shift_omega;
                    let w = w0 + f * (w1 - w0);
                    if w > 0.0 && w < PI {
                        self.shifted_mag[dst] = blur_slice[s0] + f * (blur_slice[s0 + 1] - blur_slice[s0]);
                        self.shifted_freq[dst] = w;
                    }
                }
            }
        } else {
            self.shifted_mag.copy_from_slice(blur_slice);
            self.shifted_freq.copy_from_slice(freq_slice);
        }

        // 4. Peak-locked Identity Phase Locking (Puckette 1995) when not shifted/frozen;
        //    direct per-bin instantaneous-frequency propagation when frozen or bin-shifted.
        let prev_syn_slice = &mut self.prev_syn[bin_off..bin_end];
        let use_ipl = !frozen_active && !has_shift && had_prev && s.phase_rand < 0.999;
        if use_ipl {
            Self::find_peaks(&self.shifted_mag, &mut self.peak_of);
            for k in 1..(SPECTRUM_BINS - 1) {
                if self.peak_of[k] as usize == k {
                    prev_syn_slice[k] = wrap_pi(prev_syn_slice[k] + self.shifted_freq[k] * hop_f);
                }
            }
            for k in 1..(SPECTRUM_BINS - 1) {
                let p = self.peak_of[k] as usize;
                if p != k && p > 0 {
                    prev_syn_slice[k] = wrap_pi(prev_syn_slice[p] + (self.phase_tmp[k] - self.phase_tmp[p]));
                } else if p == 0 {
                    prev_syn_slice[k] = wrap_pi(prev_syn_slice[k] + self.shifted_freq[k] * hop_f);
                }
            }
        } else {
            for k in 1..(SPECTRUM_BINS - 1) {
                prev_syn_slice[k] = wrap_pi(prev_syn_slice[k] + self.shifted_freq[k] * hop_f);
            }
        }
        if transient && !has_shift {
            // Phase reset on the onset: the attack resynthesizes with its own phases (crisp)
            // instead of the vocoder's accumulated ones.
            prev_syn_slice.copy_from_slice(&self.phase_tmp[..]);
        }

        // 5. Apply cross-osc spectral modulation & spectral motion to magnitudes.
        if has_mag_fx {
            Self::apply_mod_and_motion(
                s.mod_mode,
                mod_active,
                s.mod_amt,
                motion_active,
                &self.mod_mag,
                &mut self.mod_env,
                &mut self.car_env,
                &mut self.prefix_sum,
                &self.motion_field,
                &mut self.shifted_mag,
            );
        }

        // 5b. Magnitude warps (Smear, Comb).
        if has_warp_mag {
            Self::apply_mag_warps(
                &mut self.shifted_mag,
                &mut self.warp_tmp,
                self.cur_f0_bins,
                s.smear,
                s.comb,
                stretch,
            );
        }

        // 6. Apply spectral EQ (Tilt, Lo Cut, Hi Cut) + Phase Randomizer -> complex synthesis spectrum.
        let pr = s.phase_rand.clamp(0.0, 1.0);
        let rng = &mut self.voices[voice].rng;
        let eq = if use_voice_eq { &*self.voice_eq_gain } else { &*self.bin_gain };
        self.spec_syn[0] = Complex::new(self.shifted_mag[0] * eq[0], 0.0);
        self.spec_syn[SPECTRUM_BINS - 1] =
            Complex::new(self.shifted_mag[SPECTRUM_BINS - 1] * eq[SPECTRUM_BINS - 1], 0.0);
        if pr <= 1e-4 {
            for k in 1..(SPECTRUM_BINS - 1) {
                let mag = self.shifted_mag[k] * eq[k];
                let (sn, cs) = fast_sin_cos(prev_syn_slice[k]);
                self.spec_syn[k] = Complex::new(mag * cs, mag * sn);
            }
        } else if pr >= 0.999 {
            for k in 1..(SPECTRUM_BINS - 1) {
                let mag = self.shifted_mag[k] * eq[k];
                let rand_phi = rng.next_bipolar() * PI;
                let (sn, cs) = fast_sin_cos(rand_phi);
                self.spec_syn[k] = Complex::new(mag * cs, mag * sn);
            }
        } else {
            for k in 1..(SPECTRUM_BINS - 1) {
                let mag = self.shifted_mag[k] * eq[k];
                let rand_phi = rng.next_bipolar() * PI;
                let base_phi = prev_syn_slice[k];
                let phi = wrap_pi(base_phi + pr * wrap_pi(rand_phi - base_phi));
                let (sn, cs) = fast_sin_cos(phi);
                self.spec_syn[k] = Complex::new(mag * cs, mag * sn);
            }
        }
        if do_viz {
            for k in 0..SPECTRUM_BINS {
                let mag = self.shifted_mag[k] * eq[k];
                if mag > self.viz_mag[k] {
                    self.viz_mag[k] = mag;
                }
            }
            self.viz_dirty = true;
        }

        // 7. Inverse FFT + synthesis window + overlap-add into voice ring buffer.
        self.plan.synthesize(&self.spec_syn, scale, &mut self.frame_out);
        self.add_ola(voice, ch);
        (true, true)
    }

    /// Decorrelated right-channel IFFT synthesis for mono/wavetable sources when `phase_rand > 0`:
    /// reuses `shifted_mag * eq` with fresh random phases so diffuse clouds open into stereo.
    #[allow(clippy::needless_range_loop)]
    fn synthesize_diffuse_right(&mut self, voice: usize, phase_rand: f32, scale: f32, use_voice_eq: bool) {
        let pr = phase_rand.clamp(0.0, 1.0);
        let bin_off = voice * 2 * SPECTRUM_BINS;
        let rng = &mut self.voices[voice].rng;
        let eq = if use_voice_eq { &*self.voice_eq_gain } else { &*self.bin_gain };
        self.spec_syn[0] = Complex::new(self.shifted_mag[0] * eq[0], 0.0);
        self.spec_syn[SPECTRUM_BINS - 1] =
            Complex::new(self.shifted_mag[SPECTRUM_BINS - 1] * eq[SPECTRUM_BINS - 1], 0.0);
        if pr >= 0.999 {
            for k in 1..(SPECTRUM_BINS - 1) {
                let mag = self.shifted_mag[k] * eq[k];
                let rand_phi = rng.next_bipolar() * PI;
                let (sn, cs) = fast_sin_cos(rand_phi);
                self.spec_syn[k] = Complex::new(mag * cs, mag * sn);
            }
        } else {
            for k in 1..(SPECTRUM_BINS - 1) {
                let mag = self.shifted_mag[k] * eq[k];
                let rand_phi = rng.next_bipolar() * PI;
                let base_phi = self.prev_syn[bin_off + k];
                let phi = wrap_pi(base_phi + pr * wrap_pi(rand_phi - base_phi));
                let (sn, cs) = fast_sin_cos(phi);
                self.spec_syn[k] = Complex::new(mag * cs, mag * sn);
            }
        }
        self.plan.synthesize(&self.spec_syn, scale, &mut self.frame_out);
        self.add_ola(voice, 1);
    }

    /// Prime `ola_r` from `ola_l` when entering diffuse stereo mid-note so R never drops to 0.
    #[inline]
    fn prime_ola_right_from_left(&mut self, voice: usize) {
        let base = voice * FFT_SIZE;
        self.ola_r[base..base + FFT_SIZE].copy_from_slice(&self.ola_l[base..base + FFT_SIZE]);
    }

    /// Overlap-add `self.frame_out` into `voice`'s ring buffer (`ch = 0` L, `ch = 1` R) starting at
    /// `self.voices[voice].ola_pos`.
    #[inline]
    fn add_ola(&mut self, voice: usize, ch: usize) {
        let base = voice * FFT_SIZE;
        let pos = self.voices[voice].ola_pos;
        let first = FFT_SIZE - pos;
        let ring =
            if ch == 0 { &mut self.ola_l[base..base + FFT_SIZE] } else { &mut self.ola_r[base..base + FFT_SIZE] };
        for (dst, &src) in ring[pos..].iter_mut().zip(&self.frame_out[..first]) {
            *dst += src;
        }
        for (dst, &src) in ring[..pos].iter_mut().zip(&self.frame_out[first..]) {
            *dst += src;
        }
    }

    /// Trigger one complete STFT hop for `voice` at current `freq_hz` and `origin` (`Pos + Slide`).
    fn run_hop(&mut self, voice: usize, freq_hz: f32, origin: f32, hermite_on: bool) {
        let s = self.effective_settings(voice);
        let ov = self.voices[voice].overlap;
        let hop = ov.hop();
        let scale = ov.synthesis_scale();
        let frozen_active = s.freeze && self.voices[voice].frozen_latched;
        let vm = self.voice_mod[pv(voice)];
        let use_voice_eq = vm.has_eq_mod();
        if use_voice_eq {
            Self::compute_eq_curve(self.sample_rate, s.tilt_db, s.lo_cut_hz, s.hi_cut_hz, &mut self.voice_eq_gain);
            if s.flt_mode != SpectralFilterMode::Off {
                // A modulated filter cutoff or mix needs its own mask; otherwise the shared one.
                let mask = if vm.flt_cut_oct.abs() > 1e-4 || vm.flt_mix.abs() > 1e-4 {
                    Self::fill_filter_mask(&s, self.sample_rate, &self.wt_harm, &mut self.flt_tmp);
                    &self.flt_tmp
                } else {
                    &self.flt_gain
                };
                for (g, f) in self.voice_eq_gain.iter_mut().zip(mask.iter()) {
                    *g *= *f;
                }
            }
        }
        self.cur_f0_bins = freq_hz * FFT_SIZE as f32 / self.sample_rate;
        let mod_active = s.mod_src != SpectralModSource::Off && s.mod_amt > 1e-4 && self.mod_filled[pv(voice)];
        if mod_active {
            self.analyze_mod_ring(voice);
        }
        let motion_active = s.motion_depth > 1e-4;
        if motion_active {
            self.update_motion_field(voice, hop, s.motion_depth, s.motion_rate_hz);
        }
        let (ran_polar, ran_blur): (bool, bool);

        match s.source {
            SpectralSource::Wavetable => {
                self.voices[voice].true_stereo_sample = false;
                if !frozen_active {
                    let wt_pos = if self.voices[voice].scan_offset != 0.0 || s.speed != 0.0 {
                        (origin as f64 + self.voices[voice].scan_offset).rem_euclid(1.0) as f32
                    } else {
                        origin.clamp(0.0, 1.0)
                    };
                    self.fill_wavetable_frame(voice, wt_pos, freq_hz, hop, hermite_on);
                    if s.speed != 0.0 {
                        let dt = hop as f64 / self.sample_rate as f64;
                        self.voices[voice].scan_offset =
                            (self.voices[voice].scan_offset + s.speed as f64 * dt).rem_euclid(1.0);
                    }
                }
                let was_stereo = self.voices[voice].stereo_out;
                // Prime R from L before adding the new L hop if entering diffuse stereo mid-note.
                if s.phase_rand > 1e-4 && !was_stereo {
                    self.prime_ola_right_from_left(voice);
                }
                (ran_polar, ran_blur) = self.process_hop_channel(
                    voice,
                    0,
                    s,
                    hop,
                    scale,
                    hop as f32,
                    true,
                    mod_active,
                    motion_active,
                    use_voice_eq,
                );
                if s.phase_rand > 1e-4 {
                    self.synthesize_diffuse_right(voice, s.phase_rand, scale, use_voice_eq);
                    self.voices[voice].stereo_out = true;
                    self.voices[voice].stereo_drain = 0;
                } else if was_stereo {
                    // Exiting diffuse stereo: crossfade R smoothly back to L over one hop.
                    self.voices[voice].stereo_out = false;
                    self.voices[voice].stereo_drain = hop.min(u16::MAX as usize) as u16;
                }
            }
            SpectralSource::Sample => {
                let z_idx = self.voices[voice].zone as usize;
                let (stereo, smp_rate, smp_len, root, tune, z_gain) = {
                    let z = self.map.zone(z_idx);
                    (z.sample.channels() == 2, z.sample.rate(), z.sample.len(), z.root, z.tune, z.gain)
                };
                self.voices[voice].true_stereo_sample = stereo;
                let eff_root = s.root as f64 + root as f64 - 60.0 - tune as f64 / 100.0;
                let root_hz = 440.0 * 2f64.powf((eff_root - 69.0) / 12.0);
                let pitch_mult = (freq_hz as f64 / root_hz).clamp(MIN_RATIO, MAX_RATIO);
                let pitch_ratio = (pitch_mult * smp_rate as f64 / self.sample_rate as f64).clamp(MIN_RATIO, MAX_RATIO);
                let hi = (smp_len.saturating_sub(1)) as f64;

                // Combine continuous `origin` (`Pos + MPE Slide`) with accumulated `scan_offset`
                // and compute the *actual* displacement since the previous hop for exact phase math.
                // With a loop, Pos spans the loop region; Forward reads an unfolded position (the
                // frame fill wraps it) so the hop distance stays continuous across the seam.
                let lp = self.loop_frames(hi);
                let read_p = match lp {
                    None => reflect_pos(origin as f64 * hi + self.voices[voice].scan_offset, hi),
                    Some(lp) => {
                        let len = lp.le - lp.ls;
                        let raw = lp.ls + origin as f64 * len + self.voices[voice].scan_offset;
                        if lp.ping_pong {
                            let t = (raw - lp.ls).rem_euclid(2.0 * len);
                            lp.ls + if t < len { t } else { 2.0 * len - t }
                        } else {
                            raw
                        }
                    }
                };
                let eff_ana_hop = if self.voices[voice].last_read_pos.is_finite() {
                    ((read_p - self.voices[voice].last_read_pos) / pitch_ratio) as f32
                } else {
                    0.0
                };

                let was_stereo = self.voices[voice].stereo_out;
                if !stereo && s.phase_rand > 1e-4 && !was_stereo {
                    self.prime_ola_right_from_left(voice);
                }

                if !frozen_active {
                    let sample = &*self.map.zone(z_idx).sample;
                    match lp {
                        Some(lp) => Self::fill_loop_frame(
                            &mut self.frame_in,
                            sample,
                            0,
                            read_p,
                            pitch_ratio,
                            z_gain,
                            hermite_on,
                            lp,
                        ),
                        None => Self::fill_sample_frame(
                            &mut self.frame_in,
                            sample,
                            0,
                            read_p,
                            pitch_ratio,
                            z_gain,
                            hermite_on,
                        ),
                    }
                }
                (ran_polar, ran_blur) = self.process_hop_channel(
                    voice,
                    0,
                    s,
                    hop,
                    scale,
                    eff_ana_hop,
                    true,
                    mod_active,
                    motion_active,
                    use_voice_eq,
                );

                if stereo {
                    if !frozen_active {
                        let sample = &*self.map.zone(z_idx).sample;
                        match lp {
                            Some(lp) => Self::fill_loop_frame(
                                &mut self.frame_in,
                                sample,
                                1,
                                read_p,
                                pitch_ratio,
                                z_gain,
                                hermite_on,
                                lp,
                            ),
                            None => Self::fill_sample_frame(
                                &mut self.frame_in,
                                sample,
                                1,
                                read_p,
                                pitch_ratio,
                                z_gain,
                                hermite_on,
                            ),
                        }
                    }
                    let _ = self.process_hop_channel(
                        voice,
                        1,
                        s,
                        hop,
                        scale,
                        eff_ana_hop,
                        false,
                        mod_active,
                        motion_active,
                        use_voice_eq,
                    );
                    self.voices[voice].stereo_out = true;
                    self.voices[voice].stereo_drain = 0;
                } else if s.phase_rand > 1e-4 {
                    self.synthesize_diffuse_right(voice, s.phase_rand, scale, use_voice_eq);
                    self.voices[voice].stereo_out = true;
                    self.voices[voice].stereo_drain = 0;
                } else if was_stereo {
                    self.voices[voice].stereo_out = false;
                    self.voices[voice].stereo_drain = hop.min(u16::MAX as usize) as u16;
                }

                // Advance scan offset with ping-pong reflection when not frozen.
                if let (false, Some(lp)) = (frozen_active, lp) {
                    let v = &mut self.voices[voice];
                    v.last_read_pos = read_p;
                    if s.speed != 0.0 {
                        let sp = if lp.reversed { -s.speed as f64 } else { s.speed as f64 };
                        v.scan_offset += sp * hop as f64 * (smp_rate as f64 / self.sample_rate as f64);
                    }
                    // Keep the offset bounded; Forward shifts the last read position along so the
                    // next hop distance stays continuous.
                    let period = if lp.ping_pong { 2.0 * (lp.le - lp.ls) } else { lp.jump };
                    let k = (v.scan_offset / period).floor();
                    if k != 0.0 {
                        v.scan_offset -= k * period;
                        if !lp.ping_pong {
                            v.last_read_pos -= k * period;
                        }
                    }
                } else if !frozen_active {
                    self.voices[voice].last_read_pos = read_p;
                    if hi > 0.0 && s.speed != 0.0 {
                        let signed_speed = if self.voices[voice].read_rev { -s.speed as f64 } else { s.speed as f64 };
                        let delta_frames = signed_speed * hop as f64 * (smp_rate as f64 / self.sample_rate as f64);
                        let raw_next = origin as f64 * hi + self.voices[voice].scan_offset + delta_frames;
                        let (next_p, hit_edge) = reflect_with_dir(raw_next, hi);
                        if raw_next > hi || raw_next < 0.0 {
                            self.voices[voice].read_rev = hit_edge;
                        }
                        self.voices[voice].scan_offset = next_p - origin as f64 * hi;
                    }
                }
            }
        }

        self.voices[voice].has_prev = ran_polar;
        self.voices[voice].has_blur = ran_blur;
        self.voices[voice].unfreeze_pending = false;
        if s.freeze && ran_polar {
            self.voices[voice].frozen_latched = true;
        }
        self.voices[voice].hop_rem = hop;
    }

    /// Pop one native-rate stereo sample from `voice`'s OLA ring buffer (running a hop when due).
    #[inline]
    fn step_native(&mut self, voice: usize, freq_hz: f32, origin: f32, hermite_on: bool) -> (f32, f32) {
        if self.voices[voice].hop_rem == 0 {
            self.run_hop(voice, freq_hz, origin, hermite_on);
        }
        let base = voice * FFT_SIZE;
        let v = &mut self.voices[voice];
        let pos = v.ola_pos;
        let l = std::mem::take(&mut self.ola_l[base + pos]);
        let r_ola = std::mem::take(&mut self.ola_r[base + pos]);
        let r = if v.stereo_out {
            r_ola
        } else if v.stereo_drain > 0 {
            let drain = v.stereo_drain;
            let hop = v.overlap.hop().max(1) as f32;
            let w = (drain as f32 / hop).min(1.0);
            v.stereo_drain = drain - 1;
            l + (r_ola - l) * w
        } else {
            l
        };
        v.ola_pos = (pos + 1) & (FFT_SIZE - 1);
        v.hop_rem = v.hop_rem.saturating_sub(1);
        (l, r)
    }

    /// Pop one oversampled stereo sample (2× or 4×, from `rate_scale`): a native STFT sample is pulled
    /// at the start of every cycle; the cycle outputs linear steps from the previous one to it
    /// (2×: midpoint, then the new sample).
    #[inline]
    fn step_oversampled(&mut self, voice: usize, freq_hz: f32, origin: f32, hermite_on: bool) -> (f32, f32) {
        let os: u8 = if self.rate_scale < 0.375 { 4 } else { 2 };
        let ph = self.voices[voice].os_phase;
        if ph == 0 {
            let prev_l = self.voices[voice].os_cur_l;
            let prev_r = self.voices[voice].os_cur_r;
            let (nl, nr) = self.step_native(voice, freq_hz, origin, hermite_on);
            let v = &mut self.voices[voice];
            v.os_prev_l = prev_l;
            v.os_prev_r = prev_r;
            v.os_cur_l = nl;
            v.os_cur_r = nr;
            v.os_phase = 1;
            if os == 2 {
                (0.5 * (prev_l + nl), 0.5 * (prev_r + nr))
            } else {
                (prev_l + (nl - prev_l) * 0.25, prev_r + (nr - prev_r) * 0.25)
            }
        } else if ph + 1 >= os {
            self.voices[voice].os_phase = 0;
            (self.voices[voice].os_cur_l, self.voices[voice].os_cur_r)
        } else {
            let v = &mut self.voices[voice];
            v.os_phase = ph + 1;
            let t = (ph + 1) as f32 * 0.25;
            (v.os_prev_l + (v.os_cur_l - v.os_prev_l) * t, v.os_prev_r + (v.os_cur_r - v.os_prev_r) * t)
        }
    }

    /// Gain that keeps the level of `slot` steady as Phase opens a mono source into diffuse stereo.
    #[inline]
    fn stereo_boost(&self, slot: usize, phase_rand: f32) -> f32 {
        let eff_pr = (phase_rand + self.voice_mod[pv(slot)].phase_rand).clamp(0.0, 1.0);
        if self.voices[slot].true_stereo_sample {
            SQRT_2
        } else if self.voices[slot].stereo_out {
            1.0 + (SQRT_2 - 1.0) * eff_pr
        } else {
            1.0
        }
    }

    /// Render one control block of `slot` (a voice or one of its unison lanes) into `sl` / `sr`.
    fn render_slot(&mut self, slot: usize, blk: &Block, sl: &mut [f32], sr: &mut [f32]) {
        let Block { n, freq_hz, origin, hermite_on, swapping_sample, swap_elapsed, oversampled } = *blk;
        if swapping_sample {
            // During 2 ms sample swap: fade active sample voice to 0 and skip new deferred voices.
            let f0 = self.voices[slot].swap_faded.max(swap_elapsed);
            if self.voices[slot].deferred || f0 >= self.swap_len {
                self.voices[slot].swap_faded = self.swap_len;
                sl.fill(0.0);
                sr.fill(0.0);
            } else {
                let inv_len = 1.0 / self.swap_len as f32;
                for i in 0..n {
                    let (l, r) = if oversampled {
                        self.step_oversampled(slot, freq_hz, origin, hermite_on)
                    } else {
                        self.step_native(slot, freq_hz, origin, hermite_on)
                    };
                    let sg = (1.0 - f0.saturating_add(i as u32 + 1) as f32 * inv_len).max(0.0);
                    sl[i] = l * sg;
                    sr[i] = r * sg;
                }
                self.voices[slot].swap_faded = f0.saturating_add(n as u32).min(self.swap_len);
            }
        } else if oversampled {
            for i in 0..n {
                let (l, r) = self.step_oversampled(slot, freq_hz, origin, hermite_on);
                sl[i] = l;
                sr[i] = r;
            }
        } else {
            for i in 0..n {
                let (l, r) = self.step_native(slot, freq_hz, origin, hermite_on);
                sl[i] = l;
                sr[i] = r;
            }
            // Keep 2× interpolation history primed in case the slot enters 2× next block.
            self.voices[slot].os_cur_l = sl[n - 1];
            self.voices[slot].os_cur_r = sr[n - 1];
            self.voices[slot].os_phase = 0;
            self.voices[slot].os_prev_l = sl[n - 1];
            self.voices[slot].os_prev_r = sr[n - 1];
        }
    }

    /// Spectral unison: `nu` lanes, each a full STFT voice at its own detune, position offset and
    /// warp spread, mixed with the unison blend and stereo width of the osc.
    #[allow(clippy::too_many_arguments)]
    fn process_unison(
        &mut self,
        voice: usize,
        nu: usize,
        blk: &Block,
        mf: &ModFrame,
        out_l: &mut [f32],
        out_r: &mut [f32],
        mono: Option<&mut [f32]>,
    ) {
        let s = self.settings;
        let n = blk.n;
        self.uni.update(nu as u8, mf.detune_cents, mf.width, mf.pan, s.uni);
        if self.voices[voice].uni_n as usize != nu {
            self.set_lanes(voice, nu);
        }
        let random = s.uni.mode == UnisonMode::Random;
        let (mut al, mut ar) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
        let (mut sl, mut sr) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
        let (al, ar) = (&mut al[..n], &mut ar[..n]);
        let (sl, sr) = (&mut sl[..n], &mut sr[..n]);
        let mut mono_acc = [0.0f32; CONTROL_BLOCK];
        let inv_n = 1.0 / nu as f32;
        for u in 0..nu {
            let slot = voice + u * MAX_VOICES;
            let spread = self.voices[slot].uni_spread;
            let ratio = if random {
                ((self.voices[slot].uni_rand * mf.detune_cents) / 1200.0).exp2()
            } else {
                self.uni.ratio[u]
            };
            let lane = Block {
                freq_hz: (blk.freq_hz * ratio).max(1.0),
                origin: (blk.origin + s.uni_span * 0.25 * spread).clamp(0.0, 1.0),
                ..*blk
            };
            self.render_slot(slot, &lane, sl, sr);
            let boost = self.stereo_boost(slot, s.phase_rand);
            let (gl, gr) = (self.uni.gl[u] * boost, self.uni.gr[u] * boost);
            for i in 0..n {
                al[i] += sl[i] * gl;
                ar[i] += sr[i] * gr;
                mono_acc[i] += 0.5 * (sl[i] + sr[i]) * inv_n;
            }
        }
        if let Some(m) = mono {
            let k = n.min(m.len());
            m[..k].copy_from_slice(&mono_acc[..k]);
        }
        let (l0, l1) = (mf.level[0], mf.level[1]);
        let dl = (l1 - l0) / n as f32;
        let mut g = l0;
        for i in 0..n {
            out_l[i] += al[i] * g;
            out_r[i] += ar[i] * g;
            g += dl;
        }
    }

    /// (Re)start `slot` (a voice or one of its unison lanes) on `note`.
    fn init_slot(&mut self, slot: usize, note: u8, velocity: f32, seed: u32) {
        let was_active = self.voices[slot].active;
        let vel = (velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
        let zone = self.map.pick(note, vel) as u16;
        let ov = StftOverlap::from_quality(self.settings.quality);
        let hop = ov.hop();
        // Stagger chord slot hops deterministically across the hop interval so 16 simultaneous
        // note-ons never pile all 16 FFTs into a single 128-sample host block.
        let stagger = if slot == 0 {
            0
        } else {
            (pv(slot) * (hop / 16).max(1) + (slot / MAX_VOICES) * (hop / UNI_MAX).max(1)) & (hop - 1)
        };
        let deferred = self.next_map.is_some() && self.settings.source == SpectralSource::Sample;

        // Clear slot's OLA ring buffers, mod ring, and phase-vocoder history.
        let o0 = slot * FFT_SIZE;
        self.ola_l[o0..o0 + FFT_SIZE].fill(0.0);
        self.ola_r[o0..o0 + FFT_SIZE].fill(0.0);
        if slot < MAX_VOICES {
            self.mod_ring[o0..o0 + FFT_SIZE].fill(0.0);
            self.mod_pos[slot] = 0;
            self.mod_skip[slot] = 0;
            self.mod_filled[slot] = false;
        }
        let b0 = slot * 2 * SPECTRUM_BINS;
        let blen = 2 * SPECTRUM_BINS;
        self.blur_mag[b0..b0 + blen].fill(0.0);
        self.prev_ana[b0..b0 + blen].fill(0.0);
        self.prev_syn[b0..b0 + blen].fill(0.0);
        self.true_freq[b0..b0 + blen].fill(0.0);

        let mut rng = XorShift32::new(hash_seed(seed, (slot as u32) << 16 | note as u32));
        let mut motion_phase = [0.0f32; MOTION_CTRL_POINTS];
        let mut motion_mul = [1.0f32; MOTION_CTRL_POINTS];
        for i in 0..MOTION_CTRL_POINTS {
            motion_phase[i] = rng.next_unipolar() * TAU;
            motion_mul[i] = 0.65 + rng.next_unipolar() * 0.85;
        }

        self.voices[slot] = SpectralVoice {
            active: true,
            deferred,
            note,
            vel,
            zone,
            overlap: ov,
            scan_offset: 0.0,
            last_read_pos: f64::NEG_INFINITY,
            wt_phase: 0.0,
            read_rev: false,
            ola_pos: 0,
            hop_rem: stagger,
            has_prev: false,
            has_blur: false,
            frozen_latched: false,
            unfreeze_pending: false,
            stereo_out: false,
            true_stereo_sample: false,
            stereo_drain: 0,
            os_phase: 0,
            os_prev_l: 0.0,
            os_prev_r: 0.0,
            os_cur_l: 0.0,
            os_cur_r: 0.0,
            swap_faded: 0,
            motion_phase,
            motion_mul,
            tr_hold: 0,
            tr_now: false,
            uni_n: 1,
            uni_spread: 0.0,
            uni_rand: 0.0,
            rng,
        };
        if slot < MAX_VOICES && !was_active {
            self.active_count += 1;
        }
    }
}

impl Engine for SpectralEngine {
    fn prepare(&mut self, sr: f32, _max_block: usize) {
        self.sample_rate = sr.max(1.0);
        self.swap_len = ((0.002 * self.sample_rate).round() as u32).max(16);
        self.gain_dirty = true;
    }

    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32) {
        if voice >= MAX_VOICES {
            return;
        }
        self.stop_lanes(voice);
        self.init_slot(voice, note, velocity, seed);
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
        if self.gain_dirty {
            self.rebuild_bin_gain();
        }

        let s = self.settings;
        let origin = mf.position[0].clamp(0.0, 1.0);
        // Recover native Hz (at 2× oversampling `mf.freq_hz` was halved by `freq_scale = 0.5`).
        let inv_scale = 1.0 / self.rate_scale;
        let freq_hz = (0.5 * (mf.freq_hz[0] + mf.freq_hz[1]) * inv_scale).max(1.0);
        let hermite_on = mf.interp == InterpMode::Hermite;
        let blk = Block {
            n,
            freq_hz,
            origin,
            hermite_on,
            swapping_sample: s.source == SpectralSource::Sample && self.next_map.is_some(),
            swap_elapsed: self.swap_len.saturating_sub(self.swap_left),
            oversampled: self.rate_scale < 0.75,
        };

        let mut sl = [0.0f32; CONTROL_BLOCK];
        let mut sr = [0.0f32; CONTROL_BLOCK];
        let (sl, sr) = (&mut sl[..n], &mut sr[..n]);

        let nu = if s.uni_on { (mf.unison as usize).clamp(1, UNI_MAX) } else { 1 };
        if nu > 1 {
            self.process_unison(voice, nu, &blk, mf, out_l, out_r, mono);
            return;
        }
        if self.voices[voice].uni_n > 1 {
            self.stop_lanes(voice);
        }
        self.render_slot(voice, &blk, sl, sr);

        if let Some(m) = mono {
            for ((m, l), r) in m.iter_mut().zip(sl.iter()).zip(sr.iter()) {
                *m = 0.5 * (l + r);
            }
        }

        // Voice level ramp and pan: balance pan for true stereo samples, smoothly interpolated
        // compensation for diffuse mono→stereo (no +3 dB step when Phase leaves 0), equal-power
        // pan for mono signals.
        let (gl, gr) = pan_gains(mf.pan);
        let boost = self.stereo_boost(voice, s.phase_rand);
        let (gl, gr) = ((gl * boost).min(1.0), (gr * boost).min(1.0));
        let (l0, l1) = (mf.level[0], mf.level[1]);
        let dl = (l1 - l0) / n as f32;
        let mut g = l0;
        for ((ol, or), (&l, &r)) in out_l[..n].iter_mut().zip(&mut out_r[..n]).zip(sl.iter().zip(sr.iter())) {
            *ol += l * g * gl;
            *or += r * g * gr;
            g += dl;
        }
    }

    fn shift_phase(&mut self, _voice: usize, _radians: f64) {}

    fn reset(&mut self) {
        self.voices.fill(SpectralVoice::default());
        self.voice_mod = [SpectralVoiceMod::default(); MAX_VOICES];
        self.ola_l.fill(0.0);
        self.ola_r.fill(0.0);
        self.mod_ring.fill(0.0);
        self.mod_pos = [0; MAX_VOICES];
        self.mod_skip = [0; MAX_VOICES];
        self.mod_filled = [false; MAX_VOICES];
        self.blur_mag.fill(0.0);
        self.prev_ana.fill(0.0);
        self.prev_syn.fill(0.0);
        self.true_freq.fill(0.0);
        self.viz_mag.fill(0.0);
        self.viz_bands_cache.fill(0);
        self.viz_dirty = false;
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

    fn render(eng: &mut SpectralEngine, voice: usize, freq: f32, pos: f32, n: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let mut i = 0;
        while i < n {
            let k = (n - i).min(CONTROL_BLOCK);
            let m = mf(freq, pos);
            eng.process(voice, [&mut l[i..i + k], &mut r[i..i + k]], &m, None, None);
            i += k;
        }
        (l, r)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn zc_hz(x: &[f32]) -> f32 {
        let (mut first, mut last, mut n) = (None, 0.0, 0);
        for i in 1..x.len() {
            if x[i - 1] < 0.0 && x[i] >= 0.0 {
                let t = (i - 1) as f32 + x[i - 1] / (x[i - 1] - x[i]);
                if first.is_none() {
                    first = Some(t);
                } else {
                    n += 1;
                }
                last = t;
            }
        }
        n as f32 * SR / (last - first.unwrap())
    }

    #[test]
    fn fast_trig_accuracy_matches_std() {
        for i in -1000..=1000 {
            let x = i as f32 * 0.01;
            let (fs, fc) = fast_sin_cos(x);
            let (ss, sc) = x.sin_cos();
            assert!((fs - ss).abs() < 1e-5, "sin({x}): {fs} vs {ss}");
            assert!((fc - sc).abs() < 1e-5, "cos({x}): {fc} vs {sc}");
        }
        for i in -40..=40 {
            for j in -40..=40 {
                let (y, x) = (i as f32 * 0.1, j as f32 * 0.1);
                let fa = fast_atan2(y, x);
                let sa = y.atan2(x);
                let err = wrap_pi(fa - sa).abs();
                assert!(err < 1e-4, "atan2({y}, {x}): {fa} vs {sa} (err={err})");
            }
        }
    }

    #[test]
    fn wavetable_source_reconstructs_clean_pitch_and_spectrum_snapshot() {
        let wt = Arc::new(basic_shapes());
        let map = Arc::new(SampleMap::single(Arc::new(SampleData::silent())));
        let mut eng = SpectralEngine::new(wt, map);
        eng.prepare(SR, CONTROL_BLOCK);
        eng.set_viz_enabled(true);
        eng.set_settings(SpectralSettings { source: SpectralSource::Wavetable, blur: 0.0, ..Default::default() });
        eng.note_on(0, 69, 1.0, 1); // A4 = 440 Hz
        let (l, r) = render(&mut eng, 0, 440.0, 0.0, 16_000);
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        let hz = zc_hz(&l[4_000..12_000]);
        assert!((hz - 440.0).abs() < 8.0, "expected ~440 Hz, got {hz}");
        assert!(rms(&l[4_000..12_000]) > 0.35);

        let mut bands = [0u8; SPECTRUM_BANDS];
        assert!(eng.spectrum_snapshot(&mut bands));
        assert!(bands.iter().copied().max().unwrap_or(0) > 80);
    }

    #[test]
    fn sample_at_speed_zero_stays_in_tune_without_bin_grid_quantization() {
        // 110 Hz falls halfway between FFT bin 4 (93.75 Hz) and bin 5 (117.19 Hz).
        // Parabolic log-magnitude peak estimation keeps it within ~15 cents instead of +109 cents!
        let wt = Arc::new(basic_shapes());
        let map = Arc::new(SampleMap::single(sine_sample(110.0, SR, 1.0)));
        let mut eng = SpectralEngine::new(wt, map);
        eng.prepare(SR, CONTROL_BLOCK);
        eng.set_settings(SpectralSettings {
            source: SpectralSource::Sample,
            speed: 0.0,
            blur: 0.0,
            phase_rand: 0.0,
            root: 60.0,
            ..Default::default()
        });
        eng.note_on(0, 60, 1.0, 7);
        let (l, _) = render(&mut eng, 0, 261.6256, 0.5, 24_000);
        let hz = zc_hz(&l[8_000..22_000]);
        assert!((hz - 110.0).abs() < 2.0, "110 Hz sample at Speed=0 quantized to {hz} Hz (expected ~110 Hz)");
    }

    #[test]
    fn oversampling_2x_interpolates_forward_in_time_without_zigzag() {
        let wt = Arc::new(basic_shapes());
        let map = Arc::new(SampleMap::single(Arc::new(SampleData::silent())));
        let mut eng = SpectralEngine::new(wt, map);
        eng.prepare(SR, CONTROL_BLOCK);
        eng.set_settings(SpectralSettings { source: SpectralSource::Wavetable, blur: 0.0, ..Default::default() });
        eng.set_rate_scale(0.5); // 2× oversampling
        eng.note_on(0, 69, 1.0, 1);
        // At 2× rate, mf.freq_hz is halved (220 Hz -> native 440 Hz).
        let (l, _) = render(&mut eng, 0, 220.0, 0.0, 24_000);
        // Check smoothness: no half-rate zig-zag reversals on a clean 440 Hz sine at 96 kHz!
        let seg = &l[10_000..20_000];
        let mut sign_flips = 0usize;
        for w in seg.windows(3) {
            let d0 = w[1] - w[0];
            let d1 = w[2] - w[1];
            if d0 * d1 < -1e-6 {
                sign_flips += 1;
            }
        }
        // A 440 Hz sine over 10,000 samples at 96 kHz (~0.104 s) has ~92 peaks/troughs, not 5,000 zig-zags!
        assert!(sign_flips < 140, "2x oversampling emitted zig-zag distortion: {sign_flips} slope reversals");
    }

    #[test]
    fn freeze_sustains_stable_energy_indefinitely() {
        let wt = Arc::new(basic_shapes());
        let map = Arc::new(SampleMap::single(sine_sample(330.0, SR, 0.5)));
        let mut eng = SpectralEngine::new(wt, map);
        eng.prepare(SR, CONTROL_BLOCK);
        eng.set_settings(SpectralSettings {
            source: SpectralSource::Sample,
            speed: 1.0,
            freeze: false,
            blur: 0.0,
            ..Default::default()
        });
        eng.note_on(0, 60, 1.0, 7);
        let (pre, _) = render(&mut eng, 0, 261.6256, 0.25, 8_000);
        let r_pre = rms(&pre[4_000..]);
        assert!(r_pre > 0.3, "pre-freeze rms={r_pre}");

        eng.set_settings(SpectralSettings {
            source: SpectralSource::Sample,
            speed: 1.0,
            freeze: true,
            blur: 0.0,
            ..Default::default()
        });
        let (frozen, _) = render(&mut eng, 0, 261.6256, 0.25, 48_000);
        let r_end = rms(&frozen[40_000..]);
        assert!(r_end > r_pre * 0.5 && r_end < r_pre * 1.5, "frozen energy drifted: pre={r_pre} end={r_end}");
    }

    #[test]
    fn bin_shift_and_24db_oct_filters_shape_spectrum() {
        let wt = Arc::new(basic_shapes());
        let map = Arc::new(SampleMap::single(Arc::new(SampleData::silent())));
        let mut eng = SpectralEngine::new(wt, map);
        eng.prepare(SR, CONTROL_BLOCK);
        eng.set_settings(SpectralSettings {
            source: SpectralSource::Wavetable,
            bin_shift_hz: 200.0,
            blur: 0.0,
            ..Default::default()
        });
        eng.note_on(0, 60, 1.0, 3);
        let (l, _) = render(&mut eng, 0, 440.0, 0.0, 16_000);
        let hz = zc_hz(&l[6_000..14_000]);
        assert!((hz - 640.0).abs() < 25.0, "expected ~640 Hz after +200 Hz shift, got {hz}");

        // 4th-order Butterworth Lo Cut 1 octave above 440 Hz (880 Hz) -> ~-24 dB (gain ≈ 0.062).
        eng.set_settings(SpectralSettings {
            source: SpectralSource::Wavetable,
            lo_cut_hz: 880.0,
            blur: 0.0,
            ..Default::default()
        });
        eng.note_on(0, 60, 1.0, 4);
        let (cut_1oct, _) = render(&mut eng, 0, 440.0, 0.0, 16_000);
        let r_1oct = rms(&cut_1oct[6_000..]);
        // Uncut RMS is ~0.50; -24 dB is ~0.031 (whereas 12 dB/oct would be ~0.125!).
        assert!(r_1oct < 0.06, "Lo Cut 1 octave above 440 Hz should attenuate ~24 dB, rms={r_1oct}");
    }

    #[test]
    fn phase_randomizer_opens_stereo_smoothly_and_sample_swap_retires_cleanly() {
        let wt = Arc::new(basic_shapes());
        let map1 = Arc::new(SampleMap::single(sine_sample(220.0, SR, 0.5)));
        let map2 = Arc::new(SampleMap::single(sine_sample(440.0, SR, 0.5)));
        let mut eng = SpectralEngine::new(wt, map1);
        eng.prepare(SR, CONTROL_BLOCK);
        eng.set_settings(SpectralSettings {
            source: SpectralSource::Sample,
            speed: 1.0,
            phase_rand: 0.0,
            blur: 0.0,
            ..Default::default()
        });
        eng.note_on(0, 60, 1.0, 9);
        let (l0, r0) = render(&mut eng, 0, 261.6256, 0.25, 8_000);
        let pre_jump = r0[4_000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);

        // Engage diffuse stereo mid-note: R must not click-drop to 0 or jump +3 dB.
        eng.set_settings(SpectralSettings {
            source: SpectralSource::Sample,
            speed: 1.0,
            phase_rand: 0.05,
            blur: 0.0,
            ..Default::default()
        });
        let (l_mid, r_mid) = render(&mut eng, 0, 261.6256, 0.25, 4_096);
        let seam_r = (r_mid[0] - r0[r0.len() - 1]).abs();
        assert!(seam_r < (pre_jump * 3.0).max(0.05), "Phase 0->0.05 clicked on R: seam={seam_r}");
        let level_ratio = rms(&l_mid[1_024..]) / rms(&l0[4_000..]).max(1e-6);
        assert!(level_ratio < 1.15, "Phase 0->0.05 jumped level by ratio {level_ratio}");

        // Full diffuse stereo: distinct L and R.
        eng.set_settings(SpectralSettings {
            source: SpectralSource::Sample,
            speed: 1.0,
            phase_rand: 1.0,
            blur: 0.0,
            ..Default::default()
        });
        let (l, r) = render(&mut eng, 0, 261.6256, 0.25, 16_000);
        let diff_rms = rms(&l[6_000..].iter().zip(&r[6_000..]).map(|(a, b)| a - b).collect::<Vec<_>>());
        assert!(diff_rms > 0.15 * rms(&l[6_000..]), "expected diffuse stereo difference, got {diff_rms}");

        // Sample swap while playing fades out and returns old Arc cleanly.
        assert!(eng.begin_swap(map2).is_none());
        let mut retired = None;
        for _ in 0..8 {
            let _ = render(&mut eng, 0, 261.6256, 0.25, CONTROL_BLOCK);
            if let Some(old) = eng.advance_swap(CONTROL_BLOCK, true) {
                retired = Some(old);
                break;
            }
        }
        assert!(retired.is_some(), "sample swap should retire old Arc after ~2 ms");
    }

    fn sample_engine(sample: Arc<SampleData>) -> SpectralEngine {
        let mut eng = SpectralEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(sample)));
        eng.prepare(SR, CONTROL_BLOCK);
        eng
    }

    #[test]
    fn scan_range_reverse_keytrack_and_bars_set_the_scan_speed() {
        let mut eng = sample_engine(sine_sample(220.0, SR, 2.0));
        let base = SpectralSettings { source: SpectralSource::Sample, ..Default::default() };
        eng.set_settings(base);
        eng.note_on(0, 72, 1.0, 1);
        assert!((eng.scan_speed(0, 0.5) - 0.5).abs() < 1e-6);
        eng.set_settings(SpectralSettings { scan_range: 4.0, scan_reverse: true, ..base });
        assert!((eng.scan_speed(0, 0.5) + 2.0).abs() < 1e-6);
        eng.set_settings(SpectralSettings { scan_keytrack: true, ..base });
        assert!((eng.scan_speed(0, 0.5) - 1.0).abs() < 1e-5, "one octave up doubles the scan");
        eng.set_tempo(240.0);
        eng.set_settings(SpectralSettings { scan_mode: ScanMode::TempoLock, ..base });
        assert!((eng.scan_speed(0, 0.5) - 1.0).abs() < 1e-5, "Lock scales with tempo / 120");
        // Bars: a 2 s sample over one bar (4 beats) at 240 BPM = 1 s -> speed 2.
        let bar = SYNC_DIV_BEATS.iter().position(|&b| (b - 4.0).abs() < 1e-6).unwrap();
        eng.set_settings(SpectralSettings { scan_mode: ScanMode::LengthToBpm, scan_div: bar, ..base });
        assert!((eng.scan_speed(0, 0.5) - 2.0).abs() < 0.01, "got {}", eng.scan_speed(0, 0.5));
    }

    #[test]
    fn forward_and_ping_pong_loops_keep_playing_past_the_sample_end() {
        // A 330 Hz sine only inside 10..70 % of the sample, silence around it. Without a loop
        // the read position reflects through the silent ends; a 20..60 % loop never reaches them.
        let n = (SR * 0.5) as usize;
        let v: Vec<f32> = (0..n)
            .map(|i| {
                let on = i > n / 10 && i < n * 7 / 10;
                if on {
                    (std::f32::consts::TAU * 330.0 * i as f32 / SR).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let sample = Arc::new(SampleData::from_channels(&[&v], SR).unwrap());
        for lp in [GrainLoop::Off, GrainLoop::Forward, GrainLoop::PingPong] {
            let mut eng = sample_engine(sample.clone());
            eng.set_settings(SpectralSettings {
                source: SpectralSource::Sample,
                speed: 1.0,
                blur: 0.0,
                loop_mode: lp,
                loop_start: 0.2,
                loop_end: 0.6,
                crossfade: 0.3,
                ..Default::default()
            });
            eng.note_on(0, 60, 1.0, 7);
            let (l, _) = render(&mut eng, 0, 261.6256, 0.0, 96_000);
            assert!(l.iter().all(|v| v.is_finite()));
            let quietest = l[24_000..].chunks(1_024).map(rms).fold(f32::MAX, f32::min);
            if lp == GrainLoop::Off {
                assert!(quietest < 0.05, "no loop: reaches the silent ends, quietest={quietest}");
            } else {
                // Continuity: no block-to-block energy holes while wrapping.
                assert!(quietest > 0.2, "{lp:?}: dropout at a loop wrap (rms {quietest})");
                // No seam clicks: the steepest step stays near a clean sine's (2π·330/48k ≈ 0.043).
                let peak = l[24_000..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
                let step = l[24_000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
                assert!(step < 0.08 * peak.max(1e-6), "{lp:?}: click at a loop seam (step {step}, peak {peak})");
                let hz = zc_hz(&l[60_000..90_000]);
                assert!((hz - 330.0).abs() < 4.0, "{lp:?}: pitch {hz}");
            }
        }
    }

    #[test]
    fn transient_preservation_keeps_attacks_sharp_under_blur() {
        // Silence, then a decaying 2 kHz burst at 0.25 s.
        let n = (SR * 0.6) as usize;
        let on = (SR * 0.25) as usize;
        let v: Vec<f32> = (0..n)
            .map(|i| {
                if i < on {
                    0.0
                } else {
                    let t = (i - on) as f32 / SR;
                    (std::f32::consts::TAU * 2_000.0 * t).sin() * (-t * 20.0).exp()
                }
            })
            .collect();
        let sample = Arc::new(SampleData::from_channels(&[&v], SR).unwrap());
        let mut early = [0.0f32; 2];
        for (i, tr) in [false, true].into_iter().enumerate() {
            let mut eng = sample_engine(sample.clone());
            eng.set_settings(SpectralSettings {
                source: SpectralSource::Sample,
                speed: 1.0,
                blur: 0.95,
                transients: tr,
                ..Default::default()
            });
            eng.note_on(0, 60, 1.0, 7);
            let (l, _) = render(&mut eng, 0, 261.6256, 0.0, 24_000);
            // Energy in the first 30 ms after the onset (latency of one FFT frame included).
            early[i] = rms(&l[on..on + (SR * 0.06) as usize]);
        }
        assert!(early[1] > early[0] * 1.3, "transients on should keep the attack: off={} on={}", early[0], early[1]);
    }

    #[test]
    fn spectral_filter_modes_shape_the_spectrum() {
        let mut eng =
            SpectralEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(Arc::new(SampleData::silent()))));
        eng.prepare(SR, CONTROL_BLOCK);
        let base = SpectralSettings { source: SpectralSource::Wavetable, blur: 0.0, ..Default::default() };
        let level = |eng: &mut SpectralEngine, s: SpectralSettings, seed: u32| {
            eng.set_settings(s);
            eng.note_on(0, 60, 1.0, seed);
            let (l, _) = render(eng, 0, 440.0, 0.0, 16_000);
            assert!(l.iter().all(|v| v.is_finite()));
            rms(&l[6_000..])
        };
        let off = level(&mut eng, base, 1);
        assert!(off > 0.3);
        let mix0 =
            level(&mut eng, SpectralSettings { flt_mode: SpectralFilterMode::HighPass, flt_mix: 0.0, ..base }, 1);
        assert!((mix0 - off).abs() < 1e-4, "mix 0 is transparent: {off} vs {mix0}");
        let hp =
            SpectralSettings { flt_mode: SpectralFilterMode::HighPass, flt_cut_hz: 3_000.0, flt_sharp: 1.0, ..base };
        assert!(level(&mut eng, hp, 1) < off * 0.05, "high pass far above a sine removes it");
        let lp =
            SpectralSettings { flt_mode: SpectralFilterMode::LowPass, flt_cut_hz: 3_000.0, flt_sharp: 1.0, ..base };
        assert!(level(&mut eng, lp, 1) > off * 0.9, "low pass above a sine keeps it");
        let notch = SpectralSettings { flt_mode: SpectralFilterMode::Notch, flt_cut_hz: 440.0, flt_sharp: 0.8, ..base };
        assert!(level(&mut eng, notch, 1) < off * 0.2, "notch on the sine removes it");
        let bp = SpectralSettings { flt_mode: SpectralFilterMode::BandPass, flt_cut_hz: 440.0, flt_sharp: 0.8, ..base };
        assert!(level(&mut eng, bp, 1) > off * 0.8, "band pass on the sine keeps it");
        for m in [SpectralFilterMode::Comb, SpectralFilterMode::Formant, SpectralFilterMode::Wavetable] {
            let r = level(&mut eng, SpectralSettings { flt_mode: m, flt_cut_hz: 440.0, ..base }, 2);
            assert!(r > 0.01 && r < off * 1.5, "{m:?}: rms {r}");
        }
        // Wavetable mode: harmonic 1 of the sine frame sits at the cutoff; a cutoff an octave
        // below puts the sine on harmonic 2, which a sine frame does not have.
        let wt = SpectralSettings { flt_mode: SpectralFilterMode::Wavetable, flt_cut_hz: 220.0, ..base };
        assert!(level(&mut eng, wt, 3) < off * 0.1, "sine frame has no 2nd harmonic");
        // Moving the position to the saw frame (middle) opens the 2nd harmonic.
        eng.set_filter_wt_pos(0.5);
        eng.note_on(0, 60, 1.0, 4);
        let (l, _) = render(&mut eng, 0, 440.0, 0.0, 16_000);
        assert!(rms(&l[6_000..]) > off * 0.2, "last frame has a 2nd harmonic: {}", rms(&l[6_000..]));
    }

    fn wt_engine() -> SpectralEngine {
        let mut eng =
            SpectralEngine::new(Arc::new(basic_shapes()), Arc::new(SampleMap::single(Arc::new(SampleData::silent()))));
        eng.prepare(SR, CONTROL_BLOCK);
        eng
    }

    /// Power of `x` at `hz` (Goertzel).
    fn power_at(x: &[f32], hz: f32) -> f32 {
        let w = std::f32::consts::TAU * hz / SR;
        let (mut c, mut s) = (0.0f32, 0.0f32);
        for (i, v) in x.iter().enumerate() {
            c += v * (w * i as f32).cos();
            s += v * (w * i as f32).sin();
        }
        (c * c + s * s) / (x.len() as f32 * x.len() as f32)
    }

    fn render_uni(eng: &mut SpectralEngine, nu: u8, detune: f32, n: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let mut i = 0;
        while i < n {
            let k = (n - i).min(CONTROL_BLOCK);
            let m = ModFrame { unison: nu, detune_cents: detune, width: 0.5, ..mf(440.0, 0.0) };
            eng.process(0, [&mut l[i..i + k], &mut r[i..i + k]], &m, None, None);
            i += k;
        }
        (l, r)
    }

    #[test]
    fn one_unison_lane_is_bit_identical_to_unison_off() {
        let base = SpectralSettings { blur: 0.0, ..Default::default() };
        let (mut a, mut b) = (wt_engine(), wt_engine());
        a.set_settings(base);
        b.set_settings(SpectralSettings { uni_on: true, ..base });
        a.note_on(0, 60, 1.0, 5);
        b.note_on(0, 60, 1.0, 5);
        let (la, ra) = render_uni(&mut a, 1, 20.0, 8_000);
        let (lb, rb) = render_uni(&mut b, 1, 20.0, 8_000);
        assert_eq!((la, ra), (lb, rb));
    }

    #[test]
    fn unison_lanes_detune_spread_stereo_and_stay_in_range() {
        let base = SpectralSettings { blur: 0.0, ..Default::default() };
        let mut one = wt_engine();
        one.set_settings(base);
        one.note_on(0, 60, 1.0, 6);
        let (single, _) = render_uni(&mut one, 1, 0.0, 16_000);
        let mut uni = wt_engine();
        uni.set_settings(SpectralSettings { uni_on: true, ..base });
        uni.note_on(0, 60, 1.0, 6);
        let (l, r) = render_uni(&mut uni, 4, 40.0, 16_000);
        assert!(l.iter().chain(r.iter()).all(|v| v.is_finite() && v.abs() < 4.0));
        let (ru, rs) = (rms(&l[6_000..]), rms(&single[6_000..]));
        assert!(ru > rs * 0.5 && ru < rs * 1.5, "unison keeps the level: {ru} vs {rs}");
        // The outer lanes sit 40 cents (≈ 10 Hz) away: energy leaves 440 Hz for the neighbours.
        let side = 440.0 * (40.0f32 / 1200.0).exp2();
        assert!(power_at(&l[6_000..], side) > 8.0 * power_at(&single[6_000..], side));
        assert!(power_at(&l[6_000..], 440.0) < power_at(&single[6_000..], 440.0));
        // Width opens L and R apart.
        let d: f32 = l.iter().zip(&r).map(|(a, b)| (a - b).abs()).sum();
        assert!(d > 1.0, "lanes pan apart: {d}");
    }

    #[test]
    fn unison_lanes_follow_the_lane_count_and_stop_with_the_voice() {
        let mut eng = wt_engine();
        eng.set_settings(SpectralSettings { uni_on: true, blur: 0.0, ..Default::default() });
        eng.note_on(0, 60, 1.0, 7);
        render_uni(&mut eng, 6, 20.0, 4_000);
        assert_eq!(eng.voices[0].uni_n, 6);
        assert!(eng.voices[5 * MAX_VOICES].active);
        let (l, _) = render_uni(&mut eng, 2, 20.0, 4_000);
        assert!(l.iter().all(|v| v.is_finite()));
        assert!(!eng.voices[5 * MAX_VOICES].active && eng.voices[MAX_VOICES].active);
        render_uni(&mut eng, 1, 20.0, 1_000);
        assert_eq!(eng.voices[0].uni_n, 1);
        assert!(!eng.voices[MAX_VOICES].active);
        eng.stop_voice(0);
        assert!(!eng.voices[MAX_VOICES].active && !eng.has_active_voices());
    }

    #[test]
    fn spectral_warps_stretch_shift_comb_and_smear() {
        let go = |s: SpectralSettings| {
            let mut eng = wt_engine();
            eng.set_settings(SpectralSettings { blur: 0.0, ..s });
            eng.note_on(0, 60, 1.0, 8);
            render(&mut eng, 0, 440.0, 0.0, 16_000).0
        };
        let plain = go(SpectralSettings::default());
        let rp = rms(&plain[6_000..]);
        let warp = |mode, amt| SpectralSettings {
            warp_mode: [mode, SpWarpMode::Off],
            warp_amt: [amt, 0.0],
            ..Default::default()
        };
        let st = go(warp(SpWarpMode::Stretch, 1.0));
        let hz = zc_hz(&st[6_000..14_000]);
        assert!((hz - 880.0).abs() < 40.0, "stretch +1 octave: {hz}");
        let sh = go(warp(SpWarpMode::Shift, 0.4));
        let hz = zc_hz(&sh[6_000..14_000]);
        assert!((hz - 640.0).abs() < 25.0, "shift warp 0.4 = +200 Hz: {hz}");
        let keep = go(warp(SpWarpMode::Comb, 1.0));
        assert!(rms(&keep[6_000..]) > rp * 0.9, "comb keeps the fundamental");
        let cut = go(warp(SpWarpMode::Comb, -1.0));
        assert!(rms(&cut[6_000..]) < rp * 0.1, "negative comb removes it: {}", rms(&cut[6_000..]));
        let sm = go(warp(SpWarpMode::Smear, 1.0));
        assert!(sm.iter().all(|v| v.is_finite()) && rms(&sm[6_000..]) < rp * 0.9);
        // Off stays the plain sound.
        assert_eq!(go(warp(SpWarpMode::Off, 1.0)), plain);
    }

    #[test]
    fn voice_mod_moves_warp_amount_and_filter_cutoff() {
        let mut eng = wt_engine();
        let base = SpectralSettings {
            blur: 0.0,
            warp_mode: [SpWarpMode::Comb, SpWarpMode::Off],
            flt_mode: SpectralFilterMode::LowPass,
            flt_cut_hz: 3_000.0,
            flt_sharp: 1.0,
            ..Default::default()
        };
        eng.set_settings(base);
        eng.note_on(0, 60, 1.0, 9);
        let plain = rms(&render(&mut eng, 0, 440.0, 0.0, 16_000).0[6_000..]);
        // Warp amount +0 → comb off; modulate to −1 and the sine goes.
        eng.set_voice_mod(0, SpectralVoiceMod { warp_amt: [-1.0, 0.0], ..Default::default() });
        eng.note_on(0, 60, 1.0, 9);
        assert!(rms(&render(&mut eng, 0, 440.0, 0.0, 16_000).0[6_000..]) < plain * 0.1);
        // Cutoff 6 octaves down (47 Hz) removes a 440 Hz sine.
        eng.set_voice_mod(0, SpectralVoiceMod { flt_cut_oct: -4.0, ..Default::default() });
        eng.note_on(0, 60, 1.0, 9);
        assert!(rms(&render(&mut eng, 0, 440.0, 0.0, 16_000).0[6_000..]) < plain * 0.3);
        // Mix −1 makes the filter transparent again.
        eng.set_voice_mod(0, SpectralVoiceMod { flt_cut_oct: -4.0, flt_mix: -1.0, ..Default::default() });
        eng.note_on(0, 60, 1.0, 9);
        assert!(rms(&render(&mut eng, 0, 440.0, 0.0, 16_000).0[6_000..]) > plain * 0.9);
    }
}

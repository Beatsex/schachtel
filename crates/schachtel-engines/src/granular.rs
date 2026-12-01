//! Granular oscillator engine: preallocated 128-grain pool shared across all 16 voices of one
//! oscillator slot, reading either from the slot's [`SampleMap`] (with key/velocity zones and
//! root note) or from its band-limited [`Wavetable`] (mipmap per grain pitch, frame morph from
//! position + spray).
//!
//! Real-time rules: zero allocations, locks, or `Arc` drops on the audio thread. Sample-map swaps
//! fade active sample grains out over ~2 ms before retiring the old `Arc<SampleMap>` to the worker
//! thread, while wavetable grains continue undisturbed.

use std::sync::Arc;

use schachtel_dsp::interp::{hermite, linear, InterpMode};
use schachtel_dsp::pan::pan_gains;
use schachtel_dsp::rng::{hash_seed, XorShift32};
use schachtel_dsp::sample::SampleData;
use schachtel_dsp::wavetable::{Frame, Wavetable, FRAME_SIZE};
use schachtel_dsp::window::{GrainWindows, WindowShape, WINDOW_LEN};
use schachtel_dsp::{CONTROL_BLOCK, MAX_VOICES};

use crate::engine::{Engine, ModFrame};
use crate::sampler::SampleMap;

/// Maximum grains in one oscillator slot's preallocated pool (shared across all 16 voices).
pub const MAX_GRAINS: usize = 128;

/// Maximum sample playback increment per output sample (~16× speed = +4 octaves).
const MAX_INC: f64 = 16.0;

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

/// Slot-level granular parameters (updated from `Synth` at control rate).
/// Base grain position (with MPE Slide offset) arrives per control block via `ModFrame::position`.
#[derive(Clone, Copy, Debug)]
pub struct GranularSettings {
    /// Sample or Wavetable source for new grains.
    pub source: GranularSource,
    /// Grain window LUT shape (Hann / Tukey / Gauss).
    pub window: WindowShape,
    /// Position & trigger timing scatter (`0..1`). `0` = periodic trigger, exact position.
    pub spray: f32,
    /// Grain duration in seconds (`0.005..0.5`).
    pub size_s: f32,
    /// Grain spawn rate per active voice in grains/second (`0..200`; `0` = silence).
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
    /// Global quality index (`0` Eco = 32 grains, `1` Normal = 96, `2` High = 128).
    pub quality: u32,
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
        }
    }
}

impl GranularSettings {
    /// Active grain pool cap for the current quality setting (`32 / 96 / 128`).
    #[inline]
    pub fn grain_cap(&self) -> usize {
        match self.quality {
            0 => 32,
            1 => 96,
            _ => MAX_GRAINS,
        }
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
    /// Read head: sample frames in `[0, len - 1]` (Sample) or wavetable phase in `[0, FRAME_SIZE)` (Wavetable).
    pos: f64,
    /// Normalized position in `[0, 1]` for live cloud visualization.
    norm_pos: f32,
    /// Wavetable frame morph position in `[0, 1]` fixed at grain spawn.
    wt_frame: f32,
    /// Per-grain random pitch multiplier (`2^(±pitch_spread/12)`), fixed at spawn.
    pitch_ratio: f64,
    /// Window phase in `[0, 1)`.
    win_pos: f32,
    /// Native-rate window phase increment per sample (`1 / (size_s * sample_rate)`).
    win_inc: f32,
    /// Stereo pan in `[-1, 1]` (for visualization).
    pan: f32,
    /// Left/right grain gains (pan × zone gain, scaled for mono/wt vs stereo parity).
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
            pos: 0.0,
            norm_pos: 0.0,
            wt_frame: 0.0,
            pitch_ratio: 1.0,
            win_pos: 0.0,
            win_inc: 0.0,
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
}

impl Default for GranularVoice {
    fn default() -> Self {
        Self {
            active: false,
            note: 60,
            vel: 100,
            zone: 0,
            scan_offset: 0.0,
            sched: 0.0,
            rng: XorShift32::new(1),
            norm_gain: 1.0,
            declick_l: 0.0,
            declick_r: 0.0,
        }
    }
}

/// Preallocated scratch snapshot (owned on the heap inside [`GranularEngine`]) for rolling back a
/// voice's 1× trial render when entering 2× oversampling mid-note without stack bloat or corrupting
/// other voices' stolen-grain declick residuals.
struct GranularSnapshot {
    voice_idx: usize,
    voice: GranularVoice,
    grains: [Grain; MAX_GRAINS],
    voice_grains: [u128; MAX_VOICES],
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
            voice_grains: [0u128; MAX_VOICES],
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
fn read_wt<const HERMITE: bool, const MORPH: bool>(f0: &Frame, f1: &Frame, frac: f32, p: f64) -> f32 {
    let i = (p as usize) & (FRAME_SIZE - 1);
    let t = (p - (p as usize) as f64) as f32;
    let a = if HERMITE { hermite(f0[i], f0[i + 1], f0[i + 2], f0[i + 3], t) } else { linear(f0[i + 1], f0[i + 2], t) };
    if !MORPH {
        return a;
    }
    let b = if HERMITE { hermite(f1[i], f1[i + 1], f1[i + 2], f1[i + 3], t) } else { linear(f1[i + 1], f1[i + 2], t) };
    a + (b - a) * frac
}

#[inline(always)]
fn cap_mask(cap: usize) -> u128 {
    if cap >= MAX_GRAINS {
        u128::MAX
    } else {
        (1u128 << cap) - 1
    }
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

/// Granular synthesizer for one oscillator slot (all 16 voices share the 128-grain pool).
pub struct GranularEngine {
    table: Arc<Wavetable>,
    map: Arc<SampleMap>,
    /// Map waiting to replace `map` once active sample grains have faded out (~2 ms).
    next_map: Option<Arc<SampleMap>>,
    swap_left: u32,
    swap_len: u32,
    settings: GranularSettings,
    windows: GrainWindows,
    sample_rate: f32,
    /// `1.0` at native rate, `0.5` when rendering inside a 2× oversampled voice block.
    rate_scale: f32,
    declick_coef: f32,
    declick_coef_2x: f32,
    norm_coef: f32,
    age_seq: u32,
    voices: [GranularVoice; MAX_VOICES],
    grains: [Grain; MAX_GRAINS],
    /// Bit `gi` set iff `grains[gi].active && grains[gi].voice == v`.
    voice_grains: [u128; MAX_VOICES],
    /// Total active grains across all voices (`0..=MAX_GRAINS`).
    active_count: usize,
    /// Preallocated scratch space for 2× oversampling entry rollback.
    snapshot: Box<GranularSnapshot>,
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
            windows: GrainWindows::new(),
            sample_rate: 48_000.0,
            rate_scale: 1.0,
            declick_coef: 0.98,
            declick_coef_2x: 0.99,
            norm_coef: 0.04,
            age_seq: 0,
            voices: [GranularVoice::default(); MAX_VOICES],
            grains: [Grain::default(); MAX_GRAINS],
            voice_grains: [0u128; MAX_VOICES],
            active_count: 0,
            snapshot: Box::new(GranularSnapshot::default()),
        };
        e.prepare(48_000.0, CONTROL_BLOCK);
        e
    }

    #[inline]
    fn activate_grain(&mut self, slot: usize, grain: Grain) {
        let bit = 1u128 << slot;
        let old = self.grains[slot];
        if old.active {
            if (old.voice as usize) < MAX_VOICES {
                self.voice_grains[old.voice as usize] &= !bit;
            }
            self.active_count = self.active_count.saturating_sub(1);
        }
        self.grains[slot] = grain;
        if grain.active && (grain.voice as usize) < MAX_VOICES {
            self.voice_grains[grain.voice as usize] |= bit;
            self.active_count += 1;
        }
    }

    #[inline]
    fn deactivate_grain(&mut self, slot: usize) {
        let g = &mut self.grains[slot];
        if g.active {
            g.active = false;
            if (g.voice as usize) < MAX_VOICES {
                self.voice_grains[g.voice as usize] &= !(1u128 << slot);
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
            for v in &mut self.voices {
                if v.active {
                    v.zone = self.map.pick(v.note, v.vel) as u16;
                }
            }
            return Some(old);
        }
        self.next_map = Some(map);
        self.swap_left = self.swap_len;
        for g in &mut self.grains {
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
        for v in &mut self.voices {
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
            while mask != 0 {
                let gi = mask.trailing_zeros() as usize;
                mask &= mask - 1;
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
        snap.grains = self.grains;
        snap.voice_grains = self.voice_grains;
        snap.active_count = self.active_count;
        snap.age_seq = self.age_seq;
        for (dst, src) in snap.declick.iter_mut().zip(&self.voices) {
            *dst = (src.declick_l, src.declick_r);
        }
    }

    /// Restore the snapshot saved by [`save_voice_state`](Self::save_voice_state).
    pub fn restore_voice_state(&mut self) {
        let snap = &*self.snapshot;
        self.voices[snap.voice_idx] = snap.voice;
        self.grains = snap.grains;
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
        let cap = self.settings.grain_cap();
        if self.active_count == 0 {
            return (0, cap, 0);
        }
        let mut all = 0u128;
        for &m in &self.voice_grains {
            all |= m;
        }
        let mut written = 0usize;
        let max_out = out.len();
        while all != 0 && written < max_out {
            let gi = all.trailing_zeros() as usize;
            all &= all - 1;
            let g = &self.grains[gi];
            let amp = self.windows.sample(g.window, g.win_pos);
            out[written] = pack_grain_point(g.norm_pos, g.pan, amp);
            written += 1;
        }
        (self.active_count, cap, written)
    }

    #[inline]
    fn target_norm(&self) -> f32 {
        let active_voices = self.voices.iter().filter(|v| v.active).count().max(1);
        let max_per_voice = (self.settings.grain_cap() as f32 / active_voices as f32).max(1.0);
        let concurrent = (self.settings.density.max(0.0) * self.settings.size_s.clamp(0.005, 0.5)).min(max_per_voice);
        let overlap = concurrent * self.windows.energy(self.settings.window);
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
        let mut used = 0u128;
        for &m in &self.voice_grains {
            used |= m;
        }
        let free = (!used).trailing_zeros() as usize;
        if free < cap {
            return Some(free);
        }
        let cm = cap_mask(cap);
        let mut counts = [0u8; MAX_VOICES];
        for (vi, &m) in self.voice_grains.iter().enumerate() {
            counts[vi] = (m & cm).count_ones() as u8;
        }
        let active_voices = self.voices.iter().filter(|v| v.active).count().max(1);
        let min_per_voice = (cap / active_voices).max(1) as u8;
        let self_steal = counts[voice] >= min_per_voice;
        let victim_voice = if self_steal {
            voice
        } else {
            counts.iter().enumerate().max_by_key(|&(_, &c)| c).map(|(vi, _)| vi).unwrap_or(voice)
        };

        let decay_min = if self_steal { 0.7 } else { 0.5 };
        let victim_mask = self.voice_grains[victim_voice] & cm;
        // Pass 1: grains in their decay tail (`win_pos >= decay_min`), quietest then oldest.
        let mut best_decay: Option<(usize, f32, u32)> = None;
        // Pass 2 fallback (cross-voice quota only): most progressed / oldest grain.
        let mut best_oldest: Option<(usize, f32, u32)> = None;
        let mut m = victim_mask;
        while m != 0 {
            let i = m.trailing_zeros() as usize;
            m &= m - 1;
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

    /// Spawn one grain for `voice` and return its pool index, or `None` if suppressed (e.g.
    /// sample swap in progress or pool saturated with ramping grains).
    fn spawn_grain(&mut self, voice: usize, origin: f32) -> Option<usize> {
        let s = self.settings;
        if s.source == GranularSource::Sample && self.next_map.is_some() {
            return None;
        }
        let cap = s.grain_cap();
        let slot = self.alloc_grain_slot(voice, cap)?;
        let v = &mut self.voices[voice];
        let spray_off = s.spray * 0.5 * v.rng.next_bipolar();
        let norm_pos = (origin + spray_off).clamp(0.0, 1.0);
        let pitch_st = s.pitch_spread * v.rng.next_bipolar();
        let pitch_ratio = 2f64.powf(pitch_st as f64 / 12.0);
        let pan = (s.pan_spread * v.rng.next_bipolar()).clamp(-1.0, 1.0);
        let reverse = s.reverse > 0.0 && v.rng.next_unipolar() < s.reverse;
        let len_samples = (s.size_s.clamp(0.005, 0.5) * self.sample_rate).max(8.0);
        let win_inc = 1.0 / len_samples;
        let (gl, gr) = pan_gains(pan);
        let (pos, zone, gain_l, gain_r, wt_frame) = match s.source {
            GranularSource::Sample => {
                let z = self.map.zone(v.zone as usize);
                let hi = (z.sample.len().saturating_sub(1)) as f64;
                let p = (norm_pos as f64 * hi).clamp(0.0, hi);
                let stereo = z.sample.channels() == 2;
                let (gain_l, gain_r) = if stereo {
                    // Stereo sample: balance pan (unity at centre, matches SamplerEngine).
                    (
                        (gl * std::f32::consts::SQRT_2).min(1.0) * z.gain,
                        (gr * std::f32::consts::SQRT_2).min(1.0) * z.gain,
                    )
                } else {
                    // Mono sample: equal-power scaled by SQRT_2 so voice equal-power pan gives
                    // unity power at both centre (0.707, 0.707) and hard pan (1.0, 0.0) and
                    // mono FM tap 0.5*(l+r) is 0 dB at pan_spread = 0.
                    (gl * std::f32::consts::SQRT_2 * z.gain, gr * std::f32::consts::SQRT_2 * z.gain)
                };
                (p, v.zone, gain_l, gain_r, 0.0)
            }
            GranularSource::Wavetable => {
                // Random start phase so overlapping wavetable grains sum incoherently (equal power).
                let p = v.rng.next_unipolar() as f64 * FRAME_SIZE as f64;
                (p, 0, gl * std::f32::consts::SQRT_2, gr * std::f32::consts::SQRT_2, norm_pos)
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
            pos,
            norm_pos,
            wt_frame,
            pitch_ratio,
            win_pos: 0.0,
            win_inc,
            pan,
            gain_l,
            gain_r,
            age: self.age_seq,
            last_l: 0.0,
            last_r: 0.0,
            swap_faded: 0,
        };
        self.activate_grain(slot, grain);
        Some(slot)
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
                let dist = if rev { p } else { hi - p };
                ((dist / inc_max).floor() as usize).min(win_steps)
            } else if swap_len == 0 && inc_max <= 0.0 {
                win_steps
            } else {
                0
            };
            if interior > 0 {
                let (ol, or) = (&mut sl[i..i + interior], &mut sr[i..i + interior]);
                if rev {
                    for (l_out, r_out) in ol.iter_mut().zip(or.iter_mut()) {
                        let w = read_win(lut, wx);
                        let idx = p as usize;
                        let t = (p - idx as f64) as f32;
                        let raw_l = read_sample_at::<HERMITE>(bl, idx, t) * w;
                        let l = raw_l * gl;
                        let r = if STEREO { read_sample_at::<HERMITE>(br, idx, t) * w * gr } else { raw_l * gr };
                        *l_out += l;
                        *r_out += r;
                        last_l = l;
                        last_r = r;
                        p -= inc;
                        inc += dinc;
                        wx += dwx;
                    }
                } else {
                    for (l_out, r_out) in ol.iter_mut().zip(or.iter_mut()) {
                        let w = read_win(lut, wx);
                        let idx = p as usize;
                        let t = (p - idx as f64) as f32;
                        let raw_l = read_sample_at::<HERMITE>(bl, idx, t) * w;
                        let l = raw_l * gl;
                        let r = if STEREO { read_sample_at::<HERMITE>(br, idx, t) * w * gr } else { raw_l * gr };
                        *l_out += l;
                        *r_out += r;
                        last_l = l;
                        last_r = r;
                        p += inc;
                        inc += dinc;
                        wx += dwx;
                    }
                }
                wp += wi * interior as f32;
                i += interior;
                continue;
            }
            // Boundary or swap-fade sample.
            let mut w = read_win(lut, wx);
            if swap_len > 0 {
                let sg = (1.0 - swap_f0.saturating_add(i as u32 + 1) as f32 / swap_len as f32).max(0.0);
                w *= sg;
            }
            let idx = p as usize;
            let t = (p - idx as f64) as f32;
            let raw_l = read_sample_at::<HERMITE>(bl, idx, t);
            let raw_r = if STEREO { read_sample_at::<HERMITE>(br, idx, t) } else { raw_l };
            let l = raw_l * w * gl;
            let r = raw_r * w * gr;
            sl[i] += l;
            sr[i] += r;
            last_l = l;
            last_r = r;
            let mut np = if rev { p - inc } else { p + inc };
            inc += dinc;
            // Ping-pong reflection at sample boundaries (no hard jump).
            if np > hi {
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
        f0: &Frame,
        f1: &Frame,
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
        let mut p = g.pos;
        let mut inc = inc0;
        let mut wp = g.win_pos;
        let mut wx = wp * WINDOW_LEN as f32;
        let dwx = wi * WINDOW_LEN as f32;
        let fsize = FRAME_SIZE as f64;
        let mut last_l = 0.0f32;
        let mut last_r = 0.0f32;
        let steps = (((1.0 - wp) / wi).ceil() as usize).max(1).min(n);

        if g.reverse {
            for (l_out, r_out) in sl[..steps].iter_mut().zip(sr[..steps].iter_mut()) {
                let s = read_wt::<HERMITE, MORPH>(f0, f1, frac, p) * read_win(lut, wx);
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
                let s = read_wt::<HERMITE, MORPH>(f0, f1, frac, p) * read_win(lut, wx);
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
        while mask != 0 {
            let gi = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            self.deactivate_grain(gi);
        }
        let vel = (velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
        let zone = self.map.pick(note, vel) as u16;
        self.voices[voice] = GranularVoice {
            active: true,
            note,
            vel,
            zone,
            scan_offset: 0.0,
            sched: 0.0,
            rng: XorShift32::new(hash_seed(seed, (voice as u32) << 16 | note as u32)),
            norm_gain: 1.0,
            declick_l: 0.0,
            declick_r: 0.0,
        };
        // Compute target_norm after marking the voice active so polyphony share includes this voice.
        self.voices[voice].norm_gain = self.target_norm();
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

        let s = self.settings;
        let eff_sr = self.sample_rate / self.rate_scale;
        // MPE Slide offsets mf.position relative to base position; combine with scan_offset.
        let slide_pos = mf.position[0];
        let origin = if s.scan != 0.0 {
            (slide_pos as f64 + self.voices[voice].scan_offset).rem_euclid(1.0) as f32
        } else {
            slide_pos.clamp(0.0, 1.0)
        };

        // Advance scan offset for the next block.
        if s.scan != 0.0 {
            let dt = n as f64 / eff_sr as f64;
            let dur_s = match s.source {
                GranularSource::Sample => {
                    let smp = &*self.map.zone(self.voices[voice].zone as usize).sample;
                    (smp.len() as f64 / smp.rate().max(1.0) as f64).max(0.01)
                }
                GranularSource::Wavetable => 1.0,
            };
            self.voices[voice].scan_offset =
                (self.voices[voice].scan_offset + s.scan as f64 * dt / dur_s).rem_euclid(1.0);
        }

        // Sample-accurate grain scheduler: pause while a sample swap fades out so deferred notes
        // trigger their first grain immediately once the new map installs (no full-period delay).
        let mut spawned: [(usize, usize); 8] = [(0, 0); 8];
        let mut n_spawned = 0usize;
        let swap_blocking = s.source == GranularSource::Sample && self.next_map.is_some();
        if s.density > 0.0 && !swap_blocking {
            let period = eff_sr as f64 / s.density as f64;
            while self.voices[voice].sched < n as f64 {
                let spawn_at = (self.voices[voice].sched.max(0.0) as usize).min(n - 1);
                if let Some(idx) = self.spawn_grain(voice, origin) {
                    // Overwrite existing entry if the same slot was somehow reused within one block.
                    if let Some(pos) = spawned[..n_spawned].iter().position(|&(id, _)| id == idx) {
                        spawned[pos].1 = spawn_at;
                    } else if n_spawned < spawned.len() {
                        spawned[n_spawned] = (idx, spawn_at);
                        n_spawned += 1;
                    }
                }
                let jitter = 1.0 + s.spray as f64 * 0.5 * self.voices[voice].rng.next_bipolar() as f64;
                self.voices[voice].sched += (period * jitter.max(0.1)).max(1.0);
                if n_spawned >= spawned.len() {
                    self.voices[voice].sched = n as f64;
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
        let norm_target = self.target_norm();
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
        let mut cached_zone_k: Option<(u16, f64, bool)> = None;

        let mut mask = self.voice_grains[voice];
        while mask != 0 {
            let gi = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            // If spawned mid-block, start rendering from its exact sample offset.
            let mut start_j = 0usize;
            for &(idx, off) in &spawned[..n_spawned] {
                if idx == gi {
                    start_j = off;
                    break;
                }
            }
            let len_j = n - start_j;
            if len_j == 0 {
                continue;
            }
            let finished = {
                let g = &mut self.grains[gi];
                let lut = self.windows.lut(g.window);
                match g.source {
                    GranularSource::Sample => {
                        let z_idx = g.zone;
                        let (base_k, stereo) = match cached_zone_k {
                            Some((zi, k, st)) if zi == z_idx => (k, st),
                            _ => {
                                let zone = self.map.zone(z_idx as usize);
                                let root = s.root as f64 + zone.root as f64 - 60.0 - zone.tune as f64 / 100.0;
                                let root_hz = 440.0 * 2f64.powf((root - 69.0) / 12.0);
                                let k = zone.sample.rate() as f64 / self.sample_rate as f64 / root_hz;
                                let st = zone.sample.channels() == 2;
                                cached_zone_k = Some((z_idx, k, st));
                                (k, st)
                            }
                        };
                        let sample = &*self.map.zone(z_idx as usize).sample;
                        let k = base_k * g.pitch_ratio;
                        let inc0 = (f0_hz * k).min(MAX_INC);
                        let inc1 = (f1_hz * k).min(MAX_INC);
                        let dinc = (inc1 - inc0) * inv_n;
                        let inc_start = inc0 + dinc * start_j as f64;
                        if swapping {
                            let f0 = g.swap_faded.max(swap_elapsed);
                            if f0 >= self.swap_len {
                                g.swap_faded = self.swap_len;
                                g.win_pos += g.win_inc * win_scale * len_j as f32;
                                if g.win_pos >= 1.0 {
                                    g.active = false;
                                }
                                !g.active
                            } else {
                                match (hermite_on, stereo) {
                                    (true, false) => Self::render_sample_grain::<true, false>(
                                        lut,
                                        sample,
                                        g,
                                        inc_start,
                                        dinc,
                                        win_scale,
                                        Some((f0, self.swap_len)),
                                        &mut sl[start_j..],
                                        &mut sr[start_j..],
                                    ),
                                    (true, true) => Self::render_sample_grain::<true, true>(
                                        lut,
                                        sample,
                                        g,
                                        inc_start,
                                        dinc,
                                        win_scale,
                                        Some((f0, self.swap_len)),
                                        &mut sl[start_j..],
                                        &mut sr[start_j..],
                                    ),
                                    (false, false) => Self::render_sample_grain::<false, false>(
                                        lut,
                                        sample,
                                        g,
                                        inc_start,
                                        dinc,
                                        win_scale,
                                        Some((f0, self.swap_len)),
                                        &mut sl[start_j..],
                                        &mut sr[start_j..],
                                    ),
                                    (false, true) => Self::render_sample_grain::<false, true>(
                                        lut,
                                        sample,
                                        g,
                                        inc_start,
                                        dinc,
                                        win_scale,
                                        Some((f0, self.swap_len)),
                                        &mut sl[start_j..],
                                        &mut sr[start_j..],
                                    ),
                                }
                                !g.active
                            }
                        } else {
                            match (hermite_on, stereo) {
                                (true, false) => Self::render_sample_grain::<true, false>(
                                    lut,
                                    sample,
                                    g,
                                    inc_start,
                                    dinc,
                                    win_scale,
                                    None,
                                    &mut sl[start_j..],
                                    &mut sr[start_j..],
                                ),
                                (true, true) => Self::render_sample_grain::<true, true>(
                                    lut,
                                    sample,
                                    g,
                                    inc_start,
                                    dinc,
                                    win_scale,
                                    None,
                                    &mut sl[start_j..],
                                    &mut sr[start_j..],
                                ),
                                (false, false) => Self::render_sample_grain::<false, false>(
                                    lut,
                                    sample,
                                    g,
                                    inc_start,
                                    dinc,
                                    win_scale,
                                    None,
                                    &mut sl[start_j..],
                                    &mut sr[start_j..],
                                ),
                                (false, true) => Self::render_sample_grain::<false, true>(
                                    lut,
                                    sample,
                                    g,
                                    inc_start,
                                    dinc,
                                    win_scale,
                                    None,
                                    &mut sl[start_j..],
                                    &mut sr[start_j..],
                                ),
                            }
                            !g.active
                        }
                    }
                    GranularSource::Wavetable => {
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
                        let morph = frac > 0.0;
                        match (hermite_on, morph) {
                            (true, true) => Self::render_wt_grain::<true, true>(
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
                            ),
                            (true, false) => Self::render_wt_grain::<true, false>(
                                lut,
                                f0,
                                f1,
                                0.0,
                                g,
                                inc_start,
                                dinc,
                                win_scale,
                                &mut sl[start_j..],
                                &mut sr[start_j..],
                            ),
                            (false, true) => Self::render_wt_grain::<false, true>(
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
                            ),
                            (false, false) => Self::render_wt_grain::<false, false>(
                                lut,
                                f0,
                                f1,
                                0.0,
                                g,
                                inc_start,
                                dinc,
                                win_scale,
                                &mut sl[start_j..],
                                &mut sr[start_j..],
                            ),
                        }
                        !g.active
                    }
                }
            };
            if finished {
                self.voice_grains[voice] &= !(1u128 << gi);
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
    }

    fn shift_phase(&mut self, _voice: usize, _radians: f64) {}

    fn reset(&mut self) {
        self.voices = [GranularVoice::default(); MAX_VOICES];
        for g in &mut self.grains {
            g.active = false;
        }
        self.voice_grains = [0u128; MAX_VOICES];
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
                assert!(e.voice_grains[1] != 0, "deferred note during swap failed to spawn immediately");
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
}

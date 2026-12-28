//! Sampler engine: plays a [`SampleData`] pitched by the note relative to a root note, from a start
//! point, with an optional forward loop (equal-power crossfade at the seam) or ping-pong loop.
//! Cubic Hermite (Normal/High) or linear (Eco) interpolation, f64 read position.
//!
//! Not band-limited: playing far above the root aliases like most samplers (sample mipmaps are a
//! later option). Not an FM/PM carrier (it has no phase); its output can modulate other oscs.

use std::sync::Arc;

use schachtel_dsp::interp::{hermite, linear, InterpMode};
use schachtel_dsp::pan::pan_gains;
use schachtel_dsp::sample::{SampleData, MIP_LEVELS};
use schachtel_dsp::{CONTROL_BLOCK, MAX_VOICES};

use crate::engine::{Engine, ModFrame};

/// How a voice continues at the loop end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoopMode {
    /// Play to the end of the sample, then fall silent.
    #[default]
    Off,
    /// Jump back to the loop start (crossfaded).
    Forward,
    /// Bounce between loop start and end.
    PingPong,
    /// Play forward to the loop end, turn, then loop backwards: at the loop start jump to the loop
    /// end (crossfaded with the audio after the loop end) and keep going backwards.
    Reverse,
}

/// Per-slot playback settings (control rate; changes apply from the next block).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampleSettings {
    /// MIDI note at which the sample plays at its original pitch (fractional = cents).
    pub root: f32,
    /// Start point, 0..1 of the sample length.
    pub start: f32,
    /// Loop behaviour.
    pub loop_mode: LoopMode,
    /// Loop start, 0..1 of the sample length.
    pub loop_start: f32,
    /// Loop end, 0..1 of the sample length (kept at least [`MIN_LOOP`] frames after the start).
    pub loop_end: f32,
    /// Loop seam crossfade, 0..0.5 of the loop length (limited by the audio before the loop,
    /// or after it in [`LoopMode::Reverse`]).
    pub crossfade: f32,
    /// Sample end, 0..1 of the sample length: playback without a loop stops here and loops stay
    /// before it.
    pub end: f32,
    /// Loop-start modulation moves the loop end with it, keeping the loop length.
    pub link: bool,
    /// Loop start and end are fractions of the span from `start` to `end` (moving the start point
    /// moves the loop), not of the whole sample.
    pub relative: bool,
    /// Tailed: the loop is the second half of the sample (up to the end marker), played forward;
    /// the loop points are ignored and `loop_mode` should be [`LoopMode::Forward`].
    pub tailed: bool,
    /// A released note leaves its loop and plays on to the sample end.
    pub exit_release: bool,
    /// Random start per note: up to this fraction (0..1) of the sample length is added to
    /// `start` (wrapping), from the note's seed. 0 for the osc slots.
    pub start_rand: f32,
}

impl Default for SampleSettings {
    fn default() -> Self {
        Self {
            root: 60.0,
            start: 0.0,
            loop_mode: LoopMode::Off,
            loop_start: 0.0,
            loop_end: 1.0,
            crossfade: 0.0,
            end: 1.0,
            link: false,
            relative: false,
            tailed: false,
            exit_release: false,
            start_rand: 0.0,
        }
    }
}

/// One key/velocity zone of a [`SampleMap`].
#[derive(Clone, Debug)]
pub struct Zone {
    /// The audio.
    pub sample: Arc<SampleData>,
    /// MIDI note at which the sample plays at its pitch while the slot root is 60 (the slot
    /// root shifts every zone: effective root = slot root + zone root − 60).
    pub root: f32,
    /// Lowest and highest key played by this zone (inclusive, 0..127).
    pub keys: [u8; 2],
    /// Lowest and highest note-on velocity (inclusive, 0..127).
    pub vels: [u8; 2],
    /// Fine tune in cents (+ = higher).
    pub tune: f32,
    /// Linear gain.
    pub gain: f32,
}

impl Zone {
    /// The whole keyboard and velocity range, root 60, no tune, unity gain.
    pub fn full(sample: Arc<SampleData>) -> Self {
        Self { sample, root: 60.0, keys: [0, 127], vels: [0, 127], tune: 0.0, gain: 1.0 }
    }

    fn holds_key(&self, k: u8) -> bool {
        self.keys[0].min(self.keys[1]) <= k && k <= self.keys[0].max(self.keys[1])
    }

    fn holds_vel(&self, v: u8) -> bool {
        self.vels[0].min(self.vels[1]) <= v && v <= self.vels[0].max(self.vels[1])
    }

    /// Distance from `k` to the key range (0 inside).
    fn key_dist(&self, k: u8) -> u8 {
        let (lo, hi) = (self.keys[0].min(self.keys[1]), self.keys[0].max(self.keys[1]));
        lo.saturating_sub(k).max(k.saturating_sub(hi))
    }

    fn vel_dist(&self, v: u8) -> u8 {
        let (lo, hi) = (self.vels[0].min(self.vels[1]), self.vels[0].max(self.vels[1]));
        lo.saturating_sub(v).max(v.saturating_sub(hi))
    }
}

/// What a sampler slot plays: one or more zones (never empty). Built off the audio thread,
/// shared read-only.
#[derive(Clone, Debug)]
pub struct SampleMap {
    zones: Vec<Zone>,
}

impl SampleMap {
    /// From zones; an empty list gives one silent full-range zone.
    pub fn new(mut zones: Vec<Zone>) -> Self {
        if zones.is_empty() {
            return Self::single(Arc::new(SampleData::silent()));
        }
        zones.truncate(u16::MAX as usize);
        Self { zones }
    }

    /// One sample over the whole keyboard (plays at the slot root).
    pub fn single(sample: Arc<SampleData>) -> Self {
        Self { zones: vec![Zone::full(sample)] }
    }

    /// The zones (at least one).
    pub fn zones(&self) -> &[Zone] {
        &self.zones
    }

    /// Zone `i`, clamped to the last one.
    #[inline]
    pub fn zone(&self, i: usize) -> &Zone {
        &self.zones[i.min(self.zones.len() - 1)]
    }

    /// Zone for a note: the first holding key and velocity; otherwise the nearest by key among
    /// those holding the velocity, then the nearest by key and velocity (gaps never go silent).
    pub fn pick(&self, key: u8, vel: u8) -> usize {
        if let Some(i) = self.zones.iter().position(|z| z.holds_key(key) && z.holds_vel(vel)) {
            return i;
        }
        let near = |only_vel: bool| {
            self.zones
                .iter()
                .enumerate()
                .filter(|(_, z)| !only_vel || z.holds_vel(vel))
                .min_by_key(|(_, z)| (z.key_dist(key), z.vel_dist(vel)))
                .map(|(i, _)| i)
        };
        near(true).or_else(|| near(false)).unwrap_or(0)
    }
}

/// Shortest loop in frames (shorter loops would buzz at audio rate and make the crossfade moot).
pub const MIN_LOOP: f64 = 16.0;
/// Frames faded out at the end of an unlooped sample (no click if it doesn't end at zero).
const END_FADE: f64 = 64.0;

/// Fastest playback in frames per output sample (a 192 kHz sample at 48 kHz, 6 octaves up).
const MAX_INC: f64 = 256.0;
/// Increment (frames per output sample) above which the sampler reads a lower-rate mip level.
const MIP_START_INC: f64 = 1.5;
/// A level change needs `inc_max` this far (ratio) past the boundary, so vibrato around one
/// boundary does not flip the level every block.
const MIP_HYSTERESIS: f64 = 1.08;

/// Mip level for the block's fastest increment: the smallest L with `inc / 2^L <= 1.5`, kept at
/// `prev` (the level of the last block, `None` for a note's first block) unless `inc_max` is
/// [`MIP_HYSTERESIS`] past the boundary in either direction. Never above `avail`.
fn choose_level(inc_max: f64, prev: Option<usize>, avail: usize) -> usize {
    let raw = if inc_max > MIP_START_INC { ((inc_max / MIP_START_INC).log2().ceil() as usize).min(avail) } else { 0 };
    match prev {
        None => raw,
        Some(p) if raw > p => {
            if inc_max >= MIP_START_INC * (1u64 << p) as f64 * MIP_HYSTERESIS {
                raw
            } else {
                p
            }
        }
        Some(p) if raw < p => {
            if inc_max * MIP_HYSTERESIS <= MIP_START_INC * (1u64 << (p - 1)) as f64 {
                raw
            } else {
                p
            }
        }
        Some(p) => p,
    }
}

/// Loop/region geometry in frames, derived once per block from the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Region {
    start: f64,
    end: f64,
    mode: LoopMode,
    ls: f64,
    le: f64,
    xf: f64,
}

impl Region {
    /// Region for `len` frames; `shift` is a loop-start offset (0..1 of the length, from the mod
    /// matrix) that also moves the loop end when the settings link them.
    fn new(s: &SampleSettings, len: usize, shift: f32) -> Self {
        let len_f = len as f64;
        let frac = |x: f32| (x.clamp(0.0, 1.0) as f64) * len_f;
        let end = frac(s.end).max(1.0).min(len_f);
        let mut mode = s.loop_mode;
        let (mut ls0, mut le0) = (s.loop_start, s.loop_end);
        if shift != 0.0 {
            // In range first, so the link bounds below always satisfy min <= max.
            (ls0, le0) = (ls0.clamp(0.0, 1.0), le0.clamp(0.0, 1.0));
            if s.link {
                let d = shift.clamp(-ls0.min(le0), 1.0 - ls0.max(le0));
                ls0 += d;
                le0 += d;
            } else {
                ls0 = (ls0 + shift).clamp(0.0, 1.0);
            }
        }
        if s.tailed {
            (ls0, le0) = (0.5, 1.0);
        }
        if s.relative {
            let st = s.start.clamp(0.0, 1.0);
            let span = (s.end.clamp(0.0, 1.0) - st).max(0.0);
            (ls0, le0) = (st + ls0.clamp(0.0, 1.0) * span, st + le0.clamp(0.0, 1.0) * span);
        }
        // Points given in the wrong order mean the same loop.
        let (a, b) = if ls0 <= le0 { (ls0, le0) } else { (le0, ls0) };
        let mut ls = frac(a).min(end - MIN_LOOP).max(0.0);
        let mut le = frac(b).max(ls + MIN_LOOP).min(end);
        // Hermite reads two frames ahead, so keep any loop end two frames inside the sample
        // (avoids interpolating into the trailing zero guards on turns or short crossfades).
        if mode != LoopMode::Off {
            le = le.min(end - 2.0);
            ls = ls.min(le - MIN_LOOP).max(0.0);
        }
        let xf = match mode {
            LoopMode::Forward => (s.crossfade.clamp(0.0, 0.5) as f64 * (le - ls)).min(ls).floor(),
            // Hermite reads two frames past the partner position after the loop end.
            LoopMode::Reverse => {
                (s.crossfade.clamp(0.0, 0.5) as f64 * (le - ls)).min(len_f - 2.0 - le).max(0.0).floor()
            }
            _ => 0.0,
        };
        if le - ls < MIN_LOOP {
            mode = LoopMode::Off; // sample shorter than a loop
        }
        let mut start = frac(s.start).min(end - 1.0).max(0.0);
        if mode != LoopMode::Off && start >= le {
            start = ls;
        }
        Self { start, end, mode, ls, le, xf }
    }
}

/// One voice's playback state (copyable, for render-twice-and-crossfade).
#[derive(Clone, Copy, Debug, Default)]
pub struct SamplerVoice {
    /// Read position in sample frames.
    pos: f64,
    /// Ping-pong / reverse-loop direction: true = backwards.
    back: bool,
    /// Still producing sound.
    active: bool,
    /// Started while a sample swap fades out: begins on the new sample when the swap completes.
    deferred: bool,
    /// Samples of the swap fade-out this voice has rendered.
    faded: u32,
    /// The loop region this voice plays (settings changes reach it at once, or after a duck).
    region: Region,
    /// Duck for a region change that moves the read position: samples left of the fade-out
    /// (then the jump), and of the fade-in after it.
    duck_out: u32,
    duck_in: u32,
    /// Mip level rendered last block plus one (0 = none yet, so a new note never crossfades).
    prev_level: u8,
    /// Zone of the map this voice plays, picked at note-on from `note` and `vel` (kept so a
    /// deferred voice can pick again on the new map).
    zone: u16,
    note: u8,
    vel: u8,
    /// Note seed (random start), kept for a deferred voice.
    seed: u32,
    /// The note was released (for `exit_release`).
    released: bool,
}

/// Length of each half of a region-change duck, in rendered samples (~1.3 ms at 48 kHz; half
/// that on a 2× oversampled voice, like the swap fade).
const DUCK: u32 = 64;
/// How far into a new crossfade (fraction of its length) a voice may take it without a duck.
const XF_ENTRY: f64 = 0.05;

/// Frames a voice at `p` (moving backwards when `back`) is into the loop-seam crossfade of
/// `r`, or `None` outside it. Forward: `[le − xf, le)`; reverse, moving back: `[ls, ls + xf]`.
fn xf_depth(r: &Region, p: f64, back: bool) -> Option<f64> {
    if r.xf <= 0.0 {
        return None;
    }
    match r.mode {
        LoopMode::Forward if p >= r.le - r.xf => Some(p - (r.le - r.xf)),
        LoopMode::Reverse if back && p <= r.ls + r.xf => Some(r.ls + r.xf - p),
        _ => None,
    }
}

/// In the loop-seam crossfade zone of `r` at position `p`.
fn in_xf(r: &Region, p: f64, back: bool) -> bool {
    xf_depth(r, p, back).is_some()
}

/// Brings a playing voice back into the region after the loop points or mode changed under it,
/// so the per-sample loop logic only ever sees positions it can handle.
fn fit(v: &mut SamplerVoice, r: &Region) {
    if !matches!(r.mode, LoopMode::PingPong | LoopMode::Reverse) {
        v.back = false;
    }
    match r.mode {
        LoopMode::Off => {}
        LoopMode::Forward => {
            if v.pos >= r.le {
                v.pos = r.ls + (v.pos - r.le) % (r.le - r.ls);
            }
        }
        LoopMode::PingPong => {
            if v.pos >= r.le {
                v.pos = r.le;
                v.back = true;
            } else if v.back && v.pos < r.ls {
                v.pos = r.ls;
                v.back = false;
            }
        }
        LoopMode::Reverse => {
            if !v.back && v.pos >= r.le {
                v.pos = r.le;
                v.back = true;
            } else if v.back && v.pos > r.le {
                v.pos = r.le;
            } else if v.back && v.pos < r.ls {
                v.pos = r.le - (r.ls - v.pos) % (r.le - r.ls);
            }
        }
    }
}

/// Quarter sine for t in 0..1 (equal-power crossfade gains), max error ~1e-4, no `sin` per sample.
#[inline(always)]
fn qsin(t: f32) -> f32 {
    let t2 = t * t;
    t * (std::f32::consts::FRAC_PI_2 + t2 * (-0.645_964_1 + t2 * (0.079_692_6 - 0.004_681_8 * t2)))
}

#[inline(always)]
fn read<const HERMITE: bool>(buf: &[f32], p: f64) -> f32 {
    let i = p as usize;
    let t = (p - i as f64) as f32;
    let w = &buf[i..i + 4];
    if HERMITE {
        hermite(w[0], w[1], w[2], w[3], t)
    } else {
        linear(w[1], w[2], t)
    }
}

/// Sampler for one osc slot (all voices).
pub struct SamplerEngine {
    map: Arc<SampleMap>,
    /// Map waiting to replace `map` once the sounding voices have faded out.
    next: Option<Arc<SampleMap>>,
    /// Samples left of that fade, and its full length (~2 ms).
    swap_left: u32,
    swap_len: u32,
    settings: SampleSettings,
    sample_rate: f32,
    /// Highest mip level the engine may read (tests lower it to compare with no band-limiting).
    level_cap: usize,
    voices: [SamplerVoice; MAX_VOICES],
    /// Per-voice loop-start offset from the mod matrix, 0..1 of the sample length (±).
    loop_shift: [f32; MAX_VOICES],
}

/// A voice starting `note` at `vel` on `map`, with loop-start offset `shift` and note `seed`.
fn start(map: &SampleMap, s: &SampleSettings, note: u8, vel: u8, shift: f32, seed: u32) -> SamplerVoice {
    let zone = map.pick(note, vel);
    let len = map.zone(zone).sample.len();
    let r = Region::new(s, len, shift);
    let pos = if s.start_rand > 0.0 {
        // The region keeps the set start (so it still matches the settings); only the read
        // position moves, placed by the same rules (before the end, inside an active loop).
        let u = (mix32(seed) >> 8) as f32 / (1u32 << 24) as f32;
        let st = (s.start + s.start_rand.min(1.0) * u).fract();
        Region::new(&SampleSettings { start: st, ..*s }, len, shift).start
    } else {
        r.start
    };
    SamplerVoice { pos, active: true, region: r, zone: zone as u16, note, vel, seed, ..SamplerVoice::default() }
}

/// 32-bit integer hash (lowbias32), for the random start.
fn mix32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

impl SamplerEngine {
    /// New engine playing `map`.
    pub fn new(map: Arc<SampleMap>) -> Self {
        Self {
            map,
            next: None,
            swap_left: 0,
            swap_len: 96,
            settings: SampleSettings::default(),
            sample_rate: 48_000.0,
            level_cap: MIP_LEVELS,
            voices: [SamplerVoice::default(); MAX_VOICES],
            loop_shift: [0.0; MAX_VOICES],
        }
    }

    /// New engine playing one sample over the whole keyboard.
    pub fn with_sample(sample: Arc<SampleData>) -> Self {
        Self::new(Arc::new(SampleMap::single(sample)))
    }

    /// Current map.
    pub fn map(&self) -> &Arc<SampleMap> {
        &self.map
    }

    /// Swap in a new map at once; returns the old one. Sounding voices stop (a click), a waiting
    /// swap is dropped here: not for the audio thread, use [`begin_swap`](Self::begin_swap) there.
    pub fn swap_map(&mut self, map: Arc<SampleMap>) -> Arc<SampleMap> {
        for v in &mut self.voices {
            v.active = false;
            v.deferred = false;
        }
        self.swap_left = 0;
        self.next = None;
        std::mem::replace(&mut self.map, map)
    }

    /// Replace the map without a click: sounding voices fade out over ~2 ms first, notes
    /// started meanwhile begin on the new map when it is in. Returns a map to drop off the
    /// audio thread right away: the old one if nothing was sounding, or a map that was still
    /// waiting and got overtaken. Real-time safe.
    pub fn begin_swap(&mut self, map: Arc<SampleMap>) -> Option<Arc<SampleMap>> {
        if let Some(waiting) = self.next.as_mut() {
            return Some(std::mem::replace(waiting, map));
        }
        if !self.voices.iter().any(|v| v.active || v.deferred) {
            return Some(std::mem::replace(&mut self.map, map));
        }
        self.next = Some(map);
        self.swap_left = self.swap_len;
        for v in &mut self.voices {
            v.faded = 0;
        }
        None
    }

    /// Advance a pending swap by one control block of `n` samples (call once per block, after
    /// rendering the voices). When the fade is done and `can_retire` (the caller has room to hand
    /// the old map off the audio thread) the new map goes in and the old one is returned.
    pub fn advance_swap(&mut self, n: usize, can_retire: bool) -> Option<Arc<SampleMap>> {
        let next = self.next.as_ref()?;
        self.swap_left = self.swap_left.saturating_sub(n as u32);
        if self.swap_left > 0 || !can_retire {
            return None;
        }
        for (v, &shift) in self.voices.iter_mut().zip(&self.loop_shift) {
            *v = if v.deferred {
                let mut s = start(next, &self.settings, v.note, v.vel, shift, v.seed);
                s.duck_in = DUCK;
                s
            } else {
                SamplerVoice::default()
            };
        }
        let next = self.next.take()?;
        Some(std::mem::replace(&mut self.map, next))
    }

    /// A swap is fading out.
    pub fn swapping(&self) -> bool {
        self.next.is_some()
    }

    /// Playback settings for the following blocks.
    pub fn set_settings(&mut self, s: SampleSettings) {
        self.settings = s;
    }

    /// Loop-start offset of `voice` from the mod matrix (0..1 of the sample length, ±); applies
    /// from the next block.
    pub fn set_voice_loop_shift(&mut self, voice: usize, shift: f32) {
        if let Some(s) = self.loop_shift.get_mut(voice) {
            *s = shift;
        }
    }

    /// Current settings.
    pub fn settings(&self) -> &SampleSettings {
        &self.settings
    }

    /// Snapshot of `voice`.
    pub fn voice_state(&self, voice: usize) -> SamplerVoice {
        self.voices.get(voice).copied().unwrap_or_default()
    }

    /// Restore a [`voice_state`](Self::voice_state) snapshot.
    pub fn set_voice_state(&mut self, voice: usize, st: SamplerVoice) {
        if let Some(v) = self.voices.get_mut(voice) {
            *v = st;
        }
    }

    /// Limit the mip levels read (0 = none): test hook for comparing against plain playback.
    #[cfg(test)]
    fn set_level_cap(&mut self, cap: usize) {
        self.level_cap = cap;
    }

    /// Whether `voice` still produces sound (false after an unlooped sample ran out).
    pub fn is_active(&self, voice: usize) -> bool {
        self.voices.get(voice).is_some_and(|v| v.active || v.deferred)
    }

    /// Silence `voice` immediately (called when its amp envelope finished or it switched away
    /// from the sampler, so a sample swap doesn't wait on an already-idle voice).
    pub fn stop_voice(&mut self, voice: usize) {
        if let Some(v) = self.voices.get_mut(voice) {
            v.active = false;
            v.deferred = false;
        }
    }

    /// Render one block of `v`. Stretches that can't reach an edge of the region (crossfade
    /// start, loop end or start, end fade) run branch-free; only the sample at an edge takes the
    /// full per-sample path. Bit-identical to the plain per-sample loop (see the test).
    #[allow(clippy::too_many_arguments)]
    fn render<const HERMITE: bool, const STEREO: bool>(
        sample: &SampleData,
        level: usize,
        r: &Region,
        v: &mut SamplerVoice,
        inc0: f64,
        dinc: f64,
        sl: &mut [f32],
        sr: &mut [f32],
    ) {
        // Mip level `level`: frames are 2^level apart, so reads scale the level-0 position.
        let (bl, br) = (sample.guarded_level(0, level), sample.guarded_level(1, level));
        let sc = 1.0 / (1u32 << level.min(sample.mip_levels())) as f64;
        let n = sl.len().min(sr.len());
        let mut inc = inc0;
        let inc_max = inc0.max(inc0 + dinc * n as f64);
        // The end fade lasts at least END_FADE output samples, however fast the sample plays.
        let fade_len = END_FADE * inc_max.max(1.0);
        let fade_from = r.end - fade_len;
        let xf_from = r.le - r.xf;
        // Reverse loop: its crossfade runs backwards from here down to the loop start.
        let xr_to = r.ls + r.xf;
        let mut i = 0;
        while i < n {
            if !v.active {
                sl[i..n].fill(0.0);
                sr[i..n].fill(0.0);
                return;
            }
            let p = v.pos;
            let in_xf = r.mode == LoopMode::Forward && r.xf > 0.0 && p >= xf_from;
            let in_rxf = r.mode == LoopMode::Reverse && v.back && r.xf > 0.0 && p <= xr_to;
            // Distance to the next edge in the direction of travel.
            let room = match r.mode {
                LoopMode::Off => fade_from - p,
                LoopMode::Forward if in_xf || r.xf <= 0.0 => r.le - p,
                LoopMode::Forward => xf_from - p,
                LoopMode::PingPong if v.back => p - r.ls,
                LoopMode::PingPong => r.le - p,
                LoopMode::Reverse if v.back && (in_rxf || r.xf <= 0.0) => p - r.ls,
                LoopMode::Reverse if v.back => p - xr_to,
                LoopMode::Reverse => r.le - p,
            };
            // Steps that stay strictly inside: every step is at most inc_max long.
            let k = if inc_max > 0.0 && room > inc_max {
                (((room / inc_max) as usize).saturating_sub(1)).min(n - i)
            } else if inc_max <= 0.0 && room > 0.0 {
                n - i
            } else {
                0
            };
            if k > 0 {
                let (sl, sr) = (&mut sl[i..i + k], &mut sr[i..i + k]);
                let mut p = p;
                if in_xf {
                    let shift = r.le - r.ls;
                    for (ol, or) in sl.iter_mut().zip(sr.iter_mut()) {
                        let t = (((p - xf_from) / r.xf) as f32).clamp(0.0, 1.0);
                        let (ga, gb) = (qsin(1.0 - t), qsin(t));
                        let q = p - shift;
                        let (l, l2) = (read::<HERMITE>(bl, p * sc), read::<HERMITE>(bl, q * sc));
                        *ol = l * ga + l2 * gb;
                        *or = if STEREO {
                            read::<HERMITE>(br, p * sc) * ga + read::<HERMITE>(br, q * sc) * gb
                        } else {
                            *ol
                        };
                        p += inc;
                        inc += dinc;
                    }
                } else if in_rxf {
                    // Mirror of the forward crossfade: towards the loop start, fade into the audio
                    // after the loop end, which continues seamlessly at the loop end after the jump.
                    let shift = r.le - r.ls;
                    for (ol, or) in sl.iter_mut().zip(sr.iter_mut()) {
                        let t = (((xr_to - p) / r.xf) as f32).clamp(0.0, 1.0);
                        let (ga, gb) = (qsin(1.0 - t), qsin(t));
                        let q = p + shift;
                        let (l, l2) = (read::<HERMITE>(bl, p * sc), read::<HERMITE>(bl, q * sc));
                        *ol = l * ga + l2 * gb;
                        *or = if STEREO {
                            read::<HERMITE>(br, p * sc) * ga + read::<HERMITE>(br, q * sc) * gb
                        } else {
                            *ol
                        };
                        p -= inc;
                        inc += dinc;
                    }
                } else if v.back {
                    for (ol, or) in sl.iter_mut().zip(sr.iter_mut()) {
                        *ol = read::<HERMITE>(bl, p * sc);
                        *or = if STEREO { read::<HERMITE>(br, p * sc) } else { *ol };
                        p -= inc;
                        inc += dinc;
                    }
                } else {
                    for (ol, or) in sl.iter_mut().zip(sr.iter_mut()) {
                        *ol = read::<HERMITE>(bl, p * sc);
                        *or = if STEREO { read::<HERMITE>(br, p * sc) } else { *ol };
                        p += inc;
                        inc += dinc;
                    }
                }
                v.pos = p.clamp(0.0, r.end);
                i += k;
                continue;
            }
            // At an edge: one sample with the full logic.
            let mut l = read::<HERMITE>(bl, p * sc);
            let mut rr = if STEREO { read::<HERMITE>(br, p * sc) } else { l };
            match r.mode {
                LoopMode::Forward if in_xf => {
                    // Equal-power crossfade from the loop tail into the audio before the loop start,
                    // which continues seamlessly at the loop start after the jump.
                    let t = (((p - xf_from) / r.xf) as f32).clamp(0.0, 1.0);
                    let (ga, gb) = (qsin(1.0 - t), qsin(t));
                    let q = p - (r.le - r.ls);
                    let l2 = read::<HERMITE>(bl, q * sc);
                    let r2 = if STEREO { read::<HERMITE>(br, q * sc) } else { l2 };
                    l = l * ga + l2 * gb;
                    rr = rr * ga + r2 * gb;
                }
                LoopMode::Reverse if in_rxf => {
                    let t = (((xr_to - p) / r.xf) as f32).clamp(0.0, 1.0);
                    let (ga, gb) = (qsin(1.0 - t), qsin(t));
                    let q = p + (r.le - r.ls);
                    let l2 = read::<HERMITE>(bl, q * sc);
                    let r2 = if STEREO { read::<HERMITE>(br, q * sc) } else { l2 };
                    l = l * ga + l2 * gb;
                    rr = rr * ga + r2 * gb;
                }
                LoopMode::Off if p >= fade_from => {
                    let g = (((r.end - p) / fade_len) as f32).clamp(0.0, 1.0);
                    l *= g;
                    rr *= g;
                }
                _ => {}
            }
            sl[i] = l;
            sr[i] = rr;
            let mut np = if v.back { p - inc } else { p + inc };
            inc += dinc;
            match r.mode {
                LoopMode::Off => {
                    if np >= r.end {
                        v.active = false;
                    }
                }
                LoopMode::Forward => {
                    if np >= r.le {
                        np -= r.le - r.ls;
                        if np >= r.le {
                            np = r.ls; // increment longer than the loop
                        }
                    }
                }
                LoopMode::PingPong => {
                    if !v.back && np >= r.le {
                        np = (2.0 * r.le - np).max(r.ls);
                        v.back = true;
                    } else if v.back && np <= r.ls {
                        np = (2.0 * r.ls - np).clamp(r.ls, r.le);
                        v.back = false;
                    }
                }
                LoopMode::Reverse => {
                    if !v.back && np >= r.le {
                        np = (2.0 * r.le - np).max(r.ls);
                        v.back = true;
                    } else if v.back && np <= r.ls {
                        np += r.le - r.ls;
                        if np <= r.ls {
                            np = r.le; // increment longer than the loop
                        }
                    }
                }
            }
            v.pos = np.clamp(0.0, r.end);
            i += 1;
        }
    }

    /// [`Self::render`] with the const generics picked from `interp` and `stereo`; `inc` is
    /// (start increment, increment step per sample).
    #[allow(clippy::too_many_arguments)]
    fn render_any(
        sample: &SampleData,
        level: usize,
        interp: InterpMode,
        stereo: bool,
        r: &Region,
        v: &mut SamplerVoice,
        inc: (f64, f64),
        sl: &mut [f32],
        sr: &mut [f32],
    ) {
        let (i0, di) = inc;
        match (interp, stereo) {
            (InterpMode::Hermite, false) => Self::render::<true, false>(sample, level, r, v, i0, di, sl, sr),
            (InterpMode::Hermite, true) => Self::render::<true, true>(sample, level, r, v, i0, di, sl, sr),
            (InterpMode::Linear, false) => Self::render::<false, false>(sample, level, r, v, i0, di, sl, sr),
            (InterpMode::Linear, true) => Self::render::<false, true>(sample, level, r, v, i0, di, sl, sr),
        }
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn render_reference<const HERMITE: bool, const STEREO: bool>(
        sample: &SampleData,
        level: usize,
        r: &Region,
        v: &mut SamplerVoice,
        inc0: f64,
        dinc: f64,
        sl: &mut [f32],
        sr: &mut [f32],
    ) {
        // Mip level `level`: frames are 2^level apart, so reads scale the level-0 position.
        let (bl, br) = (sample.guarded_level(0, level), sample.guarded_level(1, level));
        let sc = 1.0 / (1u32 << level.min(sample.mip_levels())) as f64;
        let mut inc = inc0;
        // The end fade lasts at least END_FADE output samples, however fast the sample plays.
        let fade_len = END_FADE * inc0.max(inc0 + dinc * sl.len() as f64).max(1.0);
        let fade_from = r.end - fade_len;
        for (ol, or) in sl.iter_mut().zip(sr.iter_mut()) {
            if !v.active {
                *ol = 0.0;
                *or = 0.0;
                continue;
            }
            let p = v.pos;
            let mut l = read::<HERMITE>(bl, p * sc);
            let mut rr = if STEREO { read::<HERMITE>(br, p * sc) } else { l };
            match r.mode {
                LoopMode::Forward if r.xf > 0.0 && p >= r.le - r.xf => {
                    // Equal-power crossfade from the loop tail into the audio before the loop start,
                    // which continues seamlessly at the loop start after the jump.
                    let t = (((p - (r.le - r.xf)) / r.xf) as f32).clamp(0.0, 1.0);
                    let (ga, gb) = (qsin(1.0 - t), qsin(t));
                    let q = p - (r.le - r.ls);
                    let l2 = read::<HERMITE>(bl, q * sc);
                    let r2 = if STEREO { read::<HERMITE>(br, q * sc) } else { l2 };
                    l = l * ga + l2 * gb;
                    rr = rr * ga + r2 * gb;
                }
                LoopMode::Reverse if v.back && r.xf > 0.0 && p <= r.ls + r.xf => {
                    let t = (((r.ls + r.xf - p) / r.xf) as f32).clamp(0.0, 1.0);
                    let (ga, gb) = (qsin(1.0 - t), qsin(t));
                    let q = p + (r.le - r.ls);
                    let l2 = read::<HERMITE>(bl, q * sc);
                    let r2 = if STEREO { read::<HERMITE>(br, q * sc) } else { l2 };
                    l = l * ga + l2 * gb;
                    rr = rr * ga + r2 * gb;
                }
                LoopMode::Off if p >= fade_from => {
                    let g = (((r.end - p) / fade_len) as f32).clamp(0.0, 1.0);
                    l *= g;
                    rr *= g;
                }
                _ => {}
            }
            *ol = l;
            *or = rr;
            // Advance and handle the region edges.
            let mut np = if v.back { p - inc } else { p + inc };
            inc += dinc;
            match r.mode {
                LoopMode::Off => {
                    if np >= r.end {
                        v.active = false;
                    }
                }
                LoopMode::Forward => {
                    if np >= r.le {
                        np -= r.le - r.ls;
                        if np >= r.le {
                            np = r.ls; // increment longer than the loop
                        }
                    }
                }
                LoopMode::PingPong => {
                    if !v.back && np >= r.le {
                        np = (2.0 * r.le - np).max(r.ls);
                        v.back = true;
                    } else if v.back && np <= r.ls {
                        np = (2.0 * r.ls - np).clamp(r.ls, r.le);
                        v.back = false;
                    }
                }
                LoopMode::Reverse => {
                    if !v.back && np >= r.le {
                        np = (2.0 * r.le - np).max(r.ls);
                        v.back = true;
                    } else if v.back && np <= r.ls {
                        np += r.le - r.ls;
                        if np <= r.ls {
                            np = r.le; // increment longer than the loop
                        }
                    }
                }
            }
            v.pos = np.clamp(0.0, r.end);
        }
    }
}

impl Engine for SamplerEngine {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate.max(1.0);
        self.swap_len = ((0.002 * self.sample_rate) as u32).max(1);
    }

    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32) {
        let vel = (velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
        let swapping = self.next.is_some();
        let next_voice = if swapping {
            SamplerVoice { deferred: true, note, vel, seed, ..SamplerVoice::default() }
        } else {
            start(&self.map, &self.settings, note, vel, self.loop_shift.get(voice).copied().unwrap_or(0.0), seed)
        };
        if let Some(v) = self.voices.get_mut(voice) {
            *v = next_voice;
        }
    }

    fn note_off(&mut self, voice: usize) {
        if let Some(v) = self.voices.get_mut(voice) {
            v.released = true;
        }
    }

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
        let mut sl = [0.0f32; CONTROL_BLOCK];
        let mut sr = [0.0f32; CONTROL_BLOCK];
        let Some((zone_gain, stereo)) = self.render_block(voice, mf, &mut sl[..n], &mut sr[..n]) else {
            if let Some(m) = mono {
                let k = n.min(m.len());
                m[..k].fill(0.0);
            }
            return;
        };
        let (sl, sr) = (&sl[..n], &sr[..n]);
        if let Some(m) = mono {
            for ((m, l), r) in m.iter_mut().zip(sl.iter()).zip(sr.iter()) {
                *m = 0.5 * (l + r) * zone_gain;
            }
        }
        // Level ramp and pan. A stereo sample keeps its image: pan acts as a balance that leaves
        // the centre at unity; a mono sample is panned equal-power like the other sources.
        let (gl, gr) = pan_gains(mf.pan);
        let (gl, gr) = if stereo { (gl * std::f32::consts::SQRT_2, gr * std::f32::consts::SQRT_2) } else { (gl, gr) };
        let (gl, gr) = if stereo { (gl.min(1.0), gr.min(1.0)) } else { (gl, gr) };
        let (l0, l1) = (mf.level[0] * zone_gain, mf.level[1] * zone_gain);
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
        self.voices = [SamplerVoice::default(); MAX_VOICES];
        self.swap_left = 0;
    }
}

impl SamplerEngine {
    /// Render the next block of `voice` (`sl.len()` ≤ `CONTROL_BLOCK` samples, `sl`/`sr` zeroed)
    /// with no level, pan or zone gain. Returns the zone gain (linear) and whether the sample is
    /// stereo (a mono sample is written to both channels), or `None` for a silent voice.
    fn render_block(&mut self, voice: usize, mf: &ModFrame, sl: &mut [f32], sr: &mut [f32]) -> Option<(f32, bool)> {
        let n = sl.len();
        let v = &mut self.voices[voice];
        if !v.active {
            return None;
        }
        let zone = self.map.zone(v.zone as usize);
        let sample = &*zone.sample;
        // Frames per output sample: note frequency over root frequency, times the rate ratio.
        // Control rate only (powf once per block).
        let root = self.settings.root as f64 + zone.root as f64 - 60.0 - zone.tune as f64 / 100.0;
        let root_hz = 440.0 * 2f64.powf((root - 69.0) / 12.0);
        let k = sample.rate() as f64 / self.sample_rate as f64 / root_hz;
        let inc0 = (mf.freq_hz[0].max(0.0) as f64 * k).min(MAX_INC);
        let inc1 = (mf.freq_hz[1].max(0.0) as f64 * k).min(MAX_INC);
        let dinc = (inc1 - inc0) / n as f64;
        let inc_max = inc0.max(inc1);
        // Loop settings changed: a voice takes the new region at once when that moves nothing it
        // is reading. If its read position would jump it ducks out over DUCK samples on the old
        // region, jumps, and fades back in. Inside either crossfade zone the change would alter
        // the crossfade mid-way: the voice keeps its region until it leaves the zone (within one
        // loop pass), so automating the crossfade or loop points never gates it.
        let target = if self.settings.exit_release && v.released {
            Region::new(
                &SampleSettings { loop_mode: LoopMode::Off, ..self.settings },
                sample.len(),
                self.loop_shift[voice],
            )
        } else {
            Region::new(&self.settings, sample.len(), self.loop_shift[voice])
        };
        if v.duck_out == 0 && v.region != target {
            let mut probe = *v;
            fit(&mut probe, &target);
            let jumps = probe.pos != v.pos || probe.back != v.back;
            // Entering the new crossfade part-way through would step its gains: fine only right
            // at its start (an automated crossfade grows a little per block).
            let deep_in_new = xf_depth(&target, v.pos, v.back).is_some_and(|d| d > XF_ENTRY * target.xf);
            // Toggling LoopMode::Off inside the end-fade window would step the end-fade gain.
            let in_end_fade = (v.region.mode == LoopMode::Off) != (target.mode == LoopMode::Off)
                && v.pos >= v.region.end - END_FADE * inc_max.max(1.0);
            // A loop that moved by less than one crossfade length (loop-start modulation, slow
            // automation) is taken after the seam too, even if its end now lies behind the voice:
            // the old seam crossfade is the smoother way round.
            let small_move = (target.le - v.region.le).abs() < v.region.xf
                && (target.ls - v.region.ls).abs() < v.region.xf
                && target.mode == v.region.mode;
            if in_xf(&v.region, v.pos, v.back) && (!jumps || small_move) {
                // Keep the old region until the voice leaves its crossfade (next loop pass).
            } else if jumps || deep_in_new || in_end_fade {
                // Fade out from the current level (a fade-in may still be running).
                v.duck_out = DUCK - v.duck_in.min(DUCK);
                v.duck_in = 0;
                if v.duck_out == 0 {
                    // Still silent: jump right away.
                    fit(v, &target);
                    v.region = target;
                    v.duck_in = DUCK;
                }
            } else {
                v.region = target;
            }
        }
        let r = v.region;
        let duck = (v.duck_out, v.duck_in);
        let stereo = sample.channels() == 2;
        // Mip level from the block's fastest increment: the smallest L with inc / 2^L <= 1.5, so
        // at or below ~1.5x (and everything at or below root) nothing changes, and above it the
        // level-scaled increment stays in (0.75, 1.5]. Control rate: one log2 per block.
        let avail = sample.mip_levels().min(self.level_cap);
        let prev_known = (v.prev_level != 0).then(|| (v.prev_level as usize - 1).min(avail));
        let level = choose_level(inc_max, prev_known, avail);
        let prev = prev_known.unwrap_or(level);
        v.prev_level = level as u8 + 1;
        if prev != level {
            // Level change (bend or glide across an octave): render the block from the old level
            // too, on a copy of the voice, and crossfade linearly into the new one.
            let mut old = *v;
            let (mut ol, mut or) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
            Self::render_any(sample, prev, mf.interp, stereo, &r, &mut old, (inc0, dinc), &mut ol[..n], &mut or[..n]);
            Self::render_any(sample, level, mf.interp, stereo, &r, v, (inc0, dinc), sl, sr);
            for (i, (l, r)) in sl.iter_mut().zip(sr.iter_mut()).enumerate() {
                let t = (i + 1) as f32 / n as f32;
                *l = ol[i] + (*l - ol[i]) * t;
                *r = or[i] + (*r - or[i]) * t;
            }
        } else {
            Self::render_any(sample, level, mf.interp, stereo, &r, v, (inc0, dinc), sl, sr);
        }
        if duck != (0, 0) {
            let d = DUCK as f32;
            for (i, (l, r)) in sl.iter_mut().zip(sr.iter_mut()).enumerate() {
                let i = i as u32;
                let g = if duck.0 > 0 {
                    (duck.0.saturating_sub(i + 1)) as f32 / d
                } else {
                    1.0 - (duck.1.saturating_sub(i + 1)) as f32 / d
                };
                *l *= g;
                *r *= g;
            }
            if duck.0 > 0 {
                v.duck_out = duck.0.saturating_sub(n as u32);
                if v.duck_out == 0 {
                    // Silent now: jump into the new region and fade back in.
                    fit(v, &target);
                    v.region = target;
                    v.duck_in = DUCK;
                }
            } else {
                v.duck_in = duck.1.saturating_sub(n as u32);
            }
        }
        if self.next.is_some() {
            // Swap pending: fade out over swap_len samples, anchored to swap_left so a slot
            // unmuted mid-swap still reaches zero before advance_swap clears it, and capped at
            // swap_len so a stalled garbage queue can never wrap.
            let elapsed = self.swap_len.saturating_sub(self.swap_left);
            let f0 = v.faded.max(elapsed);
            if f0 >= self.swap_len {
                sl.fill(0.0);
                sr.fill(0.0);
                v.faded = self.swap_len;
            } else {
                let len = self.swap_len as f32;
                for (i, (l, r)) in sl.iter_mut().zip(sr.iter_mut()).enumerate() {
                    let g = (1.0 - f0.saturating_add(i as u32 + 1) as f32 / len).max(0.0);
                    *l *= g;
                    *r *= g;
                }
                v.faded = f0.saturating_add(n as u32).min(self.swap_len);
            }
        }
        Some((zone.gain, stereo))
    }

    /// The next block of `voice` dry (no level or pan, zone gain applied) into `l`/`r`
    /// (overwritten, ≤ `CONTROL_BLOCK` samples): the noise source's sample player. A mono sample
    /// fills both channels; a silent voice gives zeros.
    pub fn render_dry(&mut self, voice: usize, mf: &ModFrame, l: &mut [f32], r: &mut [f32]) {
        let n = l.len().min(r.len()).min(CONTROL_BLOCK);
        l[..n].fill(0.0);
        r[..n].fill(0.0);
        if n == 0 || voice >= MAX_VOICES {
            return;
        }
        if let Some((g, _)) = self.render_block(voice, mf, &mut l[..n], &mut r[..n]) {
            if g != 1.0 {
                l[..n].iter_mut().chain(r[..n].iter_mut()).for_each(|x| *x *= g);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn mf(freq: f32) -> ModFrame {
        ModFrame {
            freq_hz: [freq; 2],
            level: [1.0; 2],
            pan: 0.0,
            position: [0.0; 2],
            unison: 1,
            detune_cents: 0.0,
            width: 0.0,
            interp: InterpMode::Hermite,
            fm_hz: 0.0,
        }
    }

    fn midi_hz(n: f32) -> f32 {
        440.0 * 2f32.powf((n - 69.0) / 12.0)
    }

    /// Sine at `hz` sampled at `rate` for `secs`.
    fn sine(hz: f32, rate: f32, secs: f32) -> Arc<SampleData> {
        let n = (rate * secs) as usize;
        let v: Vec<f32> = (0..n).map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / rate).sin()).collect();
        Arc::new(SampleData::from_channels(&[&v], rate).unwrap())
    }

    fn render(e: &mut SamplerEngine, freq: f32, frames: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames);
        let m = mf(freq);
        while out.len() < frames {
            let mut l = [0.0f32; CONTROL_BLOCK];
            let mut r = [0.0f32; CONTROL_BLOCK];
            e.process(0, [&mut l, &mut r], &m, None, None);
            out.extend(l.iter().zip(&r).map(|(a, b)| (a + b) * std::f32::consts::FRAC_1_SQRT_2));
        }
        out.truncate(frames);
        out
    }

    /// Frequency from upward zero crossings (linear interpolation between samples).
    fn measured_hz(x: &[f32], rate: f32) -> f32 {
        let mut first = None;
        let mut last = 0.0;
        let mut count = 0;
        for i in 1..x.len() {
            if x[i - 1] < 0.0 && x[i] >= 0.0 {
                let t = (i - 1) as f32 + x[i - 1] / (x[i - 1] - x[i]);
                if first.is_none() {
                    first = Some(t);
                } else {
                    count += 1;
                }
                last = t;
            }
        }
        count as f32 * rate / (last - first.unwrap())
    }

    fn cents(a: f32, b: f32) -> f32 {
        1200.0 * (a / b).log2()
    }

    /// The root note plays the sample at its pitch (also across sample rates); +12 = one octave.
    #[test]
    fn root_note_pitch_within_one_cent() {
        for rate in [44_100.0, 48_000.0, 96_000.0] {
            let mut e = SamplerEngine::with_sample(sine(261.625_58, rate, 2.0));
            e.prepare(SR, CONTROL_BLOCK);
            e.set_settings(SampleSettings { root: 60.0, ..Default::default() });
            e.note_on(0, 60, 1.0, 0);
            let y = render(&mut e, midi_hz(60.0), 24_000);
            assert!(cents(measured_hz(&y, SR), 261.625_58).abs() < 1.0, "rate {rate}");
            e.note_on(0, 72, 1.0, 0);
            let y = render(&mut e, midi_hz(72.0), 24_000);
            assert!(cents(measured_hz(&y, SR), 523.251_1).abs() < 1.0, "rate {rate} +12");
        }
    }

    /// An unlooped sample ends: fades over the last frames, then the voice is silent and inactive.
    #[test]
    fn unlooped_sample_ends_without_click() {
        let mut e = SamplerEngine::with_sample(Arc::new(SampleData::from_channels(&[&vec![0.5; 4_800]], SR).unwrap()));
        e.prepare(SR, CONTROL_BLOCK);
        e.note_on(0, 60, 1.0, 0);
        let y = render(&mut e, midi_hz(60.0), 6_000);
        assert!(!e.is_active(0));
        // Rounding in the increment may stretch the 4 800 frames by a fraction of a sample.
        assert!(y[4_802..].iter().all(|x| *x == 0.0));
        let max_step = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step < 0.02, "step {max_step}");
    }

    /// A forward loop over a non-integer number of sine cycles is seamless with a crossfade:
    /// no sample-to-sample jump larger than the sine's own slope.
    #[test]
    fn forward_loop_seam_is_continuous() {
        let hz = 440.0;
        let s = sine(hz, SR, 1.0);
        let len = s.len() as f32;
        let mut e = SamplerEngine::with_sample(s);
        e.prepare(SR, CONTROL_BLOCK);
        // Loop of 0.2537 s: not a whole number of cycles, so an uncrossfaded seam would jump.
        let settings = SampleSettings {
            root: 69.0,
            loop_mode: LoopMode::Forward,
            loop_start: 0.3,
            loop_end: 0.3 + 0.2537,
            crossfade: 0.1,
            ..Default::default()
        };
        e.set_settings(settings);
        e.note_on(0, 69, 1.0, 0);
        let y = render(&mut e, hz, 96_000); // 2 s: several passes through the loop
        let slope = 2.0 * std::f32::consts::PI * hz / SR * std::f32::consts::FRAC_1_SQRT_2 * 2.0f32.sqrt();
        let max_step = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step < slope * 1.15, "step {max_step} vs slope {slope}");
        assert!(e.is_active(0));
        // Without crossfade the same loop clicks (the test can tell).
        e.set_settings(SampleSettings { crossfade: 0.0, ..settings });
        e.note_on(0, 69, 1.0, 0);
        let y = render(&mut e, hz, 96_000);
        let max_step = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(max_step > slope * 2.0, "uncrossfaded loop should jump: {max_step}");
        let _ = len;
    }

    /// Ping-pong stays inside the loop, reverses direction and keeps sounding.
    #[test]
    fn ping_pong_stays_in_loop() {
        let ramp: Vec<f32> = (0..10_000).map(|i| i as f32 / 10_000.0).collect();
        let mut e = SamplerEngine::with_sample(Arc::new(SampleData::from_channels(&[&ramp], SR).unwrap()));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(SampleSettings {
            root: 60.0,
            loop_mode: LoopMode::PingPong,
            loop_start: 0.4,
            loop_end: 0.6,
            ..Default::default()
        });
        e.note_on(0, 72, 1.0, 0); // twice the speed: many bounces
        let y = render(&mut e, midi_hz(72.0), 48_000);
        let g = 1.0; // render() folds the equal-power pan back to the sample value
        let tail = &y[12_000..];
        let (lo, hi) = tail.iter().fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(*x / g), b.max(*x / g)));
        assert!(lo > 0.399 && hi < 0.601, "range {lo}..{hi}");
        assert!(hi - lo > 0.19, "covers the loop: {lo}..{hi}");
        let ups = tail.windows(2).filter(|w| w[1] > w[0]).count();
        let downs = tail.windows(2).filter(|w| w[1] < w[0]).count();
        assert!(ups > 1_000 && downs > 1_000);
    }

    /// Start point, stereo, NaN-free output and the mono modulator tap.
    #[test]
    fn start_point_stereo_and_mono_tap() {
        let l: Vec<f32> = vec![0.25; 1_000];
        let r: Vec<f32> = vec![-0.25; 1_000];
        let mut e = SamplerEngine::with_sample(Arc::new(SampleData::from_channels(&[&l, &r], SR).unwrap()));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(SampleSettings { start: 0.5, ..Default::default() });
        e.note_on(0, 60, 1.0, 0);
        let (mut ol, mut or, mut mono) = ([0.0f32; 32], [0.0f32; 32], [9.0f32; 32]);
        e.process(0, [&mut ol, &mut or], &mf(midi_hz(60.0)), None, Some(&mut mono));
        assert!(ol[0] > 0.24 && or[0] < -0.24, "stereo kept at centre: {} {}", ol[0], or[0]);
        assert!(mono.iter().all(|m| m.abs() < 1e-6), "L + R cancel in the mono tap");
        // 20 frames from the end: the voice runs out within the block.
        e.set_settings(SampleSettings { start: 0.98, ..Default::default() });
        e.note_on(0, 60, 1.0, 0);
        let mut b = [[0.0f32; 32]; 2];
        let [x, z] = &mut b;
        e.process(0, [x, z], &mf(midi_hz(60.0)), None, None);
        assert!(!e.is_active(0));
        assert!(ol.iter().chain(or.iter()).all(|x| x.is_finite()));
    }

    /// Loop points and modes changing under a playing voice: no spike, no stuck voice, no escape
    /// from the loop; a ping-pong turn at the very end of the sample has no dip.
    #[test]
    fn settings_changes_while_playing() {
        let mut e = SamplerEngine::with_sample(sine(440.0, SR, 1.0));
        e.prepare(SR, CONTROL_BLOCK);
        let fwd = SampleSettings {
            root: 69.0,
            loop_mode: LoopMode::Forward,
            loop_start: 0.5,
            loop_end: 0.9,
            crossfade: 0.2,
            ..Default::default()
        };
        e.set_settings(fwd);
        e.note_on(0, 69, 1.0, 0);
        render(&mut e, 440.0, 40_000); // inside the loop, beyond 0.6
        e.set_settings(SampleSettings { loop_start: 0.1, loop_end: 0.3, ..fwd }); // loop moves below the voice
        let y = render(&mut e, 440.0, 20_000);
        assert!(y.iter().all(|x| x.abs() < 1.5), "no crossfade spike (equal power peaks at most √2)");
        assert!(e.voices[0].pos >= 0.1 * 48_000.0 - 1.0 && e.voices[0].pos <= 0.3 * 48_000.0 + 1.0);

        // Ping-pong backwards, then switch to forward: it must keep moving, not stick at frame 0.
        e.set_settings(SampleSettings { loop_mode: LoopMode::PingPong, ..fwd });
        e.note_on(0, 69, 1.0, 0);
        render(&mut e, 440.0, 46_000);
        assert!(e.voices[0].back, "test needs a voice moving backwards");
        e.set_settings(fwd);
        render(&mut e, 440.0, 48_000);
        assert!(!e.voices[0].back && e.voices[0].pos >= 0.5 * 48_000.0 - 1.0);

        // Backwards below a loop start that just moved up: it re-enters the loop.
        e.set_settings(SampleSettings { loop_mode: LoopMode::PingPong, loop_start: 0.2, ..fwd });
        e.note_on(0, 69, 1.0, 0);
        render(&mut e, 440.0, 47_000);
        assert!(e.voices[0].back);
        e.set_settings(SampleSettings { loop_mode: LoopMode::PingPong, loop_start: 0.85, ..fwd });
        render(&mut e, 440.0, 48_000);
        let p = e.voices[0].pos;
        assert!(e.is_active(0) && (0.85 * 48_000.0 - 1.0..=0.9 * 48_000.0).contains(&p), "pos {p}");

        // Ping-pong to the very end of a constant sample: never dips toward the zero guards.
        let mut e = SamplerEngine::with_sample(Arc::new(SampleData::from_channels(&[&vec![0.5; 2_000]], SR).unwrap()));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(SampleSettings { loop_mode: LoopMode::PingPong, loop_start: 0.5, ..Default::default() });
        e.note_on(0, 60, 1.0, 0);
        let y = render(&mut e, midi_hz(67.0), 20_000);
        // (Skip the onset: between frames 0 and 1 Hermite also sees the zero guard before the sample.)
        let worst = y[64..].iter().fold(0.0f32, |m, x| m.max((x - 0.5).abs()));
        assert!(worst < 1e-4, "dip/overshoot {worst}");
    }

    /// Loop points moved under a playing voice: it ducks, jumps and comes back without a click;
    /// loop-end automation far from the read head changes nothing audible (no ducking).
    #[test]
    fn loop_changes_while_playing_are_click_free() {
        let hz = 440.0;
        let mut e = SamplerEngine::with_sample(sine(hz, SR, 1.0));
        e.prepare(SR, CONTROL_BLOCK);
        let set = SampleSettings {
            root: 69.0,
            loop_mode: LoopMode::Forward,
            loop_start: 0.5,
            loop_end: 0.9,
            crossfade: 0.1,
            ..Default::default()
        };
        e.set_settings(set);
        e.note_on(0, 69, 1.0, 0);
        render(&mut e, hz, 30_000); // at ~0.62, inside the loop, outside the crossfade
        let slope = 2.0 * std::f32::consts::PI * hz / SR;
        // Loop moves below the read head: duck + jump.
        e.set_settings(SampleSettings { loop_start: 0.1, loop_end: 0.3, ..set });
        let y = render(&mut e, hz, 4_800);
        // Only around the duck and jump (later the new loop's own crossfade may reach √2·slope).
        let at = y[..600]
            .windows(2)
            .enumerate()
            .max_by(|a, b| (a.1[1] - a.1[0]).abs().total_cmp(&(b.1[1] - b.1[0]).abs()))
            .unwrap();
        let step = (at.1[1] - at.1[0]).abs();
        assert!(step < slope * 1.05, "duck hides the jump: step {step} at {} vs slope {slope}", at.0);
        let p = e.voices[0].pos;
        assert!((0.1 * 48_000.0 - 1.0..=0.3 * 48_000.0).contains(&p), "pos {p}");
        // Automating loop end block by block far from the read head: no level dips.
        e.set_settings(SampleSettings { loop_start: 0.1, loop_end: 0.9, crossfade: 0.0, ..set });
        render(&mut e, hz, 4_800);
        let mut min_env = f32::MAX;
        for b in 0..200 {
            e.set_settings(SampleSettings {
                loop_start: 0.1,
                loop_end: 0.8 + 0.0005 * b as f32,
                crossfade: 0.0,
                ..set
            });
            let y = render(&mut e, hz, CONTROL_BLOCK);
            min_env = min_env.min(y.iter().fold(0.0f32, |m, x| m.max(x.abs())));
            assert_eq!(e.voices[0].duck_out + e.voices[0].duck_in, 0, "no duck at block {b}");
        }
        assert!(min_env > 0.3, "level stays: {min_env}");
    }

    /// A second jump while the voice is still fading back in starts its duck from the current
    /// level (no step back up to full level).
    #[test]
    fn duck_during_fade_in_starts_from_current_level() {
        let hz = 440.0;
        let mut e = SamplerEngine::with_sample(sine(hz, SR, 1.0));
        e.prepare(SR, CONTROL_BLOCK);
        let set = SampleSettings {
            root: 69.0,
            loop_mode: LoopMode::Forward,
            loop_start: 0.5,
            loop_end: 0.9,
            ..Default::default()
        };
        e.set_settings(set);
        e.note_on(0, 69, 1.0, 0);
        render(&mut e, hz, 30_000);
        let slope = 2.0 * std::f32::consts::PI * hz / SR;
        e.set_settings(SampleSettings { loop_start: 0.1, loop_end: 0.3, ..set });
        let mut y = render(&mut e, hz, DUCK as usize + CONTROL_BLOCK); // duck done, half faded in
        assert!(e.voices[0].duck_in > 0, "fading in");
        e.set_settings(SampleSettings { loop_start: 0.02, loop_end: 0.05, ..set });
        y.extend(render(&mut e, hz, 600));
        // Through the second duck and fade-in (later the uncrossfaded new loop's seam steps).
        let step = y[..200].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step < slope * 1.05, "step {step} vs slope {slope}");
        let p = e.voices[0].pos;
        assert!((0.02 * 48_000.0 - 1.0..=0.05 * 48_000.0).contains(&p), "pos {p}");
    }

    /// Automating the crossfade (and loop start with it) while the voice sits in the crossfade
    /// zone neither ducks nor gates it: the voice keeps its region until it leaves the zone.
    #[test]
    fn crossfade_automation_in_the_zone_does_not_gate() {
        // 480 Hz at 48 kHz: 100 frames per period, the loop holds whole periods, so the
        // crossfaded seam is in phase and the output is one continuous sine (up to √2 mid-fade).
        let hz = 480.0;
        let mut e = SamplerEngine::with_sample(sine(hz, SR, 1.0));
        e.prepare(SR, CONTROL_BLOCK);
        let set = SampleSettings {
            root: 69.0 + 12.0 * (480.0f32 / 440.0).log2(),
            loop_mode: LoopMode::Forward,
            loop_start: 0.5,
            loop_end: 0.9,
            crossfade: 0.5,
            ..Default::default()
        };
        e.set_settings(set);
        e.note_on(0, 69, 1.0, 0);
        let slope = 2.0 * std::f32::consts::PI * hz / SR;
        let mut prev = 0.0f32;
        let mut first = true;
        for b in 0..4_000 {
            let t = (b as f32 * 0.01).sin() * 0.5 + 0.5;
            e.set_settings(SampleSettings { crossfade: 0.1 + 0.4 * t, ..set });
            let y = render(&mut e, hz, CONTROL_BLOCK);
            assert_eq!(e.voices[0].duck_out + e.voices[0].duck_in, 0, "no duck at block {b}");
            let peak = y.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.15, "no gate at block {b}: {peak}");
            for &x in &y {
                if !first {
                    assert!((x - prev).abs() < slope * 1.5, "step at block {b}: {}", (x - prev).abs());
                }
                prev = x;
                first = false;
            }
        }
    }

    /// Zone choice: key and velocity ranges, gaps fall to the nearest zone, velocity layers.
    #[test]
    fn zone_pick() {
        let s = sine(440.0, SR, 0.01);
        let z = |keys: [u8; 2], vels: [u8; 2]| Zone { keys, vels, ..Zone::full(s.clone()) };
        let map = SampleMap::new(vec![
            z([0, 47], [0, 127]),
            z([60, 71], [0, 63]),
            z([60, 71], [64, 127]),
            z([84, 127], [0, 127]),
        ]);
        assert_eq!(map.pick(30, 100), 0);
        assert_eq!(map.pick(65, 20), 1);
        assert_eq!(map.pick(65, 64), 2);
        assert_eq!(map.pick(50, 100), 0, "gap: nearest below");
        assert_eq!(map.pick(56, 100), 2, "gap: nearest above, velocity layer kept");
        assert_eq!(map.pick(80, 10), 3);
        // No zone holds the velocity: nearest by key, then velocity.
        let layers = SampleMap::new(vec![z([0, 127], [0, 40]), z([0, 127], [90, 127])]);
        assert_eq!(layers.pick(60, 50), 0);
        assert_eq!(layers.pick(60, 80), 1);
        assert_eq!(SampleMap::new(vec![]).zones().len(), 1, "empty map = one silent zone");
    }

    /// Each zone plays at its own root (shifted by the slot root), tune and gain.
    #[test]
    fn zones_play_at_their_root_tune_and_gain() {
        let low = Zone { root: 57.0, keys: [0, 59], ..Zone::full(sine(220.0, SR, 1.0)) };
        let high = Zone { root: 81.0, keys: [60, 127], tune: 100.0, gain: 0.5, ..Zone::full(sine(880.0, SR, 1.0)) };
        let mut e = SamplerEngine::new(Arc::new(SampleMap::new(vec![low, high])));
        e.prepare(SR, CONTROL_BLOCK);
        e.note_on(0, 57, 0.8, 0);
        let y = render(&mut e, midi_hz(57.0), 9_600);
        assert!(cents(measured_hz(&y[480..], SR), 220.0).abs() < 1.0);
        e.note_on(0, 81, 0.8, 0);
        let y = render(&mut e, midi_hz(81.0), 9_600);
        assert!(cents(measured_hz(&y[480..], SR), 880.0 * 2f32.powf(1.0 / 12.0)).abs() < 1.0, "tune +100 ct");
        let peak = y[480..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak - 0.5).abs() < 0.01, "gain: {peak}");
        // The slot root shifts every zone: slot root 72 = everything an octave lower.
        e.set_settings(SampleSettings { root: 72.0, ..Default::default() });
        e.note_on(0, 57, 0.8, 0);
        let y = render(&mut e, midi_hz(57.0), 9_600);
        assert!(cents(measured_hz(&y[480..], SR), 110.0).abs() < 1.0);
    }

    /// A note started during a map swap picks its zone on the new map.
    #[test]
    fn deferred_note_picks_zone_on_new_map() {
        let mut e = SamplerEngine::with_sample(sine(440.0, SR, 1.0));
        e.prepare(SR, CONTROL_BLOCK);
        e.note_on(0, 60, 1.0, 0);
        render(&mut e, 440.0, 64);
        let a = Zone { keys: [0, 63], ..Zone::full(sine(440.0, SR, 0.5)) };
        let b = Zone { keys: [64, 127], ..Zone::full(sine(440.0, SR, 0.25)) };
        assert!(e.begin_swap(Arc::new(SampleMap::new(vec![a, b]))).is_none(), "voice sounding: fade first");
        e.note_on(1, 70, 1.0, 0);
        assert!(e.voices[1].deferred);
        while e.swapping() {
            render(&mut e, 440.0, CONTROL_BLOCK);
            e.advance_swap(CONTROL_BLOCK, true);
        }
        assert!(e.voices[1].active);
        assert_eq!(e.voices[1].zone, 1);
        assert_eq!(e.voices[1].region.end, 12_000.0, "region of the zone's sample");
        assert!(e.voices[1].duck_in > 0, "deferred note fades in on swap completion");
    }

    /// The segmented render equals the plain per-sample loop bit for bit, across loop modes,
    /// crossfades, speeds (incl. ramps), start points, mono/stereo and both interpolations.
    #[test]
    fn segmented_render_is_bit_identical() {
        let n = 3_000;
        let l: Vec<f32> = (0..n).map(|i| ((i * 7919) % 1000) as f32 / 500.0 - 1.0).collect();
        let r: Vec<f32> = l.iter().map(|x| -x * 0.5).collect();
        let mono = SampleData::from_channels(&[&l], SR).unwrap();
        let st = SampleData::from_channels(&[&l, &r], SR).unwrap();
        let mut cases = 0;
        for smp in [&mono, &st] {
            for mode in [LoopMode::Off, LoopMode::Forward, LoopMode::PingPong, LoopMode::Reverse] {
                for (ls, le, xf) in [(0.0, 1.0, 0.0), (0.3, 0.32, 0.5), (0.2, 0.7, 0.2), (0.6, 0.4, 0.1)] {
                    for (inc0, inc1) in [(1.0, 1.0), (0.37, 0.41), (3.3, 2.9), (17.0, 23.0), (0.0, 0.0)] {
                        for start in [0.0, 0.5, 0.99] {
                            let set = SampleSettings {
                                root: 60.0,
                                start,
                                loop_mode: mode,
                                loop_start: ls,
                                loop_end: le,
                                crossfade: xf,
                                // One case with the sample end marker before the sample's end.
                                end: if ls == 0.2 { 0.85 } else { 1.0 },
                                link: false,
                                relative: false,
                                tailed: false,
                                exit_release: false,
                                start_rand: 0.0,
                            };
                            let reg = Region::new(&set, smp.len(), 0.0);
                            let mut a = SamplerVoice { pos: reg.start, active: true, ..SamplerVoice::default() };
                            let mut b = a;
                            for _ in 0..40 {
                                let k = CONTROL_BLOCK;
                                let dinc = (inc1 - inc0) / k as f64;
                                let (mut al, mut ar, mut bl, mut br) = (
                                    [0.0f32; CONTROL_BLOCK],
                                    [0.0f32; CONTROL_BLOCK],
                                    [0.0f32; CONTROL_BLOCK],
                                    [0.0f32; CONTROL_BLOCK],
                                );
                                macro_rules! both {
                                    ($h:literal, $s:literal) => {{
                                        SamplerEngine::render::<$h, $s>(
                                            smp, 0, &reg, &mut a, inc0, dinc, &mut al, &mut ar,
                                        );
                                        SamplerEngine::render_reference::<$h, $s>(
                                            smp, 0, &reg, &mut b, inc0, dinc, &mut bl, &mut br,
                                        );
                                    }};
                                }
                                match (cases % 2 == 0, smp.channels() == 2) {
                                    (true, true) => both!(true, true),
                                    (true, false) => both!(true, false),
                                    (false, true) => both!(false, true),
                                    (false, false) => both!(false, false),
                                }
                                assert_eq!(
                                    al.map(f32::to_bits),
                                    bl.map(f32::to_bits),
                                    "{mode:?} {ls} {le} {xf} {inc0} {start}"
                                );
                                assert_eq!(ar.map(f32::to_bits), br.map(f32::to_bits));
                                assert_eq!((a.pos.to_bits(), a.back, a.active), (b.pos.to_bits(), b.back, b.active));
                            }
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert!(cases > 300);
    }

    /// Forward loop over the middle half of the sample (a whole number of 240 Hz periods) at root 60.
    fn loop_all() -> SampleSettings {
        SampleSettings {
            root: 60.0,
            loop_mode: LoopMode::Forward,
            loop_start: 0.25,
            loop_end: 0.75,
            ..Default::default()
        }
    }

    /// Band-limited saw (harmonics of 240 Hz up to 20 kHz), 1 s = 240 whole periods at 48 kHz.
    fn bright_saw() -> Arc<SampleData> {
        let v: Vec<f32> = (0..96_000)
            .map(|i| {
                (1..=83)
                    .map(|k| (std::f64::consts::TAU * 240.0 * k as f64 * i as f64 / 48_000.0).sin() as f32 / k as f32)
                    .sum::<f32>()
                    * 0.4
            })
            .collect();
        Arc::new(SampleData::from_channels(&[&v], SR).unwrap())
    }

    /// Aliasing of the bright saw played at `semis` above its root (non-integer pitch ratios, so
    /// aliases don't fold onto the harmonics), in dB; `cap` limits the mip levels read.
    fn alias_db(semis: f32, cap: usize) -> f32 {
        let mut e = SamplerEngine::with_sample(bright_saw());
        e.prepare(SR, CONTROL_BLOCK);
        e.set_level_cap(cap);
        e.set_settings(SampleSettings { root: 60.0, ..Default::default() });
        e.note_on(0, 60, 1.0, 0);
        let hz = midi_hz(60.0 + semis);
        let y = render(&mut e, hz, 1_024 + 8_192);
        let f0 = 240.0 * (hz / midi_hz(60.0)) as f64;
        schachtel_dsp::spectrum::alias_ratio_db(&y[1_024..], f0, SR as f64)
    }

    /// A bright sample 3 octaves above its root: the mip levels cut the aliased energy by far
    /// more than 20 dB compared with reading level 0 only. +35.7 semitones is increment ~7.85,
    /// level 3 with a level increment of ~0.98 (the easy case, away from a boundary).
    #[test]
    fn mip_levels_cut_aliasing_far_above_root() {
        let (plain, mipped) = (alias_db(35.7, 0), alias_db(35.7, MIP_LEVELS));
        eprintln!("alias ratio easy: level 0 only {plain:.1} dB, mipmapped {mipped:.1} dB");
        assert!(mipped < plain - 15.0, "{mipped} vs {plain}");
    }

    /// Worst case: just below a level boundary, the level increment is ~1.45 (increment 5.8 =
    /// 1.45 * 2^2), so the most aliasing the filter lets through.
    #[test]
    fn mip_levels_cut_aliasing_just_below_a_boundary() {
        let semis = 12.0 * 5.8f32.log2();
        let (plain, mipped) = (alias_db(semis, 0), alias_db(semis, MIP_LEVELS));
        eprintln!("alias ratio worst: level 0 only {plain:.1} dB, mipmapped {mipped:.1} dB");
        assert!(mipped < plain - 12.0, "{mipped} vs {plain}");
    }

    /// A looped single-cycle (loop over the whole sample) played 2 octaves up reads level 2;
    /// the seam must not dip or tick: the second difference stays within the steady bound.
    #[test]
    fn looped_single_cycle_has_no_seam_at_high_pitch() {
        // 8 harmonics of a saw: smooth enough that the steady second difference is bounded.
        // The sampler keeps a loop end two frames inside the sample (Hermite look-ahead), so the
        // cycle is 2046 frames of a 2048-frame sample and the loop covers exactly that cycle.
        let (n, cycle) = (2_048, 2_046);
        let v: Vec<f32> = (0..n)
            .map(|i| {
                (1..=8)
                    .map(|k| (std::f32::consts::TAU * k as f32 * i as f32 / cycle as f32).sin() / k as f32)
                    .sum::<f32>()
                    * 0.4
            })
            .collect();
        let mut e = SamplerEngine::with_sample(Arc::new(SampleData::from_channels(&[&v], SR).unwrap()));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(SampleSettings {
            root: 60.0,
            loop_mode: LoopMode::Forward,
            loop_start: 0.0,
            loop_end: cycle as f32 / n as f32,
            ..Default::default()
        });
        e.note_on(0, 60, 1.0, 0);
        let y = render(&mut e, midi_hz(84.0), 8_192);
        // Output period = cycle / 4 = 511.5 samples (inc 4).
        let steady: f32 =
            (1..=8).map(|k| 0.4 / k as f32 * (std::f32::consts::TAU * k as f32 / 511.5).powi(2)).sum::<f32>()
                * std::f32::consts::FRAC_1_SQRT_2
                * 2.0f32.sqrt();
        let worst = y[256..].windows(3).map(|x| (x[2] - 2.0 * x[1] + x[0]).abs()).fold(0.0f32, f32::max);
        let at = y[256..]
            .windows(3)
            .map(|x| (x[2] - 2.0 * x[1] + x[0]).abs())
            .enumerate()
            .fold((0, 0.0f32), |m, (i, d)| if d > m.1 { (i + 256, d) } else { m });
        eprintln!("seam second difference {worst} vs steady {steady} at {at:?}");
        assert!(worst < steady * 1.05, "second difference {worst} vs steady {steady}");
    }

    /// Vibrato of +-3 % around a level boundary changes the level at most once.
    #[test]
    fn level_choice_has_hysteresis() {
        for centre in [1.5, 3.0, 6.0] {
            let mut prev = None;
            let mut changes = 0;
            for b in 0..400 {
                let inc = centre * (1.0 + 0.03 * (b as f64 * 0.7).sin());
                let l = choose_level(inc, prev, MIP_LEVELS);
                if prev.is_some_and(|p| p != l) {
                    changes += 1;
                }
                prev = Some(l);
            }
            assert!(changes <= 1, "centre {centre}: {changes} changes");
        }
        // Clear moves still switch, in both directions.
        assert_eq!(choose_level(1.7, Some(0), 6), 1);
        assert_eq!(choose_level(1.3, Some(1), 6), 0);
        assert_eq!(choose_level(1.6, None, 6), 1);
    }

    /// A slow sine read through level 2 matches the level-0 read (positions stay phase-aligned).
    #[test]
    fn mip_read_matches_level_zero_for_slow_sine() {
        let run = |cap: usize| {
            let mut e = SamplerEngine::with_sample(sine(100.0, SR, 1.0));
            e.prepare(SR, CONTROL_BLOCK);
            e.set_level_cap(cap);
            e.set_settings(loop_all());
            e.note_on(0, 60, 1.0, 0);
            render(&mut e, midi_hz(60.0) * 4.0, 3_000) // increment 4: level 2
        };
        let (a, b) = (run(0), run(MIP_LEVELS));
        let worst = a.iter().zip(&b).skip(64).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        assert!(worst < 5e-3, "worst difference {worst}");
    }

    /// Bending across an octave boundary (increment 1.4 -> 1.8, level 0 -> 1, past the hysteresis) is seamless.
    #[test]
    fn bend_across_level_boundary_is_click_free() {
        let mut e = SamplerEngine::with_sample(sine(100.0, SR, 1.0));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(loop_all());
        e.note_on(0, 60, 1.0, 0);
        let base = midi_hz(60.0);
        let blocks = 200;
        let mut y = Vec::new();
        for b in 0..blocks {
            let f = |i: usize| base * (1.4 + 0.4 * i as f32 / blocks as f32);
            let mut m = mf(f(b));
            m.freq_hz = [f(b), f(b + 1)];
            let (mut l, mut r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
            e.process(0, [&mut l, &mut r], &m, None, None);
            y.extend(l.iter().zip(&r).map(|(a, b)| (a + b) * std::f32::consts::FRAC_1_SQRT_2));
        }
        assert_eq!(e.voices[0].prev_level, 2, "ended on level 1");
        // Steady second difference of a sine of up to 180 Hz: A * w^2.
        let w = std::f32::consts::TAU * 180.0 / SR;
        let bound = std::f32::consts::FRAC_1_SQRT_2 * 2.0f32.sqrt() * w * w;
        let worst = y.windows(3).map(|x| (x[2] - 2.0 * x[1] + x[0]).abs()).fold(0.0f32, f32::max);
        assert!(worst < bound * 1.2, "second difference {worst} vs {bound}");
    }

    #[test]
    fn region_is_sane_for_odd_settings() {
        let r = Region::new(
            &SampleSettings {
                loop_mode: LoopMode::Forward,
                loop_start: 0.9,
                loop_end: 0.1,
                crossfade: 0.5,
                start: 1.0,
                root: 60.0,
                ..Default::default()
            },
            1_000,
            0.0,
        );
        assert!(r.le - r.ls >= MIN_LOOP && r.le <= 1_000.0 && r.xf <= r.ls && r.start == r.ls);
        let tiny = Region::new(&SampleSettings { loop_mode: LoopMode::PingPong, ..Default::default() }, 8, 0.0);
        assert_eq!(tiny.mode, LoopMode::Off);
        assert!((qsin(1.0) - 1.0).abs() < 2e-4 && qsin(0.0) == 0.0);
        for i in 0..=100 {
            let t = i as f32 / 100.0;
            let p = qsin(t).powi(2) + qsin(1.0 - t).powi(2);
            assert!((p - 1.0).abs() < 1e-3, "equal power at {t}: {p}");
        }
    }

    /// Ramp sample (value = position / length) so the output traces the read position.
    fn ramp(len: usize) -> Arc<SampleData> {
        let v: Vec<f32> = (0..len).map(|i| i as f32 / len as f32).collect();
        Arc::new(SampleData::from_channels(&[&v], SR).unwrap())
    }

    /// Reverse: forward from the start to the loop end, then backwards; at the loop start it
    /// jumps to the loop end and keeps going backwards.
    #[test]
    fn reverse_loop_plays_forward_then_loops_backwards() {
        let len = 4_800;
        let mut e = SamplerEngine::with_sample(ramp(len));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(SampleSettings {
            root: 60.0,
            loop_mode: LoopMode::Reverse,
            loop_start: 0.25,
            loop_end: 0.75,
            ..Default::default()
        });
        e.note_on(0, 60, 1.0, 0);
        let y = render(&mut e, midi_hz(60.0), 3_600 + 3 * 2_400 + 600);
        // Rising to the loop end.
        assert!(y[..3_590].windows(2).all(|w| w[1] > w[0]), "forward before the turn");
        assert!((y[3_599] - 0.75).abs() < 2e-3, "turns at the loop end: {}", y[3_599]);
        let tail = &y[3_610..];
        assert!(tail.iter().all(|&x| (0.25 - 2e-3..=0.75 + 2e-3).contains(&x)), "stays in the loop");
        let jumps = tail.windows(2).filter(|w| w[1] - w[0] > 0.4).count();
        let rises = tail.windows(2).filter(|w| w[1] > w[0] && w[1] - w[0] <= 0.4).count();
        assert_eq!(jumps, 3, "one jump to the loop end per pass");
        assert_eq!(rises, 0, "backwards everywhere else");
    }

    /// The reverse-loop seam crossfades into the audio after the loop end: no step at the jump.
    #[test]
    fn reverse_loop_crossfade_is_smooth() {
        let mut e = SamplerEngine::with_sample(sine(440.0, SR, 1.0));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(SampleSettings {
            root: 69.0,
            loop_mode: LoopMode::Reverse,
            loop_start: 0.3,
            loop_end: 0.6013,
            crossfade: 0.2,
            ..Default::default()
        });
        e.note_on(0, 69, 1.0, 0);
        let y = render(&mut e, 440.0, 96_000);
        let slope = 2.0 * std::f32::consts::PI * 440.0 / SR;
        let step = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(y.iter().all(|x| x.is_finite() && x.abs() < 1.5), "no crossfade spike");
        assert!(step < 1.5 * slope, "seam step {step} vs slope {slope}");
        // Without the crossfade the seam steps.
        e.set_settings(SampleSettings { crossfade: 0.0, ..*e.settings() });
        e.note_on(0, 69, 1.0, 0);
        let y = render(&mut e, 440.0, 96_000);
        let hard = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(hard > 2.0 * slope, "test needs a seam that steps without the crossfade: {hard}");
    }

    /// A loop-start offset moves the loop start only, or with Link the whole loop (kept inside).
    #[test]
    fn loop_shift_moves_start_or_whole_loop() {
        let s = SampleSettings { loop_mode: LoopMode::Forward, loop_start: 0.3, loop_end: 0.6, ..Default::default() };
        let len = 10_000;
        // Settings are f32: compare frames to well under one frame.
        let near = |r: &Region, ls: f64, le: f64| (r.ls - ls).abs() < 0.01 && (r.le - le).abs() < 0.01;
        let plain = Region::new(&s, len, 0.1);
        assert!(near(&plain, 4_000.0, 6_000.0), "{plain:?}");
        let linked = Region::new(&SampleSettings { link: true, ..s }, len, 0.1);
        assert!(near(&linked, 4_000.0, 7_000.0), "{linked:?}");
        let clamped = Region::new(&SampleSettings { link: true, ..s }, len, 0.9);
        assert!(near(&clamped, 7_000.0, 9_998.0), "length kept up to the guard frames: {clamped:?}");
        let down = Region::new(&SampleSettings { link: true, ..s }, len, -0.9);
        assert!(near(&down, 0.0, 3_000.0), "{down:?}");
        assert_eq!(Region::new(&s, len, 0.0), Region::new(&s, len, 0.0));
    }

    /// The end marker stops unlooped playback early and keeps loops before it.
    #[test]
    fn end_marker_stops_playback() {
        let mut e = SamplerEngine::with_sample(sine(440.0, SR, 1.0));
        e.prepare(SR, CONTROL_BLOCK);
        e.set_settings(SampleSettings { root: 69.0, end: 0.5, ..Default::default() });
        e.note_on(0, 69, 1.0, 0);
        render(&mut e, 440.0, 24_100);
        assert!(!e.is_active(0), "stops at the end marker");
        let r =
            Region::new(&SampleSettings { loop_mode: LoopMode::Forward, end: 0.5, ..Default::default() }, 48_000, 0.0);
        assert!(r.le <= 24_000.0 && r.end == 24_000.0);
    }

    /// An LFO on loop start (linked or not) never makes a voice duck while the loop crossfades:
    /// the voice keeps its loop through the seam and takes the moved one after it.
    #[test]
    fn modulated_loop_start_never_ducks_with_a_crossfade() {
        for mode in [LoopMode::Forward, LoopMode::Reverse] {
            for link in [false, true] {
                let mut e = SamplerEngine::with_sample(sine(440.0, SR, 1.0));
                e.prepare(SR, CONTROL_BLOCK);
                e.set_settings(SampleSettings {
                    root: 69.0,
                    loop_mode: mode,
                    loop_start: 0.3,
                    loop_end: 0.6,
                    crossfade: 0.25,
                    link,
                    ..Default::default()
                });
                e.note_on(0, 69, 1.0, 0);
                for b in 0..1_500 {
                    let t = (b * CONTROL_BLOCK) as f32 / SR;
                    e.set_voice_loop_shift(0, 0.1 * (std::f32::consts::TAU * 0.5 * t).sin());
                    let y = render(&mut e, 440.0, CONTROL_BLOCK);
                    assert!(y.iter().all(|x| x.is_finite() && x.abs() < 1.5));
                    let v = e.voices[0];
                    assert_eq!(v.duck_out + v.duck_in, 0, "{mode:?} link {link}: duck at block {b}");
                }
                assert!(e.is_active(0));
            }
        }
    }

    /// Relative Loop counts the loop points from the start point over the span to the end.
    #[test]
    fn relative_loop_follows_the_start_point() {
        let s = SampleSettings {
            loop_mode: LoopMode::Forward,
            loop_start: 0.0,
            loop_end: 0.5,
            start: 0.2,
            relative: true,
            ..Default::default()
        };
        let r = Region::new(&s, 10_000, 0.0);
        assert!((r.ls - 2_000.0).abs() < 0.01 && (r.le - 6_000.0).abs() < 0.01, "{r:?}");
        let abs = Region::new(&SampleSettings { relative: false, ..s }, 10_000, 0.0);
        assert!((abs.ls - 0.0).abs() < 0.01 && (abs.le - 5_000.0).abs() < 0.01, "{abs:?}");
    }

    /// Exit Loop on Release: a released voice plays on to the sample end and stops; without it
    /// the voice keeps looping.
    #[test]
    fn exit_loop_on_release_plays_to_the_end() {
        let run = |exit: bool| {
            let mut e = SamplerEngine::with_sample(sine(440.0, SR, 0.5));
            e.prepare(SR, CONTROL_BLOCK);
            e.set_settings(SampleSettings {
                root: 69.0,
                loop_mode: LoopMode::Forward,
                loop_start: 0.2,
                loop_end: 0.4,
                exit_release: exit,
                ..Default::default()
            });
            e.note_on(0, 69, 1.0, 0);
            render(&mut e, 440.0, 20_000);
            assert!(e.is_active(0), "looping before the release");
            e.note_off(0);
            render(&mut e, 440.0, 24_000);
            e.is_active(0)
        };
        assert!(!run(true), "exit: leaves the loop and ends with the sample");
        assert!(run(false), "no exit: still looping");
    }

    /// Tailed loops the second half of the sample; Relative then places that half inside the span
    /// from Start to End.
    #[test]
    fn tailed_loops_the_second_half() {
        let s = SampleSettings {
            loop_mode: LoopMode::Forward,
            tailed: true,
            loop_start: 0.1,
            loop_end: 0.2,
            ..Default::default()
        };
        let r = Region::new(&s, 10_000, 0.0);
        assert!(r.mode == LoopMode::Forward && (r.ls - 5_000.0).abs() < 0.01 && r.le <= 9_998.0 + 0.01, "{r:?}");
        let rel = Region::new(&SampleSettings { relative: true, start: 0.2, ..s }, 10_000, 0.0);
        assert!((rel.ls - 6_000.0).abs() < 0.01, "{rel:?}");
    }
}

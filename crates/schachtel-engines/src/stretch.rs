//! Clean-room PaulStretch oscillator engine (`OscKind::Stretch`): extreme time-stretch
//! (`1×..10000×`), Freeze, per-note spectral pitch resampling, and spectral chain (Harmonics,
//! Octave Mix, Spread, Tonal <-> Noise, 24 dB/oct Lo/Hi Cut, Spectral Compressor).
//!
//! Threading & real-time safety:
//! - Heavy FFTs (`2^12..2^18`) NEVER run on the audio thread.
//! - The lightweight worker thread and lock-free `rtrb` rings are created once in `new()` (off
//!   the audio thread) with ZERO FFT plans allocated until a Stretch note actually plays, so
//!   switching `oscN_type` to Stretch via host automation allocates nothing on the audio thread.
//! - Continuous per-voice `freq_hz` and `pos` travel via lock-free `AtomicU32`s (latest-value
//!   semantics), reserving `cmd_tx` exclusively for lifecycle commands.
//! - Sub-block (`len < CONTROL_BLOCK`) rendering and 2× oversampling (`set_rate_scale(0.5)`)
//!   consume buffered chunks sample-accurately with zero dropped samples and non-destructive
//!   rollback on 2× entry crossfades.
//! - Offline mode (`set_offline(true)`, used by `schachtel-render` and deterministic tests) runs
//!   the exact same [`WorkerState`] synchronously without spawning a thread.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};
use schachtel_dsp::math::note_to_hz;
use schachtel_dsp::pan::pan_gains;
use schachtel_dsp::paulstretch::{PaulChainParams, PaulStretchPlan, StretchWindow, STRETCH_WINDOW_COUNT};
use schachtel_dsp::rng::{hash_seed, XorShift32};
use schachtel_dsp::sample::SampleData;
use schachtel_dsp::wavetable::{Wavetable, FRAME_SIZE, GUARD_PRE};
use schachtel_dsp::{CONTROL_BLOCK, MAX_VOICES};

use crate::engine::{Engine, ModFrame};
use crate::sampler::SampleMap;

/// Number of `CONTROL_BLOCK` (32-sample) chunks per voice in the lock-free audio ring
/// (`256 * 32 = 8192` samples ≈ 170 ms at 48 kHz).
const AUDIO_RING_CHUNKS: usize = 256;

/// Target fill level (in chunks) that the worker maintains per active voice (~128 ms at 48 kHz).
const WORKER_TARGET_CHUNKS: usize = 192;

/// Number of cached magnitude spectra shared across voices reading the same source position.
const ANALYSIS_CACHE_SLOTS: usize = 16;

/// Short click-free fade length in samples (~2 ms at 48 kHz).
const FADE_SAMPLES: f32 = 96.0;

/// Source material read by [`StretchEngine`]. Order matches `oscN_st_src` registry enum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StretchSource {
    /// Slot's [`SampleMap`] (key/vel zones + root note + loop_start..loop_end region).
    Sample,
    /// Slot's band-limited [`Wavetable`] (multi-cycle frame synthesis into the Paul window).
    #[default]
    Wavetable,
}

impl StretchSource {
    /// From registry choice index (`0` = Sample, `1` = Wavetable).
    #[inline]
    pub fn from_index(i: u32) -> Self {
        match i {
            0 => StretchSource::Sample,
            _ => StretchSource::Wavetable,
        }
    }
}

/// Slot-level PaulStretch parameters (updated from `Synth` at control rate).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StretchSettings {
    /// Sample or Wavetable source (latched per voice at note-on).
    pub source: StretchSource,
    /// FFT window size (`2^12`..`2^18`, default `2^16`). Latched per voice at note-on.
    pub window: StretchWindow,
    /// Freeze read position (new random phases keep the sound alive indefinitely).
    pub freeze: bool,
    /// Time-stretch factor (`1.0..=10000.0`).
    pub stretch: f32,
    /// Normalized start / scan position (`0..=1`).
    pub pos: f32,
    /// Harmonics emphasis (`0..=1`).
    pub harmonics: f32,
    /// Sub-octave (-1 oct) spectral mix (`0..=1`).
    pub oct_sub: f32,
    /// Upper-octave (+1 oct) spectral mix (`0..=1`).
    pub oct_hi: f32,
    /// Magnitude spread / bin-domain smoothing (`0..=1`).
    pub spread: f32,
    /// Tonal (+1) vs Noise (-1) separation (`-1..=1`).
    pub tonal: f32,
    /// 24 dB/oct spectral highpass cutoff in Hz (`20..=20000`).
    pub lo_cut_hz: f32,
    /// 24 dB/oct spectral lowpass cutoff in Hz (`20..=20000`).
    pub hi_cut_hz: f32,
    /// Spectral compressor (`0..=1`).
    pub comp: f32,
    /// Slot root note offset (`0..127`, `60` = zone's recorded pitch).
    pub root: f32,
    /// Normalized loop start (`0..=1`, used in Sample mode).
    pub loop_start: f32,
    /// Normalized loop end (`0..=1`, used in Sample mode).
    pub loop_end: f32,
}

impl Default for StretchSettings {
    fn default() -> Self {
        Self {
            source: StretchSource::Wavetable,
            window: StretchWindow::W65536,
            freeze: false,
            stretch: 8.0,
            pos: 0.25,
            harmonics: 0.0,
            oct_sub: 0.0,
            oct_hi: 0.0,
            spread: 0.0,
            tonal: 0.0,
            lo_cut_hz: 20.0,
            hi_cut_hz: 20_000.0,
            comp: 0.0,
            root: 60.0,
            loop_start: 0.0,
            loop_end: 1.0,
        }
    }
}

/// One 32-sample stereo chunk pushed from worker to audio thread.
#[derive(Clone, Copy)]
struct StretchChunk {
    gen: u32,
    l: [f32; CONTROL_BLOCK],
    r: [f32; CONTROL_BLOCK],
}

/// Lock-free lifecycle command sent from audio thread to worker thread.
#[derive(Clone, Copy)]
enum StretchCmd {
    NoteOn { voice: u8, gen: u32, note: u8, vel: u8, seed: u32, pos: f32 },
    StopVoice { voice: u8, gen: u32 },
    UpdateSettings(StretchSettings),
    SetSampleRate(f32),
}

/// Source update sent off-audio-thread so `Arc` drops happen on the worker thread.
enum SourceUpdate {
    Table(Arc<Wavetable>),
    Samples(Arc<SampleMap>),
}

/// Per-voice mod-matrix offsets for [`StretchEngine`] spectral chain (applied once per STFT hop).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StretchVoiceMod {
    /// Additive harmonics emphasis offset (`±1.0`).
    pub harmonics: f32,
    /// Additive sub-octave mix offset (`±1.0`).
    pub oct_sub: f32,
    /// Additive upper-octave mix offset (`±1.0`).
    pub oct_hi: f32,
    /// Additive spectral spread offset (`±1.0`).
    pub spread: f32,
    /// Additive tonal ↔ noise offset (`±1.0`).
    pub tonal: f32,
    /// Lo-cut cutoff offset in octaves (`±4.0`).
    pub lo_cut_oct: f32,
    /// Hi-cut cutoff offset in octaves (`±4.0`).
    pub hi_cut_oct: f32,
    /// Additive spectral compressor offset (`±1.0`).
    pub comp: f32,
}

/// Shared lock-free continuous modulation atomics (latest-value semantics; never overflows `cmd_tx`).
struct SharedVoiceMod {
    freq_hz: [AtomicU32; MAX_VOICES],
    pos: [AtomicU32; MAX_VOICES],
    harmonics: [AtomicU32; MAX_VOICES],
    oct_sub: [AtomicU32; MAX_VOICES],
    oct_hi: [AtomicU32; MAX_VOICES],
    spread: [AtomicU32; MAX_VOICES],
    tonal: [AtomicU32; MAX_VOICES],
    lo_cut_oct: [AtomicU32; MAX_VOICES],
    hi_cut_oct: [AtomicU32; MAX_VOICES],
    comp: [AtomicU32; MAX_VOICES],
}

impl SharedVoiceMod {
    fn new() -> Self {
        let zeros = || std::array::from_fn(|_| AtomicU32::new(0.0f32.to_bits()));
        Self {
            freq_hz: std::array::from_fn(|_| AtomicU32::new(261.6256f32.to_bits())),
            pos: std::array::from_fn(|_| AtomicU32::new(0.25f32.to_bits())),
            harmonics: zeros(),
            oct_sub: zeros(),
            oct_hi: zeros(),
            spread: zeros(),
            tonal: zeros(),
            lo_cut_oct: zeros(),
            hi_cut_oct: zeros(),
            comp: zeros(),
        }
    }

    #[inline]
    fn set(&self, v: usize, freq_hz: f32, pos: f32) {
        self.freq_hz[v].store(freq_hz.to_bits(), Ordering::Relaxed);
        self.pos[v].store(pos.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn set_chain_mod(&self, v: usize, m: StretchVoiceMod) {
        self.harmonics[v].store(m.harmonics.to_bits(), Ordering::Relaxed);
        self.oct_sub[v].store(m.oct_sub.to_bits(), Ordering::Relaxed);
        self.oct_hi[v].store(m.oct_hi.to_bits(), Ordering::Relaxed);
        self.spread[v].store(m.spread.to_bits(), Ordering::Relaxed);
        self.tonal[v].store(m.tonal.to_bits(), Ordering::Relaxed);
        self.lo_cut_oct[v].store(m.lo_cut_oct.to_bits(), Ordering::Relaxed);
        self.hi_cut_oct[v].store(m.hi_cut_oct.to_bits(), Ordering::Relaxed);
        self.comp[v].store(m.comp.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn get(&self, v: usize) -> (f32, f32) {
        (f32::from_bits(self.freq_hz[v].load(Ordering::Relaxed)), f32::from_bits(self.pos[v].load(Ordering::Relaxed)))
    }

    #[inline]
    fn get_chain_mod(&self, v: usize) -> StretchVoiceMod {
        StretchVoiceMod {
            harmonics: f32::from_bits(self.harmonics[v].load(Ordering::Relaxed)),
            oct_sub: f32::from_bits(self.oct_sub[v].load(Ordering::Relaxed)),
            oct_hi: f32::from_bits(self.oct_hi[v].load(Ordering::Relaxed)),
            spread: f32::from_bits(self.spread[v].load(Ordering::Relaxed)),
            tonal: f32::from_bits(self.tonal[v].load(Ordering::Relaxed)),
            lo_cut_oct: f32::from_bits(self.lo_cut_oct[v].load(Ordering::Relaxed)),
            hi_cut_oct: f32::from_bits(self.hi_cut_oct[v].load(Ordering::Relaxed)),
            comp: f32::from_bits(self.comp[v].load(Ordering::Relaxed)),
        }
    }
}

/// Audio-thread per-voice state (`Copy`, zero heap pointers).
#[derive(Clone, Copy)]
pub struct StretchVoice {
    active: bool,
    gen: u32,
    started: bool,
    fade: f32,
    /// Last raw (pre-fade) stereo sample emitted, for smooth underrun decay and 2× interpolation.
    raw_l: f32,
    raw_r: f32,
    /// Previous raw stereo sample for 2× oversampling linear interpolation.
    prev_l: f32,
    prev_r: f32,
    /// Fractional sample accumulator (`0.0..1.0`) for 2× oversampling (`rate_scale = 0.5`).
    os_frac: f32,
    /// Active chunk currently being consumed sample-by-sample (handles `len < CONTROL_BLOCK` cleanly).
    cur_l: [f32; CONTROL_BLOCK],
    cur_r: [f32; CONTROL_BLOCK],
    cursor: u8,
}

impl Default for StretchVoice {
    fn default() -> Self {
        Self {
            active: false,
            gen: 0,
            started: false,
            fade: 0.0,
            raw_l: 0.0,
            raw_r: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            os_frac: 0.0,
            cur_l: [0.0; CONTROL_BLOCK],
            cur_r: [0.0; CONTROL_BLOCK],
            cursor: CONTROL_BLOCK as u8,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    source_gen: u64,
    is_sample: bool,
    zone: u16,
    win_idx: u8,
    pos_bucket: u32,
}

struct CacheEntry {
    key: CacheKey,
    mag: Vec<f32>,
    stamp: u64,
}

/// Worker-owned per-voice PaulStretch state.
struct WorkerVoice {
    active: bool,
    gen: u32,
    note: u8,
    zone: u16,
    /// Latched per-voice source and window size at note-on.
    source: StretchSource,
    win: StretchWindow,
    /// Normalized read position in `0.0..1.0` for BOTH Sample (within loop region) and Wavetable.
    read_pos: f64,
    /// Last continuous `pos` modulation value observed (applied as delta to `read_pos`).
    last_mod_pos: f32,
    rng_l: XorShift32,
    rng_r: XorShift32,
    has_prev: bool,
    prev_half_l: Vec<f32>,
    prev_half_r: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    out_cursor: usize,
    out_len: usize,
}

impl WorkerVoice {
    fn new() -> Self {
        Self {
            active: false,
            gen: 0,
            note: 60,
            zone: 0,
            source: StretchSource::Wavetable,
            win: StretchWindow::W65536,
            read_pos: 0.25,
            last_mod_pos: 0.25,
            rng_l: XorShift32::new(1),
            rng_r: XorShift32::new(2),
            has_prev: false,
            prev_half_l: Vec::new(),
            prev_half_r: Vec::new(),
            out_l: Vec::new(),
            out_r: Vec::new(),
            out_cursor: 0,
            out_len: 0,
        }
    }
}

/// Complete worker-side DSP state (used both by the background thread and by synchronous offline
/// mode).
struct WorkerState {
    sample_rate: f32,
    settings: StretchSettings,
    table: Arc<Wavetable>,
    samples: Arc<SampleMap>,
    source_gen: u64,
    plans: [Option<PaulStretchPlan>; STRETCH_WINDOW_COUNT],
    cache: Vec<CacheEntry>,
    cache_clock: u64,
    ana_buf: Vec<f32>,
    chain_mag: Vec<f32>,
    syn_buf_l: Vec<f32>,
    syn_buf_r: Vec<f32>,
    voices: Vec<WorkerVoice>,
    voice_mod: Arc<SharedVoiceMod>,
    cmd_rx: Consumer<StretchCmd>,
    src_rx: Consumer<SourceUpdate>,
    audio_tx: Vec<Producer<StretchChunk>>,
    rr_cursor: usize,
}

impl WorkerState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        sample_rate: f32,
        settings: StretchSettings,
        table: Arc<Wavetable>,
        samples: Arc<SampleMap>,
        voice_mod: Arc<SharedVoiceMod>,
        cmd_rx: Consumer<StretchCmd>,
        src_rx: Consumer<SourceUpdate>,
        audio_tx: Vec<Producer<StretchChunk>>,
    ) -> Self {
        let mut voices = Vec::with_capacity(MAX_VOICES);
        for _ in 0..MAX_VOICES {
            voices.push(WorkerVoice::new());
        }
        Self {
            sample_rate: sample_rate.max(8_000.0),
            settings,
            table,
            samples,
            source_gen: 1,
            plans: std::array::from_fn(|_| None),
            cache: Vec::with_capacity(ANALYSIS_CACHE_SLOTS),
            cache_clock: 0,
            ana_buf: Vec::new(),
            chain_mag: Vec::new(),
            syn_buf_l: Vec::new(),
            syn_buf_r: Vec::new(),
            voices,
            voice_mod,
            cmd_rx,
            src_rx,
            audio_tx,
            rr_cursor: 0,
        }
    }

    fn drain_control(&mut self) -> bool {
        let mut did_work = false;
        while let Ok(upd) = self.src_rx.pop() {
            match upd {
                SourceUpdate::Table(t) => self.table = t,
                SourceUpdate::Samples(s) => self.samples = s,
            }
            self.source_gen = self.source_gen.wrapping_add(1);
            self.cache.clear();
            did_work = true;
        }

        while let Ok(cmd) = self.cmd_rx.pop() {
            did_work = true;
            match cmd {
                StretchCmd::NoteOn { voice, gen, note, vel, seed, pos } => {
                    let v = voice as usize;
                    if v >= MAX_VOICES {
                        continue;
                    }
                    let win = self.settings.window;
                    let src = self.settings.source;
                    let zone = self.samples.pick(note, vel) as u16;
                    let p = pos.clamp(0.0, 1.0);
                    let wv = &mut self.voices[v];
                    wv.active = true;
                    wv.gen = gen;
                    wv.note = note;
                    wv.zone = zone;
                    wv.source = src;
                    wv.win = win;
                    wv.read_pos = p as f64;
                    wv.last_mod_pos = p;
                    wv.rng_l = XorShift32::new(hash_seed(seed, 0xA5A5_1234));
                    wv.rng_r = XorShift32::new(hash_seed(seed, 0x5A5A_4321));
                    wv.has_prev = false;
                    wv.out_cursor = 0;
                    wv.out_len = 0;
                }
                StretchCmd::StopVoice { voice, gen } => {
                    let v = voice as usize;
                    if v < MAX_VOICES && self.voices[v].gen == gen {
                        self.voices[v].active = false;
                        self.voices[v].out_cursor = 0;
                        self.voices[v].out_len = 0;
                    }
                }
                StretchCmd::UpdateSettings(s) => {
                    let loop_changed = (s.loop_start - self.settings.loop_start).abs() > 1e-5
                        || (s.loop_end - self.settings.loop_end).abs() > 1e-5;
                    self.settings = s;
                    if loop_changed {
                        self.cache.clear();
                    }
                }
                StretchCmd::SetSampleRate(sr) => {
                    self.sample_rate = sr.max(8_000.0);
                }
            }
        }
        did_work
    }

    /// Push buffered chunks and render at most one new hop in round-robin order. Returns true if
    /// any work was performed.
    fn step_once(&mut self) -> bool {
        let mut did_work = self.drain_control();

        for v in 0..MAX_VOICES {
            if !self.voices[v].active {
                continue;
            }
            if self.flush_voice_chunks(v) {
                did_work = true;
            }
        }

        for offset in 0..MAX_VOICES {
            let v = (self.rr_cursor + offset) % MAX_VOICES;
            if !self.voices[v].active {
                continue;
            }
            if self.voices[v].out_cursor < self.voices[v].out_len {
                continue;
            }
            let free_slots = self.audio_tx[v].slots();
            let queued = AUDIO_RING_CHUNKS.saturating_sub(free_slots);
            if queued < WORKER_TARGET_CHUNKS {
                self.render_hop_for_voice(v);
                self.flush_voice_chunks(v);
                self.rr_cursor = (v + 1) % MAX_VOICES;
                return true;
            }
        }

        did_work
    }

    /// Synchronous helper for offline mode: ensure `voice` has at least one chunk in its ring.
    fn ensure_voice_ready(&mut self, voice: usize) {
        self.drain_control();
        if voice >= MAX_VOICES || !self.voices[voice].active {
            return;
        }
        self.flush_voice_chunks(voice);
        if self.audio_tx[voice].slots() == AUDIO_RING_CHUNKS {
            self.render_hop_for_voice(voice);
            self.flush_voice_chunks(voice);
        }
    }

    fn flush_voice_chunks(&mut self, v: usize) -> bool {
        let wv = &mut self.voices[v];
        let tx = &mut self.audio_tx[v];
        let mut pushed = false;
        while wv.out_cursor + CONTROL_BLOCK <= wv.out_len && tx.slots() > 0 {
            let mut chunk = StretchChunk { gen: wv.gen, l: [0.0; CONTROL_BLOCK], r: [0.0; CONTROL_BLOCK] };
            let end = wv.out_cursor + CONTROL_BLOCK;
            chunk.l.copy_from_slice(&wv.out_l[wv.out_cursor..end]);
            chunk.r.copy_from_slice(&wv.out_r[wv.out_cursor..end]);
            if tx.push(chunk).is_ok() {
                wv.out_cursor = end;
                pushed = true;
            } else {
                break;
            }
        }
        pushed
    }

    fn render_hop_for_voice(&mut self, v: usize) {
        let win = self.voices[v].win;
        let wlen = win.len();
        let hop = win.hop();
        let bins = win.bins();

        let plan_idx = win.index();
        if self.plans[plan_idx].is_none() {
            self.plans[plan_idx] = Some(PaulStretchPlan::new(win));
        }
        if self.ana_buf.len() < wlen {
            self.ana_buf.resize(wlen, 0.0);
        }
        if self.chain_mag.len() < bins {
            self.chain_mag.resize(bins, 0.0);
        }
        if self.syn_buf_l.len() < wlen {
            self.syn_buf_l.resize(wlen, 0.0);
            self.syn_buf_r.resize(wlen, 0.0);
        }

        // Pull latest continuous freq_hz and pos modulation from lock-free atomics.
        let (mod_freq_hz, mod_pos) = self.voice_mod.get(v);
        let mod_pos = mod_pos.clamp(0.0, 1.0);
        let pos_delta = (mod_pos - self.voices[v].last_mod_pos) as f64;
        self.voices[v].last_mod_pos = mod_pos;
        if pos_delta.abs() > 1e-6 {
            self.voices[v].read_pos = (self.voices[v].read_pos + pos_delta).rem_euclid(1.0);
        }

        let is_sample = self.voices[v].source == StretchSource::Sample;
        let zone_idx = self.voices[v].zone;
        let read_pos_norm = self.voices[v].read_pos.clamp(0.0, 1.0);

        let pos_bucket = (read_pos_norm * 255.0).round() as u32;
        let key =
            CacheKey { source_gen: self.source_gen, is_sample, zone: zone_idx, win_idx: plan_idx as u8, pos_bucket };

        self.cache_clock = self.cache_clock.wrapping_add(1);
        let stamp = self.cache_clock;
        let cache_idx = if let Some(idx) = self.cache.iter().position(|e| e.key == key) {
            self.cache[idx].stamp = stamp;
            idx
        } else {
            let ana = &mut self.ana_buf[..wlen];
            if is_sample {
                let z = self.samples.zone(zone_idx as usize);
                let (lo, hi) = sample_region(&z.sample, self.settings.loop_start, self.settings.loop_end);
                let start_frame = lo + (hi - lo) * read_pos_norm;
                fill_sample_window(&z.sample, start_frame, lo, hi, ana);
            } else {
                fill_wavetable_window(&self.table, read_pos_norm as f32, self.sample_rate, ana);
            }

            // Reuse evicted entry's Vec on cache miss to avoid allocating up to 512 KB per miss.
            let target_idx = if self.cache.len() < ANALYSIS_CACHE_SLOTS {
                self.cache.push(CacheEntry { key, mag: vec![0.0; bins], stamp });
                self.cache.len() - 1
            } else {
                let evict = self.cache.iter().enumerate().min_by_key(|(_, e)| e.stamp).map(|(i, _)| i).unwrap_or(0);
                self.cache[evict].key = key;
                self.cache[evict].stamp = stamp;
                if self.cache[evict].mag.len() != bins {
                    self.cache[evict].mag.resize(bins, 0.0);
                }
                evict
            };

            if let Some(plan) = self.plans[plan_idx].as_mut() {
                plan.analyze(ana, &mut self.cache[target_idx].mag[..bins]);
            }
            target_idx
        };

        let note_hz = mod_freq_hz.max(8.0);
        let (root_hz, zone_tune_semis, zone_gain, sr_ratio) = if is_sample {
            let z = self.samples.zone(zone_idx as usize);
            let eff_root = z.root + (self.settings.root - 60.0);
            let sr_r = z.sample.rate() / self.sample_rate;
            (note_to_hz(eff_root), z.tune * 0.01, z.gain, sr_r)
        } else {
            // Wavetable analysis window is synthesized at C4 (MIDI 60).
            (note_to_hz(60.0), 0.0, 1.0, 1.0)
        };
        let pitch_ratio =
            ((note_hz / root_hz.max(8.0)) * 2.0f32.powf(zone_tune_semis / 12.0) * sr_ratio).clamp(0.0625, 16.0);

        let cm = self.voice_mod.get_chain_mod(v);
        let lo_cut_hz = if cm.lo_cut_oct.abs() > 1e-4 {
            (self.settings.lo_cut_hz * (2.0f32).powf(cm.lo_cut_oct)).clamp(20.0, 20_000.0)
        } else {
            self.settings.lo_cut_hz
        };
        let hi_cut_hz = if cm.hi_cut_oct.abs() > 1e-4 {
            (self.settings.hi_cut_hz * (2.0f32).powf(cm.hi_cut_oct)).clamp(20.0, 20_000.0)
        } else {
            self.settings.hi_cut_hz
        };
        let chain_params = PaulChainParams {
            pitch_ratio,
            freq_shift_hz: 0.0,
            note_hz,
            sample_rate: self.sample_rate,
            harmonics: (self.settings.harmonics + cm.harmonics).clamp(0.0, 1.0),
            oct_sub: (self.settings.oct_sub + cm.oct_sub).clamp(0.0, 1.0),
            oct_hi: (self.settings.oct_hi + cm.oct_hi).clamp(0.0, 1.0),
            spread: (self.settings.spread + cm.spread).clamp(0.0, 1.0),
            tonal: (self.settings.tonal + cm.tonal).clamp(-1.0, 1.0),
            lo_cut_hz,
            hi_cut_hz,
            comp: (self.settings.comp + cm.comp).clamp(0.0, 1.0),
        };

        let src_mag = &self.cache[cache_idx].mag[..bins];
        let dst_mag = &mut self.chain_mag[..bins];
        let syn_l = &mut self.syn_buf_l[..wlen];
        let syn_r = &mut self.syn_buf_r[..wlen];
        let wv = &mut self.voices[v];

        if wv.prev_half_l.len() != hop {
            wv.prev_half_l.resize(hop, 0.0);
            wv.prev_half_r.resize(hop, 0.0);
        }
        if wv.out_l.len() != hop {
            wv.out_l.resize(hop, 0.0);
            wv.out_r.resize(hop, 0.0);
        }

        if let Some(plan) = self.plans[plan_idx].as_mut() {
            plan.process_chain(src_mag, dst_mag, &chain_params);
            if (zone_gain - 1.0).abs() > 1e-4 {
                for m in dst_mag.iter_mut() {
                    *m *= zone_gain;
                }
            }

            // Prime `prev_half` on hop 0 so notes start at full RMS immediately (no 0.68 s / 2.7 s
            // Paul-window swell-in; the audio thread applies a smooth 2 ms fade-in).
            if !wv.has_prev {
                plan.synthesize_channel(dst_mag, &mut wv.rng_l, syn_l);
                plan.synthesize_channel(dst_mag, &mut wv.rng_r, syn_r);
                wv.prev_half_l.copy_from_slice(&syn_l[hop..wlen]);
                wv.prev_half_r.copy_from_slice(&syn_r[hop..wlen]);
                wv.has_prev = true;
            }

            plan.synthesize_channel(dst_mag, &mut wv.rng_l, syn_l);
            plan.synthesize_channel(dst_mag, &mut wv.rng_r, syn_r);
        }

        for i in 0..hop {
            wv.out_l[i] = wv.prev_half_l[i] + syn_l[i];
            wv.out_r[i] = wv.prev_half_r[i] + syn_r[i];
        }
        wv.prev_half_l.copy_from_slice(&syn_l[hop..wlen]);
        wv.prev_half_r.copy_from_slice(&syn_r[hop..wlen]);
        wv.out_cursor = 0;
        wv.out_len = hop;

        if !self.settings.freeze {
            let stretch = self.settings.stretch.clamp(1.0, 10_000.0) as f64;
            if is_sample {
                let z = self.samples.zone(zone_idx as usize);
                let (lo, hi) = sample_region(&z.sample, self.settings.loop_start, self.settings.loop_end);
                let span = (hi - lo).max(1.0);
                let adv_norm = ((hop as f64) / stretch) / span;
                wv.read_pos = (wv.read_pos + adv_norm).rem_euclid(1.0);
            } else {
                let adv = ((hop as f64) / (self.sample_rate as f64)) / stretch;
                wv.read_pos = (wv.read_pos + adv).rem_euclid(1.0);
            }
        }
    }
}

fn sample_region(data: &SampleData, loop_start: f32, loop_end: f32) -> (f64, f64) {
    let len = data.len().max(1) as f64;
    let s = loop_start.clamp(0.0, 0.999) as f64;
    let e = loop_end.clamp(s as f32 + 0.001, 1.0) as f64;
    (s * len, (e * len).max(s * len + 1.0))
}

fn fill_sample_window(data: &SampleData, start_pos: f64, lo: f64, hi: f64, dst: &mut [f32]) {
    let total = data.len();
    if total == 0 {
        dst.fill(0.0);
        return;
    }
    let ch_l = data.guarded(0);
    let ch_r = if data.channels() > 1 { Some(data.guarded(1)) } else { None };
    let span = (hi - lo).max(1.0);
    let mut pos = lo + (start_pos - lo).rem_euclid(span);
    for out in dst.iter_mut() {
        let idx = (pos as usize).min(total - 1) + 1; // +1 for SampleData leading guard
        let s = match ch_r {
            Some(r) => 0.5 * (ch_l[idx] + r[idx]),
            None => ch_l[idx],
        };
        *out = s;
        pos += 1.0;
        if pos >= hi {
            pos = lo;
        }
    }
}

/// Render `dst.len()` samples of the slot's wavetable at C4 (261.6256 Hz) at normalized morph
/// position `pos` into the analysis window.
fn fill_wavetable_window(table: &Wavetable, pos: f32, sample_rate: f32, dst: &mut [f32]) {
    let c4_hz = note_to_hz(60.0);
    let sr = sample_rate.max(8_000.0);
    let inc = (c4_hz as f64) / (sr as f64);
    let level = Wavetable::level_for(c4_hz, sr);
    let n_frames = table.num_frames().max(1);
    let fpos = pos.clamp(0.0, 1.0) * (n_frames.saturating_sub(1) as f32);
    let f0 = (fpos as usize).min(n_frames - 1);
    let f1 = (f0 + 1).min(n_frames - 1);
    let frac = fpos - f0 as f32;
    let a = table.frame(level, f0);
    let b = table.frame(level, f1);

    let mut phase = 0.0f64;
    let fsize = FRAME_SIZE as f64;
    for out in dst.iter_mut() {
        let p = phase * fsize;
        let i0 = (p as usize) & (FRAME_SIZE - 1);
        let t = (p - (i0 as f64)) as f32;
        let k = i0 + GUARD_PRE;
        let sa = a[k] + (a[k + 1] - a[k]) * t;
        let sb = b[k] + (b[k + 1] - b[k]) * t;
        *out = sa + (sb - sa) * frac;
        phase += inc;
        if phase >= 1.0 {
            phase -= 1.0;
        }
    }
}

enum WorkerBackend {
    Threaded {
        shutdown: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
        cmd_tx: Producer<StretchCmd>,
        src_tx: Producer<SourceUpdate>,
        audio_rx: Vec<Consumer<StretchChunk>>,
    },
    Offline {
        cmd_tx: Producer<StretchCmd>,
        src_tx: Producer<SourceUpdate>,
        audio_rx: Vec<Consumer<StretchChunk>>,
        state: Box<WorkerState>,
    },
}

/// Non-destructive replay stash for 2× oversampling entry rollback.
#[derive(Default)]
struct RollbackStash {
    voice: usize,
    state: StretchVoice,
    /// Chunks popped from `rtrb` while recording the 1× pass (replayed on restore).
    recording: bool,
    chunks: [Option<StretchChunk>; 2],
    rec_len: usize,
    replay_pos: usize,
}

/// PaulStretch oscillator engine for one oscillator slot.
pub struct StretchEngine {
    sample_rate: f32,
    rate_scale: f32,
    settings: StretchSettings,
    table: Arc<Wavetable>,
    samples: Arc<SampleMap>,
    offline: bool,
    voice_mod: Arc<SharedVoiceMod>,
    backend: WorkerBackend,
    voices: [StretchVoice; MAX_VOICES],
    stash: RollbackStash,
    underruns: AtomicU64,
}

impl StretchEngine {
    /// Create a Stretch engine (rings + lightweight sleeping worker initialized off the audio
    /// thread; zero FFT plans allocated until a Stretch note actually plays).
    pub fn new(table: Arc<Wavetable>, samples: Arc<SampleMap>) -> Self {
        let voice_mod = Arc::new(SharedVoiceMod::new());
        let settings = StretchSettings::default();
        let backend = Self::build_backend(48_000.0, settings, table.clone(), samples.clone(), voice_mod.clone(), false);
        Self {
            sample_rate: 48_000.0,
            rate_scale: 1.0,
            settings,
            table,
            samples,
            offline: false,
            voice_mod,
            backend,
            voices: [StretchVoice::default(); MAX_VOICES],
            stash: RollbackStash::default(),
            underruns: AtomicU64::new(0),
        }
    }

    fn build_backend(
        sample_rate: f32,
        settings: StretchSettings,
        table: Arc<Wavetable>,
        samples: Arc<SampleMap>,
        voice_mod: Arc<SharedVoiceMod>,
        offline: bool,
    ) -> WorkerBackend {
        let (cmd_tx, cmd_rx) = RingBuffer::<StretchCmd>::new(256);
        let (src_tx, src_rx) = RingBuffer::<SourceUpdate>::new(64);
        let mut audio_tx = Vec::with_capacity(MAX_VOICES);
        let mut audio_rx = Vec::with_capacity(MAX_VOICES);
        for _ in 0..MAX_VOICES {
            let (tx, rx) = RingBuffer::<StretchChunk>::new(AUDIO_RING_CHUNKS);
            audio_tx.push(tx);
            audio_rx.push(rx);
        }

        let state = WorkerState::new(sample_rate, settings, table, samples, voice_mod, cmd_rx, src_rx, audio_tx);

        if offline {
            WorkerBackend::Offline { cmd_tx, src_tx, audio_rx, state: Box::new(state) }
        } else {
            let shutdown = Arc::new(AtomicBool::new(false));
            let shutdown_w = shutdown.clone();
            let handle = thread::Builder::new()
                .name("schachtel-stretch".into())
                .spawn(move || {
                    let mut st = state;
                    while !shutdown_w.load(Ordering::Relaxed) {
                        if !st.step_once() {
                            thread::sleep(Duration::from_millis(1));
                        }
                    }
                })
                .ok();
            WorkerBackend::Threaded { shutdown, handle, cmd_tx, src_tx, audio_rx }
        }
    }

    /// Enable or disable synchronous offline mode (used by `schachtel-render` and deterministic
    /// tests). Must be called off the audio thread.
    pub fn set_offline(&mut self, offline: bool) {
        if self.offline == offline {
            return;
        }
        self.stop_thread();
        self.offline = offline;
        self.backend = Self::build_backend(
            self.sample_rate,
            self.settings,
            self.table.clone(),
            self.samples.clone(),
            self.voice_mod.clone(),
            offline,
        );
        self.voices = [StretchVoice::default(); MAX_VOICES];
        self.stash = RollbackStash::default();
    }

    fn stop_thread(&mut self) {
        if let WorkerBackend::Threaded { shutdown, handle, .. } = &mut self.backend {
            shutdown.store(true, Ordering::Relaxed);
            if let Some(h) = handle.take() {
                let _ = h.join();
            }
        }
    }

    /// Set sample-rate scale (`1.0` normal, `0.5` during 2× oversampled rendering).
    #[inline]
    pub fn set_rate_scale(&mut self, scale: f32) {
        self.rate_scale = scale.clamp(0.25, 1.0);
    }

    /// True if the source-update ring can accept at least one more table/sample swap without
    /// dropping it.
    #[inline]
    pub fn can_accept_source(&self) -> bool {
        match &self.backend {
            WorkerBackend::Threaded { src_tx, .. } | WorkerBackend::Offline { src_tx, .. } => src_tx.slots() > 0,
        }
    }

    /// Number of audio-thread underruns observed since creation.
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    /// Update slot-level settings (allocation-free; pushes to worker if changed).
    pub fn set_settings(&mut self, settings: StretchSettings) {
        if self.settings != settings {
            self.settings = settings;
            self.push_cmd(StretchCmd::UpdateSettings(settings));
        }
    }

    /// Set per-voice spectral chain mod-matrix offsets (lock-free, applied once per STFT hop).
    #[inline]
    pub fn set_voice_mod(&mut self, voice: usize, m: StretchVoiceMod) {
        if voice < MAX_VOICES {
            self.voice_mod.set_chain_mod(voice, m);
        }
    }

    /// Swap the slot's wavetable and return the previous `Arc` so the caller can retire it off
    /// the audio thread (never drops `Arc` on the audio thread).
    pub fn swap_table(&mut self, table: Arc<Wavetable>) -> Arc<Wavetable> {
        let old = std::mem::replace(&mut self.table, table.clone());
        match &mut self.backend {
            WorkerBackend::Threaded { src_tx, .. } | WorkerBackend::Offline { src_tx, .. } => {
                let _ = src_tx.push(SourceUpdate::Table(table));
            }
        }
        old
    }

    /// Swap the slot's sample map and return the previous `Arc` so the caller can retire it off
    /// the audio thread (never drops `Arc` on the audio thread).
    pub fn swap_samples(&mut self, samples: Arc<SampleMap>) -> Arc<SampleMap> {
        let old = std::mem::replace(&mut self.samples, samples.clone());
        match &mut self.backend {
            WorkerBackend::Threaded { src_tx, .. } | WorkerBackend::Offline { src_tx, .. } => {
                let _ = src_tx.push(SourceUpdate::Samples(samples));
            }
        }
        old
    }

    /// Stop `voice` (called when amp envelope finishes or slot switches engine).
    pub fn stop_voice(&mut self, voice: usize) {
        if let Some(v) = self.voices.get_mut(voice) {
            if v.active {
                let gen = v.gen;
                v.active = false;
                v.started = false;
                v.fade = 0.0;
                v.cursor = CONTROL_BLOCK as u8;
                self.push_cmd(StretchCmd::StopVoice { voice: voice as u8, gen });
            }
        }
    }

    /// Save voice snapshot and begin recording popped chunks for non-destructive 2× rollback.
    pub fn save_voice_state(&mut self, voice: usize) {
        if let Some(&v) = self.voices.get(voice) {
            self.stash =
                RollbackStash { voice, state: v, recording: true, chunks: [None, None], rec_len: 0, replay_pos: 0 };
        }
    }

    /// Restore voice snapshot and arm replay of any chunks popped during the 1× pass.
    pub fn restore_voice_state(&mut self) {
        let voice = self.stash.voice;
        if let Some(v) = self.voices.get_mut(voice) {
            *v = self.stash.state;
        }
        self.stash.recording = false;
        self.stash.replay_pos = 0;
    }

    #[inline]
    fn push_cmd(&mut self, cmd: StretchCmd) {
        match &mut self.backend {
            WorkerBackend::Threaded { cmd_tx, .. } | WorkerBackend::Offline { cmd_tx, .. } => {
                let _ = cmd_tx.push(cmd);
            }
        }
    }

    /// Pop the next `CONTROL_BLOCK` stereo chunk for `voice` matching `gen`, using any stashed
    /// rollback replay chunk first, and draining stale chunks before triggering offline render.
    fn pop_chunk(&mut self, voice: usize, gen: u32) -> Option<StretchChunk> {
        // Replay stashed chunks after a 2× oversampling rollback.
        if !self.stash.recording && self.stash.voice == voice && self.stash.replay_pos < self.stash.rec_len {
            let ch = self.stash.chunks[self.stash.replay_pos].take();
            self.stash.replay_pos += 1;
            if let Some(c) = ch {
                if c.gen == gen {
                    return Some(c);
                }
            }
        }

        let popped = match &mut self.backend {
            WorkerBackend::Threaded { audio_rx, .. } => {
                let rx = audio_rx.get_mut(voice)?;
                let mut found = None;
                while let Ok(chunk) = rx.pop() {
                    if chunk.gen == gen {
                        found = Some(chunk);
                        break;
                    }
                }
                found
            }
            WorkerBackend::Offline { audio_rx, state, .. } => {
                let rx = audio_rx.get_mut(voice)?;
                // Drain stale chunks from previous notes FIRST so `ensure_voice_ready` sees an
                // empty ring on steal/retrigger.
                let mut found = None;
                while let Ok(chunk) = rx.pop() {
                    if chunk.gen == gen {
                        found = Some(chunk);
                        break;
                    }
                }
                if found.is_none() {
                    state.ensure_voice_ready(voice);
                    while let Ok(chunk) = rx.pop() {
                        if chunk.gen == gen {
                            found = Some(chunk);
                            break;
                        }
                    }
                }
                found
            }
        };

        if let Some(ch) = popped {
            if self.stash.recording && self.stash.voice == voice && self.stash.rec_len < 2 {
                self.stash.chunks[self.stash.rec_len] = Some(ch);
                self.stash.rec_len += 1;
            }
        }
        popped
    }

    /// Advance the 1× buffered stereo stream for `voice` by one sample. Returns `(raw_l, raw_r, ok)`.
    #[inline]
    fn next_base_sample(&mut self, voice: usize, gen: u32) -> (f32, f32, bool) {
        if self.voices[voice].cursor as usize >= CONTROL_BLOCK {
            if let Some(ch) = self.pop_chunk(voice, gen) {
                let av = &mut self.voices[voice];
                av.cur_l = ch.l;
                av.cur_r = ch.r;
                av.cursor = 0;
                av.started = true;
            } else {
                let av = &mut self.voices[voice];
                return (av.raw_l, av.raw_r, false);
            }
        }
        let av = &mut self.voices[voice];
        let idx = av.cursor as usize;
        av.cursor += 1;
        av.prev_l = av.raw_l;
        av.prev_r = av.raw_r;
        av.raw_l = av.cur_l[idx];
        av.raw_r = av.cur_r[idx];
        (av.raw_l, av.raw_r, true)
    }
}

impl Drop for StretchEngine {
    fn drop(&mut self) {
        self.stop_thread();
    }
}

impl Engine for StretchEngine {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate.max(8_000.0);
        self.push_cmd(StretchCmd::SetSampleRate(self.sample_rate));
        for v in 0..MAX_VOICES {
            self.stop_voice(v);
        }
        self.stash = RollbackStash::default();
    }

    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32) {
        let Some(av) = self.voices.get_mut(voice) else {
            return;
        };
        let gen = av.gen.wrapping_add(1).max(1);
        *av = StretchVoice {
            active: true,
            gen,
            started: false,
            fade: 0.0,
            raw_l: 0.0,
            raw_r: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            os_frac: 0.0,
            cur_l: [0.0; CONTROL_BLOCK],
            cur_r: [0.0; CONTROL_BLOCK],
            cursor: CONTROL_BLOCK as u8,
        };
        let vel = (velocity.clamp(0.0, 1.0) * 127.0).round() as u8;
        let pos = self.settings.pos.clamp(0.0, 1.0);
        self.voice_mod.set(voice, note_to_hz(note as f32), pos);
        self.push_cmd(StretchCmd::NoteOn { voice: voice as u8, gen, note, vel, seed, pos });
    }

    fn note_off(&mut self, _voice: usize) {}

    fn process(
        &mut self,
        voice: usize,
        out: [&mut [f32]; 2],
        mods: &ModFrame,
        pm: Option<&[f32]>,
        mut mono: Option<&mut [f32]>,
    ) {
        let n = out[0].len();
        if n == 0 || voice >= MAX_VOICES || !self.voices[voice].active {
            if let Some(m) = mono.as_deref_mut() {
                m[..n].fill(0.0);
            }
            return;
        }

        // Publish continuous freq_hz (unscaled by 2× OS rate_scale) & pos via lock-free atomics.
        let rate_scale = self.rate_scale;
        let true_freq_hz = (mods.freq_hz[1] / rate_scale).max(8.0);
        let pos = mods.position[1].clamp(0.0, 1.0);
        self.voice_mod.set(voice, true_freq_hz, pos);

        let gen = self.voices[voice].gen;
        let (pan_l, pan_r) = pan_gains(mods.pan);
        let lvl0 = mods.level[0];
        let lvl_step = (mods.level[1] - lvl0) / (n as f32);
        let fade_step = rate_scale / FADE_SAMPLES;

        let mut had_underrun = false;
        if (rate_scale - 1.0).abs() < 1e-4 {
            for idx in 0..n {
                let (rl, rr, ok) = self.next_base_sample(voice, gen);
                let av = &mut self.voices[voice];
                if ok {
                    av.fade = (av.fade + fade_step).min(1.0);
                } else {
                    if av.started && !had_underrun {
                        had_underrun = true;
                        self.underruns.fetch_add(1, Ordering::Relaxed);
                    }
                    av.fade = (av.fade - fade_step).max(0.0);
                }
                let sl = rl * av.fade;
                let sr = rr * av.fade;
                let lvl = lvl0 + lvl_step * (idx as f32);
                let am = pm.map_or(1.0, |p| p[idx]);
                out[0][idx] += sl * lvl * pan_l * am;
                out[1][idx] += sr * lvl * pan_r * am;
                if let Some(m) = mono.as_deref_mut() {
                    m[idx] = 0.5 * (sl + sr) * am;
                }
            }
        } else {
            // 2× oversampled path: advance 1× stream by `rate_scale` (0.5) per output sample
            // with forward linear interpolation between `prev` and `raw`.
            for idx in 0..n {
                let mut frac = self.voices[voice].os_frac + rate_scale;
                let mut ok = true;
                while frac >= 1.0 {
                    frac -= 1.0;
                    let (_, _, step_ok) = self.next_base_sample(voice, gen);
                    ok &= step_ok;
                }
                let av = &mut self.voices[voice];
                av.os_frac = frac;
                if ok {
                    av.fade = (av.fade + fade_step).min(1.0);
                } else {
                    if av.started && !had_underrun {
                        had_underrun = true;
                        self.underruns.fetch_add(1, Ordering::Relaxed);
                    }
                    av.fade = (av.fade - fade_step).max(0.0);
                }
                let rl = av.prev_l + (av.raw_l - av.prev_l) * frac;
                let rr = av.prev_r + (av.raw_r - av.prev_r) * frac;
                let sl = rl * av.fade;
                let sr = rr * av.fade;
                let lvl = lvl0 + lvl_step * (idx as f32);
                let am = pm.map_or(1.0, |p| p[idx]);
                out[0][idx] += sl * lvl * pan_l * am;
                out[1][idx] += sr * lvl * pan_r * am;
                if let Some(m) = mono.as_deref_mut() {
                    m[idx] = 0.5 * (sl + sr) * am;
                }
            }
        }
    }

    fn shift_phase(&mut self, _voice: usize, _radians: f64) {}

    fn reset(&mut self) {
        for v in 0..MAX_VOICES {
            self.stop_voice(v);
        }
        self.stash = RollbackStash::default();
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use schachtel_dsp::interp::InterpMode;
    use schachtel_dsp::sample::SampleData;
    use schachtel_dsp::wavetable::basic_shapes;

    fn sine_sample_map(freq: f32, sr: f32, secs: f32) -> Arc<SampleMap> {
        let n = (sr * secs) as usize;
        let data: Vec<f32> = (0..n).map(|i| 0.8 * (TAU * freq * (i as f32) / sr).sin()).collect();
        let sd = Arc::new(SampleData::from_channels(&[&data], sr).unwrap());
        Arc::new(SampleMap::single(sd))
    }

    fn test_mods(freq_hz: f32, level: f32, pos: f32) -> ModFrame {
        ModFrame {
            freq_hz: [freq_hz, freq_hz],
            level: [level, level],
            pan: 0.0,
            position: [pos, pos],
            unison: 1,
            detune_cents: 0.0,
            width: 0.0,
            interp: InterpMode::Hermite,
            fm_hz: 0.0,
        }
    }

    #[test]
    fn offline_stretch_renders_clean_audio_and_freeze_stays_stable() {
        let sr = 48_000.0;
        let wt = Arc::new(basic_shapes());
        let smp = sine_sample_map(440.0, sr, 0.5);
        let mut eng = StretchEngine::new(wt, smp);
        eng.set_offline(true);
        eng.prepare(sr, CONTROL_BLOCK);
        eng.set_settings(StretchSettings {
            source: StretchSource::Sample,
            window: StretchWindow::W4096,
            freeze: true,
            stretch: 16.0,
            pos: 0.25,
            ..Default::default()
        });
        eng.note_on(0, 60, 1.0, 12345);

        let mods = test_mods(note_to_hz(60.0), 1.0, 0.25);
        let mut l = vec![0.0f32; CONTROL_BLOCK];
        let mut r = vec![0.0f32; CONTROL_BLOCK];
        let mut early_sq = 0.0f64;
        let mut late_sq = 0.0f64;
        for b in 0..1500 {
            l.fill(0.0);
            r.fill(0.0);
            eng.process(0, [&mut l, &mut r], &mods, None, None);
            assert!(l.iter().all(|x| x.is_finite()) && r.iter().all(|x| x.is_finite()));
            let sq: f64 = l.iter().map(|&x| (x as f64) * (x as f64)).sum();
            if (300..700).contains(&b) {
                early_sq += sq;
            } else if (1100..1500).contains(&b) {
                late_sq += sq;
            }
        }
        assert_eq!(eng.underruns(), 0);
        let early_rms = (early_sq / (400.0 * CONTROL_BLOCK as f64)).sqrt();
        let late_rms = (late_sq / (400.0 * CONTROL_BLOCK as f64)).sqrt();
        assert!(early_rms > 0.15, "expected audible freeze output, got {early_rms:.4}");
        let db = 20.0 * (late_rms / early_rms).log10();
        assert!(db.abs() < 2.0, "freeze level drifted by {db:.2} dB");
    }

    #[test]
    fn sub_block_rendering_is_bit_identical_to_full_block() {
        let sr = 48_000.0;
        let run = |chunk_sizes: &[usize]| -> Vec<f32> {
            let wt = Arc::new(basic_shapes());
            let smp = sine_sample_map(440.0, sr, 0.5);
            let mut eng = StretchEngine::new(wt, smp);
            eng.set_offline(true);
            eng.prepare(sr, CONTROL_BLOCK);
            eng.set_settings(StretchSettings {
                source: StretchSource::Wavetable,
                window: StretchWindow::W4096,
                ..Default::default()
            });
            eng.note_on(0, 60, 1.0, 999);
            let mods = test_mods(note_to_hz(60.0), 1.0, 0.25);
            let mut out = Vec::new();
            let mut r = [0.0f32; CONTROL_BLOCK];
            for &sz in chunk_sizes {
                let mut l = vec![0.0f32; sz];
                r[..sz].fill(0.0);
                eng.process(0, [&mut l, &mut r[..sz]], &mods, None, None);
                out.extend_from_slice(&l);
            }
            out
        };
        let a = run(&[32, 32, 32, 32]);
        let b = run(&[7, 13, 12, 19, 13, 5, 27, 32]);
        assert_eq!(a.len(), b.len());
        for (i, (&x, &y)) in a.iter().zip(b.iter()).enumerate() {
            assert!((x - y).abs() < 1e-6, "mismatch at sample {i}: {x} vs {y}");
        }
    }

    #[test]
    fn offline_retrigger_does_not_stall_with_silence() {
        let sr = 48_000.0;
        let wt = Arc::new(basic_shapes());
        let smp = sine_sample_map(440.0, sr, 0.5);
        let mut eng = StretchEngine::new(wt, smp);
        eng.set_offline(true);
        eng.prepare(sr, CONTROL_BLOCK);
        eng.set_settings(StretchSettings { window: StretchWindow::W4096, ..Default::default() });
        eng.note_on(0, 60, 1.0, 11);
        let mods = test_mods(note_to_hz(60.0), 1.0, 0.25);
        let mut l = vec![0.0f32; CONTROL_BLOCK];
        let mut r = vec![0.0f32; CONTROL_BLOCK];
        eng.process(0, [&mut l, &mut r], &mods, None, None);
        // Immediate retrigger on the same voice while stale chunks remain in the ring.
        eng.note_on(0, 72, 1.0, 22);
        l.fill(0.0);
        r.fill(0.0);
        eng.process(0, [&mut l, &mut r], &test_mods(note_to_hz(72.0), 1.0, 0.25), None, None);
        let energy: f32 = l.iter().map(|x| x * x).sum();
        assert!(energy > 1e-5, "expected immediate audio on retrigger, got energy={energy}");
        assert_eq!(eng.underruns(), 0);
    }

    #[test]
    fn threaded_16_voices_w65536_renders_with_zero_underruns() {
        let sr = 48_000.0;
        let wt = Arc::new(basic_shapes());
        let smp = sine_sample_map(261.6256, sr, 1.5);
        let mut eng = StretchEngine::new(wt, smp);
        eng.prepare(sr, CONTROL_BLOCK);
        eng.set_settings(StretchSettings {
            source: StretchSource::Wavetable,
            window: StretchWindow::W65536,
            freeze: false,
            stretch: 20.0,
            pos: 0.25,
            ..Default::default()
        });
        for v in 0..MAX_VOICES {
            eng.note_on(v, 48 + v as u8, 0.9, 1000 + v as u32);
        }
        // Wait briefly for the worker thread to prime all 16 voices' first hops.
        thread::sleep(Duration::from_millis(200));

        let mut l = vec![0.0f32; CONTROL_BLOCK];
        let mut r = vec![0.0f32; CONTROL_BLOCK];
        let mut peak = 0.0f32;
        for b in 0..375 {
            l.fill(0.0);
            r.fill(0.0);
            for v in 0..MAX_VOICES {
                let mods = test_mods(note_to_hz(48.0 + v as f32), 0.25, 0.25);
                eng.process(v, [&mut l, &mut r], &mods, None, None);
            }
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
            if b % 4 == 3 {
                thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(peak > 0.1, "expected audible 16-voice chord, peak={peak:.4}");
        assert_eq!(eng.underruns(), 0, "expected 0 underruns at W=65536 with 16 voices");
    }
}

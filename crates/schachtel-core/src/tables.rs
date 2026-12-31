//! Wavetable and sample loading off the audio thread. A worker thread (spawned with the [`crate::Synth`],
//! joined when it drops) reads WAV files, builds mipmaps and hands finished tables to the audio
//! thread through a lock-free `rtrb` queue. Replaced tables travel back through a second queue and
//! are dropped on the worker, so the audio thread never frees memory. Slots loading the same file
//! share one `Arc`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use realfft::num_complex::Complex;
use realfft::RealFftPlanner;
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use schachtel_dsp::sample::SampleData;
use schachtel_dsp::wavetable::{Wavetable, FRAME_SIZE, GUARD_PRE, MAX_FRAMES};
use schachtel_engines::{SampleMap, Zone};

use crate::patch::{IrSource, SampleSource, TableRef, WtImport};
use schachtel_dsp::fx::PreparedIr;

/// Name of the built-in sine → saw → square table.
pub const BUILTIN_BASIC: &str = "Basic Shapes";
/// Longest WAV accepted as a single cycle of arbitrary length (resampled to 2048).
const MAX_SINGLE_CYCLE: usize = 8192;
/// How often a sample that failed to load is tried again (e.g. a project restored while its
/// drive was not mounted yet), until it loads or the slot gets another source.
pub const SAMPLE_RETRY_EVERY: Duration = Duration::from_secs(1);

/// Slot number of the noise source's sample in [`TableLoader::load_sample`] (after osc 1–3).
pub const NOISE_SLOT: usize = 3;

/// Shared data an osc slot plays: a wavetable or a sample.
pub(crate) enum Payload {
    Table(Arc<Wavetable>),
    Sample(Arc<SampleMap>),
    /// A user impulse response for the Convolve of rack `slot - IR_SLOT_BASE`; `None` = built-in.
    Ir(Option<Arc<PreparedIr>>),
    /// The microtuning table; `None` = 12-TET.
    Tuning(Option<Arc<crate::tuning::Tuning>>),
}

/// `TableMsg::slot` of the first rack's IR (main, bus 1, bus 2 follow).
pub(crate) const IR_SLOT_BASE: usize = 100;

/// `TableMsg::slot` of the tuning table.
pub(crate) const TUNING_SLOT: usize = 200;

/// Finished data for an osc slot, travelling to the audio thread.
pub(crate) struct TableMsg {
    pub slot: usize,
    pub data: Payload,
}

/// Audio-thread ends of the queues.
pub(crate) struct AudioSide {
    pub incoming: Consumer<TableMsg>,
    pub garbage: Producer<Payload>,
}

type Done = Option<mpsc::Sender<Result<(), String>>>;

enum Request {
    Load {
        slot: usize,
        source: TableRef,
        done: Done,
    },
    /// The level-0 frames of `source` (wavetable editor); nothing goes to the audio thread.
    Frames {
        source: TableRef,
        done: mpsc::Sender<Result<Vec<f32>, String>>,
    },
    /// `None` = no sample (silence).
    LoadSample {
        slot: usize,
        source: Option<SampleSource>,
        done: Done,
    },
    /// A rack's Convolve IR (`None` = built-in), prepared for the current sample rate.
    LoadIr {
        rack: usize,
        source: Option<IrSource>,
        done: Done,
    },
    /// The microtuning (`None` = 12-TET), parsed and built on the worker.
    LoadTuning {
        source: Option<crate::tuning::TuningSource>,
        done: Done,
    },
    Shutdown,
}

/// Last load error, readable from the main thread (UI / logs).
type LastError = Arc<Mutex<Option<String>>>;

/// Owns the worker thread; joins it on drop.
pub(crate) struct Worker {
    tx: mpsc::Sender<Request>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.tx.send(Request::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Handle for requesting table loads (main/UI thread). Cheap to clone, `Send + Sync`.
#[derive(Clone)]
pub struct TableLoader {
    tx: mpsc::Sender<Request>,
    last_error: LastError,
    /// The synth's sample rate (`f32` bits), set by `Synth::prepare`; IRs are built for it.
    sample_rate: Arc<AtomicU32>,
}

impl std::fmt::Debug for TableLoader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TableLoader")
    }
}

impl TableLoader {
    /// Load `source` into osc `slot` (0..3) in the background. The receiver yields once the table
    /// is built and queued for the audio thread (it is installed at the start of the next block).
    pub fn load(&self, slot: usize, source: TableRef) -> mpsc::Receiver<Result<(), String>> {
        let (done, rx) = mpsc::channel();
        if self.tx.send(Request::Load { slot, source, done: Some(done) }).is_err() {
            let (d, r) = mpsc::channel();
            let _ = d.send(Err("table worker is not running".into()));
            return r;
        }
        rx
    }

    /// Fire-and-forget load; never blocks (safe where the caller must not wait, e.g. a plugin's
    /// `initialize` that a host may call on the audio thread). Failures go to
    /// [`last_error`](Self::last_error).
    pub fn load_detached(&self, slot: usize, source: TableRef) {
        let _ = self.tx.send(Request::Load { slot, source, done: None });
    }

    /// The most recent load error (cleared by reading it).
    pub fn take_last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|mut e| e.take())
    }

    /// Like [`load`](Self::load) but waits for the result (never call from the audio thread).
    pub fn load_blocking(&self, slot: usize, source: TableRef) -> Result<(), String> {
        self.load(slot, source).recv().unwrap_or_else(|_| Err("table worker stopped".into()))
    }

    /// Load the sampler source of osc `slot` (0..3, or [`NOISE_SLOT`] for the noise sample) in the background: a WAV file or key/velocity
    /// zones; `None` clears it. Notes still playing the old source in that slot fade out (~2 ms).
    pub fn load_sample(&self, slot: usize, source: Option<SampleSource>) -> mpsc::Receiver<Result<(), String>> {
        let (done, rx) = mpsc::channel();
        if self.tx.send(Request::LoadSample { slot, source, done: Some(done) }).is_err() {
            let (d, r) = mpsc::channel();
            let _ = d.send(Err("table worker is not running".into()));
            return r;
        }
        rx
    }

    /// The frames of `source` as `frames × 2048` samples, as the oscillator plays them (DC
    /// removed, peak 1), built on the worker. For the wavetable editor.
    pub fn table_samples(&self, source: TableRef) -> mpsc::Receiver<Result<Vec<f32>, String>> {
        let (done, rx) = mpsc::channel();
        if let Err(mpsc::SendError(Request::Frames { done, .. })) = self.tx.send(Request::Frames { source, done }) {
            let _ = done.send(Err("table worker is not running".into()));
        }
        rx
    }

    /// Tell the worker the synth's sample rate (user IRs are resampled to it).
    pub(crate) fn set_sample_rate(&self, sr: f32) {
        self.sample_rate.store(sr.to_bits(), Ordering::Relaxed);
    }

    /// Load the user impulse response of rack `rack` (0 = main, 1 / 2 = FX bus 1 / 2) in the
    /// background: decoded, resampled to the current rate and FFT-prepared on the worker; `None`
    /// returns to the built-in IRs. Call again after a sample-rate change.
    pub fn load_ir(&self, rack: usize, source: Option<IrSource>) -> mpsc::Receiver<Result<(), String>> {
        let (done, rx) = mpsc::channel();
        if self.tx.send(Request::LoadIr { rack, source, done: Some(done) }).is_err() {
            let (d, r) = mpsc::channel();
            let _ = d.send(Err("table worker is not running".into()));
            return r;
        }
        rx
    }

    /// Fire-and-forget [`load_ir`](Self::load_ir) (never blocks).
    pub fn load_ir_detached(&self, rack: usize, source: Option<IrSource>) {
        let _ = self.tx.send(Request::LoadIr { rack, source, done: None });
    }

    /// Like [`load_ir`](Self::load_ir) but waits for the result (never on the audio thread).
    pub fn load_ir_blocking(&self, rack: usize, source: Option<IrSource>) -> Result<(), String> {
        self.load_ir(rack, source).recv().unwrap_or_else(|_| Err("table worker stopped".into()))
    }

    /// Load the microtuning (`None` = 12-TET) in the background: the Scala files are parsed and
    /// turned into a note table on the worker, never on the audio thread.
    pub fn load_tuning(&self, source: Option<crate::tuning::TuningSource>) -> mpsc::Receiver<Result<(), String>> {
        let (done, rx) = mpsc::channel();
        if self.tx.send(Request::LoadTuning { source, done: Some(done) }).is_err() {
            let (d, r) = mpsc::channel();
            let _ = d.send(Err("table worker is not running".into()));
            return r;
        }
        rx
    }

    /// Fire-and-forget [`load_tuning`](Self::load_tuning) (never blocks).
    pub fn load_tuning_detached(&self, source: Option<crate::tuning::TuningSource>) {
        let _ = self.tx.send(Request::LoadTuning { source, done: None });
    }

    /// Like [`load_tuning`](Self::load_tuning) but waits for the result (never on the audio thread).
    pub fn load_tuning_blocking(&self, source: Option<crate::tuning::TuningSource>) -> Result<(), String> {
        self.load_tuning(source).recv().unwrap_or_else(|_| Err("table worker stopped".into()))
    }

    /// Fire-and-forget [`load_sample`](Self::load_sample) (never blocks).
    pub fn load_sample_detached(&self, slot: usize, source: Option<SampleSource>) {
        let _ = self.tx.send(Request::LoadSample { slot, source, done: None });
    }

    /// Like [`load_sample`](Self::load_sample) but waits for the result (never on the audio thread).
    pub fn load_sample_blocking(&self, slot: usize, source: Option<SampleSource>) -> Result<(), String> {
        self.load_sample(slot, source).recv().unwrap_or_else(|_| Err("table worker stopped".into()))
    }
}

/// Spawn the worker. `basic` is the shared built-in table already used by the slots.
pub(crate) fn spawn(basic: Arc<Wavetable>) -> (Worker, AudioSide, TableLoader) {
    let (tx, rx) = mpsc::channel::<Request>();
    let (prod, incoming) = RingBuffer::<TableMsg>::new(16);
    let (garbage, garbage_rx) = RingBuffer::<Payload>::new(64);
    let last_error: LastError = Arc::new(Mutex::new(None));
    let errors = last_error.clone();
    let sample_rate = Arc::new(AtomicU32::new(48_000f32.to_bits()));
    let rate = sample_rate.clone();
    let handle = std::thread::Builder::new()
        .name("schachtel-worker".into())
        .spawn(move || worker_loop(rx, prod, garbage_rx, basic, errors, rate))
        .ok();
    (Worker { tx: tx.clone(), handle }, AudioSide { incoming, garbage }, TableLoader { tx, last_error, sample_rate })
}

type Pending = VecDeque<(TableMsg, Done)>;

fn worker_loop(
    rx: mpsc::Receiver<Request>,
    mut to_audio: Producer<TableMsg>,
    mut garbage: Consumer<Payload>,
    basic: Arc<Wavetable>,
    last_error: LastError,
    sample_rate: Arc<AtomicU32>,
) {
    let mut cache = TableCache::new(basic);
    let mut pending: Pending = VecDeque::new();
    // Per osc slot and the noise: a sample source that failed to load, and when it was last tried.
    let mut retry: [Option<(SampleSource, Instant)>; 4] = Default::default();
    let fail = |e: String, done: Done| {
        if let Ok(mut le) = last_error.lock() {
            *le = Some(e.clone());
        }
        if let Some(d) = done {
            let _ = d.send(Err(e));
        }
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(Request::Load { slot, source, done }) => match guard(|| cache.get(&source)) {
                Ok(table) => pending.push_back((TableMsg { slot, data: Payload::Table(table) }, done)),
                Err(e) => fail(e, done),
            },
            Ok(Request::Frames { source, done }) => {
                let _ = done.send(guard(|| cache.get(&source)).map(|t| table_frames(&t)));
            }
            Ok(Request::LoadSample { slot, source, done }) => {
                // A newer request for the slot replaces any retry.
                if let Some(r) = retry.get_mut(slot) {
                    *r = None;
                }
                match guard(|| cache.sample_map(source.as_ref())) {
                    Ok(sample) => pending.push_back((TableMsg { slot, data: Payload::Sample(sample) }, done)),
                    Err(e) => {
                        if let (Some(r), Some(src)) = (retry.get_mut(slot), source) {
                            *r = Some((src, Instant::now()));
                        }
                        fail(e, done)
                    }
                }
            }
            Ok(Request::LoadIr { rack, source, done }) => {
                let sr = f32::from_bits(sample_rate.load(Ordering::Relaxed));
                let built = match &source {
                    Some(src) => guard(|| crate::ir::prepare_user_ir(src, sr)).map(Some),
                    None => Ok(None),
                };
                match built {
                    Ok(ir) => pending.push_back((TableMsg { slot: IR_SLOT_BASE + rack, data: Payload::Ir(ir) }, done)),
                    Err(e) => fail(e, done),
                }
            }
            Ok(Request::LoadTuning { source, done }) => {
                let built = match &source {
                    Some(src) => guard(|| crate::tuning::Tuning::from_source(src)).map(|t| Some(Arc::new(t))),
                    None => Ok(None),
                };
                match built {
                    Ok(t) => pending.push_back((TableMsg { slot: TUNING_SLOT, data: Payload::Tuning(t) }, done)),
                    Err(e) => fail(e, done),
                }
            }
            Ok(Request::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        for (slot, r) in retry.iter_mut().enumerate() {
            let Some((source, last)) = r else { continue };
            if last.elapsed() < SAMPLE_RETRY_EVERY {
                continue;
            }
            match guard(|| cache.sample_map(Some(source))) {
                Ok(sample) => {
                    pending.push_back((TableMsg { slot, data: Payload::Sample(sample) }, None));
                    *r = None;
                }
                Err(_) => *last = Instant::now(),
            }
        }
        while let Some((msg, done)) = pending.pop_front() {
            match to_audio.push(msg) {
                Ok(()) => {
                    if let Some(d) = done {
                        let _ = d.send(Ok(()));
                    }
                }
                Err(PushError::Full(msg)) => {
                    pending.push_front((msg, done));
                    break;
                }
            }
        }
        while let Ok(old) = garbage.pop() {
            drop(old);
        }
        cache.prune();
    }
}

/// Run one load, turning a panic in a decoder or analysis step into an error so the worker (and
/// every later load) survives a malformed file.
fn guard<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err("the file could not be read".into()))
}

/// Built-in tables (kept alive), file tables and samples (shared while any slot uses them).
struct TableCache {
    builtin: HashMap<String, Arc<Wavetable>>,
    files: HashMap<PathBuf, Weak<Wavetable>>,
    imports: HashMap<(PathBuf, WtImport), Weak<Wavetable>>,
    cycles: HashMap<Vec<PathBuf>, Weak<Wavetable>>,
    samples: HashMap<PathBuf, Weak<SampleData>>,
    silent: Arc<SampleData>,
}

impl TableCache {
    fn new(basic: Arc<Wavetable>) -> Self {
        let mut builtin = HashMap::new();
        builtin.insert(BUILTIN_BASIC.to_string(), basic);
        Self {
            builtin,
            files: HashMap::new(),
            imports: HashMap::new(),
            cycles: HashMap::new(),
            samples: HashMap::new(),
            silent: Arc::new(SampleData::silent()),
        }
    }

    /// The map for `source` (`None` = silence). Files shared with other slots/zones load once.
    fn sample_map(&mut self, source: Option<&SampleSource>) -> Result<Arc<SampleMap>, String> {
        let Some(source) = source else { return Ok(Arc::new(SampleMap::single(self.silent.clone()))) };
        if let SampleSource::Embedded { data, .. } = source {
            let bytes = crate::b64::decode(data).ok_or("the embedded sample is damaged")?;
            let w = crate::wav::decode(&bytes)?;
            let sample = SampleData::from_interleaved(&w.samples, w.channels, w.sample_rate as f32)
                .ok_or("the embedded sample is too long or has an invalid rate")?;
            return Ok(Arc::new(SampleMap::single(Arc::new(sample))));
        }
        let mut zones = Vec::new();
        for z in source.zones().into_iter().take(u16::MAX as usize) {
            zones.push(Zone {
                sample: self.sample(&z.path)?,
                root: z.root.min(127) as f32,
                keys: z.keys.map(|k| k.min(127)),
                vels: z.vels.map(|v| v.min(127)),
                tune: if z.tune.is_finite() { z.tune.clamp(-1200.0, 1200.0) } else { 0.0 },
                gain: if z.gain_db.is_finite() { 10f32.powf(z.gain_db.clamp(-96.0, 24.0) / 20.0) } else { 1.0 },
            });
        }
        Ok(Arc::new(SampleMap::new(zones)))
    }

    fn sample(&mut self, path: &Path) -> Result<Arc<SampleData>, String> {
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(s) = self.samples.get(&key).and_then(Weak::upgrade) {
            return Ok(s);
        }
        let s = Arc::new(load_sample_wav(&key).map_err(|e| e.to_string())?);
        self.samples.insert(key, Arc::downgrade(&s));
        Ok(s)
    }

    fn get(&mut self, source: &TableRef) -> Result<Arc<Wavetable>, String> {
        match source {
            TableRef::Builtin { name } => {
                if let Some(t) = self.builtin.get(name) {
                    return Ok(t.clone());
                }
                if let Some(wt) = builtin_table(name) {
                    let arc = Arc::new(wt);
                    self.builtin.insert(name.clone(), arc.clone());
                    return Ok(arc);
                }
                Err(format!("unknown built-in table {name:?}"))
            }
            TableRef::File { path } => {
                let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
                if let Some(t) = self.files.get(&key).and_then(Weak::upgrade) {
                    return Ok(t);
                }
                let t = Arc::new(load_wav(&key)?);
                self.files.insert(key, Arc::downgrade(&t));
                Ok(t)
            }
            TableRef::Import { path, import } => {
                let key = (std::fs::canonicalize(path).unwrap_or_else(|_| path.clone()), *import);
                if let Some(t) = self.imports.get(&key).and_then(Weak::upgrade) {
                    return Ok(t);
                }
                let t = Arc::new(load_import(&key.0, *import)?);
                self.imports.insert(key, Arc::downgrade(&t));
                Ok(t)
            }
            TableRef::Embedded { name, frames, data } => {
                let samples = decode_embedded_samples(name, *frames, data)?;
                Wavetable::from_samples(name.clone(), &samples).map(Arc::new).map_err(|e| e.to_string())
            }
            // Written by a newer version: play the default table rather than fail the preset.
            TableRef::Unknown => self.get(&TableRef::default()),
            TableRef::Cycles { paths } => {
                let key: Vec<PathBuf> = paths
                    .iter()
                    .take(MAX_FRAMES)
                    .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
                    .collect();
                if let Some(t) = self.cycles.get(&key).and_then(Weak::upgrade) {
                    return Ok(t);
                }
                let t = Arc::new(load_cycles(&key)?);
                self.cycles.insert(key, Arc::downgrade(&t));
                Ok(t)
            }
        }
    }

    fn prune(&mut self) {
        self.files.retain(|_, w| w.strong_count() > 0);
        self.imports.retain(|_, w| w.strong_count() > 0);
        self.cycles.retain(|_, w| w.strong_count() > 0);
        self.samples.retain(|_, w| w.strong_count() > 0);
    }
}

/// The level-0 frames of `table`, concatenated (`frames × 2048`).
pub fn table_frames(table: &Wavetable) -> Vec<f32> {
    let mut out = Vec::with_capacity(table.num_frames() * FRAME_SIZE);
    for fi in 0..table.num_frames() {
        out.extend_from_slice(&table.frame(0, fi)[GUARD_PRE..GUARD_PRE + FRAME_SIZE]);
    }
    out
}

/// Decode base64 little-endian f32 frames (`1..=256` frames of [`FRAME_SIZE`]), checking sizes
/// before allocating.
pub fn decode_embedded_samples(name: &str, frames: u32, data: &str) -> Result<Vec<f32>, String> {
    let n = frames as usize;
    if n == 0 || n > MAX_FRAMES || data.len() != (n * FRAME_SIZE * 4).div_ceil(3) * 4 {
        return Err(format!("embedded wavetable {name:?}: wrong size for {n} frames"));
    }
    let bytes = crate::b64::decode(data).ok_or("embedded wavetable: bad base64")?;
    if bytes.len() != n * FRAME_SIZE * 4 {
        return Err(format!("embedded wavetable {name:?}: {} bytes for {n} frames", bytes.len()));
    }
    Ok(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// An embedded table source holding `samples` (`frames × 2048`, at most 256 frames).
pub fn embed_samples(name: &str, samples: &[f32]) -> Result<TableRef, String> {
    let n = samples.len() / FRAME_SIZE;
    if n == 0 || n > MAX_FRAMES || !samples.len().is_multiple_of(FRAME_SIZE) {
        return Err(format!("a wavetable needs 1..={MAX_FRAMES} frames of {FRAME_SIZE} samples"));
    }
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for v in samples {
        bytes.extend_from_slice(&(if v.is_finite() { *v } else { 0.0 }).to_le_bytes());
    }
    Ok(TableRef::Embedded { name: name.to_string(), frames: n as u32, data: crate::b64::encode(&bytes).into() })
}

/// Built-in table by name (allocates; off the audio thread).
pub fn builtin_table(name: &str) -> Option<Wavetable> {
    schachtel_dsp::wavetable::builtin_by_name(name)
}

/// Why a sample file could not be loaded.
#[derive(Clone, Debug, PartialEq)]
pub enum SampleError {
    /// Not audio we decode. `format` names what the bytes are ("MP4/M4A") or is "unknown".
    UnsupportedFormat { path: PathBuf, format: &'static str },
    /// An audio file (or path) that can't be read: missing, truncated, or an encoding we don't decode.
    Unreadable { path: PathBuf, reason: String },
}

impl std::fmt::Display for SampleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match self {
            Self::UnsupportedFormat { path, format: "unknown" } => {
                write!(
                    f,
                    "{}: not an audio file schachtel can read, please use WAV, AIFF, FLAC, MP3 or Ogg",
                    name(path)
                )
            }
            Self::UnsupportedFormat { path, format } => {
                write!(f, "{}: {format} is not supported, please use WAV, AIFF, FLAC, MP3 or Ogg", name(path))
            }
            Self::Unreadable { path, reason } => write!(f, "{}: {reason}", name(path)),
        }
    }
}

impl std::error::Error for SampleError {}

/// The audio container the first bytes of a file belong to, if recognised.
pub fn sniff_audio_format(head: &[u8]) -> Option<&'static str> {
    let at = |o: usize, m: &[u8]| head.get(o..o + m.len()) == Some(m);
    if at(0, b"RIFF") && at(8, b"WAVE") {
        Some("WAV")
    } else if at(0, b"FORM") && (at(8, b"AIFF") || at(8, b"AIFC")) {
        Some("AIFF")
    } else if at(0, b"fLaC") {
        Some("FLAC")
    } else if at(0, b"OggS") {
        Some("Ogg")
    } else if at(0, b"ID3") || (head.len() >= 2 && head[0] == 0xFF && head[1] & 0xE0 == 0xE0) {
        Some("MP3")
    } else if at(4, b"ftyp") {
        Some("MP4/M4A")
    } else {
        None
    }
}

/// The container of `path` if it is one we decode (see [`crate::audio::SUPPORTED`]), else
/// [`SampleError::UnsupportedFormat`], even when the file name says otherwise.
fn check_audio(path: &Path) -> Result<&'static str, SampleError> {
    match crate::audio::sniff_file(path) {
        Err(reason) => Err(SampleError::Unreadable { path: path.to_path_buf(), reason }),
        Ok(Some(f)) if crate::audio::SUPPORTED.contains(&f) => Ok(f),
        Ok(other) => {
            Err(SampleError::UnsupportedFormat { path: path.to_path_buf(), format: other.unwrap_or("unknown") })
        }
    }
}

/// Header facts of an audio file without decoding its samples: (channels, sample rate, frames).
pub fn probe_wav(path: &Path) -> Result<(u16, u32, u32), SampleError> {
    if check_audio(path)? != "WAV" {
        return crate::audio::probe(path)
            .map_err(|reason| SampleError::Unreadable { path: path.to_path_buf(), reason });
    }
    let r = hound::WavReader::open(path)
        .map_err(|e| SampleError::Unreadable { path: path.to_path_buf(), reason: e.to_string() })?;
    let spec = r.spec();
    // hound trusts the data chunk's size: a file cut off inside its samples still opens. The
    // header and `fmt ` chunk take at least 44 bytes, so a shorter file is missing samples.
    let data_bytes = r.duration() as u64 * spec.channels as u64 * spec.bits_per_sample.div_ceil(8) as u64;
    let file_len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if file_len < 44 + data_bytes {
        let reason =
            format!("file is cut off ({file_len} bytes, the header promises {} more)", 44 + data_bytes - file_len);
        return Err(SampleError::Unreadable { path: path.to_path_buf(), reason });
    }
    Ok((spec.channels, spec.sample_rate, r.duration()))
}

/// Read a sample (mono or stereo; more channels keep the first two), any bit depth and rate, from
/// WAV, AIFF, FLAC, MP3 or Ogg Vorbis. Other formats fail with [`SampleError::UnsupportedFormat`].
pub fn load_sample_wav(path: &Path) -> Result<SampleData, SampleError> {
    check_audio(path)?;
    let unreadable = |reason: String| SampleError::Unreadable { path: path.to_path_buf(), reason };
    let w = crate::audio::read(path).map_err(unreadable)?;
    SampleData::from_interleaved(&w.samples, w.channels, w.sample_rate as f32).ok_or_else(|| {
        unreadable(format!(
            "longer than {} minutes or invalid sample rate",
            schachtel_dsp::sample::MAX_FRAMES / 48_000 / 60
        ))
    })
}

/// Read a WAV wavetable. The frame size comes from, in this order: a Serum-style `clm ` chunk, a
/// sidecar `<name>.txt` / `FolderInfo.txt` (`[N]` on line 1), frames of 2048 samples (up to 256),
/// a single cycle of up to 8192 samples, else one period found by pitch analysis ("pitch average").
/// Frames are resampled to 2048, at most 256 are kept and a partial last frame is dropped.
/// Multichannel files use the first channel.
pub fn load_wav(path: &Path) -> Result<Wavetable, String> {
    let w = crate::audio::read(path)?;
    let mono: Vec<f32> = w.samples.iter().step_by(w.channels).copied().collect();
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let named = w.clm.map(|c| c.frame_size).or_else(|| crate::cycles::sidecar_frame_size(path));
    match named {
        Some(fs) if mono.len() >= fs => {
            let n = (mono.len() / fs).min(MAX_FRAMES);
            let mut flat = Vec::with_capacity(n * FRAME_SIZE);
            for f in mono.chunks_exact(fs).take(n) {
                flat.extend_from_slice(&crate::wav::resample_frame_to_2048(f));
            }
            Wavetable::from_samples(&name, &flat).map_err(|e| e.to_string())
        }
        _ => table_from_samples(&name, &mono).or_else(|e| {
            match crate::cycles::pitch_average_frames(&mono, w.sample_rate as f32) {
                Some((flat, _)) => Wavetable::from_samples(&name, &flat).map_err(|e| e.to_string()),
                None => Err(format!("{e}, and no steady pitch was found to cut it into cycles")),
            }
        }),
    }
}

/// Read an audio file as a wavetable, cut into frames the way `import` says (see [`WtImport`]).
/// Multichannel files use the first channel.
pub fn load_import(path: &Path, import: WtImport) -> Result<Wavetable, String> {
    use crate::cycles;
    if import == WtImport::Auto {
        return load_wav(path);
    }
    let w = crate::audio::read(path)?;
    let mono: Vec<f32> = w.samples.iter().step_by(w.channels).copied().collect();
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let sr = w.sample_rate as f32;
    let flat = match import {
        WtImport::Auto => unreachable!("handled above"),
        WtImport::PitchAverage => cycles::pitch_average_frames(&mono, sr).map(|(f, _)| f),
        WtImport::PitchFollow => cycles::pitch_follow_frames(&mono, sr, false),
        WtImport::ZeroSnap => cycles::pitch_follow_frames(&mono, sr, true),
        WtImport::Fft { size } => cycles::fft_frames(&mono, size as usize),
        WtImport::FrameSize { samples } => cycles::fixed_frames(&mono, samples as usize),
    };
    let flat = flat.ok_or_else(|| match import {
        WtImport::Fft { .. } => format!("{name}: silent or shorter than one FFT window"),
        WtImport::FrameSize { samples } => format!("{name}: shorter than one frame of {samples} samples"),
        _ => format!("{name}: no steady pitch was found to cut it into cycles"),
    })?;
    Wavetable::from_samples(&name, &flat).map_err(|e| e.to_string())
}

/// Several short audio files, one single-cycle frame each (at most 256), named after the first.
pub fn load_cycles(paths: &[PathBuf]) -> Result<Wavetable, String> {
    let first = paths.first().ok_or("no files")?;
    let name = first.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut flat = Vec::with_capacity(paths.len().min(MAX_FRAMES) * FRAME_SIZE);
    for p in paths.iter().take(MAX_FRAMES) {
        let w = crate::audio::read(p)?;
        let mono: Vec<f32> = w.samples.iter().step_by(w.channels).copied().collect();
        let frame = crate::cycles::single_cycle_frame(&mono, w.sample_rate as f32)
            .ok_or_else(|| format!("{}: no cycle found", p.display()))?;
        flat.extend_from_slice(&frame);
    }
    Wavetable::from_samples(&name, &flat).map_err(|e| e.to_string())
}

/// Build a table from mono samples (see [`load_wav`] for the accepted layouts).
pub fn table_from_samples(name: &str, mono: &[f32]) -> Result<Wavetable, String> {
    let len = mono.len();
    if len >= FRAME_SIZE && len.is_multiple_of(FRAME_SIZE) && len / FRAME_SIZE <= MAX_FRAMES {
        return Wavetable::from_samples(name, mono).map_err(|e| e.to_string());
    }
    if (4..=MAX_SINGLE_CYCLE).contains(&len) {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(len);
        let mut input = mono.to_vec();
        let mut spec = vec![Complex::new(0.0f32, 0.0); len / 2 + 1];
        fft.process(&mut input, &mut spec).map_err(|e| e.to_string())?;
        let scale = FRAME_SIZE as f32 / len as f32;
        let mut out = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
        // Keep harmonics strictly below the source's Nyquist and ours.
        let top = ((len - 1) / 2).min(FRAME_SIZE / 2 - 1);
        for k in 1..=top {
            out[k] = spec[k] * scale;
        }
        return Wavetable::from_spectra(name, vec![out]).map_err(|e| e.to_string());
    }
    Err(format!(
        "{name}: {len} samples is neither N × {FRAME_SIZE} (N ≤ {MAX_FRAMES}) nor a single cycle ≤ {MAX_SINGLE_CYCLE}"
    ))
}

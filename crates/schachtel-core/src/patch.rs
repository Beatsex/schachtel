//! `Patch` and the `.schachtel` preset format (JSON): parameters by stable ID plus non-numeric
//! state (blobs). The same file loads in every front end.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::params::{Pid, NUM_PARAMS, PARAMS};

/// Format tag written into every `.schachtel` file.
pub const FORMAT: &str = "schachtel";
/// Current patch format version.
pub const VERSION: u32 = 1;

/// Where an oscillator's wavetable comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TableRef {
    /// A table generated in code (e.g. "Basic Shapes").
    Builtin { name: String },
    /// A WAV file on disk.
    File { path: PathBuf },
    /// An audio file (WAV, AIFF, FLAC, MP3, Ogg) cut into frames the way `import` says.
    Import { path: PathBuf, import: WtImport },
    /// Several short audio files, each one single-cycle frame, in this order (at most 256).
    Cycles { paths: Vec<PathBuf> },
    /// Frames stored in the preset itself (wavetable editor, "embed"): `frames` × 2048 samples as
    /// little-endian `f32`, base64 (RFC 4648, padded). Shared (`Arc`) so cloning a patch never
    /// copies the megabytes.
    Embedded { name: String, frames: u32, data: std::sync::Arc<str> },
    /// A kind written by a newer version; plays the default table instead of failing the preset.
    #[serde(other)]
    Unknown,
}

/// How an audio file is turned into wavetable frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WtImport {
    /// `clm ` chunk or sidecar text, frames of 2048, a single cycle, else pitch average.
    #[default]
    Auto,
    /// One period for the whole file, cycles of that length (steady pitch).
    PitchAverage,
    /// The period is tracked through the file; each frame is one local cycle, phase-aligned on
    /// its fundamental (sounds with vibrato, bends or a busy spectrum).
    PitchFollow,
    /// Like `PitchFollow`, but each cycle starts at a rising zero crossing (simple sounds).
    ZeroSnap,
    /// Spectral import: each frame's harmonics are the FFT bins of one Hann-windowed snippet of
    /// `size` samples (256, 512, 1024 or 2048). Keeps the flavour of drums, speech, noise.
    Fft { size: u32 },
    /// Fixed split into cycles of `samples` samples (16..=65536), each resampled to 2048.
    FrameSize { samples: u32 },
}

impl Default for TableRef {
    fn default() -> Self {
        TableRef::Builtin { name: crate::tables::BUILTIN_BASIC.to_string() }
    }
}

/// One key/velocity zone of a multi-sample: a WAV file and where it plays.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ZoneSpec {
    /// The WAV file.
    pub path: PathBuf,
    /// MIDI note at which the file plays at its pitch (with the slot root at 60).
    #[serde(default = "default_root")]
    pub root: u8,
    /// Lowest and highest key (inclusive).
    #[serde(default = "full_range")]
    pub keys: [u8; 2],
    /// Lowest and highest note-on velocity (inclusive).
    #[serde(default = "full_range", rename = "vel")]
    pub vels: [u8; 2],
    /// Fine tune in cents (+ = higher).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tune: f32,
    /// Gain in dB.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gain_db: f32,
}

impl ZoneSpec {
    /// `path` over the whole keyboard and velocity range at root 60.
    pub fn full(path: PathBuf) -> Self {
        Self { path, root: 60, keys: [0, 127], vels: [0, 127], tune: 0.0, gain_db: 0.0 }
    }
}

fn default_root() -> u8 {
    60
}

fn full_range() -> [u8; 2] {
    [0, 127]
}

fn is_zero(x: &f32) -> bool {
    *x == 0.0
}

/// What a sampler slot plays: one WAV over the whole keyboard (written as its path, the format
/// of earlier files) or key/velocity zones (written as a list).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SampleSource {
    /// One file, root = the slot root.
    File(PathBuf),
    /// Several files mapped to key/velocity zones.
    Zones(Vec<ZoneSpec>),
    /// The audio itself (a 16-bit WAV in base64, see [`crate::ir::embed_audio`]) with its file
    /// name, so the preset plays without the file. One full-range zone at the slot root.
    Embedded {
        /// File name shown in the editor.
        name: String,
        /// Base64 16-bit WAV.
        data: String,
    },
}

impl SampleSource {
    /// The zones this source stands for (a file = one full-range zone at root 60).
    pub fn zones(&self) -> Vec<ZoneSpec> {
        match self {
            SampleSource::File(p) => vec![ZoneSpec::full(p.clone())],
            SampleSource::Zones(z) => z.clone(),
            SampleSource::Embedded { .. } => Vec::new(),
        }
    }

    /// Every file it reads.
    pub fn paths(&self) -> Vec<&std::path::Path> {
        match self {
            SampleSource::File(p) => vec![p.as_path()],
            SampleSource::Zones(z) => z.iter().map(|z| z.path.as_path()).collect(),
            SampleSource::Embedded { .. } => Vec::new(),
        }
    }
}

impl From<PathBuf> for SampleSource {
    fn from(p: PathBuf) -> Self {
        SampleSource::File(p)
    }
}

/// A user impulse response for a rack's Convolve (embedded audio and its file path; SIZE in percent).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrSource {
    /// Audio file (WAV, FLAC, AIFF, …): 1 channel mono, 2 stereo, 4 true stereo `LL LR RL RR`.
    pub path: PathBuf,
    /// Length scale in percent (25..=400, tape-style: also shifts pitch). Omitted when 100.
    #[serde(default = "full_size", skip_serializing_if = "is_full_size")]
    pub size: u16,
    /// The IR itself as a 16-bit WAV in base64 (see [`crate::ir::embed`]), so the preset plays
    /// without the file. `None` = read `path`. Omitted when not embedded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// Convert the IR to minimum phase when preparing it. Omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub min_phase: bool,
}

fn full_size() -> u16 {
    100
}

fn is_full_size(s: &u16) -> bool {
    *s == 100
}

impl IrSource {
    /// A file at its natural length.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), size: 100, data: None, min_phase: false }
    }
}

/// Serializable step of the 32-step sequencer (M5e).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeqStepSpec {
    #[serde(default = "default_true")]
    pub on: bool,
    #[serde(default = "default_one")]
    pub velocity: f32,
    #[serde(default)]
    pub transpose: i8,
    #[serde(default = "default_one")]
    pub gate: f32,
    #[serde(default)]
    pub tie: bool,
    #[serde(default = "default_one")]
    pub probability: f32,
    #[serde(default = "default_half")]
    pub mod1: f32,
    #[serde(default = "default_half")]
    pub mod2: f32,
}

fn default_true() -> bool {
    true
}
fn default_one() -> f32 {
    1.0
}
fn default_half() -> f32 {
    0.5
}

impl From<SeqStepSpec> for schachtel_engines::SeqStep {
    fn from(s: SeqStepSpec) -> Self {
        Self {
            on: s.on,
            velocity: s.velocity,
            transpose: s.transpose,
            gate: s.gate,
            tie: s.tie,
            probability: s.probability,
            mod1: s.mod1,
            mod2: s.mod2,
        }
    }
}

impl From<schachtel_engines::SeqStep> for SeqStepSpec {
    fn from(s: schachtel_engines::SeqStep) -> Self {
        Self {
            on: s.on,
            velocity: s.velocity,
            transpose: s.transpose,
            gate: s.gate,
            tie: s.tie,
            probability: s.probability,
            mod1: s.mod1,
            mod2: s.mod2,
        }
    }
}

/// Serializable settings of one clip 2..=12 (clip 1 is the live `arp_*` / `seq_*` parameter set).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipSpec {
    /// `arp_mode` choice index.
    #[serde(default)]
    pub mode: u8,
    /// `arp_rate` choice index.
    #[serde(default = "default_clip_rate")]
    pub rate: u8,
    /// Octave span `1..=4`.
    #[serde(default = "default_clip_octaves")]
    pub octaves: u8,
    /// Gate fraction `0.05..1.0`.
    #[serde(default = "default_clip_gate")]
    pub gate: f32,
    /// Swing `0..0.75`.
    #[serde(default)]
    pub swing: f32,
    /// Latch.
    #[serde(default)]
    pub latch: bool,
    /// Retrigger.
    #[serde(default = "default_true")]
    pub retrigger: bool,
    /// Pattern length `1..=32`.
    #[serde(default = "default_clip_len")]
    pub len: u8,
    /// Steps; missing steps stay default.
    #[serde(default)]
    pub steps: Vec<SeqStepSpec>,
}

fn default_clip_rate() -> u8 {
    2
}
fn default_clip_octaves() -> u8 {
    1
}
fn default_clip_gate() -> f32 {
    0.65
}
fn default_clip_len() -> u8 {
    16
}

impl Default for ClipSpec {
    fn default() -> Self {
        Self::from(&schachtel_engines::ClipData::default())
    }
}

impl From<&schachtel_engines::ClipData> for ClipSpec {
    fn from(c: &schachtel_engines::ClipData) -> Self {
        Self {
            mode: c.mode as u8,
            rate: c.rate_div,
            octaves: c.octaves,
            gate: c.gate,
            swing: c.swing,
            latch: c.latch,
            retrigger: c.retrigger,
            len: c.seq_len,
            steps: c.steps.iter().copied().map(SeqStepSpec::from).collect(),
        }
    }
}

impl From<&ClipSpec> for schachtel_engines::ClipData {
    fn from(c: &ClipSpec) -> Self {
        let mut d = Self {
            mode: schachtel_engines::ArpMode::from_index(c.mode as u32),
            rate_div: c.rate.min(31),
            octaves: c.octaves.clamp(1, 4),
            gate: c.gate.clamp(0.05, 1.0),
            swing: c.swing.clamp(0.0, 0.75),
            latch: c.latch,
            retrigger: c.retrigger,
            seq_len: c.len.clamp(1, schachtel_engines::SEQ_STEPS as u8),
            steps: [schachtel_engines::SeqStep::default(); schachtel_engines::SEQ_STEPS],
        };
        for (dst, src) in d.steps.iter_mut().zip(c.steps.iter()) {
            *dst = (*src).into();
        }
        d
    }
}

/// Serializable note of a note clip (Serum 2 `ArpClip` note, relative to the held keys).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteSpec {
    /// Start in beats from the clip start.
    pub start: f32,
    /// Length in beats.
    pub len: f32,
    /// `>= 0`: held key index (lowest = 0); `< 0`: chord row on every held key.
    #[serde(default)]
    pub key: i8,
    /// Velocity `1..=127`.
    #[serde(default = "default_note_vel")]
    pub vel: u8,
    /// Strum of a chord row: `0` none, `1` up, `2` down.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub strum: u8,
}

fn default_note_vel() -> u8 {
    100
}
fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// Serializable strum area of a note clip: chords starting inside it are strummed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrumAreaSpec {
    /// Start in beats from the clip start.
    pub start: f32,
    /// Length in beats.
    pub len: f32,
    /// `1` up (lowest key first), `2` down (highest key first).
    pub dir: u8,
}

/// Serializable note clip: a loop of `len` beats holding `notes` (at most 128).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoteClipSpec {
    /// Loop length in beats.
    #[serde(default = "default_note_clip_len")]
    pub len: f32,
    /// Notes in any order.
    #[serde(default)]
    pub notes: Vec<NoteSpec>,
    /// Chord step mode: every note plays all held keys.
    #[serde(default, skip_serializing_if = "is_false")]
    pub chord: bool,
    /// Strum areas (at most 16).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strums: Vec<StrumAreaSpec>,
}

impl Default for NoteClipSpec {
    fn default() -> Self {
        Self { len: 4.0, notes: Vec::new(), chord: false, strums: Vec::new() }
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn default_note_clip_len() -> f32 {
    4.0
}

impl From<&NoteSpec> for schachtel_engines::ClipNote {
    fn from(n: &NoteSpec) -> Self {
        Self {
            start: if n.start.is_finite() { n.start.max(0.0) } else { 0.0 },
            len: if n.len.is_finite() { n.len.clamp(0.001, 64.0) } else { 0.25 },
            key: n.key,
            vel: n.vel.clamp(1, 127),
            strum: schachtel_engines::Strum::from_index(n.strum),
        }
    }
}

impl ClipSpec {
    /// Clip 1 as the live parameters describe it: `values` indexed by `Pid`, `steps` the stored
    /// 32-step pattern (empty = the built-in default pattern).
    pub fn from_live(values: &[f32], steps: &[SeqStepSpec]) -> Self {
        use crate::params::Pid;
        let v = |p: Pid| values.get(p as usize).copied().unwrap_or(0.0);
        let mut all: Vec<SeqStepSpec> = schachtel_engines::default_steps().iter().copied().map(Into::into).collect();
        for (dst, src) in all.iter_mut().zip(steps.iter()) {
            *dst = *src;
        }
        Self {
            mode: v(Pid::ArpMode) as u8,
            rate: v(Pid::ArpRate) as u8,
            octaves: (v(Pid::ArpOctaves) as u8).clamp(1, 4),
            gate: v(Pid::ArpGate),
            swing: v(Pid::ArpSwing),
            latch: v(Pid::ArpLatch) >= 0.5,
            retrigger: v(Pid::ArpRetrig) >= 0.5,
            len: (v(Pid::SeqLen) as u8).clamp(1, 32),
            steps: all,
        }
    }
}

impl PatchBlobs {
    /// Stored clip `slot` (`2..=12`); clips never written read as the default clip.
    pub fn clip(&self, slot: usize) -> ClipSpec {
        slot.checked_sub(2).and_then(|i| self.clips.get(i)).cloned().unwrap_or_default()
    }

    /// Replace stored clip `slot` (`2..=12`); returns `false` for any other slot. A list that ends
    /// in default clips is shortened, so a patch that uses only clip 1 writes no `clips`.
    pub fn set_clip(&mut self, slot: usize, clip: ClipSpec) -> bool {
        if !(2..=crate::NUM_CLIPS).contains(&slot) {
            return false;
        }
        let i = slot - 2;
        if self.clips.len() <= i {
            self.clips.resize_with(i + 1, ClipSpec::default);
        }
        self.clips[i] = clip;
        let default = ClipSpec::default();
        while self.clips.last() == Some(&default) {
            self.clips.pop();
        }
        true
    }

    /// Note clip of slot `slot` (`1..=12`), if that slot has notes.
    pub fn note_clip(&self, slot: usize) -> Option<&NoteClipSpec> {
        slot.checked_sub(1).and_then(|i| self.note_clips.get(i)).filter(|c| !c.notes.is_empty())
    }

    /// Set or remove (`None`) the note clip of slot `slot` (`1..=12`); returns `false` for any
    /// other slot. Trailing empty slots are dropped, so a patch without note clips writes none.
    pub fn set_note_clip(&mut self, slot: usize, clip: Option<NoteClipSpec>) -> bool {
        if !(1..=crate::NUM_CLIPS).contains(&slot) {
            return false;
        }
        let i = slot - 1;
        if self.note_clips.len() <= i {
            self.note_clips.resize_with(i + 1, NoteClipSpec::default);
        }
        self.note_clips[i] = clip.unwrap_or_default();
        while self.note_clips.last().is_some_and(|c| c.notes.is_empty()) {
            self.note_clips.pop();
        }
        true
    }

    /// Whether clip `slot` (`2..=12`) holds anything but the default clip.
    pub fn clip_used(&self, slot: usize) -> bool {
        slot >= 2 && self.clip(slot) != ClipSpec::default()
    }
}

/// Serializable breakpoint of a custom MSEG LFO curve (x in [0,1], y in [0,1], curve in [-1,1]).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LfoPointSpec {
    pub x: f32,
    pub y: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub curve: f32,
}

/// Non-numeric patch state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PatchBlobs {
    /// Wavetable source per osc slot.
    #[serde(default)]
    pub wavetables: [TableRef; 3],
    /// Sampler source (a WAV file or zones) per osc slot; `None` = silent. Left out of files
    /// without one.
    #[serde(default, skip_serializing_if = "no_samples")]
    pub samples: [Option<SampleSource>; 3],
    /// Sample the noise source plays in sample mode (`noise_smp`; one file, zones unused).
    /// Omitted when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_sample: Option<SampleSource>,
    /// User impulse response of the Convolve in the main rack, bus 1 and bus 2; `None` = the
    /// built-in IR. Omitted when all are `None`.
    #[serde(default, skip_serializing_if = "no_irs")]
    pub convolve_ir: [Option<IrSource>; 3],
    /// Per osc: the granular parameter (registry id, e.g. `osc1_gr_spray`) the X/Y pad's Y axis
    /// writes; X writes the grain position. Editor-only, omitted when none is set.
    #[serde(default, skip_serializing_if = "no_xy")]
    pub gr_xy_y: [Option<String>; 3],
    /// Microtuning (Scala `.scl` and optional `.kbm` text); `None` = 12-TET. Omitted when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuning: Option<crate::tuning::TuningSource>,
    /// 64-slot modulation matrix routes (M5a). Omitted from files without any routes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mod_routes: Vec<crate::mod_matrix::ModRoute>,
    /// Custom 10-slot FX rack order (M5d). Omitted from files using the default order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fx_order: Vec<String>,
    /// Custom 32-step sequencer pattern (M5e). Omitted from files using the default pattern.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seq_steps: Vec<SeqStepSpec>,
    /// Clips 2..=12 in order (Wave 6). Omitted when the patch uses only clip 1; missing clips stay default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<ClipSpec>,
    /// Note clips of slots 1..=12 in order (Wave 6). A slot with notes plays them instead of its
    /// steps. Omitted when no slot has a note clip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_clips: Vec<NoteClipSpec>,
    /// Custom MSEG LFO breakpoint curves for LFO 1..10 (`LfoShape::Custom`). Omitted when empty.
    #[serde(default, skip_serializing_if = "no_lfo_curves", deserialize_with = "deserialize_lfo_curves")]
    pub lfo_curves: [Vec<LfoPointSpec>; 10],
    /// Custom 2D Path LFO coordinates (`[-1, 1] × [-1, 1]`) for LFO 1..10 (`LfoExtShape::Path`).
    #[serde(default, skip_serializing_if = "no_lfo_paths", deserialize_with = "deserialize_lfo_paths")]
    pub lfo_paths: [Vec<[f32; 2]>; 10],
    /// Custom slot order of FX bus 1 and 2 (M5f), like `fx_order`. Omitted when both are default.
    #[serde(default, skip_serializing_if = "no_bus_orders")]
    pub bus_fx_order: [Vec<String>; 2],
    /// Global velocity response curve (Wave 1B). Omitted when empty (identity).
    #[serde(default, skip_serializing_if = "crate::mod_matrix::RouteCurvePoints::is_empty")]
    pub vel_curve: crate::mod_matrix::RouteCurvePoints,
    /// Global note/keytrack response curve (Wave 1B). Omitted when empty (identity).
    #[serde(default, skip_serializing_if = "crate::mod_matrix::RouteCurvePoints::is_empty")]
    pub note_curve: crate::mod_matrix::RouteCurvePoints,
}

fn no_bus_orders(o: &[Vec<String>; 2]) -> bool {
    o.iter().all(Vec::is_empty)
}

fn no_irs(s: &[Option<IrSource>; 3]) -> bool {
    s.iter().all(Option::is_none)
}

fn no_xy(y: &[Option<String>; 3]) -> bool {
    y.iter().all(Option::is_none)
}

fn no_samples(s: &[Option<SampleSource>; 3]) -> bool {
    s.iter().all(Option::is_none)
}

fn no_lfo_curves(c: &[Vec<LfoPointSpec>; 10]) -> bool {
    c.iter().all(Vec::is_empty)
}

fn no_lfo_paths(p: &[Vec<[f32; 2]>; 10]) -> bool {
    p.iter().all(Vec::is_empty)
}

fn deserialize_lfo_curves<'de, D>(d: D) -> Result<[Vec<LfoPointSpec>; 10], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let list = Vec::<Vec<LfoPointSpec>>::deserialize(d)?;
    let mut out: [Vec<LfoPointSpec>; 10] = Default::default();
    for (dst, src) in out.iter_mut().zip(list) {
        *dst = src;
    }
    Ok(out)
}

fn deserialize_lfo_paths<'de, D>(d: D) -> Result<[Vec<[f32; 2]>; 10], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let list = Vec::<Vec<[f32; 2]>>::deserialize(d)?;
    let mut out: [Vec<[f32; 2]>; 10] = Default::default();
    for (dst, src) in out.iter_mut().zip(list) {
        *dst = src;
    }
    Ok(out)
}

/// Descriptive metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchMeta {
    /// Preset name.
    #[serde(default)]
    pub name: String,
    /// Author.
    #[serde(default)]
    pub author: String,
    /// Browser category (e.g. "UKG / House"); empty = none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    /// Free text.
    #[serde(default)]
    pub comment: String,
    /// Browser tags (a preset can have several); omitted when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// A complete synth state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Patch {
    /// Always "schachtel".
    pub format: String,
    /// Format version.
    pub version: u32,
    /// Metadata.
    #[serde(default)]
    pub meta: PatchMeta,
    /// Plain parameter values by stable ID. Unknown IDs are ignored; missing ones use defaults.
    pub params: BTreeMap<String, f32>,
    /// Non-numeric state.
    #[serde(default)]
    pub blobs: PatchBlobs,
}

/// Errors reading a patch file.
#[derive(Debug)]
pub enum PatchError {
    /// Not JSON / wrong structure.
    Json(serde_json::Error),
    /// Not a schachtel patch.
    WrongFormat(String),
    /// Written by a newer version.
    TooNew(u32),
}

impl std::fmt::Display for PatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchError::Json(e) => write!(f, "invalid patch JSON: {e}"),
            PatchError::WrongFormat(s) => write!(f, "not a schachtel patch (format {s:?})"),
            PatchError::TooNew(v) => write!(f, "patch version {v} is newer than this build ({VERSION})"),
        }
    }
}

impl std::error::Error for PatchError {}

impl Default for Patch {
    fn default() -> Self {
        Self::from_values(&default_values(), PatchBlobs::default())
    }
}

/// Registry defaults in [`Pid`] order.
pub fn default_values() -> [f32; NUM_PARAMS] {
    let mut v = [0.0; NUM_PARAMS];
    for (o, p) in v.iter_mut().zip(PARAMS) {
        *o = p.default_value();
    }
    v
}

impl Patch {
    /// Build from plain values in [`Pid`] order.
    pub fn from_values(values: &[f32], blobs: PatchBlobs) -> Self {
        let params = PARAMS.iter().zip(values).map(|(p, v)| (p.id.to_string(), p.sanitize(*v))).collect();
        Self { format: FORMAT.into(), version: VERSION, meta: PatchMeta::default(), params, blobs }
    }

    /// Plain value for `pid` (default if missing, sanitized).
    pub fn value(&self, pid: Pid) -> f32 {
        let spec = pid.spec();
        self.params.get(spec.id).map(|v| spec.sanitize(*v)).unwrap_or_else(|| spec.default_value())
    }

    /// Set a plain value (sanitized).
    pub fn set(&mut self, pid: Pid, v: f32) {
        let spec = pid.spec();
        self.params.insert(spec.id.to_string(), spec.sanitize(v));
    }

    /// All values in [`Pid`] order.
    pub fn values(&self) -> [f32; NUM_PARAMS] {
        let mut out = [0.0; NUM_PARAMS];
        for (o, pid) in out.iter_mut().zip(Pid::ALL) {
            *o = self.value(*pid);
        }
        out
    }

    /// Serialize to pretty JSON.
    pub fn to_json(&self) -> String {
        // Serializing plain data with string keys cannot fail.
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Parse `.schachtel` JSON.
    pub fn from_json(s: &str) -> Result<Self, PatchError> {
        let p: Patch = serde_json::from_str(s).map_err(PatchError::Json)?;
        if p.format != FORMAT {
            return Err(PatchError::WrongFormat(p.format));
        }
        if p.version > VERSION {
            return Err(PatchError::TooNew(p.version));
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_roundtrip() {
        let mut p = Patch::default();
        p.set(Pid::Osc2On, 1.0);
        p.set(Pid::Osc2Pos, 0.42);
        p.blobs.wavetables[1] = TableRef::File { path: "/tmp/table.wav".into() };
        p.meta.name = "Test".into();
        let back = Patch::from_json(&p.to_json()).unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn noise_sample_round_trips_and_is_left_out_when_unset() {
        let mut p = Patch::default();
        assert!(!p.to_json().contains("noise_sample"));
        p.blobs.noise_sample = Some(SampleSource::File("/tmp/vinyl.wav".into()));
        let json = p.to_json();
        assert!(json.contains("noise_sample"));
        assert_eq!(Patch::from_json(&json).unwrap(), p);
    }

    #[test]
    fn granular_pad_axis_round_trips_and_is_left_out_when_unset() {
        let mut p = Patch::default();
        assert!(!p.to_json().contains("gr_xy_y"));
        p.blobs.gr_xy_y[1] = Some("osc2_gr_density".into());
        let json = p.to_json();
        assert!(json.contains("gr_xy_y"));
        assert_eq!(Patch::from_json(&json).unwrap(), p);
    }

    #[test]
    fn missing_and_unknown_params() {
        let json = r#"{"format":"schachtel","version":1,"params":{"osc1_pos":0.5,"not_a_param":3.0,"osc1_unison":99}}"#;
        let p = Patch::from_json(json).unwrap();
        assert_eq!(p.value(Pid::Osc1Pos), 0.5);
        assert_eq!(p.value(Pid::Osc1Unison), 16.0);
        assert_eq!(p.value(Pid::Gain), Pid::Gain.spec().default_value());
        assert_eq!(p.blobs, PatchBlobs::default());
    }

    #[test]
    fn rejects_foreign_files() {
        assert!(matches!(Patch::from_json("{}"), Err(PatchError::Json(_))));
        let wrong = r#"{"format":"other","version":1,"params":{}}"#;
        assert!(matches!(Patch::from_json(wrong), Err(PatchError::WrongFormat(_))));
        let newer = r#"{"format":"schachtel","version":999,"params":{}}"#;
        assert!(matches!(Patch::from_json(newer), Err(PatchError::TooNew(999))));
    }
}

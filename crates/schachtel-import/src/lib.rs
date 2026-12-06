//! Off-audio-thread preset and wavetable importers for schachtel.
//!
//! Supported formats:
//! - **I1:** Wavetable `.wav` (8/16/24/32-bit int & float, Serum-style `clm ` chunk or plain,
//!   resampled to 2048 samples/frame, up to 256 frames).
//! - **I2:** Vital `.vital` JSON presets (oscillators, filters, envelopes, LFOs, macros,
//!   modulation matrix, voicing/glide, FX rack, and embedded base64 wavetables).
//! - **I3:** Serum 2 `.SerumPreset` containers (`XferJson` + JSON header + MD5 + zstd → CBOR).

pub mod audio_to_wt;
pub mod cbor;
pub mod serum2;
pub mod vital;
pub mod wavetable;

use std::fmt;
use std::path::Path;

use schachtel_core::Patch;
use serde::{Deserialize, Serialize};

pub use wavetable::{read_wavetable_wav, write_wavetable_wav, ImportedWavetable};

/// Detected source format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    Vital,
    Serum2,
    WavetableWav,
}

impl ImportFormat {
    /// Detect format from a file path's extension (case-insensitive).
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "vital" => Some(Self::Vital),
            "serumpreset" => Some(Self::Serum2),
            "wav" => Some(Self::WavetableWav),
            _ => None,
        }
    }
}

/// Fatal container/IO errors (unknown/unsupported fields never cause an error).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    /// File extension or header is not a supported format.
    UnsupportedFormat(String),
    /// Malformed or truncated binary/CBOR/zstd container.
    InvalidContainer(String),
    /// Malformed or truncated WAV file.
    InvalidWav(String),
    /// Malformed or truncated JSON container.
    InvalidJson(String),
    /// Filesystem I/O error while exporting embedded wavetables.
    Io(String),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedFormat(m) => write!(f, "unsupported format: {m}"),
            Self::InvalidContainer(m) => write!(f, "invalid preset container: {m}"),
            Self::InvalidWav(m) => write!(f, "invalid wavetable WAV: {m}"),
            Self::InvalidJson(m) => write!(f, "invalid preset JSON: {m}"),
            Self::Io(m) => write!(f, "I/O error: {m}"),
        }
    }
}

impl std::error::Error for ImportError {}

/// Outcome of mapping a single source field or feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MappingStatus {
    /// Mapped directly with unit conversion.
    Mapped,
    /// Mapped to the nearest equivalent feature.
    Approximated,
    /// Not supported yet (logged as a gap).
    Dropped,
}

/// One entry in an [`ImportReport`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportItem {
    /// Source parameter/feature name in the original format.
    pub source: String,
    /// Target schachtel parameter ID or subsystem, if mapped.
    pub target: Option<String>,
    /// Mapping status.
    pub status: MappingStatus,
    /// Human-readable reason or conversion note.
    pub note: String,
}

/// Detailed translation report produced alongside every imported [`Patch`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    /// Source format.
    pub format: ImportFormat,
    /// Preset or wavetable name.
    pub preset_name: String,
    /// Count of directly mapped fields.
    pub mapped: usize,
    /// Count of approximated fields.
    pub approximated: usize,
    /// Count of dropped fields.
    pub dropped: usize,
    /// Per-item translation log.
    pub items: Vec<ReportItem>,
}

impl ImportReport {
    pub(crate) fn new(format: ImportFormat, preset_name: impl Into<String>) -> Self {
        Self { format, preset_name: preset_name.into(), mapped: 0, approximated: 0, dropped: 0, items: Vec::new() }
    }

    pub(crate) fn push(
        &mut self,
        source: impl Into<String>,
        target: Option<impl Into<String>>,
        status: MappingStatus,
        note: impl Into<String>,
    ) {
        match status {
            MappingStatus::Mapped => self.mapped += 1,
            MappingStatus::Approximated => self.approximated += 1,
            MappingStatus::Dropped => self.dropped += 1,
        }
        self.items.push(ReportItem {
            source: source.into(),
            target: target.map(Into::into),
            status,
            note: note.into(),
        });
    }
}

/// Import a WAV wavetable; `frame_size_hint` (e.g. from a sidecar file) applies when the file has
/// no `clm ` chunk.
fn import_wav(
    bytes: &[u8],
    file_name: &str,
    export_dir: Option<&Path>,
    frame_size_hint: Option<usize>,
) -> Result<(Patch, ImportReport), ImportError> {
    let wt = wavetable::read_wavetable_wav(bytes, frame_size_hint)?;
    let mut patch = Patch::default();
    let stem = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("Imported Wavetable");
    patch.meta.name = stem.to_string();
    patch.meta.comment =
        format!("Imported wavetable ({} frames, source frame size {}).", wt.frames.len(), wt.source_frame_size);
    let mut report = ImportReport::new(ImportFormat::WavetableWav, stem);
    if let Some(dir) = export_dir {
        std::fs::create_dir_all(dir).map_err(|e| ImportError::Io(e.to_string()))?;
        let out_path = dir.join(format!("{stem}.wav"));
        wavetable::write_wavetable_wav(&out_path, &wt.frames)?;
        patch.blobs.wavetables[0] = schachtel_core::TableRef::File { path: out_path };
    }
    report.push(
        "wav_frames",
        Some("osc1_wavetable"),
        MappingStatus::Mapped,
        format!("{} frames resampled from {} -> 2048 samples", wt.frames.len(), wt.source_frame_size),
    );
    push_clm_flags(&mut report, &wt);
    Ok((patch, report))
}

/// Report what the `clm ` flags of an imported table ask for that schachtel does differently.
fn push_clm_flags(report: &mut ImportReport, wt: &ImportedWavetable) {
    match wt.interpolation {
        Some(0) if wt.frames.len() > 1 => report.push(
            "clm_interpolation",
            Some("osc1_pos"),
            MappingStatus::Approximated,
            "the table asks to step between frames without interpolation; schachtel crossfades by position",
        ),
        Some(m @ 2..=4) if wt.frames.len() > 1 => report.push(
            "clm_interpolation",
            Some("osc1_pos"),
            MappingStatus::Approximated,
            format!("the table asks for spectral morphing between frames (mode {m}); schachtel crossfades by position"),
        ),
        _ => {}
    }
    if wt.pitch_average {
        report.push(
            "wav_pitch_average",
            Some("osc1_wavetable"),
            MappingStatus::Approximated,
            format!(
                "no frame size in the file: cut into cycles of {} samples found by pitch analysis",
                wt.source_frame_size
            ),
        );
    }
    if wt.factory {
        report.push(
            "clm_factory",
            None::<&str>,
            MappingStatus::Mapped,
            "marked as a Serum factory table: keep it on this computer and don't share it with presets",
        );
    }
}

/// Import a preset file from raw bytes without writing embedded wavetables to disk.
pub fn import(bytes: &[u8], file_name: &str) -> Result<(Patch, ImportReport), ImportError> {
    import_with_dir(bytes, file_name, None)
}

/// Read a preset file from disk and import it, optionally writing embedded wavetables to
/// `export_dir`.
pub fn import_file(path: &Path, export_dir: Option<&Path>) -> Result<(Patch, ImportReport), ImportError> {
    let bytes = std::fs::read(path).map_err(|e| ImportError::Io(e.to_string()))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("imported");
    if name.to_ascii_lowercase().ends_with(".wav") {
        // A Serum-style `<name>.txt` / `FolderInfo.txt` next to the file names the cycle length.
        return import_wav(&bytes, name, export_dir, schachtel_core::cycles::sidecar_frame_size(path));
    }
    import_with_dir(&bytes, name, export_dir)
}

/// Import a preset file from raw bytes, optionally writing decoded embedded wavetables to
/// `export_dir` and referencing them in `Patch::blobs.wavetables`.
pub fn import_with_dir(
    bytes: &[u8],
    file_name: &str,
    export_dir: Option<&Path>,
) -> Result<(Patch, ImportReport), ImportError> {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".vital") {
        return vital::import_vital(bytes, file_name, export_dir);
    }
    if lower.ends_with(".serumpreset") {
        return serum2::import_serum2(bytes, file_name, export_dir);
    }
    if lower.ends_with(".wav") {
        return import_wav(bytes, file_name, export_dir, None);
    }
    Err(ImportError::UnsupportedFormat(format!("unrecognized extension for '{file_name}'")))
}

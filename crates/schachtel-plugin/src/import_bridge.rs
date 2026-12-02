//! Editor bridge helpers for importing third-party presets (`.vital`, `.SerumPreset`) into the
//! live plugin. Kept outside `editor.rs` so it compiles and is tested on every OS, including Linux.

use std::path::{Path, PathBuf};

use schachtel_core::Patch;
use schachtel_import::{import_file, ImportFormat, ImportReport, MappingStatus};
use serde_json::{json, Value};

/// Returns the first dropped `.vital` or `.SerumPreset` file, if any.
pub fn dropped_preset(paths: &[PathBuf]) -> Option<PathBuf> {
    paths.iter().find(|p| p.is_file() && is_importable_preset(p)).cloned()
}

fn is_importable_preset(path: &Path) -> bool {
    matches!(ImportFormat::from_path(path), Some(ImportFormat::Vital | ImportFormat::Serum2))
}

/// Directory where embedded wavetables extracted during preset import are written.
pub fn imported_wt_dir(user_presets_dir: Option<&Path>) -> PathBuf {
    match user_presets_dir.and_then(|d| d.parent()) {
        Some(base) => base.join("ImportedWavetables"),
        None => std::env::temp_dir().join("schachtel_imported_wt"),
    }
}

/// Import a `.vital` or `.SerumPreset` file and build the `{t:"import-report", ...}` payload for
/// the webview. Never exposes full filesystem paths in the report payload.
pub fn import_preset_file(path: &Path, wt_dir: &Path) -> Result<(Patch, Value), String> {
    let (patch, report) = import_file(path, Some(wt_dir)).map_err(|e| e.to_string())?;
    let name = if report.preset_name.is_empty() {
        path.file_stem().and_then(|s| s.to_str()).unwrap_or("Imported").to_string()
    } else {
        report.preset_name.clone()
    };
    let msg = report_msg(&name, &report);
    Ok((patch, msg))
}

/// Serialize an [`ImportReport`] as the editor bridge message `{t:"import-report", ...}`.
pub fn report_msg(name: &str, report: &ImportReport) -> Value {
    let format = match report.format {
        ImportFormat::Vital => "Vital",
        ImportFormat::Serum2 => "Serum 2",
        ImportFormat::WavetableWav => "Wavetable WAV",
    };
    let items: Vec<Value> = report
        .items
        .iter()
        .map(|it| {
            let status = match it.status {
                MappingStatus::Mapped => "mapped",
                MappingStatus::Approximated => "approx",
                MappingStatus::Dropped => "dropped",
            };
            json!({
                "source": it.source,
                "target": it.target,
                "status": status,
                "note": it.note,
            })
        })
        .collect();
    json!({
        "t": "import-report",
        "name": name,
        "format": format,
        "mapped": report.mapped,
        "approximated": report.approximated,
        "dropped": report.dropped,
        "warnings": [],
        "items": items,
    })
}

/// Serialize the list of built-in clean-room wavetables and the active wavetable label per osc slot.
pub fn wavetables_msg(blobs: &schachtel_core::PatchBlobs) -> Value {
    let slots: Vec<String> = blobs
        .wavetables
        .iter()
        .map(|t| match t {
            schachtel_core::TableRef::Builtin { name } => name.clone(),
            schachtel_core::TableRef::File { path } => {
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("Custom").to_string()
            }
        })
        .collect();
    json!({
        "t": "wavetables",
        "builtin": schachtel_core::BUILTIN_NAMES,
        "slots": slots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_preset_finds_vital_and_serum2_only() {
        let dir = std::env::temp_dir().join("schachtel_import_bridge_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("a.wav");
        let vital = dir.join("lead.vital");
        let serum = dir.join("bass.SerumPreset");
        std::fs::write(&wav, b"").unwrap();
        std::fs::write(&vital, b"{}").unwrap();
        std::fs::write(&serum, b"").unwrap();

        assert_eq!(dropped_preset(std::slice::from_ref(&wav)), None);
        assert_eq!(dropped_preset(&[wav.clone(), vital.clone()]), Some(vital));
        assert_eq!(dropped_preset(&[wav, serum.clone()]), Some(serum));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_preset_file_produces_report_message() {
        let dir = std::env::temp_dir().join("schachtel_import_bridge_vital");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("TestLead.vital");
        std::fs::write(
            &path,
            r#"{"preset_name":"TestLead","settings":{"osc_1_on":1,"osc_1_level":0.8,"filter_1_on":1,"filter_1_cutoff":72.0}}"#,
        )
        .unwrap();

        let (patch, msg) = import_preset_file(&path, &dir.join("wt")).unwrap();
        assert_eq!(patch.params.get("osc1_on"), Some(&1.0));
        assert_eq!(msg["t"], "import-report");
        assert_eq!(msg["name"], "TestLead");
        assert_eq!(msg["format"], "Vital");
        assert!(msg["mapped"].as_u64().unwrap() >= 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

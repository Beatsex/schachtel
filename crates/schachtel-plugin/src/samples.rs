//! Editor bridge helpers for sampler files and key/velocity zones: dropped audio discovery,
//! `{t:"samples"}` serialization and `{t:"zone"}` edits. Kept outside `editor.rs` so it compiles
//! and is tested on every OS, including Linux.

use std::path::{Path, PathBuf};

use schachtel_core::zones::{note_name, parse_note};
use schachtel_core::{SampleSource, ZoneSpec};
use serde_json::{json, Value};

/// Most files one drop maps into zones.
pub const MAX_DROP: usize = 128;

/// The audio files (WAV, AIFF, FLAC, MP3, Ogg) among dropped paths; a dropped folder contributes
/// the audio files directly inside it.
pub fn dropped_audio(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let is_wav = |p: &Path| p.is_file() && schachtel_core::audio::has_audio_extension(p);
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                let mut inner: Vec<PathBuf> =
                    rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| is_wav(p)).collect();
                inner.sort();
                out.extend(inner);
            }
        } else if is_wav(&p) {
            out.push(p);
        }
    }
    out.truncate(MAX_DROP);
    out
}

/// The editor message for a drop that brought no audio file: names the format of the first dropped
/// file ("song.m4a: MP4/M4A is not supported, ..."), or says a folder held no audio files.
pub fn no_wav_message(paths: &[PathBuf]) -> String {
    match paths.iter().find(|p| p.is_file()) {
        Some(p) => match schachtel_core::tables::probe_wav(p) {
            Err(e) => e.to_string(),
            Ok(_) => "Only audio files (WAV, AIFF, FLAC, MP3, Ogg), .vital or .SerumPreset can be loaded.".into(),
        },
        None => "No audio files in that folder, please use WAV, AIFF, FLAC, MP3 or Ogg".into(),
    }
}

/// For a drop that brought audio files: the dropped files that were left out because they aren't
/// audio we decode ("Skipped song.m4a (MP4/M4A), notes.txt: ..."), or `None`.
pub fn skipped_message(paths: &[PathBuf]) -> Option<String> {
    let skipped: Vec<String> = paths
        .iter()
        .filter(|p| p.is_file() && !schachtel_core::audio::has_audio_extension(p))
        .map(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match schachtel_core::tables::probe_wav(p) {
                Err(schachtel_core::tables::SampleError::UnsupportedFormat { format, .. }) if format != "unknown" => {
                    format!("{name} ({format})")
                }
                _ => name,
            }
        })
        .collect();
    (!skipped.is_empty())
        .then(|| format!("Skipped {}: only WAV, AIFF, FLAC, MP3 or Ogg can be loaded", skipped.join(", ")))
}

fn clean_tenth(x: f32) -> f32 {
    let r = (x * 10.0).round() / 10.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn zone_json(z: &ZoneSpec) -> Value {
    let name = z.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let root = z.root.min(127);
    let klo = z.keys[0].min(z.keys[1]).min(127);
    let khi = z.keys[0].max(z.keys[1]).min(127);
    let vlo = z.vels[0].min(z.vels[1]).min(127);
    let vhi = z.vels[0].max(z.vels[1]).min(127);
    let tune = if z.tune.is_finite() { clean_tenth(z.tune.clamp(-1200.0, 1200.0)) } else { 0.0 };
    let gain_db = if z.gain_db.is_finite() { clean_tenth(z.gain_db.clamp(-96.0, 24.0)) } else { 0.0 };
    json!({
        "name": name,
        "root": root,
        "root_text": note_name(root),
        "keys": [klo, khi],
        "keys_text": [note_name(klo), note_name(khi)],
        "vels": [vlo, vhi],
        "tune": tune,
        "gain_db": gain_db,
        "missing": !z.path.is_file(),
    })
}

/// Summary and zone list of a slot's sample source for the page, or null if the slot has none.
/// Only file basenames are included in `zones` — paths stay on the plugin side.
pub fn sample_entry(source: Option<&SampleSource>) -> Value {
    let Some(source) = source else { return Value::Null };
    match source {
        SampleSource::File(path) => {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let info = match schachtel_core::tables::probe_wav(path) {
                Ok((ch, rate, frames)) => format!(
                    "{} · {:.2} s · {} · {:.1} kHz",
                    path.display(),
                    frames as f64 / rate.max(1) as f64,
                    if ch == 1 { "mono" } else { "stereo" },
                    rate as f64 / 1000.0
                ),
                Err(_) => format!("{} (missing or unreadable)", path.display()),
            };
            let zones = vec![zone_json(&ZoneSpec::full(path.clone()))];
            json!({"name": name, "info": info, "zones": zones})
        }
        SampleSource::Embedded { name, data } => {
            let kb = data.len() * 3 / 4 / 1024;
            json!({"name": name, "info": format!("{name} (embedded in the preset, {kb} KB)"), "zones": []})
        }
        SampleSource::Zones(z) => {
            let lines: Vec<String> = z
                .iter()
                .map(|z| {
                    let missing = if z.path.is_file() { "" } else { " (missing)" };
                    let mut extra = String::new();
                    if z.tune.is_finite() && z.tune != 0.0 {
                        extra.push_str(&format!("  tune {:+.1} ct", z.tune));
                    }
                    if z.gain_db.is_finite() && z.gain_db != 0.0 {
                        extra.push_str(&format!("  gain {:+.1} dB", z.gain_db));
                    }
                    format!(
                        "{}  root {}  keys {}–{}  vel {}–{}{extra}{missing}",
                        z.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                        note_name(z.root),
                        note_name(z.keys[0].min(z.keys[1])),
                        note_name(z.keys[0].max(z.keys[1])),
                        z.vels[0].min(z.vels[1]),
                        z.vels[0].max(z.vels[1]),
                    )
                })
                .collect();
            let label = if z.len() == 1 {
                z[0].path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "1 zone".into())
            } else {
                format!("{} zones", z.len())
            };
            let zones: Vec<Value> = z.iter().map(zone_json).collect();
            json!({"name": label, "info": lines.join("\n"), "zones": zones})
        }
    }
}

fn parse_note_val(v: &Value) -> Option<u8> {
    if let Some(n) = v.as_u64() {
        return (n <= 127).then_some(n as u8);
    }
    v.as_str().and_then(parse_note)
}

fn parse_vel_val(v: &Value) -> Option<u8> {
    if let Some(n) = v.as_i64() {
        return Some(n.clamp(0, 127) as u8);
    }
    let s = v.as_str()?.trim();
    let n: i32 = s.parse().ok()?;
    Some(n.clamp(0, 127) as u8)
}

fn parse_float_val(v: &Value, unit: &str) -> Option<f32> {
    if let Some(n) = v.as_f64() {
        let f = n as f32;
        return f.is_finite().then_some(f);
    }
    let s = v.as_str()?.trim();
    // `get`, not a slice: typed text may have a multi-byte character where the unit would start.
    let cut = s.len().wrapping_sub(unit.len());
    let stripped = if s.get(cut..).is_some_and(|t| t.eq_ignore_ascii_case(unit)) { s[..cut].trim() } else { s };
    let f: f32 = stripped.parse().ok()?;
    f.is_finite().then_some(f)
}

/// Apply one `{t:"zone"}` edit or removal from the editor page to `source`. Returns true if the
/// source changed and needs to be reloaded on the worker.
pub fn apply_zone_edit(source: &mut Option<SampleSource>, msg: &Value) -> bool {
    let Some(index) = msg["index"].as_u64().map(|i| i as usize) else { return false };
    let Some(current) = source.as_ref() else { return false };
    let mut zones = current.zones();
    if index >= zones.len() {
        return false;
    }
    if msg["remove"].as_bool() == Some(true) {
        zones.remove(index);
        *source = if zones.is_empty() { None } else { Some(SampleSource::Zones(zones)) };
        return true;
    }
    let z = &mut zones[index];
    // Normalize reversed ranges before editing one end.
    z.keys = [z.keys[0].min(z.keys[1]).min(127), z.keys[0].max(z.keys[1]).min(127)];
    z.vels = [z.vels[0].min(z.vels[1]).min(127), z.vels[0].max(z.vels[1]).min(127)];
    let mut changed = false;
    if let Some(r) = parse_note_val(&msg["root"]) {
        z.root = r;
        changed = true;
    }
    if let Some(lo) = parse_note_val(&msg["key_lo"]) {
        z.keys[0] = lo;
        if z.keys[0] > z.keys[1] {
            z.keys[1] = z.keys[0];
        }
        changed = true;
    }
    if let Some(hi) = parse_note_val(&msg["key_hi"]) {
        z.keys[1] = hi;
        if z.keys[1] < z.keys[0] {
            z.keys[0] = z.keys[1];
        }
        changed = true;
    }
    if let Some(lo) = parse_vel_val(&msg["vel_lo"]) {
        z.vels[0] = lo;
        if z.vels[0] > z.vels[1] {
            z.vels[1] = z.vels[0];
        }
        changed = true;
    }
    if let Some(hi) = parse_vel_val(&msg["vel_hi"]) {
        z.vels[1] = hi;
        if z.vels[1] < z.vels[0] {
            z.vels[0] = z.vels[1];
        }
        changed = true;
    }
    if let Some(t) = parse_float_val(&msg["tune"], "ct") {
        z.tune = clean_tenth(t.clamp(-1200.0, 1200.0));
        changed = true;
    }
    if let Some(g) = parse_float_val(&msg["gain_db"], "db") {
        z.gain_db = clean_tenth(g.clamp(-96.0, 24.0));
        changed = true;
    }
    if changed {
        *source = Some(SampleSource::Zones(zones));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_entry_serializes_file_and_zones_without_leaking_zone_paths() {
        assert_eq!(sample_entry(None), Value::Null);
        let one = SampleSource::File(PathBuf::from("/secret/dir/kick.wav"));
        let v = sample_entry(Some(&one));
        assert_eq!(v["name"], "kick.wav");
        assert_eq!(v["zones"].as_array().unwrap().len(), 1);
        assert_eq!(v["zones"][0]["name"], "kick.wav");
        assert_eq!(v["zones"][0]["root_text"], "C3");
        assert_eq!(v["zones"][0]["keys_text"], json!(["C-2", "G8"]));
        assert!(!v["zones"][0].to_string().contains("/secret/dir"));

        let multi = SampleSource::Zones(vec![
            ZoneSpec { path: "/a/p_C3.wav".into(), root: 60, keys: [0, 63], vels: [0, 63], tune: -12.5, gain_db: -3.0 },
            ZoneSpec { path: "/a/p_G3.wav".into(), root: 67, keys: [64, 127], vels: [0, 127], tune: 0.0, gain_db: 1.5 },
        ]);
        let v = sample_entry(Some(&multi));
        assert_eq!(v["name"], "2 zones");
        assert_eq!(v["zones"][0]["root"], 60);
        assert_eq!(v["zones"][0]["tune"], -12.5);
        assert_eq!(v["zones"][0]["gain_db"], -3.0);
        assert_eq!(v["zones"][1]["keys_text"], json!(["E3", "G8"]));
    }

    #[test]
    fn zone_edit_updates_clamps_and_removes() {
        let mut src = Some(SampleSource::File(PathBuf::from("/tmp/a.wav")));
        // Editing promotes File -> Zones.
        assert!(apply_zone_edit(
            &mut src,
            &json!({"index": 0, "root": "F#2", "key_lo": "C2", "key_hi": "C4", "vel_lo": 20, "vel_hi": 100, "tune": "+15.5 ct", "gain_db": "-6 dB"})
        ));
        let Some(SampleSource::Zones(z)) = &src else { panic!("expected Zones") };
        assert_eq!(z[0].root, 54);
        assert_eq!(z[0].keys, [48, 72]);
        assert_eq!(z[0].vels, [20, 100]);
        assert_eq!(z[0].tune, 15.5);
        assert_eq!(z[0].gain_db, -6.0);
        // Crossing lo past hi raises hi to match; crossing hi below lo lowers lo.
        assert!(apply_zone_edit(&mut src, &json!({"index": 0, "key_lo": "C5"})));
        assert_eq!(src.as_ref().unwrap().zones()[0].keys, [84, 84]);
        assert!(apply_zone_edit(&mut src, &json!({"index": 0, "vel_hi": 10})));
        assert_eq!(src.as_ref().unwrap().zones()[0].vels, [10, 10]);
        // Invalid strings do not mutate.
        assert!(!apply_zone_edit(&mut src, &json!({"index": 0, "root": "nope", "tune": "NaN"})));
        // Out-of-range index is ignored.
        assert!(!apply_zone_edit(&mut src, &json!({"index": 5, "root": 60})));
        // Removing the last zone clears the slot.
        assert!(apply_zone_edit(&mut src, &json!({"index": 0, "remove": true})));
        assert!(src.is_none());
    }

    #[test]
    fn typed_non_ascii_is_rejected_without_panicking() {
        for text in ["é1", "1é", "é", ""] {
            assert_eq!(parse_float_val(&json!(text), "ct"), None, "{text:?}");
        }
        assert_eq!(parse_float_val(&json!("3 CT"), "ct"), Some(3.0));
    }

    #[test]
    fn non_audio_drops_name_the_format() {
        let dir = std::env::temp_dir().join(format!("schachtel-nowav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let m4a = dir.join("song.m4a");
        std::fs::write(&m4a, b"\0\0\0\x20ftypM4A \0\0\0\0").unwrap();
        let aif = dir.join("loop.aif");
        std::fs::write(&aif, b"FORM\0\0\0\x04AIFF").unwrap();
        assert_eq!(dropped_audio(vec![m4a.clone(), aif.clone()]), vec![aif]);
        assert_eq!(
            no_wav_message(std::slice::from_ref(&m4a)),
            "song.m4a: MP4/M4A is not supported, please use WAV, AIFF, FLAC, MP3 or Ogg"
        );
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            no_wav_message(std::slice::from_ref(&empty)),
            "No audio files in that folder, please use WAV, AIFF, FLAC, MP3 or Ogg"
        );
        // Mixed drop: the audio loads, the others are named.
        let kick = dir.join("kick.wav");
        std::fs::write(&kick, b"RIFF").unwrap();
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, b"hi").unwrap();
        assert_eq!(
            skipped_message(&[kick.clone(), m4a, txt, empty]).as_deref(),
            Some("Skipped song.m4a (MP4/M4A), notes.txt: only WAV, AIFF, FLAC, MP3 or Ogg can be loaded")
        );
        assert_eq!(skipped_message(&[kick]), None);
    }

    #[test]
    fn dropped_audio_collects_files_and_folder_contents() {
        let dir = std::env::temp_dir().join(format!("schachtel_drop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("b.wav");
        let b = dir.join("a.WAV");
        let txt = dir.join("notes.txt");
        for p in [&a, &b, &txt] {
            std::fs::write(p, b"x").unwrap();
        }
        let got = dropped_audio(vec![dir.clone(), txt]);
        assert_eq!(got, vec![b, a]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

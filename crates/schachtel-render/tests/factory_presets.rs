//! Every factory preset in `assets/presets/` loads with only known parameter IDs and renders
//! cleanly: no NaN/Inf, peak below 0 dBFS with headroom, audible, no DC.

use std::path::PathBuf;

use schachtel_core::{Patch, Pid};
use schachtel_render::{peak, render, Note, RenderOptions};

fn presets() -> Vec<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/presets");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("assets/presets")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "schachtel"))
        .collect();
    v.sort();
    v
}

#[test]
fn factory_presets_load_and_render_cleanly() {
    let files = presets();
    assert!(files.len() >= 10, "expected the factory presets, found {}", files.len());
    // A four-note full-velocity chord across the range (leads and basses included).
    let notes: Vec<Note> =
        [36u8, 48, 60, 67].iter().map(|&note| Note { t: 0.0, note, vel: 127, dur: 1.5, ch: 0 }).collect();
    for f in files {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let text = std::fs::read_to_string(&f).unwrap();
        let patch = Patch::from_json(&text).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(!patch.meta.name.is_empty() && !patch.meta.comment.is_empty(), "{name}: name/comment missing");
        for id in patch.params.keys() {
            assert!(Pid::from_id(id).is_some(), "{name}: unknown parameter id {id}");
        }
        let (l, r) = render(&patch, &notes, &RenderOptions { length: Some(3.0), ..Default::default() }).unwrap();
        assert!(l.iter().chain(&r).all(|v| v.is_finite()), "{name}: NaN/Inf");
        let pk = peak(&l, &r);
        assert!(pk < 0.9, "{name}: peak {pk} (keep ≥ 1 dB headroom)");
        assert!(pk > 0.05, "{name}: too quiet ({pk})");
        let dc = l.iter().sum::<f32>() / l.len() as f32;
        // Mean of a 3 s render with partial cycles at the cut (supersaw glide sits near 0.01).
        assert!(dc.abs() < 0.015, "{name}: DC offset {dc}");
    }
}

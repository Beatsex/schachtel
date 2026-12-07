//! Embedded wavetables (wavetable editor): frames read back from any table, stored in the preset
//! as base64, and loaded again unchanged.

use schachtel_core::tables::{embed_samples, BUILTIN_BASIC};
use schachtel_core::{Patch, Synth, TableRef};

#[test]
fn table_frames_embed_and_load_back_unchanged() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    let loader = s.table_loader();
    let basic = TableRef::Builtin { name: BUILTIN_BASIC.into() };
    let frames = loader.table_samples(basic).recv().unwrap().unwrap();
    assert_eq!(frames.len() % 2048, 0);
    let n = frames.len() / 2048;
    assert!(n > 1);

    let src = embed_samples("My Table", &frames).unwrap();
    let TableRef::Embedded { frames: nf, .. } = &src else { panic!("not embedded") };
    assert_eq!(*nf as usize, n);

    // Through a preset round trip.
    let mut p = Patch::default();
    p.blobs.wavetables[0] = src.clone();
    let json = serde_json::to_string(&p).unwrap();
    let back: Patch = serde_json::from_str(&json).unwrap();
    assert_eq!(back.blobs.wavetables[0], src);

    loader.load_blocking(0, src.clone()).unwrap();
    let again = loader.table_samples(src).recv().unwrap().unwrap();
    assert_eq!(again.len(), frames.len());
    let err = again.iter().zip(&frames).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(err < 1e-3, "embedded table plays the frames it was given (max err {err})");
}

#[test]
fn bad_embedded_data_fails_cleanly() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    let loader = s.table_loader();
    for bad in [
        TableRef::Embedded { name: "x".into(), frames: 1, data: "!".repeat(10924).into() },
        TableRef::Embedded { name: "x".into(), frames: 2, data: "AAAA".into() },
        TableRef::Embedded { name: "x".into(), frames: 0, data: "".into() },
    ] {
        assert!(loader.load_blocking(0, bad).is_err());
    }
    assert!(embed_samples("x", &[0.0; 100]).is_err());
}

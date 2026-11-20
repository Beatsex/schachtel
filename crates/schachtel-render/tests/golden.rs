//! Golden render test: C3–C6 chord through a patch that uses every M1 source.
//! Re-bless with `SCHACHTEL_BLESS=1 cargo test -p schachtel-render`.

use std::path::PathBuf;

use schachtel_render::{golden_chord as chord, golden_patch, peak, read_wav, render, write_wav, RenderOptions};

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden")
}

#[test]
fn chord_matches_golden() {
    let opts = RenderOptions { length: Some(1.0), ..Default::default() };
    let (l, r) = render(&golden_patch(), &chord(), &opts).unwrap();
    assert_eq!(l.len(), 48_000);
    assert!(l.iter().chain(&r).all(|v| v.is_finite()), "NaN/Inf in output");
    let pk = peak(&l, &r);
    assert!(pk < 1.0, "peak {pk} ≥ 0 dBFS");
    assert!(pk > 0.1, "suspiciously quiet: {pk}");

    let path = golden_dir().join("chord_c3_c6.wav");
    if std::env::var_os("SCHACHTEL_BLESS").is_some() || !path.exists() {
        std::fs::create_dir_all(golden_dir()).unwrap();
        write_wav(&path, &l, &r, 48_000, false).unwrap();
        eprintln!("blessed {}", path.display());
    }
    let (gl, gr, sr) = read_wav(&path).unwrap();
    assert_eq!(sr, 48_000);
    assert_eq!(gl.len(), l.len());
    let max_err = l.iter().zip(&gl).chain(r.iter().zip(&gr)).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    // 16-bit golden: quantization ≤ 1.5e-5; allow small cross-platform float differences.
    assert!(max_err < 1e-3, "differs from golden by {max_err}");
}

#[test]
fn rendering_is_deterministic() {
    let opts = RenderOptions { length: Some(0.5), ..Default::default() };
    let a = render(&golden_patch(), &chord(), &opts).unwrap();
    let b = render(&golden_patch(), &chord(), &opts).unwrap();
    assert!(a == b, "two renders of the same patch differ");
}

#[test]
fn output_does_not_depend_on_host_block_size() {
    let opts = |block_size| RenderOptions { length: Some(0.5), block_size, ..Default::default() };
    let a = render(&golden_patch(), &chord(), &opts(64)).unwrap();
    let b = render(&golden_patch(), &chord(), &opts(1024)).unwrap();
    // Multiples of the 32-sample control grid: bit-identical.
    assert!(a == b, "render differs between block sizes 64 and 1024");
    // Other sizes split a control block at the buffer edge; only float rounding may differ.
    let c = render(&golden_patch(), &chord(), &opts(997)).unwrap();
    let err = a.0.iter().zip(&c.0).chain(a.1.iter().zip(&c.1)).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    eprintln!("block 997 vs 64: max |diff| {err:e}");
    assert!(err < 1e-4, "block size 997 differs by {err}");
}

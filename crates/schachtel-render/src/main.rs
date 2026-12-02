//! `schachtel-render`: render a `.schachtel` patch and a note list to WAV.
//!
//! ```text
//! schachtel-render [--patch FILE.schachtel] [--notes NOTES.json] --out OUT.wav
//!                  [--sr 48000] [--block 128] [--length SECONDS] [--float]
//! ```
//! NOTES.json: `[{"t": 0.0, "note": 60, "vel": 100, "dur": 1.0}, ...]`. Without `--notes` a
//! C3–C6 chord is played for 1 s. Without `--patch` the init patch is used.

use std::path::PathBuf;
use std::process::ExitCode;

use schachtel_core::Patch;
use schachtel_render::{peak, render, write_wav, Note, RenderOptions};

fn usage() -> ExitCode {
    eprintln!(
        "usage: schachtel-render [--patch FILE.schachtel] [--notes NOTES.json] --out OUT.wav \
         [--sr 48000] [--block 128] [--length SECONDS] [--float]"
    );
    ExitCode::from(2)
}

/// The default demo: C major across C3–C6, held 1 s.
fn default_chord() -> Vec<Note> {
    [48u8, 52, 55, 60, 64, 67, 72, 76, 79, 84]
        .iter()
        .map(|&note| Note { t: 0.0, note, vel: 100, dur: 1.0, ch: 0 })
        .collect()
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (mut patch_path, mut notes_path, mut out) = (None::<PathBuf>, None::<PathBuf>, None::<PathBuf>);
    let mut opts = RenderOptions::default();
    let mut float = false;
    while let Some(a) = args.next() {
        let mut val = || args.next();
        match a.as_str() {
            "--patch" => patch_path = val().map(PathBuf::from),
            "--notes" => notes_path = val().map(PathBuf::from),
            "--out" => out = val().map(PathBuf::from),
            "--sr" => match val().and_then(|v| v.parse().ok()) {
                Some(v) => opts.sample_rate = v,
                None => return usage(),
            },
            "--block" => match val().and_then(|v| v.parse().ok()) {
                Some(v) => opts.block_size = v,
                None => return usage(),
            },
            "--length" => match val().and_then(|v| v.parse().ok()) {
                Some(v) => opts.length = Some(v),
                None => return usage(),
            },
            "--float" => float = true,
            _ => return usage(),
        }
    }
    let Some(out) = out else { return usage() };
    let patch = match patch_path {
        Some(p) => {
            if matches!(
                schachtel_import::ImportFormat::from_path(&p),
                Some(schachtel_import::ImportFormat::Vital | schachtel_import::ImportFormat::Serum2)
            ) {
                match schachtel_import::import_file(&p, None) {
                    Ok((patch, report)) => {
                        eprintln!(
                            "imported {} ({:?}): mapped={} approx={} dropped={}",
                            p.display(),
                            report.format,
                            report.mapped,
                            report.approximated,
                            report.dropped,
                        );
                        patch
                    }
                    Err(e) => {
                        eprintln!("error: {}: {e}", p.display());
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                match std::fs::read_to_string(&p)
                    .map_err(|e| e.to_string())
                    .and_then(|s| Patch::from_json(&s).map_err(|e| e.to_string()))
                {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("error: {}: {e}", p.display());
                        return ExitCode::FAILURE;
                    }
                }
            }
        }
        None => Patch::default(),
    };
    let notes = match notes_path {
        Some(p) => match std::fs::read_to_string(&p)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<Vec<Note>>(&s).map_err(|e| e.to_string()))
        {
            Ok(n) => n,
            Err(e) => {
                eprintln!("error: {}: {e}", p.display());
                return ExitCode::FAILURE;
            }
        },
        None => default_chord(),
    };
    let t0 = std::time::Instant::now();
    let (l, r) = match render(&patch, &notes, &opts) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let secs = l.len() as f64 / opts.sample_rate as f64;
    if let Err(e) = write_wav(&out, &l, &r, opts.sample_rate as u32, float) {
        eprintln!("error: {}: {e}", out.display());
        return ExitCode::FAILURE;
    }
    let pk = peak(&l, &r);
    println!(
        "{}: {:.2} s, peak {:.2} dBFS, rendered {:.0}x real time",
        out.display(),
        secs,
        20.0 * pk.max(1e-9).log10(),
        secs / t0.elapsed().as_secs_f64().max(1e-9)
    );
    ExitCode::SUCCESS
}

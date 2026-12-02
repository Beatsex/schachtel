//! `schachtel-import`: batch-convert `.vital` and `.SerumPreset` files (or folders) into
//! `.schachtel` patches, extracting embedded wavetables and optionally writing JSON reports.
//!
//! ```text
//! schachtel-import <INPUT_FILE_OR_DIR> --out <OUT_DIR> [--report]
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use schachtel_import::{import_file, ImportFormat};

fn usage() -> ExitCode {
    eprintln!("usage: schachtel-import <INPUT_FILE_OR_DIR> --out <OUT_DIR> [--report]");
    ExitCode::from(2)
}

fn is_supported_preset(path: &Path) -> bool {
    matches!(ImportFormat::from_path(path), Some(ImportFormat::Vital | ImportFormat::Serum2))
}

fn collect_inputs(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_file() {
        if is_supported_preset(path) {
            out.push(path.to_path_buf());
        }
    } else if path.is_dir() {
        if let Ok(rd) = std::fs::read_dir(path) {
            let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
            entries.sort();
            for e in entries {
                collect_inputs(&e, out);
            }
        }
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut input: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut write_report = false;

    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out_dir = args.next().map(PathBuf::from),
            "--report" => write_report = true,
            "-h" | "--help" => return usage(),
            other if !other.starts_with('-') && input.is_none() => input = Some(PathBuf::from(other)),
            _ => return usage(),
        }
    }

    let (Some(input), Some(out_dir)) = (input, out_dir) else {
        return usage();
    };

    let mut files = Vec::new();
    collect_inputs(&input, &mut files);
    if files.is_empty() {
        eprintln!("error: no .vital or .SerumPreset files found at {}", input.display());
        return ExitCode::FAILURE;
    }

    let wt_dir = out_dir.join("wavetables");
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        eprintln!("error: cannot create {}: {e}", out_dir.display());
        return ExitCode::FAILURE;
    }

    let mut ok_count = 0usize;
    let mut err_count = 0usize;

    for path in &files {
        match import_file(path, Some(&wt_dir)) {
            Ok((patch, report)) => {
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("imported");
                let dst = out_dir.join(format!("{stem}.schachtel"));
                if let Err(e) = std::fs::write(&dst, patch.to_json()) {
                    eprintln!("FAIL {}: write error: {e}", path.display());
                    err_count += 1;
                    continue;
                }
                println!(
                    "OK   {} -> {}  [mapped:{} approx:{} dropped:{}]",
                    path.display(),
                    dst.display(),
                    report.mapped,
                    report.approximated,
                    report.dropped,
                );
                if write_report {
                    let rdst = out_dir.join(format!("{stem}.report.json"));
                    if let Ok(json) = serde_json::to_string_pretty(&report) {
                        let _ = std::fs::write(rdst, json);
                    }
                }
                ok_count += 1;
            }
            Err(e) => {
                eprintln!("FAIL {}: {e}", path.display());
                err_count += 1;
            }
        }
    }

    println!("Imported {ok_count} preset(s), {err_count} failed.");
    if err_count > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

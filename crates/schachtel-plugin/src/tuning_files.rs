//! Scala tuning files dropped on the editor: read, checked, and turned into a preset-embeddable
//! [`TuningSource`]. The worker parses them again off the audio thread; this only validates so
//! the editor can show an error at once.

use std::path::{Path, PathBuf};

use schachtel_core::{Tuning, TuningSource};

/// Largest tuning file read (a long scale or map is a few KB).
const MAX_BYTES: u64 = 1 << 20;

/// True for a `.scl` or `.kbm` file name.
pub fn is_tuning_file(p: &Path) -> bool {
    matches!(ext(p).as_deref(), Some("scl" | "kbm"))
}

fn ext(p: &Path) -> Option<String> {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase())
}

fn read(p: &Path) -> Result<String, String> {
    let len = std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?.len();
    if len > MAX_BYTES {
        return Err(format!("{} is too large for a tuning file", p.display()));
    }
    let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    // Scala files are ASCII in practice; stray Latin-1 bytes in the description are tolerated.
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The first `.scl` and the first `.kbm` among `paths`, checked together.
pub fn source_from_paths(paths: &[PathBuf]) -> Result<TuningSource, String> {
    let scl_path = paths.iter().find(|p| ext(p).as_deref() == Some("scl")).ok_or("Drop a .scl file (and a .kbm).")?;
    let scl = read(scl_path)?;
    let kbm = match paths.iter().find(|p| ext(p).as_deref() == Some("kbm")) {
        Some(p) => read(p)?,
        None => String::new(),
    };
    let name = scl_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let src = TuningSource { name, scl, kbm };
    Tuning::from_source(&src).map_err(|e| format!("{}: {e}", src.name))?;
    Ok(src)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("schachtel-tuning-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn reads_scale_and_map_and_rejects_bad_files() {
        let scl = tmp("edo5.scl", "5 EDO\n5\n240.0\n480.0\n720.0\n960.0\n2/1\n");
        let kbm = tmp("a432.kbm", "0\n0\n127\n60\n69\n432.0\n5\n");
        assert!(is_tuning_file(&scl) && is_tuning_file(&kbm) && !is_tuning_file(Path::new("a.wav")));
        let src = source_from_paths(&[kbm.clone(), scl.clone()]).unwrap();
        assert_eq!(src.name, "edo5.scl");
        assert!(src.kbm.starts_with("0\n0\n127"));
        let bad = tmp("bad.scl", "x\n3\n100.0\n");
        assert!(source_from_paths(&[bad]).is_err());
        assert!(source_from_paths(&[kbm]).is_err());
    }
}

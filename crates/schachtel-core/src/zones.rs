//! Automatic key/velocity mapping of several WAV files into sampler zones (off the audio thread).
//!
//! Root note per file: the WAV `smpl` chunk's MIDI unity note (+ pitch fraction as tune), else a
//! note name or MIDI number at the end of a word in the file name (`Piano_C#3`, `pad-60`; note
//! names count C3 = 60 like Live), else consecutive notes from 60 in name order. Files on the same
//! root become velocity layers (name order = soft to hard); key ranges meet half-way between
//! neighbouring roots, the lowest zone reaches down to 0 and the highest up to 127.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::patch::{SampleSource, ZoneSpec};

/// Root note and tune (cents) of a WAV file from its `smpl` chunk, if it has one.
pub fn wav_smpl_root(path: &Path) -> Option<(u8, f32)> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head).ok()?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        return None;
    }
    // Walk the chunks (at most 64, so a broken file can't keep us busy).
    for _ in 0..64 {
        let mut ch = [0u8; 8];
        f.read_exact(&mut ch).ok()?;
        let size = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]) as u64;
        if &ch[0..4] == b"smpl" && size >= 20 {
            let mut d = [0u8; 20];
            f.read_exact(&mut d).ok()?;
            let unity = u32::from_le_bytes([d[12], d[13], d[14], d[15]]);
            let frac = u32::from_le_bytes([d[16], d[17], d[18], d[19]]);
            if unity > 127 {
                return None;
            }
            // The sample sounds `frac` of a semitone above the unity note.
            let cents = frac as f64 / 4_294_967_296.0 * 100.0;
            let tune = if cents == 0.0 { 0.0 } else { -(cents as f32) };
            return Some((unity as u8, tune));
        }
        f.seek(SeekFrom::Current((size + (size & 1)) as i64)).ok()?;
    }
    None
}

/// MIDI note as a name, C3 = 60 (as in Live): `C-2` .. `G8`.
pub fn note_name(n: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let n = n.min(127);
    format!("{}{}", NAMES[(n % 12) as usize], n as i32 / 12 - 2)
}

/// Parse a MIDI note from a note name (`C3`, `F#2`, `Bb-1`, `Cs3`; C3 = 60) or integer (`0..=127`).
pub fn parse_note(s: &str) -> Option<u8> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<u16>() {
        return (n <= 127).then_some(n as u8);
    }
    let b = t.as_bytes();
    let mut semi: i32 = match b[0].to_ascii_uppercase() {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => return None,
    };
    let mut i = 1;
    if i < b.len() {
        match b[i] {
            b'#' | b's' | b'S' => {
                semi += 1;
                i += 1;
            }
            b'b' | b'B' => {
                semi -= 1;
                i += 1;
            }
            _ => {}
        }
    }
    let oct: i32 = t[i..].parse().ok()?;
    let note = (oct + 2) * 12 + semi;
    (0..=127).contains(&note).then_some(note as u8)
}

/// Root note from a file name: the last note name (`C3`, `F#2`, `Bb-1`; C3 = 60) that ends a word,
/// or else the last standalone MIDI number (0..127).
pub fn name_root(stem: &str) -> Option<u8> {
    let b = stem.as_bytes();
    let word_end = |i: usize| i >= b.len() || !b[i].is_ascii_alphanumeric();
    let word_start = |i: usize| i == 0 || !b[i - 1].is_ascii_alphabetic();
    let mut note_found = None;
    let mut num_found = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i].to_ascii_uppercase();
        if (b'A'..=b'G').contains(&c) && word_start(i) {
            let mut j = i + 1;
            let mut semi: i32 = match c {
                b'C' => 0,
                b'D' => 2,
                b'E' => 4,
                b'F' => 5,
                b'G' => 7,
                b'A' => 9,
                _ => 11,
            };
            if j < b.len()
                && (b[j] == b'#' || b[j] == b's')
                && j + 1 < b.len()
                && (b[j + 1].is_ascii_digit() || b[j + 1] == b'-')
            {
                semi += 1;
                j += 1;
            } else if j < b.len() && b[j] == b'b' && j + 1 < b.len() && (b[j + 1].is_ascii_digit() || b[j + 1] == b'-')
            {
                semi -= 1;
                j += 1;
            }
            let neg = j < b.len() && b[j] == b'-';
            let d = if neg { j + 1 } else { j };
            if d < b.len() && b[d].is_ascii_digit() && word_end(d + 1) {
                let oct = (b[d] - b'0') as i32 * if neg { -1 } else { 1 };
                let note = (oct + 2) * 12 + semi;
                if (0..=127).contains(&note) {
                    note_found = Some(note as u8);
                }
                i = d + 1;
                continue;
            }
        }
        if b[i].is_ascii_digit() && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let mut j = i;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if word_end(j) && j - i <= 3 {
                if let Ok(n) = stem[i..j].parse::<u32>() {
                    if n <= 127 {
                        num_found = Some(n as u8);
                    }
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    note_found.or(num_found)
}

/// Map `paths` to zones (see the module docs). One file gives a plain [`SampleSource::File`].
pub fn auto_map(paths: &[PathBuf]) -> Option<SampleSource> {
    match paths {
        [] => None,
        [one] => Some(SampleSource::File(one.clone())),
        _ => Some(SampleSource::Zones(auto_zones(paths))),
    }
}

/// The zones for several files (see the module docs).
pub fn auto_zones(paths: &[PathBuf]) -> Vec<ZoneSpec> {
    let mut files: Vec<(PathBuf, String)> = paths
        .iter()
        .map(|p| (p.clone(), p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()))
        .collect();
    files.sort_by(|a, b| a.1.cmp(&b.1));
    let mut next = 60u8;
    let mut zones: Vec<ZoneSpec> = files
        .into_iter()
        .map(|(path, stem)| {
            let (root, tune) =
                wav_smpl_root(&path).or_else(|| name_root(&stem).map(|r| (r, 0.0))).unwrap_or_else(|| {
                    let r = next;
                    next = next.saturating_add(1).min(127);
                    (r, 0.0)
                });
            ZoneSpec { root, tune, ..ZoneSpec::full(path) }
        })
        .collect();
    // Stable: same-root files keep name order (soft → hard).
    zones.sort_by_key(|z| z.root);
    let mut roots: Vec<u8> = zones.iter().map(|z| z.root).collect();
    roots.dedup();
    for (k, &root) in roots.iter().enumerate() {
        // Neighbours a < b split at the midpoint: a keeps up to ⌊(a+b)/2⌋, b starts one above.
        let mid = |a: u8, b: u8| ((a as u16 + b as u16) / 2) as u8;
        let lo = if k == 0 { 0 } else { mid(roots[k - 1], root) + 1 };
        let hi = if k + 1 == roots.len() { 127 } else { mid(root, roots[k + 1]) };
        let layer: Vec<usize> = (0..zones.len()).filter(|&i| zones[i].root == root).collect();
        let n = layer.len();
        for (j, &i) in layer.iter().enumerate() {
            zones[i].keys = [lo, hi];
            let v0 = if j == 0 { 0 } else { (128 * j / n).min(127) as u8 };
            let v1 = if j + 1 == n { 127 } else { (128 * (j + 1) / n).saturating_sub(1).min(127) as u8 };
            zones[i].vels = [v0, v1.max(v0)];
        }
    }
    zones
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_names_in_file_names() {
        assert_eq!(name_root("Piano_C3"), Some(60));
        assert_eq!(name_root("Piano C#3 soft"), Some(61));
        assert_eq!(name_root("Strings-Bb2"), Some(58));
        assert_eq!(name_root("bass_A-1"), Some(21));
        assert_eq!(name_root("sub C-2"), Some(0));
        assert_eq!(name_root("pad-60"), Some(60));
        assert_eq!(name_root("pad 72 v2"), Some(72));
        assert_eq!(name_root("Ebow_G4_rr2"), Some(79));
        assert_eq!(name_root("Piano_C3_01"), Some(60));
        assert_eq!(name_root("Strings_G3_127"), Some(67));
        assert_eq!(name_root("Kick"), None);
        assert_eq!(name_root("v2"), None);
        assert_eq!(name_root("take 300"), None);
        assert_eq!(name_root("Fx 128"), None);
        assert_eq!(name_root("Cs3"), Some(61));
    }

    #[test]
    fn note_name_and_parse_roundtrip() {
        for n in 0..=127u8 {
            let s = note_name(n);
            assert_eq!(parse_note(&s), Some(n), "{n} -> {s}");
            assert_eq!(parse_note(&n.to_string()), Some(n));
        }
        assert_eq!(note_name(0), "C-2");
        assert_eq!(note_name(60), "C3");
        assert_eq!(note_name(127), "G8");
        assert_eq!(parse_note(" c#3 "), Some(61));
        assert_eq!(parse_note("Bb-1"), Some(22));
        assert_eq!(parse_note("Cs3"), Some(61));
        assert_eq!(parse_note("128"), None);
        assert_eq!(parse_note("C9"), None);
        assert_eq!(parse_note("H3"), None);
        assert_eq!(parse_note(""), None);
    }

    #[test]
    fn key_ranges_meet_half_way_and_layers_split_velocity() {
        let p = |s: &str| PathBuf::from(format!("/nonexistent/{s}.wav"));
        let z = auto_zones(&[p("x_C3_hard"), p("x_G3"), p("x_C3_soft"), p("x_C4")]);
        let got: Vec<(u8, [u8; 2], [u8; 2])> = z.iter().map(|z| (z.root, z.keys, z.vels)).collect();
        assert_eq!(
            got,
            vec![(60, [0, 63], [0, 63]), (60, [0, 63], [64, 127]), (67, [64, 69], [0, 127]), (72, [70, 127], [0, 127])]
        );
        // No roots anywhere: consecutive from 60, name order.
        let z = auto_zones(&[p("b"), p("a")]);
        assert_eq!(z.iter().map(|z| (z.root, z.keys)).collect::<Vec<_>>(), vec![(60, [0, 60]), (61, [61, 127])]);
        // More than 128 same-root layers never underflows or panics.
        let many: Vec<PathBuf> = (0..140).map(|i| p(&format!("hit_C3_{i:03}"))).collect();
        let zm = auto_zones(&many);
        assert_eq!(zm.len(), 140);
        assert!(zm.iter().all(|z| z.vels[0] <= z.vels[1] && z.vels[1] <= 127));
        assert_eq!(auto_map(&[p("one")]), Some(SampleSource::File(p("one"))));
        assert_eq!(auto_map(&[]), None);
    }

    #[test]
    fn smpl_chunk_root() {
        let dir = std::env::temp_dir().join(format!("schachtel_smpl_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("noname.wav");
        let mut w = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..16 {
            w.write_sample(0i16).unwrap();
        }
        w.finalize().unwrap();
        // Append a smpl chunk (unity 48, +25 cents) and fix the RIFF size.
        let mut bytes = std::fs::read(&path).unwrap();
        let mut smpl = vec![0u8; 36];
        smpl[12..16].copy_from_slice(&48u32.to_le_bytes());
        smpl[16..20].copy_from_slice(&((0.25f64 * 4_294_967_296.0) as u32).to_le_bytes());
        bytes.extend_from_slice(b"smpl");
        bytes.extend_from_slice(&(smpl.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&smpl);
        let riff = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        let (root, tune) = wav_smpl_root(&path).unwrap();
        assert_eq!(root, 48);
        assert!((tune + 25.0).abs() < 0.01);
        assert!(hound::WavReader::open(&path).is_ok(), "still a valid WAV");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

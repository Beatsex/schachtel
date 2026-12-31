//! Microtuning: Scala `.scl` scales and `.kbm` keyboard maps turned into a 128-entry table of
//! pitch offsets. Parsing and building run on the table worker; the audio thread only reads a
//! shared [`Tuning`] (`offset(note)`), so 12-TET (all zeros) stays bit-identical to before.

use serde::{Deserialize, Serialize};

/// Longest scale accepted (degrees per period).
pub const MAX_SCALE_DEGREES: usize = 1024;
/// Longest keyboard map accepted (entries).
pub const MAX_MAP_SIZE: usize = 1024;

/// Tuning files as embedded in a preset (text of the `.scl` and the optional `.kbm`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TuningSource {
    /// Display name (file name without folder).
    #[serde(default)]
    pub name: String,
    /// Contents of the `.scl` file.
    pub scl: String,
    /// Contents of the `.kbm` file; empty = linear map (middle note 60, A4 = 440 Hz at note 69).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kbm: String,
}

/// A tuning: for each MIDI note the offset in semitones from 12-TET at A4 = 440 Hz.
#[derive(Clone, Debug, PartialEq)]
pub struct Tuning {
    offsets: [f32; 128],
    /// Scale description line (for the UI).
    pub description: String,
}

impl Default for Tuning {
    fn default() -> Self {
        Self::equal()
    }
}

impl Tuning {
    /// 12-TET: every offset 0.
    pub fn equal() -> Self {
        Self { offsets: [0.0; 128], description: String::new() }
    }

    /// Pitch offset in semitones from 12-TET for MIDI note `note` (values above 127 clamp).
    #[inline]
    pub fn offset(&self, note: u8) -> f32 {
        self.offsets[(note & 0x7f) as usize]
    }

    /// True when every note is plain 12-TET.
    pub fn is_equal(&self) -> bool {
        self.offsets.iter().all(|o| *o == 0.0)
    }

    /// Parse and combine the files of `src`.
    pub fn from_source(src: &TuningSource) -> Result<Self, String> {
        let scale = Scale::parse(&src.scl)?;
        let map = if src.kbm.trim().is_empty() { KeyMap::default() } else { KeyMap::parse(&src.kbm)? };
        Self::build(&scale, &map)
    }

    /// Build the table from a scale and a keyboard map.
    pub fn build(scale: &Scale, map: &KeyMap) -> Result<Self, String> {
        let n = scale.cents.len();
        let period = scale.cents[n - 1];
        // Degree of a note relative to the middle note, as (periods, index into the scale), or
        // `None` for a note the map leaves out.
        let degree = |note: i32| -> Option<f64> {
            if note < map.first as i32 || note > map.last as i32 {
                return None;
            }
            let d = note - map.middle as i32;
            let (periods, idx) = if map.mapping.is_empty() {
                (d.div_euclid(n as i32), d.rem_euclid(n as i32))
            } else {
                let size = map.mapping.len() as i32;
                let oct = d.div_euclid(size);
                let m = map.mapping[d.rem_euclid(size) as usize]?;
                // Formal octave: how many scale degrees one map repeat spans.
                let deg = oct * map.formal_octave as i32 + m as i32;
                (deg.div_euclid(n as i32), deg.rem_euclid(n as i32))
            };
            let c = if idx == 0 { 0.0 } else { scale.cents[idx as usize - 1] };
            Some(periods as f64 * period + c)
        };
        let Some(ref_cents) = degree(map.reference_note as i32) else {
            return Err("the reference note is not mapped".into());
        };
        let mut offsets = [0.0f32; 128];
        for (note, off) in offsets.iter_mut().enumerate() {
            if let Some(c) = degree(note as i32) {
                // Cents above the reference note, as semitones from 12-TET at the reference pitch.
                let semis_ref = 12.0 * (map.reference_hz / 440.0).log2() + 69.0;
                let target = semis_ref + (c - ref_cents) / 100.0;
                *off = (target - note as f64) as f32;
            }
        }
        Ok(Self { offsets, description: scale.description.clone() })
    }
}

/// A Scala scale: degrees above the 1/1 as cents; the last entry is the period (usually an octave).
#[derive(Clone, Debug, PartialEq)]
pub struct Scale {
    /// Description line.
    pub description: String,
    /// Cents of each degree above the 1/1; the last one is the period.
    pub cents: Vec<f64>,
}

impl Scale {
    /// Parse the text of a `.scl` file.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines().map(str::trim_end).filter(|l| !l.trim_start().starts_with('!'));
        let description = lines.next().ok_or("empty scale file")?.trim().to_string();
        let count: usize = lines
            .next()
            .and_then(|l| l.split_whitespace().next())
            .and_then(|t| t.parse().ok())
            .ok_or("the scale file lacks its note count")?;
        if count == 0 || count > MAX_SCALE_DEGREES {
            return Err(format!("a scale needs 1 to {MAX_SCALE_DEGREES} notes"));
        }
        let mut cents = Vec::with_capacity(count);
        for line in lines.by_ref().take(count) {
            let tok = line.split_whitespace().next().ok_or("an empty pitch line")?;
            cents.push(parse_pitch(tok)?);
        }
        if cents.len() != count {
            return Err(format!("expected {count} pitches, found {}", cents.len()));
        }
        if cents.iter().any(|c| !c.is_finite()) || cents[count - 1] <= 0.0 {
            return Err("the period of the scale must be above 0 cents".into());
        }
        Ok(Self { description, cents })
    }
}

/// One pitch of a `.scl` file: cents when it has a `.`, else a ratio `a/b` or an integer.
fn parse_pitch(tok: &str) -> Result<f64, String> {
    let bad = || format!("cannot read the pitch \"{tok}\"");
    if tok.contains('.') {
        return tok.parse::<f64>().map_err(|_| bad());
    }
    let (num, den) = match tok.split_once('/') {
        Some((a, b)) => (a.parse::<f64>().map_err(|_| bad())?, b.parse::<f64>().map_err(|_| bad())?),
        None => (tok.parse::<f64>().map_err(|_| bad())?, 1.0),
    };
    if num <= 0.0 || den <= 0.0 {
        return Err(bad());
    }
    Ok(1200.0 * (num / den).log2())
}

/// A Scala keyboard mapping (`.kbm`).
#[derive(Clone, Debug, PartialEq)]
pub struct KeyMap {
    /// First MIDI note that is mapped.
    pub first: u8,
    /// Last MIDI note that is mapped.
    pub last: u8,
    /// MIDI note that holds the scale's 1/1.
    pub middle: u8,
    /// MIDI note whose frequency is `reference_hz`.
    pub reference_note: u8,
    /// Frequency of `reference_note` in Hz.
    pub reference_hz: f64,
    /// Scale degree that sits one map repeat above the 1/1 (the formal octave).
    pub formal_octave: u32,
    /// Scale degree for each key of one repeat; `None` = key not used. Empty = linear.
    pub mapping: Vec<Option<u32>>,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self {
            first: 0,
            last: 127,
            middle: 60,
            reference_note: 69,
            reference_hz: 440.0,
            formal_octave: 0,
            mapping: Vec::new(),
        }
    }
}

impl KeyMap {
    /// Parse the text of a `.kbm` file.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.starts_with('!') && !l.is_empty());
        let mut next = |what: &str| -> Result<&str, String> {
            lines.next().and_then(|l| l.split_whitespace().next()).ok_or_else(|| format!("the map file lacks {what}"))
        };
        let size: usize = next("its size")?.parse().map_err(|_| "bad map size")?;
        if size > MAX_MAP_SIZE {
            return Err(format!("a map has at most {MAX_MAP_SIZE} entries"));
        }
        let note = |t: &str| -> Result<u8, String> {
            let v: i32 = t.parse().map_err(|_| format!("bad note number \"{t}\""))?;
            u8::try_from(v).ok().filter(|v| *v < 128).ok_or_else(|| format!("note number {v} is out of range"))
        };
        let first = note(next("the first note")?)?;
        let last = note(next("the last note")?)?;
        let middle = note(next("the middle note")?)?;
        let reference_note = note(next("the reference note")?)?;
        let reference_hz: f64 = next("the reference frequency")?.parse().map_err(|_| "bad reference frequency")?;
        if !(reference_hz > 1.0 && reference_hz < 20_000.0) {
            return Err("the reference frequency must be between 1 and 20000 Hz".into());
        }
        let formal_octave: u32 = next("the formal octave")?.parse().map_err(|_| "bad formal octave")?;
        let mut mapping = Vec::with_capacity(size);
        for _ in 0..size {
            let t = next("a mapping entry")?;
            mapping.push(if t.eq_ignore_ascii_case("x") {
                None
            } else {
                Some(t.parse().map_err(|_| "bad mapping entry")?)
            });
        }
        Ok(Self { first, last, middle, reference_note, reference_hz, formal_octave, mapping })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TET12: &str = "! 12tet.scl\n12 tone equal temperament\n12\n!\n100.0\n200.0\n300.0\n400.0\n500.0\n600.0\n700.0\n800.0\n900.0\n1000.0\n1100.0\n2/1\n";

    #[test]
    fn twelve_tet_is_identity() {
        let t = Tuning::from_source(&TuningSource { scl: TET12.into(), ..Default::default() }).unwrap();
        for n in 0..128u8 {
            assert!(t.offset(n).abs() < 1e-4, "note {n}: {}", t.offset(n));
        }
        assert!(Tuning::equal().is_equal());
    }

    #[test]
    fn just_major_scale_ratios() {
        let scl = "just major\n7\n9/8\n5/4\n4/3\n3/2\n5/3\n15/8\n2/1\n";
        let t = Tuning::from_source(&TuningSource { scl: scl.into(), ..Default::default() }).unwrap();
        // Middle C (60) is the 1/1; A4 (69) is degree 9 = an octave plus 5/4 and stays 440 Hz.
        let c4 = 440.0 / 2.5;
        let hz = 440.0 * ((t.offset(60) as f64 + 60.0 - 69.0) / 12.0).exp2();
        assert!((hz - c4).abs() < 0.01, "{hz}");
        // Note 62 is degree 2 = 5/4 of the 1/1.
        let e = hz * 1.25;
        let hz62 = 440.0 * ((t.offset(62) as f64 + 62.0 - 69.0) / 12.0).exp2();
        assert!((hz62 - e).abs() < 0.01);
    }

    #[test]
    fn kbm_reference_and_unmapped_keys() {
        let kbm = "12\n0\n127\n60\n69\n432.0\n12\n0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\nx\n";
        let t =
            Tuning::from_source(&TuningSource { scl: TET12.into(), kbm: kbm.into(), ..Default::default() }).unwrap();
        // A4 = 432 Hz: every note is about -31.77 cents.
        let expect = 12.0 * (432.0f64 / 440.0).log2();
        assert!((t.offset(69) as f64 - expect).abs() < 1e-4);
        assert!((t.offset(60) as f64 - expect).abs() < 1e-4);
        // Key 11 of the repeat (note 71, 83 ...) is unmapped: plain 12-TET.
        assert_eq!(t.offset(71), 0.0);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Scale::parse("").is_err());
        assert!(Scale::parse("d\n3\n100.0\n").is_err());
        assert!(Scale::parse("d\n1\n0/1\n").is_err());
        assert!(KeyMap::parse("12\n0\n127\n60\n69\n-4\n12\n").is_err());
    }
}

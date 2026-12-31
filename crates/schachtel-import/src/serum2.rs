//! I3 — Clean-room Serum 2 `.SerumPreset` container parser and preset importer.
//!
//! Container layout (verified in `docs/formats/serum2.md`):
//! - `0..8`: ASCII magic `XferJson`
//! - `8`: `0x00`
//! - `9..17`: `u64` LE JSON header length `J`
//! - `17..17+J`: UTF-8 JSON header (`presetName`, `presetAuthor`, `presetDescription`, `hash`, ...)
//! - `17+J..21+J`: `u32` LE uncompressed CBOR payload size
//! - `21+J..25+J`: `u32` LE payload kind (`2`)
//! - `25+J..`: zstd-compressed CBOR map (`28 B5 2F FD`)

use std::io::Read;
use std::path::Path;

use ruzstd::decoding::StreamingDecoder;
use schachtel_core::params::GrExt;
use schachtel_core::{
    FxModuleId, LfoPointSpec, ModCurve, ModRoute, ModSource, ModTarget, Patch, Pid, TableRef, DEFAULT_FX_ORDER,
    FX_SLOTS,
};
use schachtel_dsp::wavetable::FRAME_SIZE;
use serde_json::Value;

use crate::cbor::{self, CborValue};
use crate::wavetable::{resample_frame_to_2048, wavetable_wav_bytes, write_hashed_wav};
use crate::{ImportError, ImportFormat, ImportReport, MappingStatus};

const MAGIC: &[u8; 9] = b"XferJson\0";
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Map Serum 2 warp menu string to schachtel `PhaseWarpMode` index (`0..=9`).
pub fn serum2_warp_mode(menu: &str) -> (f32, MappingStatus) {
    match menu {
        "kSync" => (1.0, MappingStatus::Mapped),
        "kBendPos" => (2.0, MappingStatus::Mapped),
        "kBendNeg" => (3.0, MappingStatus::Mapped),
        "kBendPosNeg" => (4.0, MappingStatus::Mapped),
        "kMirror" => (5.0, MappingStatus::Mapped),
        "kPWM" => (6.0, MappingStatus::Mapped),
        "kQuantize" => (7.0, MappingStatus::Mapped),
        "kFlip" => (8.0, MappingStatus::Mapped),
        "kRemap_2" | "kRemap" => (9.0, MappingStatus::Approximated),
        _ => (0.0, MappingStatus::Dropped),
    }
}

/// Serum 2 warp menu string to our extended phase-warp mode (`osc*_warp{1,2}_ext` choice index).
/// `None` for names the classic list or nothing covers.
pub fn serum2_warp_ext(menu: &str) -> Option<f32> {
    Some(match menu {
        "kASYMPos" => 2.0,
        "kDistHardClip" => 5.0,
        "kDistDiode2" => 7.0,
        "kDistTube" => 8.0,
        "kDistSinFold" => 9.0,
        "kFM_SUB" => 16.0,
        "kFM_NOISE" => 17.0,
        "kAM_SUB" => 24.0,
        "kAM_NOISE" => 25.0,
        "kRM_SUB" => 29.0,
        "kRM_NOISE" => 30.0,
        _ => return None,
    })
}

/// Serum 2 `kParamDetuneMode` of Osc `idx` (0-2) to our `oscN_uni_mode`: the parameter and its
/// value. Only `kDetuneRandom` has been seen in presets; any other name keeps Curve and reports
/// an approximation.
pub fn serum2_detune_mode(idx: usize, mode: &str) -> (Pid, f32, MappingStatus) {
    let pid = [Pid::Osc1UniMode, Pid::Osc2UniMode, Pid::Osc3UniMode][idx.min(2)];
    let lower = mode.to_ascii_lowercase();
    if lower.contains("random") {
        (pid, 3.0, MappingStatus::Mapped)
    } else {
        (pid, 0.0, MappingStatus::Approximated)
    }
}

/// Map a Serum 2 distortion mode string (`kSoftClip`, `kDiode1`, …) to schachtel's
/// (`fx_dist_mode`, `fx_dist_shape`, status). Unknown strings fall back to Tube, approximated.
pub fn serum2_dist_mode(mode: &str) -> (f32, f32, MappingStatus) {
    use MappingStatus::{Approximated as A, Mapped as M};
    let m = mode.to_ascii_lowercase();
    let m = m.trim_start_matches('k');
    match m {
        s if s.contains("diode2") || s.contains("diode_2") => (0.0, 1.0, M),
        s if s.contains("diode") => (3.0, 0.0, M),
        s if s.contains("linfold") || s.contains("lin_fold") || s.contains("linearfold") => (0.0, 2.0, M),
        s if s.contains("fold") => (4.0, 0.0, M),
        s if s.contains("zero") => (0.0, 3.0, M),
        s if s.contains("asym") => (0.0, 4.0, A),
        s if s.contains("rectif") => (0.0, 5.0, M),
        s if s.contains("overdrive") => (0.0, 6.0, A),
        s if s.contains("soft") => (1.0, 0.0, M),
        s if s.contains("hard") => (2.0, 0.0, M),
        s if s.contains("down") || s.contains("bit") || s.contains("crush") => (5.0, 0.0, A),
        s if s.contains("tube") => (0.0, 0.0, M),
        _ => (0.0, 0.0, A),
    }
}

/// Map a Serum 2 reverb `kParamType` string (`kHall`, …) to (`fx_rev_type` index, status).
/// Only `kHall` is seen in saved presets; the other strings follow the same pattern.
pub fn serum2_reverb_type(t: &str) -> (f32, MappingStatus) {
    use MappingStatus::{Approximated as A, Mapped as M};
    match t.to_ascii_lowercase().trim_start_matches('k') {
        "plate" => (1.0, A),
        "hall" => (2.0, M),
        "vintage" => (3.0, A),
        "nitrous" => (4.0, A),
        "basin" => (5.0, A),
        _ => (1.0, A),
    }
}

/// Map a Serum 2 EQ band-type string to the `fx_eq_{lo,hi}_type` index (shelf 0, peak 1, pass 2)
/// for the low (`high == false`) or high band. A pass the band can't do (a low-pass on the low
/// band) is `None`.
pub fn serum2_eq_band_type(t: &str, high: bool) -> Option<f32> {
    let t = t.to_ascii_lowercase();
    let hp = t.contains("highpass") || t.contains("high_pass") || t.contains("lowcut") || t.contains("low_cut");
    let lp = t.contains("lowpass") || t.contains("low_pass") || t.contains("highcut") || t.contains("high_cut");
    if t.contains("peak") || t.contains("bell") {
        Some(1.0)
    } else if hp || lp {
        (if high { lp } else { hp }).then_some(2.0)
    } else {
        Some(0.0)
    }
}

/// Serum's Multi dual-SVF codes (LH … NN), in `flt*_pair` option order.
const DUAL_CODES: [&str; 12] = ["LH", "LB", "LP", "LN", "HB", "HP", "HN", "BP", "BN", "PP", "PN", "NN"];

/// `flt*_pair` index for a Serum 2 Multi dual-SVF code (`LH` … `NN`), if `code` is one.
pub fn serum2_dual_pair(code: &str) -> Option<f32> {
    DUAL_CODES.iter().position(|c| *c == code).map(|i| i as f32)
}

/// Map a Serum 2 filter `kParamType` string to schachtel's `flt*_type` and `flt*_slope` indices.
pub fn serum2_filter_type(code: &str) -> (f32, f32, MappingStatus) {
    use MappingStatus::{Approximated as A, Mapped as M};
    // Codes seen in presets: N12, H12, B24, MgL6, MgL12, CombN. The rest follow the same
    // "category + slope" scheme (docs/formats/serum-filters.md §4). Returns
    // (`flt*_type` index, `flt*_slope` index: 0 Native, 1 = 6 dB … 4 = 24 dB, status).
    fn family<'a>(c: &'a str, prefix: &str) -> Option<&'a str> {
        c.strip_prefix(prefix).filter(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
    }
    // Misc "Low / Band / High EQ 6/12" (exact codes unseen so far): nearest shelf / bell type.
    // Serum morphs these from a pass filter (gain 0) into the shelf; schachtel's shelf at 0 dB
    // is flat, and the gain (Serum's Var knob) is not mapped yet, hence Approximated.
    if code.to_ascii_uppercase().contains("EQ") {
        let c = code.to_ascii_uppercase();
        return if c.starts_with('L') {
            (14.0, 0.0, A)
        } else if c.starts_with('H') {
            (15.0, 0.0, A)
        } else {
            (16.0, 0.0, A)
        };
    }
    // Multi dual SVF: our Dual type (pair set separately). Serum's second cutoff (Var) is not
    // mapped and its serial/parallel structure is unverified, hence Approximated.
    if serum2_dual_pair(code).is_some() {
        return (17.0, 0.0, A);
    }
    if let Some(n) = family(code, "MgL") {
        return match n {
            "6" => (0.0, 1.0, M),
            "12" => (0.0, 2.0, M),
            "18" => (0.0, 3.0, M),
            "24" => (0.0, 0.0, M),
            _ => (0.0, 0.0, A),
        };
    }
    // SVF low/high-pass: the 12 and 24 dB types exist, 6 and 18 come from the slope.
    for (prefix, t12, t24) in [("L", 1.0, 2.0), ("LP", 1.0, 2.0), ("H", 3.0, 4.0), ("HP", 3.0, 4.0)] {
        if let Some(n) = family(code, prefix) {
            return match n {
                "6" => (t12, 1.0, M),
                "12" => (t12, 0.0, M),
                "18" => (t12, 3.0, M),
                "24" => (t24, 0.0, M),
                _ => (t24, 0.0, A),
            };
        }
    }
    // Band / notch / peak: 12 dB native, 24 dB via the slope.
    for (prefix, t) in [("B", 5.0), ("BP", 5.0), ("N", 6.0), ("P", 7.0)] {
        if let Some(n) = family(code, prefix) {
            return match n {
                "12" => (t, 0.0, M),
                "24" => (t, 4.0, M),
                n if n.parse::<u32>().is_ok_and(|v| v > 24) => (t, 4.0, A),
                _ => (t, 0.0, A),
            };
        }
    }
    match code {
        "Peak" => (7.0, 0.0, M),
        "Comb" | "CombP" => (8.0, 0.0, M),
        "CombN" => (9.0, 0.0, M),
        "Formant" => (10.0, 0.0, M),
        "Phaser" => (11.0, 0.0, M),
        // Comb / flanger variants with a feedback filter: polarity from a trailing N (negative).
        c if (c.starts_with("Cmb") || c.starts_with("Comb") || c.starts_with("Flg")) && c.ends_with('N') => {
            (9.0, 0.0, A)
        }
        c if c.starts_with("Cmb") || c.starts_with("Comb") => (8.0, 0.0, A),
        c if c.starts_with("Flg") => (9.0, 0.0, A),
        c if c.starts_with("Phs") || c.starts_with("FPhs") => (11.0, 0.0, A),
        c if c.starts_with("Form") => (10.0, 0.0, A),
        _ => (0.0, 0.0, A),
    }
}

/// Map Serum 2 numeric mod source ID (`source[0]` / `source[1]`) to schachtel [`ModSource`].
pub fn serum2_mod_source(id: i64) -> Option<ModSource> {
    match id {
        1 => Some(ModSource::ModWheel),
        2 => Some(ModSource::Env1),
        3 => Some(ModSource::Env2),
        4 => Some(ModSource::Env3),
        5 => Some(ModSource::Env4),
        6 => Some(ModSource::Lfo1),
        7 => Some(ModSource::Lfo2),
        8 => Some(ModSource::Lfo3),
        9 => Some(ModSource::Lfo4),
        10 => Some(ModSource::Lfo5),
        11 => Some(ModSource::Lfo6),
        12 => Some(ModSource::Lfo7),
        13 => Some(ModSource::Lfo8),
        14 => Some(ModSource::Lfo9),
        15 => Some(ModSource::Lfo10),
        25 => Some(ModSource::Macro1),
        26 => Some(ModSource::Macro2),
        27 => Some(ModSource::Macro3),
        28 => Some(ModSource::Macro4),
        29 => Some(ModSource::Macro5),
        30 => Some(ModSource::Macro6),
        31 => Some(ModSource::Macro7),
        32 => Some(ModSource::Macro8),
        16 => Some(ModSource::Velocity),
        17 => Some(ModSource::Keytrack),
        // Channel and poly aftertouch, and MPE Z (press).
        18 | 19 | 36 => Some(ModSource::Aftertouch),
        // NoteOn Rand 1, Rand 2 and discrete random.
        21 | 22 | 59 => Some(ModSource::Random),
        33 => Some(ModSource::PitchBend),
        35 => Some(ModSource::Slide),
        37 => Some(ModSource::Lift),
        _ => None,
    }
}

/// Map Serum 2 named modulation destination `(module_type, module_id, param_name)` to [`ModTarget`].
pub fn serum2_mod_target(module: &str, id: i64, param: &str) -> Option<ModTarget> {
    match (module, id, param) {
        ("GranularOsc", 0, "kParamRandomDir") => Some(ModTarget::Osc1GrReverse),
        ("GranularOsc", 0, "kParamRandomOffset") => Some(ModTarget::Osc1GrSpray),
        ("GranularOsc", 0, "kParamRandomPan") => Some(ModTarget::Osc1GrPanSpread),
        ("GranularOsc", 0, "kParamRandomGrainLength") => Some(ModTarget::Osc1GrLenRand),
        ("GranularOsc", 0, "kParamRandomGain") => Some(ModTarget::Osc1GrLevelRand),
        ("GranularOsc", 0, "kParamRandomPitch") => Some(ModTarget::Osc1GrPitchSpread),
        ("GranularOsc", 0, "kParamDensity") => Some(ModTarget::Osc1GrDensity),
        ("GranularOsc", 0, "kParamGrainLength") => Some(ModTarget::Osc1GrSize),
        ("GranularOsc", 0, "kParamWindowSkew") => Some(ModTarget::Osc1GrWinSkew),
        ("GranularOsc", 1, "kParamRandomDir") => Some(ModTarget::Osc2GrReverse),
        ("GranularOsc", 1, "kParamRandomOffset") => Some(ModTarget::Osc2GrSpray),
        ("GranularOsc", 1, "kParamRandomPan") => Some(ModTarget::Osc2GrPanSpread),
        ("GranularOsc", 1, "kParamRandomGrainLength") => Some(ModTarget::Osc2GrLenRand),
        ("GranularOsc", 1, "kParamRandomGain") => Some(ModTarget::Osc2GrLevelRand),
        ("GranularOsc", 1, "kParamRandomPitch") => Some(ModTarget::Osc2GrPitchSpread),
        ("GranularOsc", 1, "kParamDensity") => Some(ModTarget::Osc2GrDensity),
        ("GranularOsc", 1, "kParamGrainLength") => Some(ModTarget::Osc2GrSize),
        ("GranularOsc", 1, "kParamWindowSkew") => Some(ModTarget::Osc2GrWinSkew),
        ("GranularOsc", 2, "kParamRandomDir") => Some(ModTarget::Osc3GrReverse),
        ("GranularOsc", 2, "kParamRandomOffset") => Some(ModTarget::Osc3GrSpray),
        ("GranularOsc", 2, "kParamRandomPan") => Some(ModTarget::Osc3GrPanSpread),
        ("GranularOsc", 2, "kParamRandomGrainLength") => Some(ModTarget::Osc3GrLenRand),
        ("GranularOsc", 2, "kParamRandomGain") => Some(ModTarget::Osc3GrLevelRand),
        ("GranularOsc", 2, "kParamRandomPitch") => Some(ModTarget::Osc3GrPitchSpread),
        ("GranularOsc", 2, "kParamDensity") => Some(ModTarget::Osc3GrDensity),
        ("GranularOsc", 2, "kParamGrainLength") => Some(ModTarget::Osc3GrSize),
        ("GranularOsc", 2, "kParamWindowSkew") => Some(ModTarget::Osc3GrWinSkew),
        ("Oscillator" | "WTOsc", 0, "kParamTablePos") => Some(ModTarget::Osc1Pos),
        ("Oscillator", 0, "kParamVolume") => Some(ModTarget::Osc1Level),
        ("Oscillator", 0, "kParamPan") => Some(ModTarget::Osc1Pan),
        ("Oscillator", 0, "kParamDetune") => Some(ModTarget::Osc1Detune),
        ("Oscillator" | "WTOsc", 0, "kParamScanRate") => Some(ModTarget::Osc1Scan),
        ("WTOsc", 0, "kParamWarp") => Some(ModTarget::Osc1Warp1Amt),
        ("WTOsc", 0, "kParamWarp2") => Some(ModTarget::Osc1Warp2Amt),
        ("Oscillator" | "WTOsc", 1, "kParamTablePos") => Some(ModTarget::Osc2Pos),
        ("Oscillator", 1, "kParamVolume") => Some(ModTarget::Osc2Level),
        ("Oscillator", 1, "kParamPan") => Some(ModTarget::Osc2Pan),
        ("Oscillator", 1, "kParamDetune") => Some(ModTarget::Osc2Detune),
        ("Oscillator" | "WTOsc", 1, "kParamScanRate") => Some(ModTarget::Osc2Scan),
        ("WTOsc", 1, "kParamWarp") => Some(ModTarget::Osc2Warp1Amt),
        ("WTOsc", 1, "kParamWarp2") => Some(ModTarget::Osc2Warp2Amt),
        ("Oscillator" | "WTOsc", 2, "kParamTablePos") => Some(ModTarget::Osc3Pos),
        ("Oscillator", 2, "kParamVolume") => Some(ModTarget::Osc3Level),
        ("Oscillator", 2, "kParamPan") => Some(ModTarget::Osc3Pan),
        ("Oscillator", 2, "kParamDetune") => Some(ModTarget::Osc3Detune),
        ("Oscillator" | "WTOsc", 2, "kParamScanRate") => Some(ModTarget::Osc3Scan),
        ("WTOsc", 2, "kParamWarp") => Some(ModTarget::Osc3Warp1Amt),
        ("WTOsc", 2, "kParamWarp2") => Some(ModTarget::Osc3Warp2Amt),
        ("VoiceFilter", 0, "kParamFreq") => Some(ModTarget::Flt1Cutoff),
        ("VoiceFilter", 0, "kParamReso") => Some(ModTarget::Flt1Res),
        ("VoiceFilter", 0, "kParamDrive") => Some(ModTarget::Flt1Drive),
        ("VoiceFilter", 0, "kParamWet") => Some(ModTarget::Flt1Mix),
        ("VoiceFilter", 1, "kParamFreq") => Some(ModTarget::Flt2Cutoff),
        ("VoiceFilter", 1, "kParamReso") => Some(ModTarget::Flt2Res),
        ("FXDistortion", _, "kParamDrive") => Some(ModTarget::FxDistDrive),
        ("FXDistortion", _, "kParamWet") => Some(ModTarget::FxDistMix),
        ("FXComp", _, "kParamWet") => Some(ModTarget::FxMbMix),
        ("FXChorus", _, "kParamWet") => Some(ModTarget::FxChrMix),
        ("FXFlanger", _, "kParamWet") => Some(ModTarget::FxFlgMix),
        ("FXPhaser", _, "kParamWet") => Some(ModTarget::FxPhsMix),
        ("FXDelay", _, "kParamFeedback") => Some(ModTarget::FxDlyFb),
        ("FXDelay", _, "kParamWet") => Some(ModTarget::FxDlyMix),
        ("FXReverb", _, "kParamDecay") => Some(ModTarget::FxRevDecay),
        ("FXReverb", _, "kParamWet") => Some(ModTarget::FxRevMix),
        // `Oscillator3` is the noise and `Oscillator4` the sub.
        ("Oscillator", 3, "kParamVolume") => Some(ModTarget::NoiseLevel),
        ("Oscillator", 3, "kParamPan") => Some(ModTarget::NoisePan),
        ("Oscillator", 4, "kParamVolume") => Some(ModTarget::SubLevel),
        ("Oscillator", 4, "kParamPan") => Some(ModTarget::SubPan),
        ("Oscillator", 0, "kParamFine") => Some(ModTarget::Osc1Pitch),
        ("Oscillator", 1, "kParamFine") => Some(ModTarget::Osc2Pitch),
        ("Oscillator", 2, "kParamFine") => Some(ModTarget::Osc3Pitch),
        ("Env", 0, "kParamAttack") => Some(ModTarget::Env1Attack),
        ("Env", 0, "kParamDecay") => Some(ModTarget::Env1Decay),
        ("Env", 0, "kParamRelease") => Some(ModTarget::Env1Release),
        ("Env", 1, "kParamAttack") => Some(ModTarget::Env2Attack),
        ("Env", 1, "kParamDecay") => Some(ModTarget::Env2Decay),
        ("Env", 1, "kParamRelease") => Some(ModTarget::Env2Release),
        ("Env", 2, "kParamAttack") => Some(ModTarget::Env3Attack),
        ("Env", 2, "kParamDecay") => Some(ModTarget::Env3Decay),
        ("Env", 2, "kParamRelease") => Some(ModTarget::Env3Release),
        ("Env", 3, "kParamAttack") => Some(ModTarget::Env4Attack),
        ("Env", 3, "kParamDecay") => Some(ModTarget::Env4Decay),
        ("Env", 3, "kParamRelease") => Some(ModTarget::Env4Release),
        ("LFO", 0, "kParamRate") => Some(ModTarget::Lfo1Rate),
        ("LFO", 1, "kParamRate") => Some(ModTarget::Lfo2Rate),
        ("LFO", 2, "kParamRate") => Some(ModTarget::Lfo3Rate),
        ("LFO", 3, "kParamRate") => Some(ModTarget::Lfo4Rate),
        ("LFO", 4, "kParamRate") => Some(ModTarget::Lfo5Rate),
        ("LFO", 5, "kParamRate") => Some(ModTarget::Lfo6Rate),
        ("LFO", 6, "kParamRate") => Some(ModTarget::Lfo7Rate),
        ("LFO", 7, "kParamRate") => Some(ModTarget::Lfo8Rate),
        ("LFO", 8, "kParamRate") => Some(ModTarget::Lfo9Rate),
        ("LFO", 9, "kParamRate") => Some(ModTarget::Lfo10Rate),
        ("FXConv", _, "kParamWet") => Some(ModTarget::FxConvMix),
        ("Global", _, "kParamMasterVolume") => Some(ModTarget::AmpLevel),
        _ => None,
    }
}

/// Import a Serum 2 `.SerumPreset` container from raw bytes.
pub fn import_serum2(
    bytes: &[u8],
    file_name: &str,
    export_dir: Option<&Path>,
) -> Result<(Patch, ImportReport), ImportError> {
    if bytes.len() < 25 || &bytes[0..9] != MAGIC {
        return Err(ImportError::InvalidContainer("missing 'XferJson\\0' header magic".into()));
    }
    let json_len = u64::from_le_bytes(bytes[9..17].try_into().unwrap()) as usize;
    let header_end = 17usize
        .checked_add(json_len)
        .ok_or_else(|| ImportError::InvalidContainer("JSON header length overflow".into()))?;
    let payload_start =
        header_end.checked_add(8).ok_or_else(|| ImportError::InvalidContainer("payload offset overflow".into()))?;
    if payload_start > bytes.len() {
        return Err(ImportError::InvalidContainer("truncated XferJson container".into()));
    }

    let header: Value = serde_json::from_slice(&bytes[17..header_end])
        .map_err(|e| ImportError::InvalidJson(format!("Serum 2 JSON header: {e}")))?;
    let expected_size = u32::from_le_bytes(bytes[header_end..header_end + 4].try_into().unwrap()) as usize;
    let compressed = &bytes[payload_start..];
    if compressed.len() < 4 {
        return Err(ImportError::InvalidContainer("empty Serum 2 zstd payload".into()));
    }

    let fallback = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("Serum 2 Import");
    let preset_name = header.get("presetName").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(fallback);
    let mut patch = Patch::default();
    patch.meta.name = preset_name.to_string();
    patch.meta.author = header.get("presetAuthor").and_then(Value::as_str).unwrap_or("").to_string();
    let desc = header.get("presetDescription").and_then(Value::as_str).unwrap_or("");
    patch.meta.comment = if desc.is_empty() {
        format!("Imported from Serum 2 preset '{file_name}'.")
    } else {
        format!("{desc} (Imported from '{file_name}')")
    };

    let mut report = ImportReport::new(ImportFormat::Serum2, preset_name);

    // Verify integrity MD5 hash (warn on mismatch, never fail).
    if let Some(expected_md5) = header.get("hash").and_then(Value::as_str) {
        let actual_md5 = md5_hex(compressed);
        if !actual_md5.eq_ignore_ascii_case(expected_md5) {
            report.push(
                "header.hash",
                None::<&str>,
                MappingStatus::Approximated,
                format!("MD5 mismatch (expected {expected_md5}, got {actual_md5}); continuing import"),
            );
        }
    }

    let cbor_bytes = decompress_zstd(compressed, expected_size)?;
    let root = cbor::decode(&cbor_bytes)?;

    macro_rules! set_p {
        ($src:expr, $pid:expr, $val:expr, $status:expr, $note:expr $(,)?) => {{
            let pid: Pid = $pid;
            let clamped = pid.spec().sanitize($val);
            patch.params.insert(pid.spec().id.to_string(), clamped);
            report.push($src, Some(pid.spec().id), $status, $note);
        }};
    }

    // --- Oscillators 0..=2 ---
    let osc_pids = [
        (
            0usize,
            Pid::Osc1On,
            Pid::Osc1Type,
            Pid::Osc1Level,
            Pid::Osc1Oct,
            Pid::Osc1Unison,
            Pid::Osc1Detune,
            Pid::Osc1UniStack,
            Pid::Osc1Pos,
            Pid::Osc1Warp1Mode,
            Pid::Osc1Warp1Amt,
            Pid::Osc1Warp2Mode,
            Pid::Osc1Warp2Amt,
            Pid::Osc1Flt,
        ),
        (
            1,
            Pid::Osc2On,
            Pid::Osc2Type,
            Pid::Osc2Level,
            Pid::Osc2Oct,
            Pid::Osc2Unison,
            Pid::Osc2Detune,
            Pid::Osc2UniStack,
            Pid::Osc2Pos,
            Pid::Osc2Warp1Mode,
            Pid::Osc2Warp1Amt,
            Pid::Osc2Warp2Mode,
            Pid::Osc2Warp2Amt,
            Pid::Osc2Flt,
        ),
        (
            2,
            Pid::Osc3On,
            Pid::Osc3Type,
            Pid::Osc3Level,
            Pid::Osc3Oct,
            Pid::Osc3Unison,
            Pid::Osc3Detune,
            Pid::Osc3UniStack,
            Pid::Osc3Pos,
            Pid::Osc3Warp1Mode,
            Pid::Osc3Warp1Amt,
            Pid::Osc3Warp2Mode,
            Pid::Osc3Warp2Amt,
            Pid::Osc3Flt,
        ),
    ];

    for (idx, p_on, p_ty, p_lvl, p_oct, p_uni, p_det, p_stk, p_pos, p_w1m, p_w1a, p_w2m, p_w2a, p_flt) in osc_pids {
        let key = format!("Oscillator{idx}");
        if let Some(osc) = root.get(&key) {
            if let Some(pp) = osc.get("plainParams") {
                if let Some(v) = pp.get("kParamEnable").and_then(CborValue::as_f32) {
                    set_p!(
                        &format!("{key}.kParamEnable"),
                        p_on,
                        if v >= 0.5 { 1.0 } else { 0.0 },
                        MappingStatus::Mapped,
                        "osc on",
                    );
                }
                if let Some(ty) = pp.get("kParamType").and_then(CborValue::as_str) {
                    let kind = match ty {
                        "kOsc_Sample" | "kOsc_MultiSample" => 1.0,
                        "kOsc_Granular" => 2.0,
                        "kOsc_Spectral" => 3.0,
                        _ => 0.0,
                    };
                    if kind == 3.0 {
                        set_p!(&format!("{key}.kParamType"), p_ty, kind, MappingStatus::Mapped, ty);
                        import_spectral_osc(osc, idx, &key, export_dir, preset_name, &mut patch, &mut report)?;
                    } else {
                        set_p!(&format!("{key}.kParamType"), p_ty, kind, MappingStatus::Mapped, ty);
                    }
                }
                if let Some(v) = pp.get("kParamVolume").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamVolume"), p_lvl, v, MappingStatus::Mapped, "volume");
                }
                if let Some(v) = pp.get("kParamOctave").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamOctave"), p_oct, v, MappingStatus::Mapped, "octave");
                }
                let (p_semi, p_fine, p_pan, p_ublend, p_ucurve, p_uphase) = match idx {
                    0 => (
                        Pid::Osc1Semi,
                        Pid::Osc1Fine,
                        Pid::Osc1Pan,
                        Pid::Osc1UniBlend,
                        Pid::Osc1UniCurve,
                        Pid::Osc1UniPhase,
                    ),
                    1 => (
                        Pid::Osc2Semi,
                        Pid::Osc2Fine,
                        Pid::Osc2Pan,
                        Pid::Osc2UniBlend,
                        Pid::Osc2UniCurve,
                        Pid::Osc2UniPhase,
                    ),
                    _ => (
                        Pid::Osc3Semi,
                        Pid::Osc3Fine,
                        Pid::Osc3Pan,
                        Pid::Osc3UniBlend,
                        Pid::Osc3UniCurve,
                        Pid::Osc3UniPhase,
                    ),
                };
                if let Some(v) = pp.get("kParamSemi").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamSemi"), p_semi, v, MappingStatus::Mapped, "semitones");
                }
                if let Some(v) = pp.get("kParamFine").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamFine"), p_fine, v, MappingStatus::Mapped, "fine cents");
                }
                if let Some(v) = pp.get("kParamPan").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamPan"), p_pan, v, MappingStatus::Mapped, "pan");
                }
                if let Some(v) = pp.get("kParamUnison").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamUnison"), p_uni, v.clamp(1.0, 16.0), MappingStatus::Mapped, "unison");
                }
                if let Some(v) = pp.get("kParamDetune").and_then(CborValue::as_f32) {
                    set_p!(
                        &format!("{key}.kParamDetune"),
                        p_det,
                        (v * 100.0).clamp(0.0, 100.0),
                        MappingStatus::Approximated,
                        "detune",
                    );
                }
                if let Some(v) = pp.get("kParamUnisonBlend").and_then(CborValue::as_f32) {
                    let norm = if v > 1.0 { v / 100.0 } else { v };
                    set_p!(&format!("{key}.kParamUnisonBlend"), p_ublend, norm, MappingStatus::Mapped, "unison blend");
                }
                if let Some(v) = pp.get("kParamRandPhase").and_then(CborValue::as_f32) {
                    let norm = if v > 1.0 { v / 100.0 } else { v };
                    set_p!(&format!("{key}.kParamRandPhase"), p_uphase, norm, MappingStatus::Mapped, "random phase");
                }
                if let Some(c) = pp.get("kParamUnisonDetuneCurve").and_then(CborValue::as_str) {
                    let cv = if c.to_ascii_lowercase().contains("exp") { 1.0 } else { 0.0 };
                    set_p!(&format!("{key}.kParamUnisonDetuneCurve"), p_ucurve, cv, MappingStatus::Mapped, c);
                }
                if let Some(m) = pp.get("kParamDetuneMode").and_then(CborValue::as_str) {
                    let (mode_pid, mode, status) = serum2_detune_mode(idx, m);
                    set_p!(&format!("{key}.kParamDetuneMode"), mode_pid, mode, status, m);
                }
                if let Some(m) = pp.get("kParamPhaseMemory").and_then(CborValue::as_str) {
                    // Only `kPerVoice` has been seen. Ours is shared by all voices of the osc.
                    let p_mem = [Pid::Osc1PhaseMem, Pid::Osc2PhaseMem, Pid::Osc3PhaseMem][idx.min(2)];
                    let on = if m.to_ascii_lowercase().contains("pervoice") { 1.0 } else { 0.0 };
                    set_p!(&format!("{key}.kParamPhaseMemory"), p_mem, on, MappingStatus::Approximated, m);
                }
                if let Some(st) = pp.get("kParamUnisonStack").and_then(CborValue::as_str) {
                    let stk = match st {
                        "kOctave1" | "kOctave2" => 1.0,
                        "kFifth" => 2.0,
                        "kCenterMinus12" => 3.0,
                        _ => 0.0,
                    };
                    set_p!(&format!("{key}.kParamUnisonStack"), p_stk, stk, MappingStatus::Approximated, st);
                }
                if let Some(dest) = pp.get("kParamRoutingDest").and_then(CborValue::as_str) {
                    let d = if dest == "kRoutingDestMaster" { 3.0 } else { 0.0 };
                    set_p!(&format!("{key}.kParamRoutingDest"), p_flt, d, MappingStatus::Mapped, dest);
                }
            }
            let wt_key = format!("WTOsc{idx}");
            if let Some(wt) = osc.get(&wt_key).or_else(|| root.get(&wt_key)) {
                if let Some(pp) = wt.get("plainParams") {
                    if let Some(pos) = pp.get("kParamTablePos").and_then(CborValue::as_f32) {
                        let norm = if pos > 1.0 { pos / 256.0 } else { pos };
                        set_p!(&format!("{wt_key}.kParamTablePos"), p_pos, norm, MappingStatus::Mapped, "table pos");
                    }
                    if let Some(menu) = pp.get("kParamWarpMenu").and_then(CborValue::as_str) {
                        if let Some(ext) = serum2_warp_ext(menu) {
                            let p_ext = [Pid::Osc1Warp1Ext, Pid::Osc2Warp1Ext, Pid::Osc3Warp1Ext][idx.min(2)];
                            set_p!(&format!("{wt_key}.kParamWarpMenu"), p_ext, ext, MappingStatus::Mapped, menu);
                        } else {
                            let (wm, st) = serum2_warp_mode(menu);
                            set_p!(&format!("{wt_key}.kParamWarpMenu"), p_w1m, wm, st, menu);
                        }
                    }
                    if let Some(w) = pp.get("kParamWarp").and_then(CborValue::as_f32) {
                        set_p!(&format!("{wt_key}.kParamWarp"), p_w1a, w, MappingStatus::Mapped, "warp1 amt");
                    }
                    if let Some(menu2) = pp.get("kParamWarpMenu2").and_then(CborValue::as_str) {
                        if let Some(ext) = serum2_warp_ext(menu2) {
                            let p_ext = [Pid::Osc1Warp2Ext, Pid::Osc2Warp2Ext, Pid::Osc3Warp2Ext][idx.min(2)];
                            set_p!(&format!("{wt_key}.kParamWarpMenu2"), p_ext, ext, MappingStatus::Mapped, menu2);
                        } else {
                            let (wm, st) = serum2_warp_mode(menu2);
                            set_p!(&format!("{wt_key}.kParamWarpMenu2"), p_w2m, wm, st, menu2);
                        }
                    }
                    if let Some(w2) = pp.get("kParamWarp2").and_then(CborValue::as_f32) {
                        set_p!(&format!("{wt_key}.kParamWarp2"), p_w2a, w2, MappingStatus::Mapped, "warp2 amt");
                    }
                }
                // Embedded float32 wavetable samples (2048-sample frames).
                if let Some(arr) = wt.get("embeddedWTData").and_then(CborValue::as_array) {
                    let samples: Vec<f32> = arr.iter().filter_map(CborValue::as_f32).collect();
                    if samples.len() >= 16 {
                        let n_frames = (samples.len() / FRAME_SIZE).clamp(1, 256);
                        let mut frames = Vec::with_capacity(n_frames);
                        for f in 0..n_frames {
                            let start = f * FRAME_SIZE;
                            let end = (start + FRAME_SIZE).min(samples.len());
                            frames.push(resample_frame_to_2048(&samples[start..end]));
                        }
                        if let Some(dir) = export_dir {
                            let stem = format!("osc{}_serum2_wt", idx + 1);
                            let out_path = write_hashed_wav(dir, &stem, &wavetable_wav_bytes(&frames))?;
                            patch.blobs.wavetables[idx] = TableRef::File { path: out_path };
                        }
                        report.push(
                            format!("{wt_key}.embeddedWTData"),
                            Some(format!("osc{}_wavetable", idx + 1)),
                            MappingStatus::Mapped,
                            format!("decoded {} embedded float32 wavetable frame(s)", frames.len()),
                        );
                    }
                } else if let Some(rel) = wt
                    .get("relativePathToWT")
                    .or_else(|| wt.get("tablePath"))
                    .or_else(|| wt.get("wtPath"))
                    .and_then(CborValue::as_str)
                {
                    if !rel.is_empty() {
                        if let Some(local_path) = resolve_local_serum_wavetable(rel) {
                            let linked_path = if let Some(dir) = export_dir {
                                if let Ok(raw) = std::fs::read(&local_path) {
                                    if let Ok(parsed) = crate::wavetable::read_wavetable_wav(&raw, None) {
                                        let stem = format!("osc{}_serum2_local_wt", idx + 1);
                                        write_hashed_wav(dir, &stem, &wavetable_wav_bytes(&parsed.frames))?
                                    } else {
                                        local_path.clone()
                                    }
                                } else {
                                    local_path.clone()
                                }
                            } else {
                                local_path.clone()
                            };
                            patch.blobs.wavetables[idx] = TableRef::File { path: linked_path };
                            report.push(
                                format!("{wt_key}.relativePathToWT"),
                                Some(format!("osc{}_wavetable", idx + 1)),
                                MappingStatus::Mapped,
                                format!("resolved local Serum table '{rel}'"),
                            );
                        } else {
                            let fallback = match_cleanroom_builtin_wavetable(rel);
                            patch.blobs.wavetables[idx] = TableRef::Builtin { name: fallback.to_string() };
                            report.push(
                                format!("{wt_key}.relativePathToWT"),
                                Some(format!("osc{}_wavetable", idx + 1)),
                                MappingStatus::Approximated,
                                format!("mapped '{rel}' -> built-in '{fallback}' (no local Serum install needed)"),
                            );
                        }
                    }
                }
            }
        }
    }

    // --- Sub (Oscillator4 / SubOsc4) & Noise (Oscillator3 / NoiseOsc3) ---
    if let Some(sub) = root.get("Oscillator4").or_else(|| root.get("SubOsc4")) {
        if let Some(pp) = sub.get("plainParams") {
            if let Some(v) = pp.get("kParamEnable").and_then(CborValue::as_f32) {
                set_p!(
                    "SubOsc4.kParamEnable",
                    Pid::SubOn,
                    if v >= 0.5 { 1.0 } else { 0.0 },
                    MappingStatus::Mapped,
                    "sub on",
                );
            }
            if let Some(v) = pp.get("kParamVolume").and_then(CborValue::as_f32) {
                set_p!("SubOsc4.kParamVolume", Pid::SubLevel, v, MappingStatus::Mapped, "sub level");
            }
            if let Some(v) = pp.get("kParamOctave").and_then(CborValue::as_f32) {
                let oct = if v <= -1.5 { 1.0 } else { 0.0 };
                set_p!("SubOsc4.kParamOctave", Pid::SubOct, oct, MappingStatus::Mapped, "sub octave");
            }
        }
    }
    if let Some(nse) = root.get("Oscillator3").or_else(|| root.get("NoiseOsc3")) {
        if let Some(pp) = nse.get("plainParams") {
            if let Some(v) = pp.get("kParamEnable").and_then(CborValue::as_f32) {
                set_p!(
                    "NoiseOsc3.kParamEnable",
                    Pid::NoiseOn,
                    if v >= 0.5 { 1.0 } else { 0.0 },
                    MappingStatus::Mapped,
                    "noise on",
                );
            }
            if let Some(v) = pp.get("kParamVolume").and_then(CborValue::as_f32) {
                set_p!("NoiseOsc3.kParamVolume", Pid::NoiseLevel, v, MappingStatus::Mapped, "noise level");
            }
        }
        // Noise sample: `relativePathToNoiseSample` and `detuneFactor` sit in the NoiseOsc3 object
        // (checked beside and inside its plainParams). The path is relative to Serum's own sample
        // folders, which we cannot see, so the sample is linked by that relative name only: the
        // editor shows it as missing until the user drops the file on the Noise sample box. The
        // detune unit is not known from the bytes seen so far, so it stays unmapped.
        let sub = nse.get("NoiseOsc3").unwrap_or(nse);
        let find = |k: &str| sub.get(k).or_else(|| sub.get("plainParams").and_then(|p| p.get(k)));
        if let Some(path) = find("relativePathToNoiseSample").and_then(CborValue::as_str).filter(|p| !p.is_empty()) {
            patch.params.insert(Pid::NoiseSmp.spec().id.to_string(), 1.0);
            patch.blobs.noise_sample = Some(schachtel_core::patch::SampleSource::File(path.into()));
            report.push(
                "NoiseOsc3.relativePathToNoiseSample",
                Some(Pid::NoiseSmp.spec().id),
                MappingStatus::Approximated,
                format!("noise sample mode on; sample '{path}' is relative to Serum's folders: drop the file on the Noise sample box"),
            );
            // 0.475822 is in 1004 of 1010 presets, so it is Serum's default: nothing to report.
            if let Some(d) = find("detuneFactor").and_then(CborValue::as_f32).filter(|d| (d - 0.475_822).abs() > 1e-4) {
                report.push(
                    "NoiseOsc3.detuneFactor",
                    None::<&str>,
                    MappingStatus::Dropped,
                    format!("noise sample detune {d}: unit not known yet, Noise Smp Pitch/Fine stay at their defaults"),
                );
            }
        }
    }

    // --- GranularOsc0..2: scalars seen in user-saved presets; the rest is listed ---
    for idx in 0..3usize {
        let ids = &schachtel_core::params::OSC_PIDS[idx];
        let Some(osc) = root.get(&format!("Oscillator{idx}")) else { continue };
        let ty = osc.get("plainParams").and_then(|p| p.get("kParamType")).and_then(CborValue::as_str);
        let Some(gr) = osc.get(&format!("GranularOsc{idx}")).filter(|_| ty == Some("kOsc_Granular")) else {
            continue;
        };
        let src = format!("Oscillator{idx}.GranularOsc{idx}");
        let pp = gr.get("plainParams");
        let get = |k: &str| pp.and_then(|p| p.get(k)).and_then(CborValue::as_f32);
        // Percent values (as in the mod amounts) become fractions.
        if let Some(v) = get("kParamRandomPan") {
            set_p!(
                &format!("{src}.kParamRandomPan"),
                ids.gr_pan_spread,
                v / 100.0,
                MappingStatus::Approximated,
                "pan spread (percent)"
            );
        }
        if let Some(v) = get("kParamWindowSkew") {
            set_p!(
                &format!("{src}.kParamWindowSkew"),
                ids.gr_ext[GrExt::WinSkew as usize],
                v / 100.0,
                MappingStatus::Approximated,
                "window skew (percent)"
            );
        }
        if let Some(v) = get("kParamRandomPitch") {
            set_p!(
                &format!("{src}.kParamRandomPitch"),
                ids.gr_pitch_spread,
                v,
                MappingStatus::Approximated,
                "pitch spread (unit assumed semitones)"
            );
        }
        // Slice markers (79 seen): equal slices of the same count, since ours snap to an even grid.
        let marks = osc.get("sliceMarkers").and_then(CborValue::as_array).map_or(0, <[_]>::len);
        let slicing = osc.get("plainParams").and_then(|p| p.get("kParamSlicingEnabled")).and_then(CborValue::as_str);
        if marks >= 2 && slicing.is_some_and(|s| s != "Off") {
            set_p!(
                &format!("Oscillator{idx}.sliceMarkers"),
                ids.gr_slices,
                marks.min(128) as f32,
                MappingStatus::Approximated,
                format!("{marks} slice markers become {} equal slices", marks.min(128)),
            );
        }
        // The embedded audio becomes the preset's own sample (16-bit, when it fits).
        let (chans, rate) = embedded_audio(gr);
        if !chans.is_empty() {
            match schachtel_core::ir::embed_planar(&chans, rate, 6 << 20) {
                Ok(data) => {
                    patch.blobs.samples[idx] = Some(schachtel_core::patch::SampleSource::Embedded {
                        name: "Serum 2 embedded sample".into(),
                        data,
                    });
                    set_p!(
                        &format!("{src}.embedded_audio"),
                        ids.gr_src,
                        0.0,
                        MappingStatus::Mapped,
                        "embedded audio kept in the preset as the grain sample"
                    );
                    if let Some(n) = gr.get("baseNote").and_then(CborValue::as_f32) {
                        set_p!(&format!("{src}.baseNote"), ids.root, n, MappingStatus::Mapped, "root note");
                    }
                }
                Err(e) => report.push(
                    format!("{src}.embedded_audio"),
                    None::<&str>,
                    MappingStatus::Dropped,
                    format!("sample not kept: {e}"),
                ),
            }
        }
        // Density and length are in BPM units in the bytes seen; their scaling is not known yet.
        let rest: Vec<String> = match pp {
            Some(CborValue::Map(m)) => m
                .iter()
                .map(|(k, _)| k.as_str())
                .filter(|k| !matches!(*k, "kParamRandomPan" | "kParamWindowSkew" | "kParamRandomPitch"))
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        if !rest.is_empty() {
            report.push(
                format!("{src}.plainParams"),
                None::<&str>,
                MappingStatus::Dropped,
                format!("not imported yet (units need a diff preset): {}", rest.join(", ")),
            );
        }
    }

    // --- SampleOsc0..2: embedded audio and root note (the other sample fields are not read yet) ---
    for idx in 0..3usize {
        let ids = &schachtel_core::params::OSC_PIDS[idx];
        let Some(osc) = root.get(&format!("Oscillator{idx}")) else { continue };
        let ty = osc.get("plainParams").and_then(|p| p.get("kParamType")).and_then(CborValue::as_str);
        let Some(smp) = osc.get(&format!("SampleOsc{idx}")).filter(|_| ty == Some("kOsc_Sample")) else { continue };
        let src = format!("Oscillator{idx}.SampleOsc{idx}");
        let (chans, rate) = embedded_audio(smp);
        if chans.is_empty() {
            continue;
        }
        match schachtel_core::ir::embed_planar(&chans, rate, 6 << 20) {
            Ok(data) => {
                patch.blobs.samples[idx] = Some(schachtel_core::patch::SampleSource::Embedded {
                    name: "Serum 2 embedded sample".into(),
                    data,
                });
                report.push(
                    format!("{src}.embedded_audio"),
                    Some(format!("blobs.samples[{idx}]")),
                    MappingStatus::Mapped,
                    "embedded audio kept in the preset as the sample",
                );
                if let Some(n) = smp.get("baseNote").and_then(CborValue::as_f32) {
                    set_p!(&format!("{src}.baseNote"), ids.root, n, MappingStatus::Mapped, "root note");
                }
            }
            Err(e) => report.push(
                format!("{src}.embedded_audio"),
                None::<&str>,
                MappingStatus::Dropped,
                format!("sample not kept: {e}"),
            ),
        }
    }

    // --- Sample loop mode (kTailed is the name it is saved under) ---
    for idx in 0..3usize {
        let ids = &schachtel_core::params::OSC_PIDS[idx];
        let plain = root.get(&format!("Oscillator{idx}")).and_then(|o| o.get("plainParams"));
        if let Some(rate) =
            plain.and_then(|p| p.get("kParamScanRate")).and_then(CborValue::as_f32).filter(|r| *r != 0.0)
        {
            report.push(
                format!("Oscillator{idx}.kParamScanRate"),
                None::<&str>,
                MappingStatus::Dropped,
                format!("scan rate {rate}: unit not known yet, not imported"),
            );
        }
        let Some(mode) = plain.and_then(|p| p.get("kParamLoopMode")).and_then(CborValue::as_str) else {
            continue;
        };
        if mode == "kTailed" {
            set_p!(
                &format!("Oscillator{idx}.kParamLoopMode"),
                ids.loop_ext,
                2.0,
                MappingStatus::Approximated,
                "Tailed loop: loops the second half of the sample (our reading of the manual, APPROX)"
            );
        }
    }

    // --- VoiceFilter0..1 ---
    for (idx, p_on, p_ty, p_slope, p_cut, p_res, p_drv, p_pair) in [
        (
            0usize,
            Pid::Flt1On,
            Pid::Flt1Type,
            Pid::Flt1Slope,
            Pid::Flt1Cutoff,
            Pid::Flt1Res,
            Pid::Flt1Drive,
            Pid::Flt1Pair,
        ),
        (1, Pid::Flt2On, Pid::Flt2Type, Pid::Flt2Slope, Pid::Flt2Cutoff, Pid::Flt2Res, Pid::Flt2Drive, Pid::Flt2Pair),
    ] {
        let key = format!("VoiceFilter{idx}");
        if let Some(flt) = root.get(&key) {
            if let Some(pp) = flt.get("plainParams") {
                if let Some(v) = pp.get("kParamEnable").and_then(CborValue::as_f32) {
                    set_p!(
                        &format!("{key}.kParamEnable"),
                        p_on,
                        if v >= 0.5 { 1.0 } else { 0.0 },
                        MappingStatus::Mapped,
                        "filter on",
                    );
                }
                if let Some(code) = pp.get("kParamType").and_then(CborValue::as_str) {
                    let (ft, slope, st) = serum2_filter_type(code);
                    set_p!(&format!("{key}.kParamType"), p_ty, ft, st, code);
                    if slope > 0.0 {
                        set_p!(&format!("{key}.kParamType (slope)"), p_slope, slope, st, "filter slope");
                    }
                    if let Some(pair) = serum2_dual_pair(code) {
                        set_p!(&format!("{key}.kParamType (pair)"), p_pair, pair, st, "dual filter pair");
                    }
                }
                if let Some(f) = pp.get("kParamFreq").and_then(CborValue::as_f32) {
                    let hz = if f <= 1.0 { 20.0 * 1000.0f32.powf(f.clamp(0.0, 1.0)) } else { f };
                    set_p!(&format!("{key}.kParamFreq"), p_cut, hz, MappingStatus::Approximated, "filter cutoff");
                }
                if let Some(r) = pp.get("kParamReso").and_then(CborValue::as_f32) {
                    let res = if r > 1.0 { r / 100.0 } else { r };
                    set_p!(&format!("{key}.kParamReso"), p_res, res, MappingStatus::Mapped, "resonance");
                }
                if let Some(d) = pp.get("kParamDrive").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamDrive"), p_drv, d * 24.0, MappingStatus::Approximated, "drive");
                }
            }
        }
    }

    // --- Envelopes Env0..3 (Env3 → Env 4) ---
    for (idx, p_a, p_d, p_s, p_r) in [
        (0usize, Pid::AmpAttack, Pid::AmpDecay, Pid::AmpSustain, Pid::AmpRelease),
        (1, Pid::Env2Attack, Pid::Env2Decay, Pid::Env2Sustain, Pid::Env2Release),
        (2, Pid::Env3Attack, Pid::Env3Decay, Pid::Env3Sustain, Pid::Env3Release),
        (3, Pid::Env4Attack, Pid::Env4Decay, Pid::Env4Sustain, Pid::Env4Release),
    ] {
        let key = format!("Env{idx}");
        if let Some(env) = root.get(&key) {
            if let Some(pp) = env.get("plainParams") {
                if let Some(v) = pp.get("kParamAttack").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamAttack"), p_a, v, MappingStatus::Mapped, "attack s");
                }
                if let Some(v) = pp.get("kParamDecay").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamDecay"), p_d, v, MappingStatus::Mapped, "decay s");
                }
                if let Some(v) = pp.get("kParamSustain").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamSustain"), p_s, v, MappingStatus::Mapped, "sustain");
                }
                if let Some(v) = pp.get("kParamRelease").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamRelease"), p_r, v, MappingStatus::Mapped, "release s");
                }
            }
        }
    }

    // --- LFO0..9 (custom MSEG curves + Lorenz/Rössler + sync/smooth/delay/rise) ---
    for (idx, lp) in schachtel_core::params::LFO_PIDS.iter().enumerate() {
        let (p_shp, p_mode, p_sync, p_rate, p_div, p_phase, p_delay, p_rise, p_smooth) =
            (lp.shape, lp.mode, lp.sync, lp.rate, lp.div, lp.phase, lp.delay, lp.rise, lp.smooth);
        let key = format!("LFO{idx}");
        if let Some(lfo) = root.get(&key) {
            let mut is_chaos = false;
            if let Some(pp) = lfo.get("plainParams") {
                if let Some(ty) = pp.get("kParamType").and_then(CborValue::as_str) {
                    if ty == "Lorenz" {
                        is_chaos = true;
                        set_p!(&format!("{key}.kParamType"), p_shp, 6.0, MappingStatus::Mapped, "Chaos LFO");
                    } else if ty == "Rossler" {
                        is_chaos = true;
                        set_p!(&format!("{key}.kParamType"), lp.ext_shape, 1.0, MappingStatus::Mapped, "Rössler LFO");
                    }
                }
                if let Some(m) = pp.get("kParamMode").and_then(CborValue::as_str) {
                    let mv = match m {
                        "Free" => 0.0,
                        "Envelope" | "Env" => 2.0,
                        _ => 1.0,
                    };
                    set_p!(&format!("{key}.kParamMode"), p_mode, mv, MappingStatus::Mapped, m);
                }
                if let Some(s) = pp.get("kParamBeatSync").and_then(CborValue::as_f32) {
                    set_p!(
                        &format!("{key}.kParamBeatSync"),
                        p_sync,
                        if s >= 0.5 { 1.0 } else { 0.0 },
                        MappingStatus::Mapped,
                        "sync",
                    );
                }
                if let Some(r_str) = pp.get("kParamRate").and_then(CborValue::as_str) {
                    if let Some(div_idx) = serum2_sync_div(r_str) {
                        set_p!(&format!("{key}.kParamRate"), p_div, div_idx as f32, MappingStatus::Mapped, r_str);
                    }
                } else if let Some(r) = pp.get("kParamRate").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamRate"), p_rate, r, MappingStatus::Mapped, "rate");
                }
                if let Some(v) = pp.get("kParamPhase").and_then(CborValue::as_f32) {
                    let norm = if v > 1.0 { v / 360.0 } else { v };
                    set_p!(&format!("{key}.kParamPhase"), p_phase, norm, MappingStatus::Mapped, "phase");
                }
                if let Some(v) = pp.get("kParamDelay").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamDelay"), p_delay, v, MappingStatus::Mapped, "delay");
                }
                if let Some(v) = pp.get("kParamRise").and_then(CborValue::as_f32) {
                    set_p!(&format!("{key}.kParamRise"), p_rise, v, MappingStatus::Mapped, "rise");
                }
                if let Some(v) = pp.get("kParamSmooth").and_then(CborValue::as_f32) {
                    let norm = if v > 1.0 { v / 100.0 } else { v };
                    set_p!(&format!("{key}.kParamSmooth"), p_smooth, norm, MappingStatus::Mapped, "smooth");
                }
            }
            if !is_chaos {
                let pts = extract_serum2_lfo_curve(lfo);
                if pts.len() >= 2 {
                    patch.blobs.lfo_curves[idx] = pts;
                    set_p!(&format!("{key}.curve"), p_shp, 7.0, MappingStatus::Mapped, "Custom MSEG curve",);
                }
            }
        }
    }

    // --- Macros 0..7 ---
    let macro_pids =
        [Pid::Macro1, Pid::Macro2, Pid::Macro3, Pid::Macro4, Pid::Macro5, Pid::Macro6, Pid::Macro7, Pid::Macro8];
    for (idx, pid) in macro_pids.iter().enumerate() {
        let key = format!("Macro{idx}");
        if let Some(m) = root.get(&key) {
            if let Some(v) = m.get("plainParams").and_then(|p| p.get("kParamValue")).and_then(CborValue::as_f32) {
                let norm = if v > 1.0 { v / 100.0 } else { v };
                set_p!(&format!("{key}.kParamValue"), *pid, norm, MappingStatus::Mapped, "macro value");
            }
        }
    }

    // --- ModSlot0..63 ---
    for idx in 0..64 {
        let key = format!("ModSlot{idx}");
        let Some(slot) = root.get(&key) else { continue };
        let Some(src_arr) = slot.get("source").and_then(CborValue::as_array) else { continue };
        let src_id = src_arr.first().and_then(CborValue::as_i64).unwrap_or(0);
        let aux_id = src_arr.get(1).and_then(CborValue::as_i64).unwrap_or(0);
        let dst_mod = slot.get("destModuleTypeString").and_then(CborValue::as_str).unwrap_or("");
        let dst_id = slot.get("destModuleID").and_then(CborValue::as_i64).unwrap_or(0);
        let dst_param = slot.get("destModuleParamName").and_then(CborValue::as_str).unwrap_or("");
        if src_id == 0 || dst_mod.is_empty() {
            continue;
        }
        let raw_amt =
            slot.get("plainParams").and_then(|p| p.get("kParamAmount")).and_then(CborValue::as_f32).unwrap_or(0.0);
        let amount = if raw_amt.abs() > 1.0 { raw_amt / 100.0 } else { raw_amt }.clamp(-1.0, 1.0);
        let bipolar = slot
            .get("plainParams")
            .and_then(|p| p.get("kParamBipolar"))
            .or_else(|| slot.get("bipolar"))
            .and_then(CborValue::as_f32)
            .map(|b| b >= 0.5)
            .unwrap_or(true);
        let aux = if aux_id > 0 { serum2_mod_source(aux_id).unwrap_or(ModSource::None) } else { ModSource::None };

        match (serum2_mod_source(src_id), serum2_mod_target(dst_mod, dst_id, dst_param)) {
            (Some(src), Some(dst)) => {
                // Serum's Fine knob spans 200 cents, our pitch target +-24 semitones.
                let fine = dst_param == "kParamFine";
                let amount = if fine { amount / 12.0 } else { amount };
                // shortcut: our key tracking is centred on C4, Serum's Note# is not; rescale once measured.
                let approx = fine || src == ModSource::Keytrack;
                patch.blobs.mod_routes.push(ModRoute {
                    src,
                    aux,
                    dst,
                    amount,
                    curve: ModCurve::Linear,
                    bipolar,
                    muted: false,
                    ..ModRoute::default()
                });
                report.push(
                    format!("{key}:{src_id}->{dst_mod}.{dst_param}"),
                    Some(format!("{src:?}->{dst:?}")),
                    if approx { MappingStatus::Approximated } else { MappingStatus::Mapped },
                    "mod route",
                );
            }
            _ => {
                report.push(
                    format!("{key}:{src_id}->{dst_mod}.{dst_param}"),
                    None::<&str>,
                    MappingStatus::Dropped,
                    "unmapped Serum 2 mod source or destination",
                );
            }
        }
    }

    // --- FXRack0 (main) and FXRack1/2 (buses): per-FX parameter mapping + custom order ---
    // The bus racks use the same FX entries; each entry is mapped onto the main rack's
    // parameters first, then moved to the bus's own copy (`fx_*` -> `bus<n>_*`).
    for (rack_idx, rack_key) in ["FXRack0", "FXRack1", "FXRack2"].into_iter().enumerate() {
        if let Some(rack) = root.get(rack_key) {
            if let Some(fx_list) = rack.get("FX").and_then(CborValue::as_array) {
                let mut order: Vec<FxModuleId> = Vec::new();
                // Splitter (#95): the modules after an FXSplit/FXSplit3 entry are its band racks, in
                // order, `kParamModuleCount<n>` modules each. (lane, modules left); `split_on` when
                // the splitter entry is enabled.
                let mut lanes: std::collections::VecDeque<(f32, usize)> = Default::default();
                let (mut split_seen, mut split_on) = (false, false);
                for fx in fx_list {
                    let ty = fx.get("type").and_then(CborValue::as_i64).unwrap_or(-1);
                    FX_READ.with(|r| r.borrow_mut().clear());
                    let enabled = fx_f32(fx, "kParamEnable").map(|v| v >= 0.5).unwrap_or(true);
                    // Which band rack of an open splitter this entry belongs to (counted even when
                    // the entry is switched off or unsupported).
                    let mut entry_lane = None;
                    let mut primary_split = false;
                    if (ty == 13 || ty == 14) && !split_seen {
                        split_seen = true;
                        split_on = enabled;
                        primary_split = true;
                        let n = if ty == 14 { 3 } else { 2 };
                        lanes = (0..n)
                            .map(|k| {
                                let c = fx_f32(fx, &format!("kParamModuleCount{}", k + 1)).unwrap_or(0.0);
                                ((k + 1) as f32, c.max(0.0).round() as usize)
                            })
                            .filter(|&(_, c)| c > 0)
                            .collect();
                    } else if ty != 13 && ty != 14 {
                        if let Some(front) = lanes.front_mut() {
                            entry_lane = Some(front.0);
                            front.1 -= 1;
                            if front.1 == 0 {
                                lanes.pop_front();
                            }
                        }
                    }
                    if !enabled {
                        continue;
                    }
                    // A repeated type maps to its second instance (#71): map as usual, then move what
                    // this entry wrote over to the second instance's parameters (see below).
                    let before = patch.params.clone();
                    let mark = report.items.len();
                    // Wet is saved in percent. `kUIParamMixOrGain` is 0.0 on nearly every module
                    // whatever its Wet is (a Mix/Gain display switch), so it is not read.
                    let mix = fx_f32(fx, "kParamWet").map(|x| x / 100.0);
                    let mapped_id = match ty {
                        0 => {
                            set_p!("FXRack0.FXDistortion", Pid::FxDistOn, 1.0, MappingStatus::Mapped, "FX Distortion");
                            if let Some(m) = mix {
                                set_p!("FXDistortion.mix", Pid::FxDistMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(d) = fx_f32(fx, "kParamDrive") {
                                let db = if d <= 1.0 { d * 36.0 } else { d };
                                set_p!("FXDistortion.drive", Pid::FxDistDrive, db, MappingStatus::Mapped, "drive");
                            }
                            if let Some(mode_s) = fx_str(fx, "kParamMode").or_else(|| fx_str(fx, "kParamType")) {
                                let (mode, shape, st) = serum2_dist_mode(mode_s);
                                set_p!("FXDistortion.mode", Pid::FxDistMode, mode, st, mode_s);
                                if shape > 0.0 {
                                    set_p!("FXDistortion.shape", Pid::FxDistShape, shape, st, mode_s);
                                }
                            }
                            // Saved as 1 = Pre, 2 = Post (assumed); absent = filter off.
                            if let Some(pos) = fx_f32(fx, "kParamPrePost") {
                                set_p!(
                                    "FXDistortion.kParamPrePost",
                                    Pid::FxDistFlt,
                                    pos,
                                    MappingStatus::Mapped,
                                    "filter"
                                );
                                // Exponential 8 Hz..22.05 kHz knob; 0.6083 reads 1000 Hz in Serum.
                                let (hz, note) = match fx_f32(fx, "kParamFreq") {
                                    Some(v) => (8.0 * (22_050.0_f32 / 8.0).powf(v), "filter freq"),
                                    None => (425.0, "filter freq (Serum default)"),
                                };
                                let st = MappingStatus::Approximated;
                                set_p!("FXDistortion.kParamFreq", Pid::FxDistFltFreq, hz, st, note);
                            }
                            Some(FxModuleId::Distortion)
                        }
                        1 => {
                            set_p!("FXRack0.FXFlanger", Pid::FxFlgOn, 1.0, MappingStatus::Mapped, "FX Flanger");
                            if let Some(m) = mix {
                                set_p!("FXFlanger.mix", Pid::FxFlgMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(r) = fx_f32(fx, "kParamRate") {
                                set_p!("FXFlanger.rate", Pid::FxFlgRate, r, MappingStatus::Mapped, "rate");
                            }
                            if let Some(d) = fx_f32(fx, "kParamDepth") {
                                set_p!("FXFlanger.depth", Pid::FxFlgDepth, norm01(d), MappingStatus::Mapped, "depth");
                            }
                            if let Some(fb) = fx_f32(fx, "kParamFeedback") {
                                set_p!(
                                    "FXFlanger.fb",
                                    Pid::FxFlgFb,
                                    norm_signed(fb),
                                    MappingStatus::Mapped,
                                    "feedback"
                                );
                            }
                            Some(FxModuleId::Flanger)
                        }
                        2 => {
                            set_p!("FXRack0.FXPhaser", Pid::FxPhsOn, 1.0, MappingStatus::Mapped, "FX Phaser");
                            if let Some(m) = mix {
                                set_p!("FXPhaser.mix", Pid::FxPhsMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(r) = fx_f32(fx, "kParamRate") {
                                set_p!("FXPhaser.rate", Pid::FxPhsRate, r, MappingStatus::Mapped, "rate");
                            }
                            if let Some(d) = fx_f32(fx, "kParamDepth") {
                                set_p!("FXPhaser.depth", Pid::FxPhsDepth, norm01(d), MappingStatus::Mapped, "depth");
                            }
                            if let Some(f) = fx_f32(fx, "kParamFreq") {
                                set_p!("FXPhaser.freq", Pid::FxPhsFreq, f, MappingStatus::Mapped, "freq");
                            }
                            if let Some(fb) = fx_f32(fx, "kParamFeedback") {
                                set_p!("FXPhaser.fb", Pid::FxPhsFb, norm_signed(fb), MappingStatus::Mapped, "feedback");
                            }
                            Some(FxModuleId::Phaser)
                        }
                        3 => {
                            set_p!("FXRack0.FXChorus", Pid::FxChrOn, 1.0, MappingStatus::Mapped, "FX Chorus");
                            if let Some(m) = mix {
                                set_p!("FXChorus.mix", Pid::FxChrMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(r) = fx_f32(fx, "kParamRate") {
                                set_p!("FXChorus.rate", Pid::FxChrRate, r, MappingStatus::Mapped, "rate");
                            }
                            if let Some(d) = fx_f32(fx, "kParamDepth") {
                                set_p!("FXChorus.depth", Pid::FxChrDepth, norm01(d), MappingStatus::Mapped, "depth");
                            }
                            if let Some(fb) = fx_f32(fx, "kParamFeedback") {
                                set_p!("FXChorus.fb", Pid::FxChrFb, norm_signed(fb), MappingStatus::Mapped, "feedback");
                            }
                            Some(FxModuleId::Chorus)
                        }
                        4 => {
                            set_p!("FXRack0.FXDelay", Pid::FxDlyOn, 1.0, MappingStatus::Mapped, "FX Delay");
                            if let Some(m) = mix {
                                set_p!("FXDelay.mix", Pid::FxDlyMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(fb) = fx_f32(fx, "kParamFeedback") {
                                set_p!("FXDelay.fb", Pid::FxDlyFb, norm01(fb), MappingStatus::Mapped, "feedback");
                            }
                            if let Some(mode_s) = fx_str(fx, "kParamMode") {
                                let dm = match mode_s.to_ascii_lowercase().as_str() {
                                    s if s.contains("ping") => 1.0,
                                    s if s.contains("tape") => 2.0,
                                    s if s.contains("tap") => 3.0,
                                    _ => 0.0,
                                };
                                set_p!("FXDelay.mode", Pid::FxDlyMode, dm, MappingStatus::Mapped, mode_s);
                            }
                            if let Some(damp) = fx_f32(fx, "kParamHighCut") {
                                set_p!("FXDelay.damp", Pid::FxDlyDamp, damp, MappingStatus::Mapped, "damp");
                            }
                            // Serum's delay filter is a band-pass in Hz; the unit of its width (BW) is unknown.
                            if let Some(hz) = fx_f32(fx, "kParamFreq") {
                                let st = MappingStatus::Approximated;
                                set_p!("FXDelay.bp", Pid::FxDlyBp, 1.0, st, "band-pass");
                                set_p!("FXDelay.kParamFreq", Pid::FxDlyBpFreq, hz, st, "band-pass frequency");
                            }
                            // Sync is on unless saved as 0; free times are in seconds.
                            let mut r_over_l = 1.0;
                            if fx_f32(fx, "kParamBeatSync").is_some_and(|v| v < 0.5) {
                                let st = MappingStatus::Mapped;
                                set_p!("FXDelay.kParamBeatSync", Pid::FxDlySync, 0.0, st, "free time");
                                if let Some(l) = fx_f32(fx, "kParamTimeL") {
                                    set_p!("FXDelay.kParamTimeL", Pid::FxDlyTime, l, st, "left time");
                                    r_over_l = fx_f32(fx, "kParamTimeR").map_or(1.0, |r| r / l);
                                }
                            }
                            // Offsets scale each side (1.5 = dotted), in free and synced mode.
                            let off_l = fx_f32(fx, "kParamOffsetL").unwrap_or(1.0);
                            let off_r = fx_f32(fx, "kParamOffsetR").unwrap_or(1.0) * r_over_l;
                            let status = |v: f32| {
                                if (0.5..=2.0).contains(&v) {
                                    MappingStatus::Mapped
                                } else {
                                    MappingStatus::Approximated
                                }
                            };
                            if off_l != 1.0 {
                                set_p!("FXDelay.kParamOffsetL", Pid::FxDlyOffL, off_l, status(off_l), "left offset");
                            }
                            if (off_r - off_l).abs() > 1e-4 {
                                set_p!("FXDelay.link", Pid::FxDlyLink, 0.0, status(off_r), "unlinked times");
                                set_p!("FXDelay.kParamOffsetR", Pid::FxDlyOffR, off_r, status(off_r), "right offset");
                            }
                            Some(FxModuleId::Delay)
                        }
                        5 if !fx_comp_is_multiband(fx) => {
                            // Single-band compressor / limiter. Attack and release are saved in ms,
                            // ratio and makeup (dB) as plain values; Limit's encoding is unverified.
                            set_p!(
                                "FXRack0.FXComp",
                                Pid::FxCompOn,
                                1.0,
                                MappingStatus::Mapped,
                                "FX Compressor (single band)"
                            );
                            if let Some(m) = mix {
                                set_p!("FXComp.mix", Pid::FxCompMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(t) = fx_f32(fx, "kParamThresh") {
                                // Manual p.163: 0 % = 0 dB, 100 % = -120 dB, "around the middle (about -12 dB)"
                                // is typical. The curve is not given; a power law through those points (x^3.32)
                                // fits them and the saved values (0.46..0.64).
                                let db = -120.0 * t.clamp(0.0, 1.0).powf(3.32);
                                set_p!(
                                    "FXComp.thresh",
                                    Pid::FxCompThresh,
                                    db,
                                    MappingStatus::Approximated,
                                    "threshold (curve estimated)"
                                );
                            }
                            let limit = fx_str(fx, "kParamRatio")
                                .map(|r| r.to_ascii_lowercase().contains("limit"))
                                .unwrap_or(false)
                                || fx_f32(fx, "kParamRatio").is_some_and(|r| r >= 100.0)
                                || fx_str(fx, "kParamMode")
                                    .map(|m| m.to_ascii_lowercase().contains("limit"))
                                    .unwrap_or(false);
                            if limit {
                                set_p!(
                                    "FXComp.limit",
                                    Pid::FxCompMode,
                                    1.0,
                                    MappingStatus::Approximated,
                                    "ratio max = Limit"
                                );
                            } else if let Some(r) = fx_f32(fx, "kParamRatio") {
                                set_p!("FXComp.ratio", Pid::FxCompRatio, r, MappingStatus::Approximated, "ratio");
                            }
                            for (key, pid, name) in [
                                ("kParamAttack", Pid::FxCompAttack, "attack"),
                                ("kParamRelease", Pid::FxCompRelease, "release"),
                            ] {
                                if let Some(v) = fx_f32(fx, key) {
                                    let sec = if v > 1.0 { v / 1000.0 } else { v };
                                    set_p!(key, pid, sec, MappingStatus::Approximated, name);
                                }
                            }
                            if let Some(g) = fx_f32(fx, "kParamMakeup") {
                                set_p!(
                                    "FXComp.gain",
                                    Pid::FxCompGain,
                                    g,
                                    MappingStatus::Approximated,
                                    "make-up gain (dB)"
                                );
                            }
                            Some(FxModuleId::Comp)
                        }
                        5 => {
                            set_p!(
                                "FXRack0.FXComp",
                                Pid::FxMbOn,
                                1.0,
                                MappingStatus::Mapped,
                                "FX Multiband Comp (OTT)"
                            );
                            if let Some(m) = mix {
                                set_p!("FXComp.mix", Pid::FxMbMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(g) = fx_f32(fx, "kParamGain") {
                                let amt = if g <= 1.0 { g } else { (g / 24.0).clamp(0.0, 1.0) };
                                set_p!("FXComp.amt", Pid::FxMbAmt, amt, MappingStatus::Approximated, "OTT depth");
                            }
                            // Saved presets use `kParamGain0..2` (dB, low to high); the named keys are unseen.
                            for (key, old, pid, what) in [
                                ("kParamGain0", "kParamLowGain", Pid::FxMbLow, "low band gain"),
                                ("kParamGain1", "kParamMidGain", Pid::FxMbMid, "mid band gain"),
                                ("kParamGain2", "kParamHighGain", Pid::FxMbHigh, "high band gain"),
                            ] {
                                if let Some(g) = fx_f32(fx, key).or_else(|| fx_f32(fx, old)) {
                                    set_p!(key, pid, g, MappingStatus::Approximated, what);
                                }
                            }
                            if let Some(g) = fx_f32(fx, "kParamMakeup") {
                                set_p!("FXComp.out", Pid::FxMbOut, g, MappingStatus::Approximated, "make-up gain (dB)");
                            }
                            Some(FxModuleId::MultibandComp)
                        }
                        6 => {
                            set_p!("FXRack0.FXReverb", Pid::FxRevOn, 1.0, MappingStatus::Mapped, "FX Reverb");
                            if let Some(m) = mix {
                                set_p!("FXReverb.mix", Pid::FxRevMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(sz) = fx_f32(fx, "kParamSize") {
                                set_p!("FXReverb.size", Pid::FxRevSize, norm01(sz), MappingStatus::Mapped, "size");
                            }
                            if let Some(dc) = fx_f32(fx, "kParamDecay") {
                                let sec = if dc <= 1.0 { 0.2 + dc * 12.0 } else { dc };
                                set_p!("FXReverb.decay", Pid::FxRevDecay, sec, MappingStatus::Mapped, "decay");
                            }
                            if let Some(dm) = fx_f32(fx, "kParamDamp") {
                                let hz = if dm <= 1.0 { 1000.0 + (1.0 - dm) * 15000.0 } else { dm };
                                set_p!("FXReverb.damp", Pid::FxRevDamp, hz, MappingStatus::Mapped, "damp");
                            }
                            if let Some(t) = fx_str(fx, "kParamType") {
                                let (ty, st) = serum2_reverb_type(t);
                                set_p!("FXReverb.type", Pid::FxRevType, ty, st, t);
                            }
                            // Cut keys and units are unverified (no saved preset sets them yet).
                            let cut_hz = |v: f32| if v > 1.0 { v } else { 20.0 * 1000.0f32.powf(v.clamp(0.0, 1.0)) };
                            if let Some(lc) = fx_f32(fx, "kParamLowCut") {
                                set_p!(
                                    "FXReverb.locut",
                                    Pid::FxRevLoCut,
                                    cut_hz(lc),
                                    MappingStatus::Approximated,
                                    "low cut"
                                );
                            }
                            if let Some(hc) = fx_f32(fx, "kParamHighCut") {
                                set_p!(
                                    "FXReverb.hicut",
                                    Pid::FxRevHiCut,
                                    cut_hz(hc),
                                    MappingStatus::Approximated,
                                    "high cut"
                                );
                            }
                            if let Some(w) = fx_f32(fx, "kParamWidth") {
                                set_p!(
                                    "FXReverb.width",
                                    Pid::FxRevWidth,
                                    norm01(w),
                                    MappingStatus::Approximated,
                                    "width"
                                );
                            }
                            if let Some(pre) = fx_f32(fx, "kParamPreDelay") {
                                let sec = if pre > 1.0 { pre / 1000.0 } else { pre };
                                set_p!("FXReverb.pre", Pid::FxRevPre, sec, MappingStatus::Mapped, "predelay");
                            }
                            // Saved presets use `kParamDelay` in ms (0-250); ours ends at 100 ms.
                            if let Some(ms) = fx_f32(fx, "kParamDelay") {
                                let st = if ms > 100.0 { MappingStatus::Approximated } else { MappingStatus::Mapped };
                                set_p!("FXReverb.delay", Pid::FxRevPre, (ms / 1000.0).clamp(0.0, 0.1), st, "predelay");
                            }
                            Some(FxModuleId::Reverb)
                        }
                        7 => {
                            set_p!("FXRack0.FXEQ", Pid::FxEqOn, 1.0, MappingStatus::Mapped, "FX EQ");
                            if let Some(g) = fx_f32(fx, "kParamLowGain") {
                                set_p!("FXEQ.lo_gain", Pid::FxEqLoGain, g, MappingStatus::Mapped, "low gain");
                            }
                            if let Some(f) = fx_f32(fx, "kParamLowFreq") {
                                set_p!("FXEQ.lo_freq", Pid::FxEqLoFreq, f, MappingStatus::Mapped, "low freq");
                            }
                            if let Some(g) = fx_f32(fx, "kParamHighGain") {
                                set_p!("FXEQ.hi_gain", Pid::FxEqHiGain, g, MappingStatus::Mapped, "high gain");
                            }
                            if let Some(f) = fx_f32(fx, "kParamHighFreq") {
                                set_p!("FXEQ.hi_freq", Pid::FxEqHiFreq, f, MappingStatus::Mapped, "high freq");
                            }
                            // Q and band-type keys are unverified (no saved preset sets them yet).
                            for (key, pid, what) in
                                [("kParamLowQ", Pid::FxEqLoQ, "low Q"), ("kParamHighQ", Pid::FxEqHiQ, "high Q")]
                            {
                                if let Some(q) = fx_f32(fx, key) {
                                    set_p!("FXEQ.q", pid, q.clamp(0.1, 10.0), MappingStatus::Approximated, what);
                                }
                            }
                            for (key, pid, high) in
                                [("kParamLowType", Pid::FxEqLoType, false), ("kParamHighType", Pid::FxEqHiType, true)]
                            {
                                if let Some(t) = fx_str(fx, key) {
                                    match serum2_eq_band_type(t, high) {
                                        Some(v) => set_p!("FXEQ.type", pid, v, MappingStatus::Approximated, t),
                                        None => report.push(
                                            "FXEQ.type",
                                            None::<&str>,
                                            MappingStatus::Dropped,
                                            "pass direction the band can't do",
                                        ),
                                    }
                                }
                            }
                            // Saved presets number the two bands: 1 = low, 2 = high. The type numbers
                            // (absent = shelf, 1 = peak, 2 = pass) and the Reso-to-Q curve are not confirmed.
                            for (n, freq, gain, ty_pid, q_pid) in [
                                (1, Pid::FxEqLoFreq, Pid::FxEqLoGain, Pid::FxEqLoType, Pid::FxEqLoQ),
                                (2, Pid::FxEqHiFreq, Pid::FxEqHiGain, Pid::FxEqHiType, Pid::FxEqHiQ),
                            ] {
                                if let Some(f) = fx_f32(fx, &format!("kParamFreq{n}")) {
                                    set_p!("FXEQ.freq", freq, f, MappingStatus::Mapped, "band freq");
                                }
                                if let Some(g) = fx_f32(fx, &format!("kParamGain{n}")) {
                                    set_p!("FXEQ.gain", gain, g, MappingStatus::Mapped, "band gain");
                                }
                                if let Some(t) = fx_f32(fx, &format!("kParamType{n}")) {
                                    let t = t.round().clamp(0.0, 2.0);
                                    set_p!("FXEQ.type", ty_pid, t, MappingStatus::Approximated, "band type");
                                }
                                if let Some(r) = fx_f32(fx, &format!("kParamReso{n}")) {
                                    let q = 0.1 * 100.0f32.powf((r / 100.0).clamp(0.0, 1.0));
                                    set_p!("FXEQ.q", q_pid, q, MappingStatus::Approximated, "band Q");
                                }
                            }
                            Some(FxModuleId::Eq4)
                        }
                        8 => {
                            set_p!("FXRack0.FXFilter", Pid::FxFltOn, 1.0, MappingStatus::Mapped, "FX Filter");
                            if let Some(m) = mix {
                                set_p!("FXFilter.mix", Pid::FxFltMix, m, MappingStatus::Mapped, "mix");
                            }
                            if let Some(code) = fx_str(fx, "kParamType") {
                                let (ft, slope, st) = serum2_filter_type(code);
                                // The FX filter has no slope control: a non-native slope is approximated.
                                let st = if slope > 0.0 { MappingStatus::Approximated } else { st };
                                set_p!("FXFilter.type", Pid::FxFltType, ft, st, code);
                                if let Some(pair) = serum2_dual_pair(code) {
                                    set_p!("FXFilter.type (pair)", Pid::FxFltPair, pair, st, "dual filter pair");
                                }
                            }
                            if let Some(f) = fx_f32(fx, "kParamFreq") {
                                let hz = if f <= 1.0 { 20.0 * 1000.0f32.powf(f.clamp(0.0, 1.0)) } else { f };
                                set_p!("FXFilter.freq", Pid::FxFltCutoff, hz, MappingStatus::Approximated, "cutoff");
                            }
                            if let Some(r) = fx_f32(fx, "kParamReso") {
                                let res = if r > 1.0 { r / 100.0 } else { r };
                                set_p!("FXFilter.reso", Pid::FxFltRes, res, MappingStatus::Mapped, "resonance");
                            }
                            if let Some(d) = fx_f32(fx, "kParamDrive") {
                                set_p!(
                                    "FXFilter.drive",
                                    Pid::FxFltDrive,
                                    d * 24.0,
                                    MappingStatus::Approximated,
                                    "drive"
                                );
                            }
                            Some(FxModuleId::Filter)
                        }
                        9 => {
                            set_p!(
                                "FXRack0.FXHyperD",
                                Pid::FxHypOn,
                                1.0,
                                MappingStatus::Mapped,
                                "FX Hyper / Dimension"
                            );
                            if let Some(hmix) = fx_f32(fx, "kParamHyperMix").or(mix) {
                                set_p!(
                                    "FXHyperD.hyper_mix",
                                    Pid::FxHypMix,
                                    norm01(hmix),
                                    MappingStatus::Mapped,
                                    "Hyper mix"
                                );
                            }
                            if let Some(dmix) = fx_f32(fx, "kParamDimMix") {
                                set_p!(
                                    "FXHyperD.dim_mix",
                                    Pid::FxDimMix,
                                    norm01(dmix),
                                    MappingStatus::Mapped,
                                    "Dim mix"
                                );
                            }
                            if let Some(r) = fx_f32(fx, "kParamHyperRate") {
                                set_p!(
                                    "FXHyperD.rate",
                                    Pid::FxHypRate,
                                    r.clamp(0.05, 10.0),
                                    MappingStatus::Mapped,
                                    "Hyper rate"
                                );
                            }
                            if let Some(det) = fx_f32(fx, "kParamHyperDetune") {
                                set_p!(
                                    "FXHyperD.detune",
                                    Pid::FxHypDetune,
                                    norm01(det),
                                    MappingStatus::Mapped,
                                    "Hyper detune"
                                );
                            }
                            if let Some(vc) = fx_f32(fx, "kParamHyperVoices") {
                                set_p!(
                                    "FXHyperD.voices",
                                    Pid::FxHypVoices,
                                    vc.clamp(1.0, 7.0),
                                    MappingStatus::Mapped,
                                    "Hyper voices"
                                );
                            }
                            if let Some(sz) = fx_f32(fx, "kParamDimSize") {
                                set_p!(
                                    "FXHyperD.dim_size",
                                    Pid::FxDimSize,
                                    norm01(sz),
                                    MappingStatus::Mapped,
                                    "Dim size"
                                );
                            }
                            Some(FxModuleId::HyperDim)
                        }
                        10 => {
                            use MappingStatus::Approximated as A;
                            set_p!("FXRack0.FXBode", Pid::FxFshOn, 1.0, MappingStatus::Mapped, "FX Frequency Shifter");
                            if let Some(m) = mix {
                                set_p!("FXBode.mix", Pid::FxFshMix, m, MappingStatus::Mapped, "mix");
                            }
                            // Shift is read as percent of Range; the Range default is unseen, so both
                            // must be saved. Our positive shift moves down, hence the sign.
                            if let (Some(sh), Some(range)) = (fx_f32(fx, "kParamShift"), fx_f32(fx, "kParamRange")) {
                                let hz = (-sh / 100.0 * range).clamp(-1000.0, 1000.0);
                                set_p!("FXBode.shift", Pid::FxFshHz, hz, A, "shift");
                            }
                            if let Some(fb) = fx_f32(fx, "kParamFeedback") {
                                set_p!("FXBode.fb", Pid::FxFshFb, norm01(fb) * 0.85, A, "feedback");
                            }
                            Some(FxModuleId::FreqShifter)
                        }
                        12 => {
                            use MappingStatus::{Approximated as A, Mapped as M};
                            set_p!("FXRack0.FXUtils", Pid::FxUtilOn, 1.0, M, "FX Utility");
                            if let Some(m) = mix {
                                set_p!("FXUtils.mix", Pid::FxUtilMix, m, M, "mix");
                            }
                            if let Some(w) = fx_f32(fx, "kParamWidth") {
                                let st = if w > 200.0 { A } else { M };
                                set_p!("FXUtils.width", Pid::FxUtilWidth, (w / 100.0).clamp(0.0, 2.0), st, "width");
                            }
                            if let Some(b) = fx_f32(fx, "kParamBalance") {
                                set_p!("FXUtils.pan", Pid::FxUtilPan, (b / 100.0).clamp(-1.0, 1.0), A, "balance");
                            }
                            if let Some(f) = fx_f32(fx, "kParamHPF") {
                                set_p!("FXUtils.hpf", Pid::FxUtilHpf, f.clamp(20.0, 2000.0), M, "high-pass");
                            }
                            if let Some(f) = fx_f32(fx, "kParamLPF") {
                                set_p!("FXUtils.lpf", Pid::FxUtilLpf, f.clamp(200.0, 20_000.0), M, "low-pass");
                            }
                            if fx_f32(fx, "kParamLFMono").is_some_and(|v| v >= 0.5) {
                                let hz = fx_f32(fx, "kParamLFXover");
                                let st = if hz.is_some() { M } else { A };
                                set_p!("FXUtils.mono", Pid::FxUtilMono, hz.unwrap_or(120.0), st, "mono bass");
                            }
                            for (key, pid) in
                                [("kParamPolarityL", Pid::FxUtilInvL), ("kParamPolarityR", Pid::FxUtilInvR)]
                            {
                                if let Some(v) = fx_f32(fx, key) {
                                    set_p!(key, pid, v, M, "polarity");
                                }
                            }
                            Some(FxModuleId::Utility)
                        }
                        11 => {
                            set_p!("FXRack0.FXConv", Pid::FxConvOn, 1.0, MappingStatus::Mapped, "FX Convolve");
                            if let Some(m) = mix {
                                set_p!("FXConv.mix", Pid::FxConvMix, m, MappingStatus::Mapped, "mix");
                            }
                            report.push(
                                "FXRack0.type(11).impulse",
                                None::<&str>,
                                MappingStatus::Dropped,
                                "Serum's impulse response is not available; ours stays at its default",
                            );
                            Some(FxModuleId::Convolve)
                        }
                        13 | 14 if primary_split => {
                            // Splitter L/H (13) or L/M/H (14): crossover Hz from kParamFreq(2); the band racks
                            // are the following modules (lane A/B/C). Manual p.177-181; per-band module
                            // counts come from the presets.
                            set_p!("FXRack0.FXSplit", Pid::FxSplitOn, 1.0, MappingStatus::Approximated, "FX Splitter");
                            set_p!(
                                "FXSplit.mode",
                                Pid::FxSplitMode,
                                if ty == 14 { 3.0 } else { 0.0 },
                                MappingStatus::Mapped,
                                "L/H or L/M/H"
                            );
                            if let Some(f) = fx_f32(fx, "kParamFreq") {
                                set_p!("FXSplit.freq", Pid::FxSplitFreq, f, MappingStatus::Mapped, "crossover");
                            }
                            if let Some(f) = fx_f32(fx, "kParamFreq2") {
                                set_p!(
                                    "FXSplit.freq2",
                                    Pid::FxSplitFreq2,
                                    f,
                                    MappingStatus::Mapped,
                                    "second crossover"
                                );
                            }
                            Some(FxModuleId::Splitter)
                        }
                        _ => {
                            report.push(
                                format!("FXRack0.type({ty})"),
                                None::<&str>,
                                MappingStatus::Dropped,
                                "unsupported FX slot type",
                            );
                            None
                        }
                    };
                    let mapped_id = match mapped_id {
                        Some(id) if order.contains(&id) => {
                            second_instance(&mut patch.params, &before, mark, id, &order, ty, &mut report)
                        }
                        other => other,
                    };
                    if let Some(id) = mapped_id {
                        // Module output LEVEL. Key name and unit are unverified (no diff preset yet):
                        // a value <= 1 is read as linear gain, a larger one as dB.
                        if let Some(lv) = fx_f32(fx, "kParamLevel") {
                            let db = if lv <= 1.0 { 20.0 * lv.max(1e-4).log10() } else { lv };
                            let first = schachtel_core::params::FX_LEVEL_PIDS[id.first_instance() as usize];
                            let level = if id.is_second() { fx2_pid(first) } else { Some(first) };
                            if let Some(level) = level {
                                set_p!(
                                    "FX.kParamLevel",
                                    level,
                                    db.clamp(-36.0, 12.0),
                                    MappingStatus::Approximated,
                                    "FX level (key unverified)",
                                );
                            }
                        }
                        if let (true, Some(lane)) = (split_on, entry_lane) {
                            let first = schachtel_core::params::FX_LEVEL_PIDS[id.first_instance() as usize];
                            let lane_pid =
                                first.spec().id.strip_suffix("_level").and_then(|b| Pid::from_id(&format!("{b}_lane")));
                            let lane_pid = if id.is_second() { lane_pid.and_then(fx2_pid) } else { lane_pid };
                            if let Some(lp) = lane_pid {
                                set_p!(
                                    "FXRack0.splitter",
                                    lp,
                                    lane,
                                    MappingStatus::Approximated,
                                    "band rack of the splitter"
                                );
                            }
                        }
                        if !order.contains(&id) && order.len() < FX_SLOTS {
                            order.push(id);
                        }
                    }
                    if mapped_id.is_some() {
                        for key in unread_fx_keys(fx) {
                            report.push(
                                format!("FXRack0.type({ty}).{key}"),
                                None::<&str>,
                                MappingStatus::Dropped,
                                "FX parameter not mapped",
                            );
                        }
                    }
                    if rack_idx > 0 {
                        to_bus(&mut patch.params, &before, mark, rack_idx, rack_key, &mut report);
                    }
                }
                if !order.is_empty() {
                    for &d in &DEFAULT_FX_ORDER {
                        if !order.contains(&d) && order.len() < FX_SLOTS {
                            order.push(d);
                        }
                    }
                    let ids = order.iter().map(|m| m.id().to_string()).collect();
                    if rack_idx == 0 {
                        patch.blobs.fx_order = ids;
                    } else {
                        patch.blobs.bus_fx_order[rack_idx - 1] = ids;
                    }
                }
                if rack_idx > 0 {
                    // Rack-level keys (send amounts, bus level, filter, bias) are not identified yet.
                    let plain_default = rack.get("plainParams").and_then(CborValue::as_str) == Some("default");
                    for key in rack
                        .keys()
                        .into_iter()
                        .filter(|k| k != "FX" && k != "displayName" && !(k == "plainParams" && plain_default))
                    {
                        report.push(
                            format!("{rack_key}.{key}"),
                            None::<&str>,
                            MappingStatus::Dropped,
                            "bus rack key not identified yet (needs a diff preset)",
                        );
                    }
                }
            }
        }
    }

    // --- FX bus sends: RoutingSlot<n>.kParamFXBus<b>Level (percent) ---
    // Slot order follows the `Oscillator<n>` keys: A, B, C, Noise, Sub. `kParamFXBus1Level` is seen
    // in a user-saved preset; Bus 2 is the same key with a 2 (not seen yet).
    for (slot, src) in ["osc1", "osc2", "osc3", "noise", "sub"].into_iter().enumerate() {
        let Some(pp) = root.get(&format!("RoutingSlot{slot}")).and_then(|r| r.get("plainParams")) else { continue };
        for bus in 1..=2 {
            let key = format!("kParamFXBus{bus}Level");
            let Some(v) = pp.get(&key).and_then(CborValue::as_f32) else { continue };
            let Some(pid) = Pid::from_id(&format!("bus{bus}_send_{src}")) else { continue };
            let status = if bus == 1 { MappingStatus::Mapped } else { MappingStatus::Approximated };
            set_p!(
                &format!("RoutingSlot{slot}.{key}"),
                pid,
                v / 100.0,
                status,
                format!("{src} send into FX bus {bus}")
            );
        }
    }

    // --- Global0 & MPE ---
    if let Some(glob) = root.get("Global0").and_then(|g| g.get("plainParams")) {
        if let Some(v) = glob.get("kParamMasterVolume").and_then(CborValue::as_f32) {
            set_p!("Global0.kParamMasterVolume", Pid::Gain, v, MappingStatus::Mapped, "master gain");
        }
        if let Some(pt) = glob.get("kParamPortamentoTime").and_then(CborValue::as_f32) {
            set_p!(
                "Global0.kParamPortamentoTime",
                Pid::GlideTime,
                pt.clamp(0.0, 2.0),
                MappingStatus::Mapped,
                "portamento",
            );
        }
    }
    if let Some(mpe) = root.get("mpeEnabled").and_then(CborValue::as_f32) {
        set_p!("mpeEnabled", Pid::Mpe, if mpe >= 0.5 { 1.0 } else { 0.0 }, MappingStatus::Mapped, "MPE enable");
    }
    if let Some(br) = root.get("mpePitchBendRange").and_then(CborValue::as_f32) {
        set_p!("mpePitchBendRange", Pid::MpeBendRange, br, MappingStatus::Mapped, "MPE bend range");
    }

    import_arp_clips(&root, &mut patch, &mut report);

    Ok((patch, report))
}

/// Serum 2 `ArpClip0..11`: note lists in beats (`timeStamp`, `length`, `noteNum`, `attributes[0]` =
/// velocity 0..1). A note number `>= 0` is the step number of the pattern editor, i.e. the held
/// key it plays (0 = lowest). Negative numbers are skipped and reported: -26 with `strumType` Up or Down is a
/// Strum lane area and is imported as one; -1 and other negatives are steps below the first key. Clip settings (step mode, wrap,
/// gate, retrigger rate, velocity lanes) are not imported.
pub fn import_arp_clips(root: &CborValue, patch: &mut Patch, report: &mut ImportReport) {
    use schachtel_core::{NoteClipSpec, NoteSpec, StrumAreaSpec, MAX_CLIP_NOTES, MAX_STRUM_AREAS, NUM_CLIPS};
    let mut any = false;
    for slot in 1..=NUM_CLIPS {
        let key = format!("ArpClip{}", slot - 1);
        let Some(notes) = root.get(&key).and_then(|c| c.get("clip")).and_then(|c| c.get("notes")) else { continue };
        let Some(list) = notes.as_array() else { continue };
        let mut out: Vec<NoteSpec> = Vec::new();
        let mut strums: Vec<StrumAreaSpec> = Vec::new();
        let mut skipped = 0usize;
        let mut end = 0.0f32;
        for n in list {
            let num = n.get("noteNum").and_then(CborValue::as_i64);
            let start = n.get("timeStamp").and_then(CborValue::as_f32);
            let len = n.get("length").and_then(CborValue::as_f32);
            let (Some(num), Some(start), Some(len)) = (num, start, len) else {
                skipped += 1;
                continue;
            };
            if num == -26 {
                // Strum lane entry: an area in which chords are strummed up or down.
                let dir = match n.get("strumType").and_then(CborValue::as_str) {
                    Some("Up") => 1,
                    Some("Down") => 2,
                    _ => 0,
                };
                if dir == 0
                    || !start.is_finite()
                    || !len.is_finite()
                    || len <= 0.0
                    || start < 0.0
                    || strums.len() >= MAX_STRUM_AREAS
                {
                    skipped += 1;
                } else {
                    strums.push(StrumAreaSpec { start, len, dir });
                }
                continue;
            }
            if !(0..=127).contains(&num) || !start.is_finite() || !len.is_finite() || len <= 0.0 || start < 0.0 {
                skipped += 1;
                continue;
            }
            if out.len() >= MAX_CLIP_NOTES {
                skipped += 1;
                continue;
            }
            let vel = n
                .get("attributes")
                .and_then(CborValue::as_array)
                .and_then(|a| a.first())
                .and_then(CborValue::as_f32)
                .map_or(100, |v| (v.clamp(0.0, 1.0) * 127.0).round() as u8)
                .clamp(1, 127);
            end = end.max(start + len);
            out.push(NoteSpec { start, len, key: num as i8, vel, strum: 0 });
        }
        let region = root
            .get(&key)
            .and_then(|c| c.get("clip"))
            .and_then(|c| c.get("regionEndBeats"))
            .and_then(CborValue::as_f32)
            .filter(|r| r.is_finite() && *r > 0.0);
        let len = region.unwrap_or_else(|| ((end * 4.0).ceil() / 4.0).max(0.25));
        let kept = out.len();
        if kept > 0 {
            patch.blobs.set_note_clip(slot, Some(NoteClipSpec { len, notes: out, chord: false, strums }));
            any = true;
        }
        if kept > 0 || skipped > 0 {
            report.push(
                key,
                Some(format!("note_clips[{}]", slot - 1)),
                if skipped == 0 { MappingStatus::Mapped } else { MappingStatus::Approximated },
                format!(
                    "{kept} notes, {len} beats{}",
                    if skipped > 0 {
                        format!("; {skipped} notes skipped (steps below the first held key and other negative note numbers are not supported yet)")
                    } else {
                        String::new()
                    }
                ),
            );
        }
    }
    if any {
        if let Some(on) = root.get("Arp0").and_then(|a| a.get("plainParams")).and_then(|p| p.get("kParamEnabled")) {
            if let Some(v) = on.as_f32() {
                let pid = Pid::ArpOn;
                patch.params.insert(pid.spec().id.to_string(), pid.spec().sanitize(if v >= 0.5 { 1.0 } else { 0.0 }));
                report.push("Arp0.kParamEnabled", Some(pid.spec().id), MappingStatus::Mapped, "arp on");
            }
        }
        if let Some(id) = root
            .get("Arp0")
            .and_then(|a| a.get("plainParams"))
            .and_then(|p| p.get("kParamActiveClipID"))
            .and_then(CborValue::as_f32)
        {
            let pid = Pid::ClipActive;
            patch.params.insert(pid.spec().id.to_string(), pid.spec().sanitize(id + 1.0));
            report.push(
                "Arp0.kParamActiveClipID",
                Some(pid.spec().id),
                MappingStatus::Approximated,
                "active clip (the id is taken as 0-based)",
            );
        }
    }
}

/// The second instance's copy of rack parameter `pid` (`fx_<tag>_x` → `fx_<tag>2_x`), if any.
fn fx2_pid(pid: Pid) -> Option<Pid> {
    let (tag, rest) = pid.spec().id.strip_prefix("fx_")?.split_once('_')?;
    Pid::from_id(&format!("fx_{tag}2_{rest}"))
}

/// A Serum 2 FX entry repeated a module type that is already in `order`. Moves the parameters
/// the entry just wrote (the report items from `mark` on name them) to the type's second
/// instance and restores the first instance from `before`; returns the second instance's id. A type without a free second instance
/// is dropped (restored and reported) instead of overwriting the first.
fn second_instance(
    params: &mut std::collections::BTreeMap<String, f32>,
    before: &std::collections::BTreeMap<String, f32>,
    mark: usize,
    id: FxModuleId,
    order: &[FxModuleId],
    ty: i64,
    report: &mut ImportReport,
) -> Option<FxModuleId> {
    let Some(id2) = id.second_instance().filter(|m| !order.contains(m)) else {
        *params = before.clone();
        report.push(
            format!("FXRack0.type({ty})"),
            None::<&str>,
            MappingStatus::Dropped,
            "another instance of an FX type that has no free instance left",
        );
        return None;
    };
    let written: Vec<String> = report.items[mark..].iter().filter_map(|it| it.target.clone()).collect();
    for key in written {
        let (Some(pid2), Some(&v)) = (Pid::from_id(&key).and_then(fx2_pid), params.get(&key)) else { continue };
        params.insert(pid2.spec().id.to_string(), v);
        if let Some(it) = report.items[mark..].iter_mut().find(|it| it.target.as_deref() == Some(key.as_str())) {
            it.target = Some(pid2.spec().id.to_string());
        }
        match before.get(&key) {
            Some(&old) => params.insert(key, old),
            None => params.remove(&key),
        };
    }
    report.push(
        format!("FXRack0.type({ty})"),
        Some(id2.id()),
        MappingStatus::Mapped,
        "second instance of this FX type",
    );
    Some(id2)
}

/// `true` when an `FXComp` entry is in Multiband mode. Serum 2 stores `kParamMultiband` (1.0) only
/// when it differs from the default, so an entry without the key is the Single-band compressor
/// (key seen in a user-saved preset, [S2F]).
fn fx_comp_is_multiband(fx: &CborValue) -> bool {
    fx_f32(fx, "kParamMultiband").is_some_and(|v| v >= 0.5)
}

/// Moves what one FX entry wrote to the main rack's parameters (`fx_*`, report items from
/// `mark` on) to bus `bus`'s copy (`bus<bus>_*`) and restores the main rack from `before`.
fn to_bus(
    params: &mut std::collections::BTreeMap<String, f32>,
    before: &std::collections::BTreeMap<String, f32>,
    mark: usize,
    bus: usize,
    rack_key: &str,
    report: &mut ImportReport,
) {
    let written: Vec<String> = report.items[mark..].iter().filter_map(|it| it.target.clone()).collect();
    for key in written {
        let Some(rest) = key.strip_prefix("fx_") else { continue };
        let bus_key = format!("bus{bus}_{rest}");
        let (Some(_), Some(&v)) = (Pid::from_id(&bus_key), params.get(&key)) else { continue };
        params.insert(bus_key.clone(), v);
        match before.get(&key) {
            Some(&old) => params.insert(key.clone(), old),
            None => params.remove(&key),
        };
        if let Some(it) = report.items[mark..].iter_mut().find(|it| it.target.as_deref() == Some(key.as_str())) {
            it.target = Some(bus_key);
        }
    }
    for it in &mut report.items[mark..] {
        if let Some(rest) = it.source.strip_prefix("FXRack0") {
            it.source = format!("{rack_key}{rest}");
        }
    }
}

thread_local! {
    /// Keys the importer asked for since the last [`unread_fx_keys`] (to report the rest).
    static FX_READ: std::cell::RefCell<std::collections::HashSet<String>> = Default::default();
}

/// Parameter keys of an FX entry (`FX<Name>.plainParams`, or a flat `plainParams`) that the
/// importer did not read since the entry started, sorted.
fn unread_fx_keys(fx: &CborValue) -> Vec<String> {
    let nested = match fx {
        CborValue::Map(e) => {
            e.iter().find(|(k, v)| k.starts_with("FX") && matches!(v, CborValue::Map(_))).map(|(_, v)| v)
        }
        _ => None,
    };
    let params = nested.and_then(|n| n.get("plainParams")).or_else(|| fx.get("plainParams"));
    let mut keys: Vec<String> = params.map(CborValue::keys).unwrap_or_default();
    FX_READ.with(|r| keys.retain(|k| !r.borrow().contains(k)));
    keys.sort();
    keys
}

/// One FX parameter of a rack entry. Serum 2 nests them as `FX<Name>.plainParams.<key>`
/// (`FXComp`, `FXHyperD`, …); flat `plainParams` / entry-level keys are read too.
fn fx_param<'a>(fx: &'a CborValue, key: &str) -> Option<&'a CborValue> {
    FX_READ.with(|r| r.borrow_mut().insert(key.to_string()));
    if let Some(v) = fx.get("plainParams").and_then(|p| p.get(key)).or_else(|| fx.get(key)) {
        return Some(v);
    }
    let CborValue::Map(entries) = fx else { return None };
    entries
        .iter()
        .filter(|(k, v)| k.starts_with("FX") && matches!(v, CborValue::Map(_)))
        .find_map(|(_, v)| v.get("plainParams").and_then(|p| p.get(key)).or_else(|| v.get(key)))
}

fn fx_f32(fx: &CborValue, key: &str) -> Option<f32> {
    fx_param(fx, key).and_then(CborValue::as_f32)
}

fn fx_str<'a>(fx: &'a CborValue, key: &str) -> Option<&'a str> {
    fx_param(fx, key).and_then(CborValue::as_str)
}

fn norm01(v: f32) -> f32 {
    (if v > 1.0 { v / 100.0 } else { v }).clamp(0.0, 1.0)
}

fn norm_signed(v: f32) -> f32 {
    (if v.abs() > 1.0 { v / 100.0 } else { v }).clamp(-1.0, 1.0)
}

/// Map Serum 2 tempo-sync division strings to schachtel `SYNC_DIV_BEATS` index (`0..15`).
fn serum2_sync_div(s: &str) -> Option<usize> {
    match s.trim() {
        "1/32" => Some(0),
        "1/16T" | "1/16t" => Some(1),
        "1/16" => Some(2),
        "1/16D" | "1/16d" => Some(3),
        "1/8T" | "1/8t" => Some(4),
        "1/8" => Some(5),
        "1/8D" | "1/8d" => Some(6),
        "1/4T" | "1/4t" => Some(7),
        "1/4" => Some(8),
        "1/4D" | "1/4d" => Some(9),
        "1/2" => Some(10),
        "1 Bar" | "1/1" | "1 bar" => Some(11),
        "2 Bars" | "2/1" | "2 bars" => Some(12),
        "4 Bars" | "4/1" | "4 bars" => Some(13),
        "8 Bars" | "8/1" | "8 bars" => Some(14),
        _ => None,
    }
}

/// Extract custom MSEG breakpoints from a Serum 2 LFO CBOR node (`points`/`nodes`/`msegPoints`/`graph`).
fn extract_serum2_lfo_curve(lfo: &CborValue) -> Vec<LfoPointSpec> {
    let arr = lfo
        .get("points")
        .or_else(|| lfo.get("nodes"))
        .or_else(|| lfo.get("msegPoints"))
        .or_else(|| lfo.get("graph"))
        .and_then(CborValue::as_array);
    let Some(items) = arr else { return Vec::new() };
    if items.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Case 1: Array of point objects [{x, y, curve/power}, ...]
    if items.first().and_then(|v| v.get("x")).is_some() {
        for pt in items {
            if let (Some(x), Some(y)) =
                (pt.get("x").and_then(CborValue::as_f32), pt.get("y").and_then(CborValue::as_f32))
            {
                let curve = pt
                    .get("curve")
                    .or_else(|| pt.get("power"))
                    .and_then(CborValue::as_f32)
                    .unwrap_or(0.0)
                    .clamp(-1.0, 1.0);
                out.push(LfoPointSpec { x: x.clamp(0.0, 1.0), y: y.clamp(0.0, 1.0), curve });
            }
        }
        return out;
    }
    // Case 2: Flat numeric array [x0, y0, c0, x1, y1, c1, ...]
    let nums: Vec<f32> = items.iter().filter_map(CborValue::as_f32).collect();
    if nums.len() >= 6 && nums.len().is_multiple_of(3) {
        for tri in nums.chunks_exact(3) {
            out.push(LfoPointSpec {
                x: tri[0].clamp(0.0, 1.0),
                y: tri[1].clamp(0.0, 1.0),
                curve: tri[2].clamp(-1.0, 1.0),
            });
        }
    } else if nums.len() >= 4 && nums.len().is_multiple_of(2) {
        for pair in nums.chunks_exact(2) {
            out.push(LfoPointSpec { x: pair[0].clamp(0.0, 1.0), y: pair[1].clamp(0.0, 1.0), curve: 0.0 });
        }
    }
    out
}

/// Candidate directories where a user's legally installed Serum / Serum 2 wavetables live.
fn local_serum_table_roots() -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Ok(custom) = std::env::var("SERUM_TABLES_DIR") {
        if !custom.is_empty() {
            roots.push(std::path::PathBuf::from(custom));
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let h = std::path::PathBuf::from(home);
        roots.push(h.join("Documents").join("Xfer").join("Serum 2 Presets").join("Tables"));
        roots.push(h.join("Documents").join("Xfer").join("Serum Presets").join("Tables"));
        roots.push(
            h.join("Library").join("Audio").join("Presets").join("Xfer Records").join("Serum 2 Presets").join("Tables"),
        );
        roots.push(
            h.join("Library").join("Audio").join("Presets").join("Xfer Records").join("Serum Presets").join("Tables"),
        );
    }
    roots.push(std::path::PathBuf::from(r"C:\ProgramData\Xfer\Serum 2 Presets\Tables"));
    roots.push(std::path::PathBuf::from("/Library/Audio/Presets/Xfer Records/Serum 2 Presets/Tables"));
    roots.push(std::path::PathBuf::from("/Library/Audio/Presets/Xfer Records/Serum Presets/Tables"));
    roots
}

/// Resolve a Serum `relativePathToWT` (e.g. `"Analog/Basic Shapes.wav"` or `"Basic Shapes"`)
/// against the user's local Serum / Serum 2 Tables folders.
pub fn resolve_local_serum_wavetable(rel: &str) -> Option<std::path::PathBuf> {
    let clean = rel.trim().replace('\\', "/");
    if clean.is_empty() || clean.contains("..") {
        return None;
    }
    let rel_path = std::path::Path::new(&clean);
    if rel_path.is_absolute() && rel_path.is_file() {
        return Some(rel_path.to_path_buf());
    }
    let with_wav = if clean.to_ascii_lowercase().ends_with(".wav") { clean.clone() } else { format!("{clean}.wav") };
    for root in local_serum_table_roots() {
        if !root.is_dir() {
            continue;
        }
        let direct = root.join(&clean);
        if direct.is_file() {
            return Some(direct);
        }
        let direct_wav = root.join(&with_wav);
        if direct_wav.is_file() {
            return Some(direct_wav);
        }
    }
    None
}

/// Map a Serum wavetable path/name to the closest clean-room built-in wavetable in `schachtel`
/// so presets still sound faithful even when Serum is not installed on the user's machine.
pub fn match_cleanroom_builtin_wavetable(rel: &str) -> &'static str {
    let s = rel.to_ascii_lowercase();
    if s.contains("pwm") || s.contains("pulse") {
        "PWM Sweep"
    } else if s.contains("juno") || s.contains("dco") {
        "Juno Saw"
    } else if s.contains("ober") || s.contains("sem") || s.contains("tri") {
        "Oberheim Tri-Saw"
    } else if s.contains("sync") || s.contains("ms") {
        "MS Sync"
    } else if s.contains("square") || s.contains("sqr") {
        "Warm Square"
    } else if s.contains("bd_sin") || s.contains("808") {
        "Sub BD Sine"
    } else if s.contains("sub") || s.contains("sine") || s.contains("sin") {
        "Sub Harmonics"
    } else if s.contains("neuro") || s.contains("comb") {
        "Neuro Comb"
    } else if s.contains("donk") || s.contains("ukg") {
        "Donk FM Bass"
    } else if s.contains("hoover") || s.contains("rave") {
        "Hoover Detune"
    } else if s.contains("monster") || s.contains("growl") || s.contains("filth") || s.contains("screech") {
        "Growl Monster"
    } else if s.contains("choir") || s.contains("pad") {
        "Choir Pad"
    } else if s.contains("talk") {
        "Talkbox Sweep"
    } else if s.contains("throat") {
        "Throat Bass"
    } else if s.contains("air") || s.contains("whisper") || s.contains("breath") {
        "Airy Whisper"
    } else if s.contains("vowel") || s.contains("formant") || s.contains("vocal") {
        "Formant Vowel"
    } else if s.contains("bell") || s.contains("glass") || s.contains("chime") {
        "Glass Bell"
    } else if s.contains("fold") || s.contains("cheb") {
        "Chebyshev Fold"
    } else if s.contains("organ") || s.contains("drawbar") {
        "Additive Organ"
    } else if s.contains("bit") || s.contains("crush") || s.contains("chip") {
        "Bitstep Crush"
    } else if s.contains("disperse") || s.contains("laser") || s.contains("zap") {
        "Phase Dispersed"
    } else if s.contains("fm")
        || s.contains("metal")
        || s.contains("digital")
        || s.contains("spectral")
        || s.contains("fft")
    {
        "Digital FM"
    } else if s.contains("acid")
        || s.contains("reese")
        || s.contains("303")
        || s.contains("squelch")
        || s.contains("detune")
    {
        "Acid Reese"
    } else if s.contains("pluck") || s.contains("harp") || s.contains("guitar") {
        "Pluck Karplus"
    } else if s.contains("string") || s.contains("violin") || s.contains("cello") || s.contains("bow") {
        "Bowed String"
    } else if s.contains("marimba") || s.contains("mallet") || s.contains("wood") {
        "Marimba Harmonics"
    } else if s.contains("flute") || s.contains("reed") || s.contains("wind") || s.contains("clarinet") {
        "Wind Reed"
    } else if s.contains("crystal") || s.contains("shimmer") || s.contains("sparkle") {
        "Crystal Shimmer"
    } else if s.contains("tape") || s.contains("lofi") || s.contains("warm") {
        "Tape Drift"
    } else if s.contains("mini") || s.contains("analog") || s.contains("mg") || s.contains("saw") || s.contains("mb") {
        "Analog Mini"
    } else {
        "Basic Shapes"
    }
}

/// The `embedded_audio` of a sample or granular section as one float array per channel plus its
/// sample rate in Hz (empty when there is none).
fn embedded_audio(section: &CborValue) -> (Vec<Vec<f32>>, u32) {
    let audio = section.get("embedded_audio");
    let rate = audio.and_then(|a| a.get("sampleRate")).and_then(CborValue::as_f32).unwrap_or(0.0).max(0.0) as u32;
    let chans = audio
        .and_then(|a| a.get("data"))
        .and_then(CborValue::as_array)
        .map(|c| {
            c.iter()
                .filter_map(CborValue::as_array)
                .map(|ch| ch.iter().filter_map(CborValue::as_f32).collect())
                .collect()
        })
        .unwrap_or_default();
    (chans, rate)
}

/// Largest CBOR payload a preset may unpack to.
const MAX_PAYLOAD: usize = 32 * 1024 * 1024;

/// Decompress a zstd frame (off the audio thread), never to more than [`MAX_PAYLOAD`] bytes.
fn decompress_zstd(compressed: &[u8], expected_size: usize) -> Result<Vec<u8>, ImportError> {
    if compressed.len() < 4 || compressed[0..4] != ZSTD_MAGIC {
        return Err(ImportError::InvalidContainer("payload does not start with zstd magic 28 B5 2F FD".into()));
    }
    if expected_size > MAX_PAYLOAD {
        return Err(ImportError::InvalidContainer("declared uncompressed payload exceeds 32 MB safety limit".into()));
    }
    let fail = |e: String| ImportError::InvalidContainer(format!("zstd decompression failed: {e}"));
    let decoder = StreamingDecoder::new(compressed).map_err(|e| fail(e.to_string()))?;
    let mut out = Vec::with_capacity(expected_size);
    // One byte over the limit tells "too large" from "exactly the limit".
    decoder.take(MAX_PAYLOAD as u64 + 1).read_to_end(&mut out).map_err(|e| fail(e.to_string()))?;
    if out.len() > MAX_PAYLOAD {
        return Err(fail("more than 32 MB".into()));
    }
    Ok(out)
}

/// Pure-Rust RFC 1321 MD5 hex digest (for verifying Serum 2 `header.hash` integrity checksum).
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14,
        20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6,
        10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501, 0x698098d8,
        0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340,
        0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87,
        0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
        0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039,
        0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92,
        0xffeff47d, 0x85845dd1, 0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            *w = u32::from_le_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            b = b.wrapping_add(a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]).rotate_left(S[i]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = String::with_capacity(32);
    for word in [a0, b0, c0, d0] {
        for byte in word.to_le_bytes() {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
    }
    out
}

/// Read `SpectralOsc<idx>` of an oscillator whose engine is `kOsc_Spectral`: the embedded audio
/// becomes the osc's sample (a WAV in `export_dir`), `baseNote` its root, `kParamTransients` the
/// transient switch. The oscillator-level scan, loop and start keys are listed as dropped: their
/// scaling is not known from the files seen so far (`docs/formats/GAPS.md`).
fn import_spectral_osc(
    osc: &CborValue,
    idx: usize,
    key: &str,
    export_dir: Option<&Path>,
    preset_name: &str,
    patch: &mut Patch,
    report: &mut ImportReport,
) -> Result<(), ImportError> {
    let ids = &schachtel_core::params::OSC_PIDS[idx];
    let sp_key = format!("SpectralOsc{idx}");
    let Some(sp) = osc.get(&sp_key) else { return Ok(()) };
    let mut put = |src: String, pid: Pid, v: f32, note: &str| {
        let clamped = pid.spec().sanitize(v);
        patch.params.insert(pid.spec().id.to_string(), clamped);
        report.push(src, Some(pid.spec().id), MappingStatus::Mapped, note);
    };
    // The engine reads the osc's sample (default is its wavetable).
    put(format!("{key}.kParamType"), ids.sp_src, 0.0, "spectral source: sample");
    if let Some(note) = sp.get("baseNote").and_then(CborValue::as_f32) {
        put(format!("{sp_key}.baseNote"), ids.root, note, "recorded pitch of the sample (MIDI note)");
    }
    if let Some(v) = sp.get("plainParams").and_then(|p| p.get("kParamTransients")).and_then(CborValue::as_f32) {
        let t = ids.sp_ext[schachtel_core::params::SpExt::Transients as usize];
        put(format!("{sp_key}.kParamTransients"), t, if v >= 0.5 { 1.0 } else { 0.0 }, "transient preservation");
    }
    if let Some(a) = sp.get("embedded_audio") {
        let rate = a.get("sampleRate").and_then(CborValue::as_f32).unwrap_or(48_000.0);
        let chans: Vec<Vec<f32>> = a
            .get("data")
            .and_then(CborValue::as_array)
            .map(|c| {
                c.iter()
                    .take(2)
                    .map(|ch| ch.as_array().unwrap_or(&[]).iter().map(|v| v.as_f32().unwrap_or(0.0)).collect())
                    .collect()
            })
            .unwrap_or_default();
        let frames = chans.iter().map(Vec::len).min().unwrap_or(0);
        if frames >= 16 && rate >= 8_000.0 {
            if let Some(dir) = export_dir {
                let stem = format!("osc{}_serum2_spectral", idx + 1);
                let out_path = write_hashed_wav(dir, &stem, &float_wav_bytes(&chans, frames, rate as u32))?;
                patch.blobs.samples[idx] = Some(schachtel_core::patch::SampleSource::File(out_path));
                report.push(
                    format!("{sp_key}.embedded_audio"),
                    Some(format!("osc{}_sample", idx + 1)),
                    MappingStatus::Mapped,
                    format!(
                        "{} embedded audio, {frames} frames at {rate} Hz written as WAV (preset '{preset_name}')",
                        if chans.len() == 2 { "stereo" } else { "mono" }
                    ),
                );
            } else {
                report.push(
                    format!("{sp_key}.embedded_audio"),
                    Some(format!("osc{}_sample", idx + 1)),
                    MappingStatus::Approximated,
                    "embedded audio found; import from a file so it can be written next to the preset",
                );
            }
        }
    }
    // Keys read from the oscillator and spectral objects but not mapped yet (unknown scale).
    if let Some(pp) = osc.get("plainParams") {
        for k in [
            "kParamScanRate",
            "kParamLoopMode",
            "kParamLoopStart",
            "kParamLoopEnd",
            "kParamLoopCrossfade",
            "kParamStart",
            "kParamRandomStart",
        ] {
            if pp.get(k).is_some() {
                report.push(
                    format!("{key}.{k}"),
                    None::<&str>,
                    MappingStatus::Dropped,
                    "Spectral osc key whose scale is not known yet (see GAPS.md)",
                );
            }
        }
    }
    if sp.get("flex").is_some() {
        report.push(
            format!("{sp_key}.flex"),
            None::<&str>,
            MappingStatus::Dropped,
            "Spectral osc curve not mapped yet",
        );
    }
    Ok(())
}

/// `chans` (1 or 2 equal-length channels) as the bytes of a 32-bit float WAV file.
fn float_wav_bytes(chans: &[Vec<f32>], frames: usize, rate: u32) -> Vec<u8> {
    let n = chans.len().clamp(1, 2) as u16;
    let data_len = frames as u32 * n as u32 * 4;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&3u16.to_le_bytes());
    b.extend_from_slice(&n.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * n as u32 * 4).to_le_bytes());
    b.extend_from_slice(&(n * 4).to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        for ch in chans.iter().take(n as usize) {
            b.extend_from_slice(&ch[i].clamp(-4.0, 4.0).to_le_bytes());
        }
    }
    b
}

#[cfg(test)]
mod filter_type_tests {
    #[test]
    fn zstd_is_decoded_without_the_command_line_tool() {
        let frame: &[u8] = &[
            0x28, 0xb5, 0x2f, 0xfd, 0x04, 0x58, 0x85, 0x00, 0x00, 0x50, 0x73, 0x63, 0x68, 0x61, 0x63, 0x68, 0x74, 0x65,
            0x6c, 0x20, 0x01, 0x00, 0x4d, 0x0a, 0x12, 0xb4, 0x19, 0xa9, 0x7e,
        ];
        assert_eq!(super::decompress_zstd(frame, 64).unwrap(), b"schachtel schachtel schachtel");
        assert!(super::decompress_zstd(&frame[..frame.len() - 6], 64).is_err());
    }

    use super::*;

    #[test]
    fn serum2_eq_band_types_map_to_shelf_peak_pass() {
        for (t, high, want) in [
            ("kLowShelf", false, Some(0.0)),
            ("kPeak", true, Some(1.0)),
            ("kHighPass", false, Some(2.0)),
            ("kLowCut", false, Some(2.0)),
            ("kLowPass", true, Some(2.0)),
            ("kLowPass", false, None),
            ("kHighPass", true, None),
        ] {
            assert_eq!(serum2_eq_band_type(t, high), want, "{t} high={high}");
        }
    }

    #[test]
    fn serum2_reverb_types_map_to_our_models() {
        use MappingStatus::{Approximated as A, Mapped as M};
        for (code, want) in [
            ("kPlate", (1.0, A)),
            ("kHall", (2.0, M)),
            ("kVintage", (3.0, A)),
            ("kNitrous", (4.0, A)),
            ("kBasin", (5.0, A)),
            ("kSomethingNew", (1.0, A)),
        ] {
            assert_eq!(serum2_reverb_type(code), want, "{code}");
        }
    }

    #[test]
    fn serum2_distortion_modes_map_to_mode_and_shape() {
        use MappingStatus::{Approximated as A, Mapped as M};
        for (code, want) in [
            ("kSoftClip", (1.0, 0.0, M)),
            ("kHardClip", (2.0, 0.0, M)),
            ("kDiode1", (3.0, 0.0, M)),
            ("kDiode2", (0.0, 1.0, M)),
            ("kLinFold", (0.0, 2.0, M)),
            ("kSinFold", (4.0, 0.0, M)),
            ("kZeroSquare", (0.0, 3.0, M)),
            ("kAsym", (0.0, 4.0, A)),
            ("kRectify", (0.0, 5.0, M)),
            ("kOverdrive", (0.0, 6.0, A)),
            ("kDownsample", (5.0, 0.0, A)),
            ("kTube", (0.0, 0.0, M)),
            ("kSomethingNew", (0.0, 0.0, A)),
        ] {
            assert_eq!(serum2_dist_mode(code), want, "{code}");
        }
    }

    #[test]
    fn serum2_filter_codes_map_to_the_nearest_type() {
        use MappingStatus::{Approximated as A, Mapped as M};
        let t = serum2_filter_type;
        assert_eq!(t("MgL24"), (0.0, 0.0, M));
        assert_eq!(t("MgL6"), (0.0, 1.0, M));
        assert_eq!(t("MgL12"), (0.0, 2.0, M));
        assert_eq!(t("H12"), (3.0, 0.0, M));
        // High-pass codes must never come out as a low-pass.
        assert_eq!(t("H6"), (3.0, 1.0, M));
        assert_eq!(t("H18"), (3.0, 3.0, M));
        assert_eq!(t("H24"), (4.0, 0.0, M));
        assert_eq!(t("L6"), (1.0, 1.0, M));
        assert_eq!(t("L18"), (1.0, 3.0, M));
        assert_eq!(t("B24"), (5.0, 4.0, M));
        assert_eq!(t("N12"), (6.0, 0.0, M));
        assert_eq!(t("N24"), (6.0, 4.0, M));
        assert_eq!(t("P24"), (7.0, 4.0, M));
        assert_eq!(t("B6"), (5.0, 0.0, A));
        assert_eq!(t("CombN"), (9.0, 0.0, M));
        assert_eq!(t("Phs48"), (11.0, 0.0, A));
        assert_eq!(t("Hxyz"), (0.0, 0.0, A));
        assert_eq!(t("???"), (0.0, 0.0, A));
        assert_eq!(t("LowEQ12"), (14.0, 0.0, A));
        assert_eq!(t("HighEQ6"), (15.0, 0.0, A));
        assert_eq!(t("BandEQ12"), (16.0, 0.0, A));
        assert_eq!(t("LH"), (17.0, 0.0, A));
        assert_eq!(t("NN"), (17.0, 0.0, A));
        assert_eq!(serum2_dual_pair("LH"), Some(0.0));
        assert_eq!(serum2_dual_pair("BN"), Some(8.0));
        assert_eq!(serum2_dual_pair("NN"), Some(11.0));
        assert_eq!(serum2_dual_pair("N12"), None);
    }

    #[test]
    fn arp_clips_import_notes_and_skip_what_is_not_understood() {
        use schachtel_core::Patch;
        let note = |num: i64, start: f64, len: f64, vel: f64| {
            CborValue::Map(vec![
                ("noteNum".into(), CborValue::Int(num)),
                ("timeStamp".into(), CborValue::Float(start)),
                ("length".into(), CborValue::Float(len)),
                ("attributes".into(), CborValue::Array(vec![CborValue::Float(vel)])),
                ("strumType".into(), CborValue::Text("Up".into())),
            ])
        };
        let clip = |region: Option<f64>, notes: Vec<CborValue>| {
            let mut c = vec![("notes".to_string(), CborValue::Array(notes))];
            if let Some(r) = region {
                c.push(("regionEndBeats".into(), CborValue::Float(r)));
            }
            CborValue::Map(vec![("clip".into(), CborValue::Map(c))])
        };
        let root = CborValue::Map(vec![
            (
                "ArpClip0".into(),
                clip(Some(2.0), vec![note(0, 0.0, 0.25, 1.0), note(-26, 0.5, 0.25, 0.5), note(3, 1.0, 0.5, 0.5)]),
            ),
            ("ArpClip1".into(), clip(None, vec![note(1, 0.0, 0.75, 0.25)])),
            ("ArpClip2".into(), CborValue::Map(vec![("clip".into(), CborValue::Map(vec![]))])),
            (
                "Arp0".into(),
                CborValue::Map(vec![(
                    "plainParams".into(),
                    CborValue::Map(vec![
                        ("kParamEnabled".into(), CborValue::Float(1.0)),
                        ("kParamActiveClipID".into(), CborValue::Float(1.0)),
                    ]),
                )]),
            ),
        ]);
        let mut patch = Patch::default();
        let mut report = ImportReport::new(ImportFormat::Serum2, "t");
        import_arp_clips(&root, &mut patch, &mut report);
        let c1 = patch.blobs.note_clip(1).unwrap();
        assert_eq!((c1.len, c1.notes.len()), (2.0, 2), "the -26 row is a strum area, not a note");
        assert_eq!(c1.strums.len(), 1);
        assert_eq!((c1.strums[0].start, c1.strums[0].len, c1.strums[0].dir), (0.5, 0.25, 1));
        assert!(!c1.chord);
        assert_eq!((c1.notes[0].key, c1.notes[0].vel), (0, 127));
        assert_eq!((c1.notes[1].key, c1.notes[1].start, c1.notes[1].vel), (3, 1.0, 64));
        let c2 = patch.blobs.note_clip(2).unwrap();
        assert_eq!(c2.len, 0.75, "no regionEndBeats: the end of the last note");
        assert!(patch.blobs.note_clip(3).is_none());
        assert_eq!(patch.params.get("arp_on"), Some(&1.0));
        assert_eq!(patch.params.get("clip_active"), Some(&2.0));
        assert!(report.items.iter().any(|i| i.source == "ArpClip0"));
    }
}

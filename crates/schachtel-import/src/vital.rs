//! I2 — Clean-room Vital `.vital` JSON preset importer.
//!
//! Translates Vital's JSON settings, modulation matrix, and embedded base64 wavetables into a
//! schachtel [`Patch`] plus a detailed [`ImportReport`]. Unknown or unsupported fields are
//! reported rather than failing the import.

use std::path::Path;

use schachtel_core::{ModCurve, ModRoute, ModSource, ModTarget, Patch, Pid, TableRef};
use schachtel_dsp::wavetable::FRAME_SIZE;
use serde_json::Value;

use crate::wavetable::{resample_frame_to_2048, write_wavetable_wav};
use crate::{ImportError, ImportFormat, ImportReport, MappingStatus};

/// Convert Vital MIDI-note cutoff (`8..136`) to frequency in Hz (`20..20000`).
#[inline]
pub fn vital_cutoff_to_hz(midi: f32) -> f32 {
    (440.0 * 2.0f32.powf((midi - 69.0) / 12.0)).clamp(20.0, 20_000.0)
}

/// Convert Vital 4th-root envelope time (`0..1`) to seconds (`0.001..10.0`).
#[inline]
pub fn vital_env_time_to_s(x: f32) -> f32 {
    let c = x.clamp(0.0, 1.5);
    (c * c * c * c * 4.0).clamp(0.001, 10.0)
}

/// Convert Vital unison detune (`0..10`) to schachtel detune in cents (`0..100`).
#[inline]
pub fn vital_detune_to_cents(detune: f32) -> f32 {
    let n = (detune / 10.0).clamp(0.0, 1.0);
    (n * n * 100.0).clamp(0.0, 100.0)
}

/// Convert Vital portamento time (`-10..4`, `<= -9.5` = off) to glide seconds (`0..2.0`).
#[inline]
pub fn vital_portamento_to_s(v: f32) -> f32 {
    if v <= -9.5 {
        0.0
    } else {
        2.0f32.powf(v).clamp(0.0, 2.0)
    }
}

/// Map Vital filter model + style indices to the nearest schachtel [`FilterType`] index (`0..=11`).
#[inline]
pub fn vital_filter_type(model: i32, style: i32) -> (f32, MappingStatus, &'static str) {
    match model {
        // Analog / Dirty / Ladder -> Ladder LP (0) or SVF LP24 (2) / HP24 (4) / BP12 (5)
        0..=2 => match style {
            0 => (0.0, MappingStatus::Mapped, "Analog/Ladder 12/24 LP -> Ladder LP"),
            1 => (2.0, MappingStatus::Mapped, "Analog/Ladder 24 LP -> SVF LP24"),
            2 => (6.0, MappingStatus::Approximated, "Notch style -> SVF Notch"),
            3 => (5.0, MappingStatus::Approximated, "Bandpass style -> SVF BP12"),
            _ => (0.0, MappingStatus::Approximated, "Filter style -> Ladder LP"),
        },
        // Digital / SVF
        3 => match style {
            0 => (1.0, MappingStatus::Mapped, "Digital LP12 -> SVF LP12"),
            1 => (2.0, MappingStatus::Mapped, "Digital LP24 -> SVF LP24"),
            2 => (6.0, MappingStatus::Mapped, "Digital Notch -> SVF Notch"),
            3 => (5.0, MappingStatus::Mapped, "Digital BP -> SVF BP12"),
            _ => (3.0, MappingStatus::Approximated, "Digital HP -> SVF HP12"),
        },
        // Diode -> Ladder LP
        4 => (0.0, MappingStatus::Approximated, "Diode LP -> Ladder LP"),
        // Formant
        5 => (10.0, MappingStatus::Mapped, "Formant -> Formant"),
        // Comb
        6 => (if style % 2 == 0 { 8.0 } else { 9.0 }, MappingStatus::Mapped, "Comb -> Comb +/-"),
        // Phaser
        7 => (11.0, MappingStatus::Mapped, "Phaser -> Phaser"),
        _ => (0.0, MappingStatus::Approximated, "Unknown filter model -> Ladder LP"),
    }
}

/// Map Vital oscillator phase-distortion type to schachtel `PhaseWarpMode` index (`0..=9`).
#[inline]
pub fn vital_phase_warp_type(kind: i32) -> f32 {
    match kind {
        1 => 1.0, // Sync
        2 => 1.0, // Formant -> Sync approx
        3 => 7.0, // Quantize
        4 => 2.0, // Bend+
        5 => 4.0, // Squeeze -> Bend+/-
        6 => 6.0, // Pulse Width -> PWM
        _ => 0.0, // Off
    }
}

/// Map Vital modulation source name to schachtel [`ModSource`].
pub fn vital_mod_source(name: &str) -> Option<ModSource> {
    match name {
        "env_1" => Some(ModSource::Env1),
        "env_2" => Some(ModSource::Env2),
        "env_3" => Some(ModSource::Env3),
        "env_4" => Some(ModSource::Env4),
        "env_5" => Some(ModSource::Env5),
        "env_6" => Some(ModSource::Env6),
        "lfo_1" => Some(ModSource::Lfo1),
        "lfo_2" => Some(ModSource::Lfo2),
        "lfo_3" => Some(ModSource::Lfo3),
        "lfo_4" => Some(ModSource::Lfo4),
        "lfo_5" => Some(ModSource::Lfo5),
        "lfo_6" => Some(ModSource::Lfo6),
        "lfo_7" => Some(ModSource::Lfo7),
        "lfo_8" => Some(ModSource::Lfo8),
        "macro_control_1" => Some(ModSource::Macro1),
        "macro_control_2" => Some(ModSource::Macro2),
        "macro_control_3" => Some(ModSource::Macro3),
        "macro_control_4" => Some(ModSource::Macro4),
        "velocity" => Some(ModSource::Velocity),
        "note" => Some(ModSource::Keytrack),
        "random" | "random_1" => Some(ModSource::Random),
        "mod_wheel" => Some(ModSource::ModWheel),
        "pitch_wheel" => Some(ModSource::PitchBend),
        "aftertouch" => Some(ModSource::Aftertouch),
        "slide" => Some(ModSource::Slide),
        "lift" => Some(ModSource::Lift),
        _ => None,
    }
}

/// Map Vital modulation destination name to schachtel [`ModTarget`].
pub fn vital_mod_target(name: &str) -> Option<ModTarget> {
    match name {
        "osc_1_wave_frame" => Some(ModTarget::Osc1Pos),
        "osc_1_level" => Some(ModTarget::Osc1Level),
        "osc_1_pan" => Some(ModTarget::Osc1Pan),
        "osc_1_transpose" | "osc_1_tune" => Some(ModTarget::Osc1Pitch),
        "osc_1_unison_detune" => Some(ModTarget::Osc1Detune),
        "osc_1_distortion_amount" => Some(ModTarget::Osc1Warp1Amt),
        "osc_1_spectral_morph_amount" => Some(ModTarget::Osc1WtWarpAmt),
        "osc_2_wave_frame" => Some(ModTarget::Osc2Pos),
        "osc_2_level" => Some(ModTarget::Osc2Level),
        "osc_2_pan" => Some(ModTarget::Osc2Pan),
        "osc_2_transpose" | "osc_2_tune" => Some(ModTarget::Osc2Pitch),
        "osc_2_unison_detune" => Some(ModTarget::Osc2Detune),
        "osc_2_distortion_amount" => Some(ModTarget::Osc2Warp1Amt),
        "osc_2_spectral_morph_amount" => Some(ModTarget::Osc2WtWarpAmt),
        "osc_3_wave_frame" => Some(ModTarget::Osc3Pos),
        "osc_3_level" => Some(ModTarget::Osc3Level),
        "osc_3_pan" => Some(ModTarget::Osc3Pan),
        "osc_3_transpose" | "osc_3_tune" => Some(ModTarget::Osc3Pitch),
        "osc_3_unison_detune" => Some(ModTarget::Osc3Detune),
        "osc_3_distortion_amount" => Some(ModTarget::Osc3Warp1Amt),
        "osc_3_spectral_morph_amount" => Some(ModTarget::Osc3WtWarpAmt),
        "filter_1_cutoff" => Some(ModTarget::Flt1Cutoff),
        "filter_1_resonance" => Some(ModTarget::Flt1Res),
        "filter_1_drive" => Some(ModTarget::Flt1Drive),
        "filter_1_mix" => Some(ModTarget::Flt1Mix),
        "filter_2_cutoff" => Some(ModTarget::Flt2Cutoff),
        "filter_2_resonance" => Some(ModTarget::Flt2Res),
        "filter_2_drive" => Some(ModTarget::Flt2Drive),
        "filter_2_mix" => Some(ModTarget::Flt2Mix),
        "volume" => Some(ModTarget::AmpLevel),
        "lfo_1_frequency" => Some(ModTarget::Lfo1Rate),
        "lfo_2_frequency" => Some(ModTarget::Lfo2Rate),
        "lfo_3_frequency" => Some(ModTarget::Lfo3Rate),
        "lfo_4_frequency" => Some(ModTarget::Lfo4Rate),
        "distortion_drive" => Some(ModTarget::FxDistDrive),
        "distortion_mix" => Some(ModTarget::FxDistMix),
        "compressor_mix" => Some(ModTarget::FxMbMix),
        "chorus_dry_wet" => Some(ModTarget::FxChrMix),
        "flanger_dry_wet" => Some(ModTarget::FxFlgMix),
        "phaser_dry_wet" => Some(ModTarget::FxPhsMix),
        "delay_feedback" => Some(ModTarget::FxDlyFb),
        "delay_dry_wet" => Some(ModTarget::FxDlyMix),
        "reverb_decay_time" => Some(ModTarget::FxRevDecay),
        "reverb_dry_wet" => Some(ModTarget::FxRevMix),
        _ => None,
    }
}

/// Import a Vital `.vital` JSON preset from raw UTF-8 bytes.
pub fn import_vital(
    bytes: &[u8],
    file_name: &str,
    export_dir: Option<&Path>,
) -> Result<(Patch, ImportReport), ImportError> {
    let root: Value = serde_json::from_slice(bytes).map_err(|e| ImportError::InvalidJson(e.to_string()))?;
    let Some(obj) = root.as_object() else {
        return Err(ImportError::InvalidJson("top-level JSON must be an object".into()));
    };
    let Some(settings) = obj.get("settings").and_then(Value::as_object) else {
        return Err(ImportError::InvalidJson("missing 'settings' object in .vital file".into()));
    };

    let mut patch = Patch::default();
    let fallback_name = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("Vital Import");
    let preset_name = obj.get("preset_name").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(fallback_name);
    patch.meta.name = preset_name.to_string();
    patch.meta.author = obj.get("author").and_then(Value::as_str).unwrap_or("").to_string();
    let orig_comment = obj.get("comments").and_then(Value::as_str).unwrap_or("");
    patch.meta.comment = if orig_comment.is_empty() {
        format!("Imported from Vital preset '{file_name}'.")
    } else {
        format!("{orig_comment} (Imported from '{file_name}')")
    };

    let mut report = ImportReport::new(ImportFormat::Vital, preset_name);
    let get = |k: &str| settings.get(k).and_then(Value::as_f64).map(|v| v as f32);

    let mut set_p = |src: &str, pid: Pid, val: f32, status: MappingStatus, note: &str| {
        let clamped = pid.spec().sanitize(val);
        patch.params.insert(pid.spec().id.to_string(), clamped);
        report.push(src, Some(pid.spec().id), status, note);
    };

    // --- Oscillators 1..=3 ---
    let osc_map = [
        (
            "1",
            Pid::Osc1On,
            Pid::Osc1Level,
            Pid::Osc1Pan,
            Pid::Osc1Oct,
            Pid::Osc1Semi,
            Pid::Osc1Fine,
            Pid::Osc1Pos,
            Pid::Osc1Unison,
            Pid::Osc1Detune,
            Pid::Osc1Width,
            Pid::Osc1UniPhase,
            Pid::Osc1Warp1Mode,
            Pid::Osc1Warp1Amt,
            Pid::Osc1Flt,
        ),
        (
            "2",
            Pid::Osc2On,
            Pid::Osc2Level,
            Pid::Osc2Pan,
            Pid::Osc2Oct,
            Pid::Osc2Semi,
            Pid::Osc2Fine,
            Pid::Osc2Pos,
            Pid::Osc2Unison,
            Pid::Osc2Detune,
            Pid::Osc2Width,
            Pid::Osc2UniPhase,
            Pid::Osc2Warp1Mode,
            Pid::Osc2Warp1Amt,
            Pid::Osc2Flt,
        ),
        (
            "3",
            Pid::Osc3On,
            Pid::Osc3Level,
            Pid::Osc3Pan,
            Pid::Osc3Oct,
            Pid::Osc3Semi,
            Pid::Osc3Fine,
            Pid::Osc3Pos,
            Pid::Osc3Unison,
            Pid::Osc3Detune,
            Pid::Osc3Width,
            Pid::Osc3UniPhase,
            Pid::Osc3Warp1Mode,
            Pid::Osc3Warp1Amt,
            Pid::Osc3Flt,
        ),
    ];

    for (n, p_on, p_lvl, p_pan, p_oct, p_semi, p_fine, p_pos, p_uni, p_det, p_wid, p_phs, p_wm, p_wa, p_flt) in osc_map
    {
        if let Some(v) = get(&format!("osc_{n}_on")) {
            set_p(&format!("osc_{n}_on"), p_on, if v >= 0.5 { 1.0 } else { 0.0 }, MappingStatus::Mapped, "on/off");
        }
        if let Some(v) = get(&format!("osc_{n}_level")) {
            set_p(&format!("osc_{n}_level"), p_lvl, v, MappingStatus::Mapped, "level");
        }
        if let Some(v) = get(&format!("osc_{n}_pan")) {
            set_p(&format!("osc_{n}_pan"), p_pan, v, MappingStatus::Mapped, "pan");
        }
        if let Some(v) = get(&format!("osc_{n}_transpose")) {
            let total = v.round() as i32;
            let oct = (total / 12).clamp(-3, 3) as f32;
            let semi = (total - oct as i32 * 12).clamp(-12, 12) as f32;
            set_p(&format!("osc_{n}_transpose"), p_oct, oct, MappingStatus::Mapped, "transpose -> oct");
            set_p(&format!("osc_{n}_transpose"), p_semi, semi, MappingStatus::Mapped, "transpose -> semi");
        }
        if let Some(v) = get(&format!("osc_{n}_tune")) {
            set_p(&format!("osc_{n}_tune"), p_fine, v * 100.0, MappingStatus::Mapped, "tune -> cents");
        }
        if let Some(v) = get(&format!("osc_{n}_wave_frame")) {
            set_p(&format!("osc_{n}_wave_frame"), p_pos, v / 256.0, MappingStatus::Mapped, "wave_frame / 256");
        }
        if let Some(v) = get(&format!("osc_{n}_unison_voices")) {
            set_p(&format!("osc_{n}_unison_voices"), p_uni, v.clamp(1.0, 16.0), MappingStatus::Mapped, "unison");
        }
        if let Some(v) = get(&format!("osc_{n}_unison_detune")) {
            set_p(
                &format!("osc_{n}_unison_detune"),
                p_det,
                vital_detune_to_cents(v),
                MappingStatus::Approximated,
                "power-curve detune -> cents",
            );
        }
        if let Some(v) = get(&format!("osc_{n}_stereo_spread")) {
            set_p(&format!("osc_{n}_stereo_spread"), p_wid, v, MappingStatus::Mapped, "stereo spread -> width");
        }
        if let Some(v) = get(&format!("osc_{n}_phase_random")) {
            set_p(&format!("osc_{n}_phase_random"), p_phs, v, MappingStatus::Mapped, "phase_random -> uni_phase");
        }
        if let Some(v) = get(&format!("osc_{n}_distortion_type")) {
            let wm = vital_phase_warp_type(v as i32);
            set_p(
                &format!("osc_{n}_distortion_type"),
                p_wm,
                wm,
                MappingStatus::Approximated,
                "phase distortion -> warp1",
            );
        }
        if let Some(v) = get(&format!("osc_{n}_distortion_amount")) {
            let amt = ((v - 0.5).abs() * 2.0).clamp(0.0, 1.0);
            set_p(
                &format!("osc_{n}_distortion_amount"),
                p_wa,
                amt,
                MappingStatus::Approximated,
                "distortion amt -> warp1",
            );
        }
        if let Some(v) = get(&format!("osc_{n}_destination")) {
            let dest = match v as i32 {
                0 => 0.0, // Filter 1
                1 => 1.0, // Filter 2
                2 => 2.0, // Dual
                _ => 3.0, // Direct
            };
            set_p(&format!("osc_{n}_destination"), p_flt, dest, MappingStatus::Mapped, "filter destination");
        }
    }

    // --- Filters 1 & 2 ---
    for (n, p_on, p_type, p_cut, p_res, p_drv, p_key, p_mix) in [
        ("1", Pid::Flt1On, Pid::Flt1Type, Pid::Flt1Cutoff, Pid::Flt1Res, Pid::Flt1Drive, Pid::Flt1Keytrk, Pid::Flt1Mix),
        ("2", Pid::Flt2On, Pid::Flt2Type, Pid::Flt2Cutoff, Pid::Flt2Res, Pid::Flt2Drive, Pid::Flt2Keytrk, Pid::Flt2Mix),
    ] {
        if let Some(v) = get(&format!("filter_{n}_on")) {
            set_p(
                &format!("filter_{n}_on"),
                p_on,
                if v >= 0.5 { 1.0 } else { 0.0 },
                MappingStatus::Mapped,
                "filter on",
            );
        }
        if let Some(m) = get(&format!("filter_{n}_model")) {
            let st = get(&format!("filter_{n}_style")).unwrap_or(0.0) as i32;
            let (ft, status, note) = vital_filter_type(m as i32, st);
            set_p(&format!("filter_{n}_model"), p_type, ft, status, note);
        }
        if let Some(v) = get(&format!("filter_{n}_cutoff")) {
            set_p(
                &format!("filter_{n}_cutoff"),
                p_cut,
                vital_cutoff_to_hz(v),
                MappingStatus::Mapped,
                "MIDI cutoff -> Hz",
            );
        }
        if let Some(v) = get(&format!("filter_{n}_resonance")) {
            set_p(&format!("filter_{n}_resonance"), p_res, v, MappingStatus::Mapped, "resonance");
        }
        if let Some(v) = get(&format!("filter_{n}_drive")) {
            set_p(&format!("filter_{n}_drive"), p_drv, v, MappingStatus::Mapped, "drive dB");
        }
        if let Some(v) = get(&format!("filter_{n}_keytrack")) {
            set_p(&format!("filter_{n}_keytrack"), p_key, v.clamp(0.0, 1.0), MappingStatus::Mapped, "keytrack");
        }
        if let Some(v) = get(&format!("filter_{n}_mix")) {
            set_p(&format!("filter_{n}_mix"), p_mix, v, MappingStatus::Mapped, "mix");
        }
    }

    // --- Envelopes 1..=6 ---
    for (n, p_a, p_d, p_s, p_r) in [
        ("1", Pid::AmpAttack, Pid::AmpDecay, Pid::AmpSustain, Pid::AmpRelease),
        ("2", Pid::Env2Attack, Pid::Env2Decay, Pid::Env2Sustain, Pid::Env2Release),
        ("3", Pid::Env3Attack, Pid::Env3Decay, Pid::Env3Sustain, Pid::Env3Release),
        ("4", Pid::Env4Attack, Pid::Env4Decay, Pid::Env4Sustain, Pid::Env4Release),
        ("5", Pid::Env5Attack, Pid::Env5Decay, Pid::Env5Sustain, Pid::Env5Release),
        ("6", Pid::Env6Attack, Pid::Env6Decay, Pid::Env6Sustain, Pid::Env6Release),
    ] {
        if let Some(v) = get(&format!("env_{n}_attack")) {
            set_p(&format!("env_{n}_attack"), p_a, vital_env_time_to_s(v), MappingStatus::Mapped, "4th-power env time");
        }
        if let Some(v) = get(&format!("env_{n}_decay")) {
            set_p(&format!("env_{n}_decay"), p_d, vital_env_time_to_s(v), MappingStatus::Mapped, "4th-power env time");
        }
        if let Some(v) = get(&format!("env_{n}_sustain")) {
            set_p(&format!("env_{n}_sustain"), p_s, v, MappingStatus::Mapped, "sustain");
        }
        if let Some(v) = get(&format!("env_{n}_release")) {
            set_p(
                &format!("env_{n}_release"),
                p_r,
                vital_env_time_to_s(v),
                MappingStatus::Mapped,
                "4th-power env time",
            );
        }
    }

    // --- Macros 1..=4 ---
    for (n, pid) in [("1", Pid::Macro1), ("2", Pid::Macro2), ("3", Pid::Macro3), ("4", Pid::Macro4)] {
        if let Some(v) = get(&format!("macro_control_{n}")) {
            set_p(&format!("macro_control_{n}"), pid, v, MappingStatus::Mapped, "macro");
        }
    }

    // --- Voicing & Portamento ---
    if let Some(poly) = get("polyphony") {
        let lim = poly.round().clamp(1.0, 16.0);
        set_p("polyphony", Pid::VoiceLimit, lim, MappingStatus::Mapped, "voice_limit");
        if lim <= 1.0 {
            let leg = get("legato").unwrap_or(0.0) >= 0.5;
            set_p("legato", Pid::VoiceMode, if leg { 2.0 } else { 1.0 }, MappingStatus::Mapped, "mono/legato");
        }
    }
    if let Some(pt) = get("portamento_time") {
        set_p("portamento_time", Pid::GlideTime, vital_portamento_to_s(pt), MappingStatus::Approximated, "glide time");
    }

    // --- FX Rack ---
    if let Some(v) = get("distortion_on") {
        set_p("distortion_on", Pid::FxDistOn, if v >= 0.5 { 1.0 } else { 0.0 }, MappingStatus::Mapped, "FX dist on");
    }
    if let Some(v) = get("distortion_drive") {
        set_p("distortion_drive", Pid::FxDistDrive, v.clamp(0.0, 36.0), MappingStatus::Mapped, "FX dist drive");
    }
    if let Some(v) = get("distortion_mix") {
        set_p("distortion_mix", Pid::FxDistMix, v, MappingStatus::Mapped, "FX dist mix");
    }
    if let Some(v) = get("compressor_on") {
        set_p("compressor_on", Pid::FxMbOn, if v >= 0.5 { 1.0 } else { 0.0 }, MappingStatus::Mapped, "FX multiband on");
    }
    if let Some(v) = get("compressor_mix") {
        set_p("compressor_mix", Pid::FxMbMix, v, MappingStatus::Mapped, "FX multiband mix");
    }
    if let Some(v) = get("chorus_on") {
        set_p("chorus_on", Pid::FxChrOn, if v >= 0.5 { 1.0 } else { 0.0 }, MappingStatus::Mapped, "FX chorus on");
    }
    if let Some(v) = get("chorus_dry_wet") {
        set_p("chorus_dry_wet", Pid::FxChrMix, v, MappingStatus::Mapped, "FX chorus mix");
    }
    if let Some(v) = get("delay_on") {
        set_p("delay_on", Pid::FxDlyOn, if v >= 0.5 { 1.0 } else { 0.0 }, MappingStatus::Mapped, "FX delay on");
    }
    if let Some(v) = get("delay_feedback") {
        set_p("delay_feedback", Pid::FxDlyFb, v, MappingStatus::Mapped, "FX delay feedback");
    }
    if let Some(v) = get("delay_dry_wet") {
        set_p("delay_dry_wet", Pid::FxDlyMix, v, MappingStatus::Mapped, "FX delay mix");
    }
    if let Some(v) = get("reverb_on") {
        set_p("reverb_on", Pid::FxRevOn, if v >= 0.5 { 1.0 } else { 0.0 }, MappingStatus::Mapped, "FX reverb on");
    }
    if let Some(v) = get("reverb_decay_time") {
        set_p("reverb_decay_time", Pid::FxRevDecay, v, MappingStatus::Mapped, "FX reverb decay");
    }
    if let Some(v) = get("reverb_dry_wet") {
        set_p("reverb_dry_wet", Pid::FxRevMix, v, MappingStatus::Mapped, "FX reverb mix");
    }

    // --- Modulation Matrix ---
    if let Some(mods) = settings.get("modulations").and_then(Value::as_array) {
        for (i, m) in mods.iter().enumerate() {
            let src_name = m.get("source").and_then(Value::as_str).unwrap_or("");
            let dst_name = m.get("destination").and_then(Value::as_str).unwrap_or("");
            if src_name.is_empty() || dst_name.is_empty() {
                continue;
            }
            let slot = i + 1;
            let amount = get(&format!("modulation_{slot}_amount")).unwrap_or(0.0);
            let bipolar = get(&format!("modulation_{slot}_bipolar")).unwrap_or(0.0) >= 0.5;
            let muted = get(&format!("modulation_{slot}_bypass")).unwrap_or(0.0) >= 0.5;

            match (vital_mod_source(src_name), vital_mod_target(dst_name)) {
                (Some(src), Some(dst)) => {
                    patch.blobs.mod_routes.push(ModRoute {
                        src,
                        aux: ModSource::None,
                        dst,
                        amount: amount.clamp(-1.0, 1.0),
                        curve: ModCurve::Linear,
                        bipolar,
                        muted,
                        ..ModRoute::default()
                    });
                    report.push(
                        format!("mod:{src_name}->{dst_name}"),
                        Some(format!("{src:?}->{dst:?}")),
                        MappingStatus::Mapped,
                        "modulation route",
                    );
                }
                _ => {
                    report.push(
                        format!("mod:{src_name}->{dst_name}"),
                        None::<&str>,
                        MappingStatus::Dropped,
                        "unmapped modulation source or destination",
                    );
                }
            }
        }
    }

    // --- Embedded Wavetables ---
    if let Some(wts) = settings.get("wavetables").and_then(Value::as_array) {
        for (slot, wt) in wts.iter().take(3).enumerate() {
            let frames = extract_vital_wavetable_frames(wt);
            if frames.is_empty() {
                continue;
            }
            if let Some(dir) = export_dir {
                std::fs::create_dir_all(dir).map_err(|e| ImportError::Io(e.to_string()))?;
                let out_path = dir.join(format!("osc{}_wavetable.wav", slot + 1));
                write_wavetable_wav(&out_path, &frames)?;
                patch.blobs.wavetables[slot] = TableRef::File { path: out_path };
            }
            report.push(
                format!("wavetables[{slot}]"),
                Some(format!("osc{}_wavetable", slot + 1)),
                MappingStatus::Mapped,
                format!("decoded {} embedded wavetable frame(s)", frames.len()),
            );
        }
    }

    Ok((patch, report))
}

fn extract_vital_wavetable_frames(wt: &Value) -> Vec<[f32; FRAME_SIZE]> {
    let mut frames = Vec::new();
    let Some(groups) = wt.get("groups").and_then(Value::as_array) else { return frames };
    for g in groups {
        let Some(comps) = g.get("components").and_then(Value::as_array) else { continue };
        for c in comps {
            let Some(kfs) = c.get("keyframes").and_then(Value::as_array) else { continue };
            for kf in kfs {
                if let Some(b64) = kf.get("wave_data").and_then(Value::as_str) {
                    if let Some(raw) = decode_base64(b64) {
                        if raw.len() >= 32 {
                            let samples: Vec<f32> = raw
                                .chunks_exact(2)
                                .map(|ch| i16::from_le_bytes([ch[0], ch[1]]) as f32 / 32768.0)
                                .collect();
                            frames.push(resample_frame_to_2048(&samples));
                            if frames.len() >= 256 {
                                return frames;
                            }
                        }
                    }
                }
            }
        }
    }
    frames
}

/// Minimal, panic-free RFC 4648 base64 decoder for embedded wavetable PCM payloads.
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

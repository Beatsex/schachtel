//! I1 + I2 import tests (CLAUDE.md "4h"): unit conversions, synthetic WAVs with/without `clm `,
//! odd frame sizes, synthetic `.vital` roundtrip through `Synth`, and malformed/truncated fuzzing.

use std::io::Cursor;

use schachtel_core::{ModSource, ModTarget, Pid, Synth};
use schachtel_dsp::rng::XorShift32;
use schachtel_import::vital::{
    vital_cutoff_to_hz, vital_detune_to_cents, vital_env_time_to_s, vital_filter_type, vital_mod_source,
    vital_mod_target, vital_portamento_to_s,
};
use schachtel_import::{import, import_with_dir, read_wavetable_wav, ImportFormat, MappingStatus};

fn make_wav_bytes(samples: &[f32], bits: u16, float: bool, clm_frame: Option<usize>) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::<u8>::new());
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 44_100,
        bits_per_sample: bits,
        sample_format: if float { hound::SampleFormat::Float } else { hound::SampleFormat::Int },
    };
    {
        let mut w = hound::WavWriter::new(&mut cursor, spec).unwrap();
        if float {
            for &s in samples {
                w.write_sample(s).unwrap();
            }
        } else {
            let max_i = ((1i64 << (bits - 1)) - 1) as f32;
            for &s in samples {
                w.write_sample((s.clamp(-1.0, 1.0) * max_i) as i32).unwrap();
            }
        }
        w.finalize().unwrap();
    }
    let mut bytes = cursor.into_inner();
    if let Some(frame_len) = clm_frame {
        let payload = format!("<!>{frame_len} 00000000 wavetable").into_bytes();
        bytes.extend_from_slice(b"clm ");
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&payload);
        if payload.len() % 2 == 1 {
            bytes.push(0);
        }
        let riff_size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    }
    bytes
}

#[test]
fn vital_unit_conversions_and_maps() {
    assert!((vital_cutoff_to_hz(69.0) - 440.0).abs() < 1e-3);
    assert!((vital_cutoff_to_hz(81.0) - 880.0).abs() < 1e-2);
    assert!((vital_env_time_to_s(0.5) - 0.25).abs() < 1e-4);
    assert!((vital_env_time_to_s(1.0) - 4.0).abs() < 1e-4);
    assert!((vital_detune_to_cents(5.0) - 25.0).abs() < 1e-3);
    assert_eq!(vital_portamento_to_s(-10.0), 0.0);
    assert!((vital_portamento_to_s(0.0) - 1.0).abs() < 1e-4);
    assert_eq!(vital_filter_type(5, 0).0, 10.0); // Formant
    assert_eq!(vital_mod_source("lfo_1"), Some(ModSource::Lfo1));
    assert_eq!(vital_mod_source("env_4"), Some(ModSource::Env4));
    assert_eq!(vital_mod_source("env_6"), Some(ModSource::Env6));
    assert_eq!(vital_mod_target("filter_1_cutoff"), Some(ModTarget::Flt1Cutoff));
}

#[test]
fn wavetable_wav_reads_all_bit_depths_and_clm_odd_frame_sizes() {
    // 2 frames of 600 samples each (odd non-power-of-two frame size) with Serum `clm ` chunk.
    let mut src = Vec::with_capacity(1200);
    for i in 0..600 {
        src.push((i as f32 / 600.0 * std::f32::consts::TAU).sin());
    }
    for i in 0..600 {
        src.push(2.0 * (i as f32 / 600.0) - 1.0);
    }

    for &(bits, float) in &[(8, false), (16, false), (24, false), (32, false), (32, true)] {
        let bytes = make_wav_bytes(&src, bits, float, Some(600));
        let wt = read_wavetable_wav(&bytes, None).unwrap();
        assert!(wt.had_clm_chunk);
        assert_eq!(wt.source_frame_size, 600);
        assert_eq!(wt.frames.len(), 2);
        // Frame 0 is a sine wave: value at 1/4 cycle (sample 512 of 2048) should be near +1.0.
        assert!(wt.frames[0][512] > 0.95, "bits={bits} float={float} sin(pi/2)={}", wt.frames[0][512]);
        assert!(wt.build_wavetable().is_ok());
    }

    // Plain WAV without `clm ` chunk defaults to 2048-sample frames.
    let plain_src: Vec<f32> = (0..4096).map(|i| (i as f32 / 2048.0 * std::f32::consts::TAU).sin()).collect();
    let plain_bytes = make_wav_bytes(&plain_src, 16, false, None);
    let wt = read_wavetable_wav(&plain_bytes, None).unwrap();
    assert!(!wt.had_clm_chunk);
    assert_eq!(wt.source_frame_size, 2048);
    assert_eq!(wt.frames.len(), 2);
}

#[test]
fn synthetic_vital_preset_imports_and_renders_cleanly_in_synth() {
    // Build a tiny synthetic base64-encoded 64-sample sine wave_data payload.
    let mut pcm = Vec::with_capacity(128);
    for i in 0..64 {
        let s = ((i as f32 / 64.0 * std::f32::consts::TAU).sin() * 30_000.0) as i16;
        pcm.extend_from_slice(&s.to_le_bytes());
    }
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::new();
    for chunk in pcm.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        b64.push(B64[((n >> 18) & 63) as usize] as char);
        b64.push(B64[((n >> 12) & 63) as usize] as char);
        b64.push(if chunk.len() > 1 { B64[((n >> 6) & 63) as usize] as char } else { '=' });
        b64.push(if chunk.len() > 2 { B64[(n & 63) as usize] as char } else { '=' });
    }

    let vital_json = format!(
        r#"{{
  "preset_name": "Synthetic Vital Lead",
  "author": "test",
  "comments": "Synthetic fixture",
  "settings": {{
    "osc_1_on": 1.0,
    "osc_1_level": 0.75,
    "osc_1_transpose": 12.0,
    "osc_1_wave_frame": 128.0,
    "osc_1_unison_voices": 4.0,
    "osc_1_unison_detune": 4.0,
    "osc_1_distortion_type": 1.0,
    "osc_1_distortion_amount": 0.75,
    "filter_1_on": 1.0,
    "filter_1_model": 0.0,
    "filter_1_cutoff": 81.0,
    "filter_1_resonance": 0.35,
    "env_1_attack": 0.15,
    "env_1_sustain": 0.85,
    "env_5_attack": 0.5,
    "polyphony": 1.0,
    "legato": 1.0,
    "portamento_time": -3.0,
    "reverb_on": 1.0,
    "reverb_dry_wet": 0.3,
    "modulation_1_amount": 0.5,
    "modulation_1_bipolar": 1.0,
    "modulations": [
      {{ "source": "lfo_1", "destination": "filter_1_cutoff" }},
      {{ "source": "unknown_mod", "destination": "unknown_dst" }}
    ],
    "wavetables": [
      {{
        "name": "SynSine",
        "groups": [{{ "components": [{{ "keyframes": [{{ "wave_data": "{b64}" }}] }}] }}]
      }}
    ]
  }}
}}"#
    );

    let export_dir = std::env::temp_dir().join(format!("schachtel-vital-import-{}", std::process::id()));
    let (patch, report) = import_with_dir(vital_json.as_bytes(), "test_lead.vital", Some(&export_dir)).unwrap();
    assert_eq!(report.format, ImportFormat::Vital);
    assert_eq!(patch.meta.name, "Synthetic Vital Lead");
    assert!(report.mapped >= 15);
    assert_eq!(report.dropped, 1, "unknown mod route should be reported as dropped");
    assert_eq!(patch.blobs.mod_routes.len(), 1);
    assert_eq!(patch.blobs.mod_routes[0].src, ModSource::Lfo1);
    assert_eq!(patch.blobs.mod_routes[0].dst, ModTarget::Flt1Cutoff);
    assert!(matches!(patch.blobs.wavetables[0], schachtel_core::TableRef::File { .. }));
    assert!(report.items.iter().any(|i| i.status == MappingStatus::Dropped));

    // Apply imported patch to real Synth and verify it renders clean, finite, audible audio.
    let mut synth = Synth::new();
    synth.apply_patch_params(&patch);
    synth.prepare(48_000.0, 128);
    assert!((synth.param(Pid::Flt1Cutoff) - 880.0).abs() < 1.0);
    assert!((synth.param(Pid::Env5Attack) - 0.25).abs() < 1e-4, "Vital env 5 maps to Env 5");
    synth.queue_midi(0, [0x90, 60, 110]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    for _ in 0..24 {
        synth.process(&mut l, &mut r);
        for &x in l.iter().chain(r.iter()) {
            assert!(x.is_finite());
            peak = peak.max(x.abs());
        }
    }
    assert!(peak > 0.01 && peak < 2.0, "imported Vital patch peak={peak}");
    let _ = std::fs::remove_dir_all(&export_dir);
}

#[test]
fn malformed_and_truncated_inputs_return_error_never_panic() {
    let mut rng = XorShift32::new(0xF022_1234);
    for len in [0usize, 1, 4, 12, 43, 44, 64, 128, 512] {
        let mut junk = vec![0u8; len];
        for b in &mut junk {
            *b = (rng.next_u32() & 0xFF) as u8;
        }
        let _ = read_wavetable_wav(&junk, None);
        let _ = import(&junk, "fuzz.wav");
        let _ = import(&junk, "fuzz.vital");
        assert!(import(&junk, "fuzz.unknown").is_err());
    }
    // Truncated valid WAV header
    let valid = make_wav_bytes(&[0.0; 256], 16, false, Some(256));
    assert!(read_wavetable_wav(&valid[..40], None).is_err());
    // Truncated JSON
    assert!(import(b"{\"settings\": {\"osc_1_on\":", "trunc.vital").is_err());
    // Truncated / malformed Serum 2 container
    assert!(import(b"XferJson\0\x05\0\0\0\0\0\0\0{}", "trunc.SerumPreset").is_err());
    assert!(import(b"NotXferJson", "bad.SerumPreset").is_err());
}

#[test]
fn synthetic_serum2_preset_imports_and_renders_cleanly_in_synth() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    use schachtel_import::cbor::{self, CborValue};
    use schachtel_import::serum2::md5_hex;

    // Verify RFC 1321 MD5 against standard test vector.
    assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
    assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");

    // Build a synthetic 2048-sample embedded float32 sine wavetable.
    let wt_samples: Vec<CborValue> =
        (0..2048).map(|i| CborValue::Float((i as f64 / 2048.0 * std::f64::consts::TAU).sin())).collect();

    let payload = CborValue::Map(vec![
        (
            "Oscillator0".into(),
            CborValue::Map(vec![
                (
                    "plainParams".into(),
                    CborValue::Map(vec![
                        ("kParamEnable".into(), CborValue::Float(1.0)),
                        ("kParamVolume".into(), CborValue::Float(0.72)),
                        ("kParamUnison".into(), CborValue::Int(4)),
                        ("kParamDetune".into(), CborValue::Float(0.22)),
                        ("kParamUnisonStack".into(), CborValue::Text("kOctave1".into())),
                        ("kParamDetuneMode".into(), CborValue::Text("kDetuneRandom".into())),
                        ("kParamPhaseMemory".into(), CborValue::Text("kPerVoice".into())),
                    ]),
                ),
                (
                    "WTOsc0".into(),
                    CborValue::Map(vec![
                        (
                            "plainParams".into(),
                            CborValue::Map(vec![
                                ("kParamTablePos".into(), CborValue::Float(64.0)),
                                ("kParamWarpMenu".into(), CborValue::Text("kPWM".into())),
                                ("kParamWarp".into(), CborValue::Float(0.35)),
                                ("kParamWarpMenu2".into(), CborValue::Text("kRM_SUB".into())),
                                ("kParamWarp2".into(), CborValue::Float(0.6)),
                            ]),
                        ),
                        ("embeddedWTData".into(), CborValue::Array(wt_samples)),
                    ]),
                ),
            ]),
        ),
        (
            "VoiceFilter0".into(),
            CborValue::Map(vec![(
                "plainParams".into(),
                CborValue::Map(vec![
                    ("kParamEnable".into(), CborValue::Float(1.0)),
                    ("kParamType".into(), CborValue::Text("MgL12".into())),
                    ("kParamFreq".into(), CborValue::Float(1800.0)),
                    ("kParamReso".into(), CborValue::Float(0.35)),
                ]),
            )]),
        ),
        (
            "LFO0".into(),
            CborValue::Map(vec![(
                "plainParams".into(),
                CborValue::Map(vec![
                    ("kParamType".into(), CborValue::Text("Lorenz".into())),
                    ("kParamMode".into(), CborValue::Text("Free".into())),
                    ("kParamRate".into(), CborValue::Float(1.8)),
                ]),
            )]),
        ),
        (
            "LFO1".into(),
            CborValue::Map(vec![
                (
                    "plainParams".into(),
                    CborValue::Map(vec![
                        ("kParamMode".into(), CborValue::Text("Envelope".into())),
                        ("kParamRate".into(), CborValue::Text("1/4".into())),
                        ("kParamBeatSync".into(), CborValue::Float(1.0)),
                    ]),
                ),
                (
                    "points".into(),
                    CborValue::Array(vec![
                        CborValue::Map(vec![
                            ("x".into(), CborValue::Float(0.0)),
                            ("y".into(), CborValue::Float(1.0)),
                            ("curve".into(), CborValue::Float(-0.4)),
                        ]),
                        CborValue::Map(vec![
                            ("x".into(), CborValue::Float(0.3)),
                            ("y".into(), CborValue::Float(0.25)),
                            ("curve".into(), CborValue::Float(0.0)),
                        ]),
                        CborValue::Map(vec![("x".into(), CborValue::Float(1.0)), ("y".into(), CborValue::Float(0.0))]),
                    ]),
                ),
            ]),
        ),
        (
            "LFO8".into(),
            CborValue::Map(vec![(
                "plainParams".into(),
                CborValue::Map(vec![("kParamRate".into(), CborValue::Float(2.0))]),
            )]),
        ),
        (
            "Macro0".into(),
            CborValue::Map(vec![(
                "plainParams".into(),
                CborValue::Map(vec![("kParamValue".into(), CborValue::Float(65.0))]),
            )]),
        ),
        (
            "ModSlot0".into(),
            CborValue::Map(vec![
                ("source".into(), CborValue::Array(vec![CborValue::Int(6), CborValue::Int(25)])),
                ("destModuleTypeString".into(), CborValue::Text("VoiceFilter".into())),
                ("destModuleID".into(), CborValue::Int(0)),
                ("destModuleParamName".into(), CborValue::Text("kParamFreq".into())),
                ("plainParams".into(), CborValue::Map(vec![("kParamAmount".into(), CborValue::Float(45.0))])),
            ]),
        ),
        (
            "FXRack0".into(),
            CborValue::Map(vec![(
                "FX".into(),
                CborValue::Array(vec![
                    CborValue::Map(vec![
                        ("type".into(), CborValue::Int(6)), // Reverb first!
                        ("kParamWet".into(), CborValue::Float(35.0)),
                        ("kParamSize".into(), CborValue::Float(0.75)),
                        ("kParamDecay".into(), CborValue::Float(3.5)),
                        ("kParamType".into(), CborValue::Text("kHall".into())),
                    ]),
                    CborValue::Map(vec![
                        ("type".into(), CborValue::Int(0)), // Distortion second!
                        ("kParamWet".into(), CborValue::Float(50.0)),
                        ("kParamDrive".into(), CborValue::Float(18.0)),
                        ("kParamMode".into(), CborValue::Text("HardClip".into())),
                    ]),
                    CborValue::Map(vec![
                        ("type".into(), CborValue::Int(5)), // OTT Comp third!
                        ("kParamMultiband".into(), CborValue::Float(1.0)),
                        ("kParamWet".into(), CborValue::Float(60.0)),
                        ("kParamHighGain".into(), CborValue::Float(4.0)),
                    ]),
                    CborValue::Map(vec![
                        ("type".into(), CborValue::Int(8)), // Filter fourth
                        ("kParamType".into(), CborValue::Text("H12".into())),
                        ("kParamFreq".into(), CborValue::Float(0.5)),
                        ("kParamReso".into(), CborValue::Float(40.0)),
                    ]),
                    CborValue::Map(vec![
                        ("type".into(), CborValue::Int(0)), // a second Distortion (#71)
                        ("kParamWet".into(), CborValue::Float(25.0)),
                        ("kParamDrive".into(), CborValue::Float(30.0)),
                    ]),
                    CborValue::Map(vec![
                        ("type".into(), CborValue::Int(0)), // a third one: dropped
                        ("kParamDrive".into(), CborValue::Float(5.0)),
                    ]),
                ]),
            )]),
        ),
        (
            "Global0".into(),
            CborValue::Map(vec![(
                "plainParams".into(),
                CborValue::Map(vec![
                    ("kParamMasterVolume".into(), CborValue::Float(0.45)),
                    ("kParamPortamentoTime".into(), CborValue::Float(0.08)),
                ]),
            )]),
        ),
    ]);

    let cbor_bytes = cbor::encode(&payload);
    let mut child = Command::new("zstd")
        .args(["-c", "-1", "--no-progress"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("zstd CLI required for Serum 2 test");
    child.stdin.take().unwrap().write_all(&cbor_bytes).unwrap();
    let compressed = child.wait_with_output().unwrap().stdout;
    let hash = md5_hex(&compressed);

    let header_json = format!(
        r#"{{"fileType":"SerumPreset","product":"Serum2","presetName":"Synthetic S2 Lead","presetAuthor":"test","presetDescription":"Synthetic CBOR fixture","hash":"{hash}"}}"#
    );
    let mut container = Vec::new();
    container.extend_from_slice(b"XferJson\0");
    container.extend_from_slice(&(header_json.len() as u64).to_le_bytes());
    container.extend_from_slice(header_json.as_bytes());
    container.extend_from_slice(&(cbor_bytes.len() as u32).to_le_bytes());
    container.extend_from_slice(&2u32.to_le_bytes());
    container.extend_from_slice(&compressed);

    let export_dir = std::env::temp_dir().join(format!("schachtel-s2-import-{}", std::process::id()));
    let (patch, report) = import_with_dir(&container, "synth_s2.SerumPreset", Some(&export_dir)).unwrap();
    assert_eq!(report.format, ImportFormat::Serum2);
    assert_eq!(patch.meta.name, "Synthetic S2 Lead");
    assert_eq!(patch.blobs.mod_routes.len(), 1);
    assert_eq!(patch.blobs.mod_routes[0].src, ModSource::Lfo1);
    assert_eq!(patch.blobs.mod_routes[0].aux, ModSource::Macro1);
    assert_eq!(patch.blobs.mod_routes[0].dst, ModTarget::Flt1Cutoff);
    assert_eq!(patch.blobs.lfo_curves[1].len(), 3);
    assert_eq!(patch.blobs.fx_order[0], "reverb");
    assert_eq!(patch.params.get("osc1_uni_mode"), Some(&3.0), "kDetuneRandom maps to Unison Mode Random");
    assert_eq!(patch.params.get("osc1_phase_mem"), Some(&1.0), "kPerVoice turns Phase Memory on");
    assert_eq!(patch.params.get("osc1_warp2_ext"), Some(&29.0), "kRM_SUB maps to the RM (Sub) warp");
    assert_eq!(patch.params.get("fx_rev_type"), Some(&2.0), "kHall maps to our Hall model");
    assert_eq!(patch.blobs.fx_order[1], "distortion");
    assert_eq!(patch.blobs.fx_order[2], "multiband");
    assert_eq!(patch.blobs.fx_order[3], "filter");
    // A repeated type goes to its second instance; the first keeps its own values (#71).
    assert_eq!(patch.blobs.fx_order[4], "distortion2");
    assert_eq!(patch.params.get("fx_dist_drive"), Some(&18.0));
    assert_eq!(patch.params.get("fx_dist_mix"), Some(&0.5));
    assert_eq!(patch.params.get("fx_dist2_on"), Some(&1.0));
    assert_eq!(patch.params.get("fx_dist2_drive"), Some(&30.0));
    assert_eq!(patch.params.get("fx_dist2_mix"), Some(&0.25));
    assert_eq!(patch.blobs.fx_order.iter().filter(|m| m.starts_with("distortion")).count(), 2);
    assert!(
        report.items.iter().any(|e| e.source == "FXRack0.type(0)" && e.status == MappingStatus::Dropped),
        "the third Distortion is reported as dropped"
    );
    assert!(matches!(patch.blobs.wavetables[0], schachtel_core::TableRef::File { .. }));
    assert_eq!(patch.params.get("lfo9_rate"), Some(&2.0), "LFO9 (index 8) should now map to lfo9_*");

    let mut synth = Synth::new();
    synth.apply_patch_params(&patch);
    synth.prepare(48_000.0, 128);
    assert_eq!(synth.param(Pid::Lfo1Shape), 6.0); // Chaos
    assert_eq!(synth.param(Pid::Lfo2Shape), 7.0); // Custom MSEG curve
    assert_eq!(synth.param(Pid::FxDistMode), 2.0); // HardClip
    assert_eq!(synth.param(Pid::FxDistDrive), 18.0);
    assert_eq!(synth.param(Pid::FxMbHigh), 4.0);
    assert_eq!(synth.param(Pid::FxFltOn), 1.0);
    assert_eq!(synth.param(Pid::FxFltType), 3.0); // H12 → SVF HP 12
    assert!((synth.param(Pid::FxFltCutoff) - 632.5).abs() < 1.0); // 20 · 1000^0.5
    assert!((synth.param(Pid::FxFltRes) - 0.4).abs() < 1e-6);
    synth.queue_midi(0, [0x90, 60, 110]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    for _ in 0..24 {
        synth.process(&mut l, &mut r);
        for &x in l.iter().chain(r.iter()) {
            assert!(x.is_finite());
            peak = peak.max(x.abs());
        }
    }
    assert!(peak > 0.01 && peak < 2.0, "imported Serum 2 patch peak={peak}");
    let _ = std::fs::remove_dir_all(&export_dir);
}

/// Insert a `clm ` chunk with `text` right before the `data` chunk of a hound-written WAV.
fn with_clm_before_data(bytes: &[u8], text: &[u8]) -> Vec<u8> {
    let at = bytes.windows(4).position(|w| w == b"data").unwrap();
    let mut out = bytes[..at].to_vec();
    out.extend_from_slice(b"clm ");
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text);
    if text.len() % 2 == 1 {
        out.push(0);
    }
    out.extend_from_slice(&bytes[at..]);
    let riff_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    out
}

#[test]
fn clm_flags_reach_the_import_report() {
    let src: Vec<f32> = (0..4096).map(|i| (i as f32 / 1024.0 * std::f32::consts::TAU).sin()).collect();
    let plain = make_wav_bytes(&src, 32, true, None);

    // Odd-length chunk before `data`: spectral morph (2) on a factory table, 1024-sample frames.
    let bytes = with_clm_before_data(&plain, b"<!>1024 21");
    let wt = read_wavetable_wav(&bytes, None).unwrap();
    assert_eq!((wt.frames.len(), wt.interpolation, wt.factory), (4, Some(2), true));
    let (_, report) = import(&bytes, "spec.wav").unwrap();
    let item = |id: &str| report.items.iter().find(|i| i.source == id).cloned();
    assert_eq!(item("clm_interpolation").unwrap().status, MappingStatus::Approximated);
    assert!(item("clm_factory").is_some());

    // Crossfade (1), not factory: nothing extra to report.
    let bytes = with_clm_before_data(&plain, b"<!>1024 10000000");
    let (_, report) = import(&bytes, "xfade.wav").unwrap();
    assert!(report.items.iter().all(|i| !i.source.starts_with("clm_")));

    // Step (0) is approximated as well.
    let bytes = with_clm_before_data(&plain, b"<!>1024 00000000");
    let (_, report) = import(&bytes, "step.wav").unwrap();
    assert!(report.items.iter().any(|i| i.source == "clm_interpolation"));
}

#[test]
fn plain_wav_off_the_2048_grid_is_cut_by_pitch_or_sidecar() {
    // Eight cycles of 1349 samples (no `clm `): used to come out as wrongly sliced 2048 frames.
    let period = 1349usize;
    let src: Vec<f32> = (0..period * 8)
        .map(|i| {
            let ph = i as f32 / period as f32 * std::f32::consts::TAU;
            0.6 * ph.sin() + 0.3 * (3.0 * ph).sin()
        })
        .collect();
    let bytes = make_wav_bytes(&src, 32, true, None);
    let wt = read_wavetable_wav(&bytes, None).unwrap();
    assert!(wt.pitch_average);
    assert_eq!(wt.source_frame_size, period);
    assert!((6..=8).contains(&wt.frames.len()), "{} frames", wt.frames.len());
    let (_, report) = import(&bytes, "cycles.wav").unwrap();
    assert!(report.items.iter().any(|i| i.source == "wav_pitch_average"));

    // A sidecar `<name>.txt` wins over pitch analysis.
    let dir = std::env::temp_dir().join(format!("schachtel-sidecar-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("cycles.wav");
    std::fs::write(&wav, &bytes).unwrap();
    std::fs::write(dir.join("cycles.txt"), "[2698]\n").unwrap();
    let (patch, _) = schachtel_import::import_file(&wav, None).unwrap();
    assert!(patch.meta.comment.contains("4 frames, source frame size 2698"), "{}", patch.meta.comment);
    assert_eq!(schachtel_core::tables::load_wav(&wav).unwrap().num_frames(), 4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn exported_tables_carry_a_clm_chunk() {
    let mut frames = vec![[0.0f32; 2048]; 3];
    for (k, f) in frames.iter_mut().enumerate() {
        for (i, v) in f.iter_mut().enumerate() {
            *v = ((k + 1) as f32 * i as f32 / 2048.0 * std::f32::consts::TAU).sin() * 0.5;
        }
    }
    let bytes = schachtel_import::wavetable::wavetable_wav_bytes(&frames);
    let w = schachtel_core::wav::decode(&bytes).unwrap();
    assert_eq!(w.clm, Some(schachtel_core::wav::Clm { frame_size: 2048, interpolation: Some(1), factory: false }));
    let back = read_wavetable_wav(&bytes, None).unwrap();
    assert_eq!(back.frames, frames);
    // hound (and so most other readers) still opens it.
    assert_eq!(hound::WavReader::new(Cursor::new(&bytes)).unwrap().duration(), 3 * 2048);
}

/// Wrap a CBOR payload in the Serum 2 container (zstd CLI + MD5 header).
fn serum2_container(payload: &schachtel_import::cbor::CborValue, name: &str) -> Vec<u8> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let cbor_bytes = schachtel_import::cbor::encode(payload);
    let mut child = Command::new("zstd")
        .args(["-c", "-1", "--no-progress"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("zstd CLI required for Serum 2 test");
    // Feed stdin from a thread: the compressed result can exceed the pipe buffer.
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&cbor_bytes).map(|_| cbor_bytes.len()));
    let compressed = child.wait_with_output().unwrap().stdout;
    let len = writer.join().unwrap().unwrap();
    let hash = schachtel_import::serum2::md5_hex(&compressed);
    let header = format!(
        r#"{{"fileType":"SerumPreset","product":"Serum2","presetName":"{name}","presetAuthor":"test","hash":"{hash}"}}"#
    );
    let mut c = Vec::new();
    c.extend_from_slice(b"XferJson\0");
    c.extend_from_slice(&(header.len() as u64).to_le_bytes());
    c.extend_from_slice(header.as_bytes());
    c.extend_from_slice(&(len as u32).to_le_bytes());
    c.extend_from_slice(&2u32.to_le_bytes());
    c.extend_from_slice(&compressed);
    c
}

/// Imports a synthetic Serum 2 payload.
fn import_serum2_cbor_for_test(
    payload: &schachtel_import::cbor::CborValue,
) -> (schachtel_core::Patch, schachtel_import::ImportReport) {
    import_with_dir(&serum2_container(payload, "T"), "t.SerumPreset", None).unwrap()
}

#[test]
fn serum2_noise_sample_and_granular_fields_reach_the_patch() {
    use schachtel_import::cbor::CborValue;
    let map = |v: Vec<(&str, CborValue)>| CborValue::Map(v.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
    let f = CborValue::Float;
    let ch = |n: usize| CborValue::Array((0..n).map(|i| f((i as f64 * 0.1).sin() * 0.5)).collect());
    let payload = map(vec![
        (
            "Oscillator0",
            map(vec![
                (
                    "plainParams",
                    map(vec![
                        ("kParamEnable", f(1.0)),
                        ("kParamType", CborValue::Text("kOsc_Granular".into())),
                        ("kParamSlicingEnabled", CborValue::Text("Auto".into())),
                        ("kParamLoopMode", CborValue::Text("kTailed".into())),
                    ]),
                ),
                ("sliceMarkers", CborValue::Array(vec![f(0.0), f(0.25), f(0.5), f(0.75)])),
                (
                    "GranularOsc0",
                    map(vec![
                        (
                            "plainParams",
                            map(vec![
                                ("kParamRandomPan", f(40.0)),
                                ("kParamWindowSkew", f(-90.0)),
                                ("kParamDensity", f(119.0)),
                            ]),
                        ),
                        ("baseNote", CborValue::Int(57)),
                        (
                            "embedded_audio",
                            map(vec![("sampleRate", f(44100.0)), ("data", CborValue::Array(vec![ch(2000), ch(2000)]))]),
                        ),
                    ]),
                ),
            ]),
        ),
        (
            "Oscillator3",
            map(vec![
                ("plainParams", CborValue::Text("default".into())),
                (
                    "NoiseOsc3",
                    map(vec![
                        ("relativePathToNoiseSample", CborValue::Text("Factory/Noise/hum.wav".into())),
                        ("detuneFactor", f(0.25)),
                        ("plainParams", CborValue::Text("default".into())),
                    ]),
                ),
            ]),
        ),
        (
            "ModSlot0",
            map(vec![
                ("destModuleID", CborValue::Int(0)),
                ("destModuleParamName", CborValue::Text("kParamRandomPan".into())),
                ("destModuleTypeString", CborValue::Text("GranularOsc".into())),
                ("plainParams", map(vec![("kParamAmount", f(50.0))])),
                ("source", CborValue::Array(vec![CborValue::Int(26), CborValue::Int(0)])),
            ]),
        ),
    ]);
    let (patch, report) = import_serum2_cbor_for_test(&payload);
    // Noise: sample mode on, linked by its relative name; the detune unit stays open.
    assert_eq!(patch.params.get("noise_smp").copied(), Some(1.0));
    assert!(matches!(
        patch.blobs.noise_sample,
        Some(schachtel_core::patch::SampleSource::File(ref p)) if p.ends_with("hum.wav")
    ));
    assert!(report.items.iter().any(|i| i.source == "NoiseOsc3.detuneFactor"));
    // Granular scalars, slices, root, tailed loop, embedded audio and the mod route.
    assert!((patch.params["osc1_gr_pan_spread"] - 0.4).abs() < 1e-6);
    assert!((patch.params["osc1_gr_win_skew"] + 0.9).abs() < 1e-6);
    assert_eq!(patch.params["osc1_gr_slices"], 4.0);
    assert_eq!(patch.params["osc1_root"], 57.0);
    assert_eq!(patch.params["osc1_loop_ext"], 2.0);
    assert_eq!(patch.params["osc1_gr_src"], 0.0);
    assert!(matches!(patch.blobs.samples[0], Some(schachtel_core::patch::SampleSource::Embedded { .. })));
    assert_eq!(patch.blobs.mod_routes.len(), 1);
    assert_eq!(patch.blobs.mod_routes[0].dst, ModTarget::Osc1GrPanSpread);
    let gr = report.items.iter().find(|i| i.source == "Oscillator0.GranularOsc0.plainParams").expect("rest listed");
    assert!(gr.note.contains("kParamDensity"));
}

#[test]
fn serum2_common_mod_destinations_and_fx_bands_import() {
    use schachtel_import::cbor::CborValue as V;
    let map = |v: Vec<(&str, V)>| V::Map(v.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
    let slot = |module: &str, id: i64, param: &str| {
        map(vec![
            ("destModuleID", V::Int(id)),
            ("destModuleParamName", V::Text(param.into())),
            ("destModuleTypeString", V::Text(module.into())),
            ("plainParams", map(vec![("kParamAmount", V::Float(48.0))])),
            ("source", V::Array(vec![V::Int(6), V::Int(0)])),
        ])
    };
    let fx = |name: &str, ty: i64, p: Vec<(&str, V)>| {
        map(vec![("type", V::Int(ty)), (name, map(vec![("plainParams", map(p))]))])
    };
    let f = V::Float;
    let payload = map(vec![
        ("ModSlot0", slot("Oscillator", 3, "kParamVolume")),
        ("ModSlot1", slot("Oscillator", 1, "kParamFine")),
        ("ModSlot2", slot("Env", 1, "kParamDecay")),
        (
            "FXRack0",
            map(vec![(
                "FX",
                V::Array(vec![
                    fx("FXComp", 5, vec![("kParamMultiband", f(1.0)), ("kParamGain2", f(-8.0))]),
                    fx("FXEQ", 7, vec![("kParamFreq1", f(120.0)), ("kParamType1", f(2.0)), ("kParamGain2", f(3.0))]),
                    fx("FXConv", 11, vec![("kParamWet", f(25.0))]),
                    fx("FXBode", 10, vec![("kParamShift", f(50.0)), ("kParamRange", f(200.0))]),
                    fx("FXUtils", 12, vec![("kParamWidth", f(150.0)), ("kParamLFMono", f(1.0))]),
                    fx("FXReverb", 6, vec![("kParamDelay", f(30.0))]),
                ]),
            )]),
        ),
    ]);
    let (patch, _) = import_serum2_cbor_for_test(&payload);
    let routes = &patch.blobs.mod_routes;
    assert_eq!(routes[0].dst, ModTarget::NoiseLevel);
    assert_eq!(routes[1].dst, ModTarget::Osc2Pitch);
    assert!((routes[1].amount - 0.04).abs() < 1e-6);
    assert_eq!(routes[2].dst, ModTarget::Env2Decay);
    assert_eq!(patch.params["fx_mb_high"], -8.0);
    assert_eq!(patch.params["fx_eq_lo_freq"], 120.0);
    assert_eq!(patch.params["fx_eq_lo_type"], 2.0);
    assert_eq!(patch.params["fx_eq_hi_gain"], 3.0);
    assert_eq!(patch.params["fx_conv_on"], 1.0);
    assert!((patch.params["fx_conv_mix"] - 0.25).abs() < 1e-6);
    assert_eq!(patch.params["fx_fsh_hz"], -100.0);
    assert_eq!(patch.params["fx_util_width"], 1.5);
    assert_eq!(patch.params["fx_util_mono"], 120.0);
    assert!((patch.params["fx_rev_pre"] - 0.03).abs() < 1e-6);
}

#[test]
fn serum2_bus_racks_and_compressor_kinds_import() {
    use schachtel_import::cbor::CborValue as V;

    let map = |entries: Vec<(&str, V)>| V::Map(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
    // Serum 2 layout: FX<Name>.plainParams.<key>, only non-default values stored.
    let nested = |name: &str, ty: i64, params: Vec<(&str, V)>| {
        map(vec![
            ("type", V::Int(ty)),
            (name, map(vec![("plainParams", map(params))])),
            ("kUIParamMixOrGain", V::Float(0.0)),
        ])
    };
    let rack = |list: Vec<V>, extra: Vec<(&str, V)>| {
        let mut e = vec![("FX".to_string(), V::Array(list))];
        e.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
        V::Map(e)
    };
    let payload = V::Map(vec![
        ("RoutingSlot0".into(), map(vec![("plainParams", map(vec![("kParamFXBus1Level", V::Float(68.0))]))])),
        ("RoutingSlot3".into(), map(vec![("plainParams", map(vec![("kParamFXBus2Level", V::Float(25.0))]))])),
        ("RoutingSlot1".into(), map(vec![("plainParams", V::Text("default".into()))])),
        (
            "FXRack0".into(),
            rack(
                vec![
                    nested("FXComp", 5, vec![("kParamMultiband", V::Float(1.0)), ("kParamHighGain", V::Float(4.0))]),
                    nested("FXHyperD", 9, vec![("kParamEnable", V::Float(0.0))]),
                ],
                vec![("displayName", V::Text("".into())), ("plainParams", V::Text("default".into()))],
            ),
        ),
        (
            "FXRack1".into(),
            rack(
                vec![
                    nested("FXReverb", 6, vec![("kParamSize", V::Float(0.8)), ("kParamWet", V::Float(40.0))]),
                    // No kParamMultiband: Single (the default, so Serum does not store it).
                    nested(
                        "FXComp",
                        5,
                        vec![
                            ("kParamThresh", V::Float(0.6)),
                            ("kParamMakeup", V::Float(6.0)),
                            ("kParamAttack", V::Float(80.0)),
                            ("kParamRatioBelow", V::Float(0.75)),
                        ],
                    ),
                ],
                vec![("kParamSendLevel", V::Float(0.5))],
            ),
        ),
        (
            "FXRack2".into(),
            rack(
                vec![
                    nested("FXComp", 5, vec![("kParamMultiband", V::Float(1.0)), ("kParamHighGain", V::Float(2.0))]),
                    nested("FXComp", 5, vec![("kParamRatio", V::Text("Limit".into()))]),
                ],
                vec![("displayName", V::Text("".into())), ("plainParams", V::Text("default".into()))],
            ),
        ),
    ]);
    let (patch, report) = import_with_dir(&serum2_container(&payload, "Bus Racks"), "bus.SerumPreset", None).unwrap();
    let p = &patch.params;

    // Main rack: multiband (kParamMultiband = 1), nested keys read, disabled Hyper/Dim skipped.
    assert_eq!(p.get("fx_mb_on"), Some(&1.0));
    assert_eq!(p.get("fx_mb_high"), Some(&4.0));
    assert!(p.get("fx_comp_on").is_none_or(|&v| v == 0.0));
    assert!(p.get("fx_hyp_on").is_none_or(|&v| v == 0.0), "kParamEnable 0 inside FXHyperD is honoured");
    assert_eq!(patch.blobs.fx_order[0], "multiband");

    // Bus 1: reverb, then a single-band compressor (no multiband key) with its own settings.
    assert_eq!(patch.blobs.bus_fx_order[0][0], "reverb");
    assert_eq!(patch.blobs.bus_fx_order[0][1], "comp");
    assert_eq!(p.get("bus1_rev_on"), Some(&1.0));
    // kUIParamMixOrGain 0.0 is a display switch: Wet (percent) sets the mix, no Wet keeps the default.
    assert!((p["bus1_rev_mix"] - 0.4).abs() < 1e-6);
    assert_eq!(p["bus1_comp_mix"], 1.0);
    assert_eq!(p.get("bus1_comp_on"), Some(&1.0));
    assert_eq!(p.get("bus1_comp_gain"), Some(&6.0));
    assert!((p["bus1_comp_attack"] - 0.08).abs() < 1e-6, "attack is stored in ms");
    assert!(report
        .items
        .iter()
        .any(|e| e.source == "FXRack1.type(5).kParamRatioBelow" && e.status == MappingStatus::Dropped));
    assert!((p["bus1_comp_thresh"] - -22.0).abs() < 0.1, "0.6 on the 0 %..100 % = 0..-120 dB scale");
    assert!(p.get("bus1_mb_on").is_none_or(|&v| v == 0.0));
    assert!(p.get("fx_rev_on").is_none_or(|&v| v == 0.0));
    assert!(p.get("fx_comp_gain").is_none_or(|&v| v == 0.0));

    // Sends: RoutingSlot0 = Osc A (percent), slot 3 = Noise.
    assert!((p["bus1_send_osc1"] - 0.68).abs() < 1e-6);
    assert!((p["bus2_send_noise"] - 0.25).abs() < 1e-6);
    assert!(report
        .items
        .iter()
        .any(|e| e.source == "RoutingSlot0.kParamFXBus1Level" && e.status == MappingStatus::Mapped));

    // Bus 2: multiband first, then a limiter.
    assert_eq!(patch.blobs.bus_fx_order[1][0], "multiband");
    assert_eq!(p.get("bus2_mb_on"), Some(&1.0));
    assert_eq!(p.get("bus2_mb_high"), Some(&2.0));
    assert_eq!(p.get("bus2_comp_on"), Some(&1.0));
    assert_eq!(p.get("bus2_comp_mode"), Some(&1.0), "ratio Limit selects Limit mode");

    // Unmapped rack keys are reported; the empty-rack boilerplate is not.
    assert!(report.items.iter().any(|e| e.source == "FXRack1.kParamSendLevel" && e.status == MappingStatus::Dropped));
    assert!(!report.items.iter().any(|e| e.source.contains("displayName") || e.source.ends_with(".plainParams")));
    assert!(report.items.iter().any(|e| e.source.starts_with("FXRack1.FXReverb")));
    assert!(!report.items.iter().any(|e| e.source == "FXRack0.FXReverb"));
}

#[test]
fn serum2_splitter_modules_follow_into_lanes() {
    use schachtel_import::cbor::CborValue as V;

    let map = |entries: Vec<(&str, V)>| V::Map(entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
    let nested = |name: &str, ty: i64, params: Vec<(&str, V)>| {
        map(vec![("type", V::Int(ty)), (name, map(vec![("plainParams", map(params))]))])
    };
    let off = |name: &str, ty: i64| nested(name, ty, vec![("kParamEnable", V::Float(0.0))]);
    let payload = V::Map(vec![(
        "FXRack0".into(),
        map(vec![(
            "FX",
            V::Array(vec![
                nested("FXDistortion", 0, vec![]),
                // L/M/H splitter: 1 module in the lows, 2 in the mids (one switched off), 1 in the highs.
                nested(
                    "FXSplit3",
                    14,
                    vec![
                        ("kParamFreq", V::Float(300.0)),
                        ("kParamFreq2", V::Float(3000.0)),
                        ("kParamModuleCount1", V::Float(1.0)),
                        ("kParamModuleCount2", V::Float(2.0)),
                        ("kParamModuleCount3", V::Float(1.0)),
                    ],
                ),
                nested("FXReverb", 6, vec![]),
                off("FXDelay", 4),
                nested("FXChorus", 3, vec![]),
                nested("FXFlanger", 1, vec![]),
                // After the three band racks: back on the main lane.
                nested("FXPhaser", 2, vec![]),
            ]),
        )]),
    )]);
    let (patch, _) = import_with_dir(&serum2_container(&payload, "Splitters"), "split.SerumPreset", None).unwrap();
    let p = &patch.params;
    assert_eq!(p.get("fx_split_on"), Some(&1.0));
    assert_eq!(p.get("fx_split_mode"), Some(&3.0));
    assert_eq!(p.get("fx_split_freq"), Some(&300.0));
    assert_eq!(p.get("fx_split_freq2"), Some(&3000.0));
    assert!(p.get("fx_dist_lane").is_none_or(|&v| v == 0.0), "before the splitter");
    assert_eq!(p.get("fx_rev_lane"), Some(&1.0), "lows");
    assert_eq!(p.get("fx_chr_lane"), Some(&2.0), "second mid module (the first one is switched off)");
    assert_eq!(p.get("fx_flg_lane"), Some(&3.0), "highs");
    assert!(p.get("fx_phs_lane").is_none_or(|&v| v == 0.0), "after the band racks: main");
    assert_eq!(patch.blobs.fx_order[1], "splitter");
}

#[test]
fn spectral_osc_imports_its_embedded_audio_root_and_transients() {
    use schachtel_import::cbor::CborValue as C;

    // 0.5 s of stereo audio at 48 kHz: big enough to overflow the zstd pipe buffers.
    let n = 24_000;
    let ch = |hz: f64| {
        C::Array((0..n).map(|i| C::Float((i as f64 / 48_000.0 * hz * std::f64::consts::TAU).sin() * 0.5)).collect())
    };
    let payload = C::Map(vec![(
        "Oscillator0".into(),
        C::Map(vec![
            (
                "plainParams".into(),
                C::Map(vec![
                    ("kParamType".into(), C::Text("kOsc_Spectral".into())),
                    ("kParamScanRate".into(), C::Float(40.0)),
                    ("kParamLoopMode".into(), C::Text("kReverse".into())),
                ]),
            ),
            (
                "SpectralOsc0".into(),
                C::Map(vec![
                    ("baseNote".into(), C::Int(62)),
                    ("plainParams".into(), C::Map(vec![("kParamTransients".into(), C::Float(1.0))])),
                    ("samplePath".into(), C::Text("C:/Somebody/Else/foreign.wav".into())),
                    (
                        "embedded_audio".into(),
                        C::Map(vec![
                            ("sampleRate".into(), C::Float(48_000.0)),
                            ("data".into(), C::Array(vec![ch(220.0), ch(330.0)])),
                        ]),
                    ),
                ]),
            ),
        ]),
    )]);
    let bytes = serum2_container(&payload, "Spectral Fixture");
    let dir = std::env::temp_dir().join(format!("schachtel-s2-spectral-{}", std::process::id()));
    let (patch, report) = import_with_dir(&bytes, "spectral.SerumPreset", Some(&dir)).unwrap();
    assert_eq!(patch.params.get("osc1_type"), Some(&3.0));
    assert_eq!(patch.params.get("osc1_sp_src"), Some(&0.0), "reads the sample, not the table");
    assert_eq!(patch.params.get("osc1_root"), Some(&62.0));
    assert_eq!(patch.params.get("osc1_sp_transients"), Some(&1.0));
    let Some(schachtel_core::patch::SampleSource::File(path)) = &patch.blobs.samples[0] else {
        panic!("embedded audio becomes the osc's sample");
    };
    let wav = schachtel_core::wav::read(path).unwrap();
    assert_eq!((wav.frames(), wav.channels, wav.sample_rate), (n, 2, 48_000));
    for k in ["kParamScanRate", "kParamLoopMode"] {
        assert!(
            report.items.iter().any(|i| i.source.ends_with(k) && i.status == MappingStatus::Dropped),
            "{k} is reported as not imported"
        );
    }
    assert!(
        !report.items.iter().any(|i| i.note.contains("Somebody") || i.source.contains("samplePath")),
        "a foreign sample path never ends up in the report"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Saved presets point at the extracted files, so importing another preset must not change them.
#[test]
fn a_later_import_keeps_the_earlier_wavetable() {
    let dir = std::env::temp_dir().join(format!("schachtel_two_imports_{}", std::process::id()));
    let path_of = |len: usize| {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\xbb\0\0\0\x77\x01\0\x02\0\x10\0data".to_vec();
        wav.extend_from_slice(&(len as u32 * 2).to_le_bytes());
        wav.extend((0..len).flat_map(|i| (((i * 40_000 / len) as i32 - 20_000) as i16).to_le_bytes()));
        let (patch, _) = schachtel_import::import_with_dir(&wav, "same.wav", Some(&dir)).unwrap();
        match &patch.blobs.wavetables[0] {
            schachtel_core::TableRef::File { path } => path.clone(),
            other => panic!("{other:?}"),
        }
    };
    let first = path_of(2048);
    let kept = std::fs::read(&first).unwrap();
    assert_ne!(first, path_of(4096));
    assert_eq!(std::fs::read(&first).unwrap(), kept);
    assert_eq!(first, path_of(2048), "the same content reuses the file");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Source IDs and FX keys read from presets saved with one known setting each.
#[test]
fn serum2_mod_source_ids_delay_times_and_distortion_filter_import() {
    use schachtel_import::cbor::CborValue as V;
    use schachtel_import::serum2::serum2_mod_source;
    let ids = [1, 2, 5, 6, 15, 16, 17, 18, 21, 33, 35, 37, 59];
    use ModSource::*;
    let want =
        [ModWheel, Env1, Env4, Lfo1, Lfo10, Velocity, Keytrack, Aftertouch, Random, PitchBend, Slide, Lift, Random];
    assert_eq!(ids.map(serum2_mod_source), want.map(Some));

    let map = |v: Vec<(&str, V)>| V::Map(v.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
    let fx = |name: &str, ty: i64, p: Vec<(&str, V)>| {
        map(vec![("type", V::Int(ty)), (name, map(vec![("plainParams", map(p))]))])
    };
    let f = V::Float;
    let rack = V::Array(vec![
        fx(
            "FXDelay",
            4,
            vec![
                ("kParamBeatSync", f(0.0)),
                ("kParamTimeL", f(0.5)),
                ("kParamTimeR", f(0.25)),
                ("kParamFreq", f(650.0)),
            ],
        ),
        fx("FXDistortion", 0, vec![("kParamPrePost", f(1.0)), ("kParamFreq", f(0.6082813739776611))]),
    ]);
    let (patch, _) = import_serum2_cbor_for_test(&map(vec![("FXRack0", map(vec![("FX", rack)]))]));
    assert_eq!(patch.params["fx_dly_sync"], 0.0);
    assert_eq!(patch.params["fx_dly_time"], 0.5);
    assert_eq!(patch.params["fx_dly_link"], 0.0);
    assert_eq!(patch.params["fx_dly_off_r"], 0.5);
    assert_eq!(patch.params["fx_dly_bp"], 1.0);
    assert_eq!(patch.params["fx_dly_bp_freq"], 650.0);
    assert_eq!(patch.params["fx_dist_flt"], 1.0);
    assert!((patch.params["fx_dist_flt_freq"] - 1000.0).abs() < 15.0);
}

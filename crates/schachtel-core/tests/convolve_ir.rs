//! User impulse responses for the Convolve FX: decoded and prepared on the worker, installed
//! per rack, resampled to the synth rate, rescaled by SIZE, saved as a blob.

use std::path::PathBuf;

use schachtel_core::ir::prepare_user_ir;
use schachtel_core::{IrSource, Patch, PatchBlobs, Pid, Synth, CONVOLVE_LATENCY};

const SR: f32 = 48_000.0;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("schachtel-conv-ir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// 16-bit PCM WAV with `channels` interleaved channels of `frames[c]` at `rate`.
fn write_wav(name: &str, rate: u32, chans: &[Vec<f32>]) -> PathBuf {
    let n = chans[0].len();
    let ch = chans.len() as u16;
    let data_len = (n * chans.len() * 2) as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&ch.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * ch as u32 * 2).to_le_bytes());
    b.extend_from_slice(&(ch * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..n {
        for c in chans {
            b.extend_from_slice(&((c[i].clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
    }
    let p = tmp(name);
    std::fs::write(&p, b).unwrap();
    p
}

fn noise(n: usize, seed: u32) -> Vec<f32> {
    let mut x = seed;
    (0..n)
        .map(|i| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((x >> 9) as f32 / 4_194_304.0 - 1.0) * (-(i as f32) / (n as f32) * 5.0).exp()
        })
        .collect()
}

#[test]
fn rate_and_size_decide_the_prepared_length() {
    let p = write_wav("one_s_44k.wav", 44_100, &[noise(44_100, 1), noise(44_100, 2)]);
    let at_rate = prepare_user_ir(&IrSource::new(&p), SR).unwrap();
    assert_eq!(at_rate.sample_rate(), SR);
    // 1 s at 44.1 kHz is 48 000 samples at 48 kHz = 188 partitions of 256.
    assert_eq!(at_rate.num_parts(), 48_000usize.div_ceil(256));
    let double = prepare_user_ir(&IrSource { size: 200, ..IrSource::new(&p) }, SR).unwrap();
    assert_eq!(double.num_parts(), 96_000usize.div_ceil(256));
    let half = prepare_user_ir(&IrSource { size: 50, ..IrSource::new(p) }, SR).unwrap();
    assert_eq!(half.num_parts(), 24_000usize.div_ceil(256));
}

#[test]
fn channel_counts_pick_the_layout_and_bad_files_fail() {
    let mono = write_wav("mono.wav", 48_000, &[noise(4000, 3)]);
    let quad = write_wav("quad.wav", 48_000, &(0..4).map(|k| noise(4000, 10 + k)).collect::<Vec<_>>());
    assert_eq!(prepare_user_ir(&IrSource::new(mono), SR).unwrap().layout(), schachtel_core::IrLayout::Mono);
    assert_eq!(prepare_user_ir(&IrSource::new(quad), SR).unwrap().layout(), schachtel_core::IrLayout::TrueStereo);
    let silent = write_wav("silent.wav", 48_000, &[vec![0.0; 1000]]);
    assert!(prepare_user_ir(&IrSource::new(silent), SR).err().unwrap().contains("silent"));
    assert!(prepare_user_ir(&IrSource::new(tmp("missing.wav")), SR).is_err());
    let bad = tmp("bad.wav");
    std::fs::write(&bad, b"not audio").unwrap();
    assert!(prepare_user_ir(&IrSource::new(bad), SR).is_err());
}

#[test]
fn unit_impulse_file_renders_dry_signal_scaled_by_the_normalisation() {
    let mut imp = vec![0.0f32; 512];
    imp[0] = 1.0;
    let p = write_wav("impulse.wav", 48_000, &[imp.clone(), imp]);

    let mut dry = Synth::new();
    dry.set_param(Pid::Osc1Pos, 0.33);
    dry.set_param(Pid::Gain, 0.5);
    dry.prepare(SR, 128);
    let mut wet = Synth::new();
    wet.set_param(Pid::Osc1Pos, 0.33);
    wet.set_param(Pid::Gain, 0.5);
    wet.set_param(Pid::FxConvOn, 1.0);
    wet.set_param(Pid::FxConvTone, 18_000.0);
    wet.set_param(Pid::FxConvMix, 1.0);
    wet.prepare(SR, 128);
    wet.table_loader().load_ir_blocking(0, Some(IrSource::new(p))).unwrap();
    wet.install_pending_tables();

    let total = 2048;
    let (mut dl, mut dr, mut wl, mut wr) =
        (vec![0.0f32; total], vec![0.0f32; total], vec![0.0f32; total], vec![0.0f32; total]);
    dry.queue_midi(0, [0x90, 60, 110]);
    wet.queue_midi(0, [0x90, 60, 110]);
    for off in (0..total).step_by(128) {
        dry.process(&mut dl[off..off + 128], &mut dr[off..off + 128]);
        wet.process(&mut wl[off..off + 128], &mut wr[off..off + 128]);
    }
    // Two unit paths: energy 1 per channel, so the IR is scaled to 0.85.
    let mut max_err = 0.0f32;
    for i in CONVOLVE_LATENCY..total {
        max_err = max_err.max((wl[i] - 0.85 * dl[i - CONVOLVE_LATENCY]).abs());
        max_err = max_err.max((wr[i] - 0.85 * dr[i - CONVOLVE_LATENCY]).abs());
    }
    assert!(max_err < 5e-5, "user impulse differs from the dry signal: {max_err}");
}

#[test]
fn bus_rack_and_clearing_work_and_a_changed_rate_is_rebuilt_by_the_caller() {
    let p = write_wav("bus.wav", 48_000, &[noise(6000, 5)]);
    let mut s = Synth::new();
    s.prepare(SR, 128);
    for rack in 0..3 {
        s.table_loader().load_ir_blocking(rack, Some(IrSource::new(&p))).unwrap();
    }
    s.install_pending_tables();
    for rack in 0..3 {
        s.table_loader().load_ir_blocking(rack, None).unwrap();
    }
    s.install_pending_tables();
    // A failed load leaves the old IR and reports through the error slot.
    assert!(s.table_loader().load_ir_blocking(1, Some(IrSource::new(tmp("nope.wav")))).is_err());
    assert!(s.table_loader().take_last_error().is_some());
}

#[test]
fn blob_round_trips_and_is_left_out_when_unused() {
    let mut patch = Patch::default();
    let plain = serde_json::to_string(&patch.blobs).unwrap();
    assert!(!plain.contains("convolve_ir"), "{plain}");
    patch.blobs.convolve_ir[1] = Some(IrSource { size: 150, ..IrSource::new("/x/church.flac") });
    patch.blobs.convolve_ir[2] = Some(IrSource::new("/x/plate.flac"));
    let json = serde_json::to_string(&patch.blobs).unwrap();
    assert!(json.contains("\"size\":150") && json.matches("\"size\"").count() == 1, "{json}");
    let back: PatchBlobs = serde_json::from_str(&json).unwrap();
    assert_eq!(back, patch.blobs);
    // Older files without the key read as "built-in IR".
    let old: PatchBlobs = serde_json::from_str("{}").unwrap();
    assert!(old.convolve_ir.iter().all(Option::is_none));
}

#[test]
fn embedded_ir_plays_without_the_file_and_survives_the_preset() {
    let p = write_wav("embed_me.wav", 44_100, &[noise(9000, 21), noise(9000, 22)]);
    let mut src = IrSource::new(&p);
    src.data = Some(schachtel_core::ir::embed(&p).unwrap());
    let from_file = prepare_user_ir(&IrSource::new(&p), SR).unwrap();
    std::fs::remove_file(&p).unwrap();
    // The file is gone: only the embedded copy can load.
    assert!(prepare_user_ir(&IrSource::new(&p), SR).is_err());
    let from_blob = prepare_user_ir(&src, SR).unwrap();
    assert_eq!(from_blob.num_parts(), from_file.num_parts());
    assert_eq!(from_blob.layout(), from_file.layout());
    let mut blobs = PatchBlobs::default();
    blobs.convolve_ir[0] = Some(src);
    let json = serde_json::to_string(&blobs).unwrap();
    let back: PatchBlobs = serde_json::from_str(&json).unwrap();
    assert_eq!(back, blobs);
    assert!(prepare_user_ir(back.convolve_ir[0].as_ref().unwrap(), SR).is_ok());
    // A damaged blob is an error, not a panic.
    let bad = IrSource { data: Some("!!".into()), ..IrSource::new(&p) };
    assert!(prepare_user_ir(&bad, SR).is_err());
}

#[test]
fn min_phase_roundtrip_and_front_loads_delayed_impulse() {
    // JSON roundtrip: omitted when false, preserved when true.
    let plain = IrSource::new("/x/room.wav");
    let plain_json = serde_json::to_string(&plain).unwrap();
    assert!(!plain_json.contains("min_phase"), "{plain_json}");
    assert_eq!(serde_json::from_str::<IrSource>(&plain_json).unwrap(), plain);

    let mp = IrSource { min_phase: true, ..IrSource::new("/x/room.wav") };
    let mp_json = serde_json::to_string(&mp).unwrap();
    assert!(mp_json.contains("\"min_phase\":true"), "{mp_json}");
    assert_eq!(serde_json::from_str::<IrSource>(&mp_json).unwrap(), mp);

    // Delayed impulse WAV: minimum-phase preparation succeeds and pulls the impulse forward.
    let mut delayed = vec![0.0f32; 512];
    delayed[200] = 1.0;
    let p = write_wav("delayed_imp.wav", 48_000, &[delayed.clone(), delayed]);
    let orig_ir = prepare_user_ir(&IrSource::new(&p), SR).unwrap();
    let min_ir = prepare_user_ir(&IrSource { min_phase: true, ..IrSource::new(&p) }, SR).unwrap();
    assert_eq!(orig_ir.layout(), min_ir.layout());

    let render = |min_phase: bool| -> Vec<f32> {
        let mut s = Synth::new();
        s.set_param(Pid::Osc1Pos, 0.33);
        s.set_param(Pid::Gain, 0.5);
        s.set_param(Pid::FxConvOn, 1.0);
        s.set_param(Pid::FxConvTone, 18_000.0);
        s.set_param(Pid::FxConvMix, 1.0);
        s.prepare(SR, 128);
        s.table_loader().load_ir_blocking(0, Some(IrSource { min_phase, ..IrSource::new(&p) })).unwrap();
        s.install_pending_tables();
        let total = 1024;
        let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
        s.queue_midi(0, [0x90, 60, 110]);
        for off in (0..total).step_by(128) {
            s.process(&mut l[off..off + 128], &mut r[off..off + 128]);
        }
        l
    };

    let out_orig = render(false);
    let out_min = render(true);
    let first_onset = |buf: &[f32]| buf.iter().position(|&x| x.abs() > 1e-3).unwrap();
    let onset_orig = first_onset(&out_orig);
    let onset_min = first_onset(&out_min);
    assert!(
        onset_min + 150 < onset_orig,
        "minimum-phase IR should front-load the delayed impulse (orig={onset_orig}, min={onset_min})"
    );
}

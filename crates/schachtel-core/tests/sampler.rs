//! Sampler in the synth: pitch from the root note, engine type per note, sampler as FM
//! modulator (block and per-sample paths agree), sampler as carrier (AM only), shared samples.

use std::path::PathBuf;
use std::sync::Arc;

use schachtel_core::{Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s
}

fn tmp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("schachtel-smp-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Mono float WAV of a sine at `hz`, `secs` long, at `rate`.
fn sine_wav(dir: &std::path::Path, name: &str, hz: f32, rate: u32, secs: f32) -> PathBuf {
    let path = dir.join(name);
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..(rate as f32 * secs) as usize {
        w.write_sample(0.5 * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin()).unwrap();
    }
    w.finalize().unwrap();
    path
}

fn render(s: &mut Synth, samples: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0; samples], vec![0.0; samples]);
    let mut start = 0;
    while start < samples {
        let end = (start + BLOCK).min(samples);
        s.process(&mut l[start..end], &mut r[start..end]);
        start = end;
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    l
}

/// Frequency from upward zero crossings.
fn zc_hz(x: &[f32]) -> f32 {
    let (mut first, mut last, mut n) = (None, 0.0, 0);
    for i in 1..x.len() {
        if x[i - 1] < 0.0 && x[i] >= 0.0 {
            let t = (i - 1) as f32 + x[i - 1] / (x[i - 1] - x[i]);
            if first.is_none() {
                first = Some(t);
            } else {
                n += 1;
            }
            last = t;
        }
    }
    n as f32 * SR / (last - first.unwrap())
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Osc 1 as a looped sampler playing a 261.63 Hz (C4) sine recorded at 44.1 kHz.
fn sampler_synth(dir: &std::path::Path) -> Synth {
    let mut s = synth();
    let path = sine_wav(dir, "c4.wav", 261.625_58, 44_100, 1.0);
    s.table_loader().load_sample_blocking(0, Some(path.into())).unwrap();
    s.install_pending_tables();
    for (p, v) in [(Pid::Osc1Type, 1.0), (Pid::Osc1Root, 60.0), (Pid::Osc1Loop, 1.0), (Pid::Osc1Xfade, 0.1)] {
        s.set_param(p, v);
    }
    s
}

#[test]
fn sampler_slot_follows_the_note_relative_to_its_root() {
    let dir = tmp_dir("pitch");
    for quality in [0.0, 1.0] {
        let mut s = sampler_synth(&dir);
        s.set_param(Pid::Quality, quality);
        s.queue_midi(0, [0x90, 72, 100]);
        let y = render(&mut s, 48_000);
        // One pass is 0.5 s at +12: measure before the loop seam (its crossfade shifts phase).
        let hz = zc_hz(&y[2_400..21_600]);
        let cents = 1200.0 * (hz / 523.251_1).log2();
        assert!(cents.abs() < 1.0, "quality {quality}: {hz} Hz ({cents} ct)");
        let (a, b) = (rms(&y[4_800..19_200]), rms(&y[28_800..48_000]));
        assert!(b > 0.9 * a, "loop keeps sounding: {a} then {b}");
    }
}

#[test]
fn engine_type_changes_apply_to_new_notes_only() {
    let mut s = synth();
    s.queue_midi(0, [0x90, 60, 100]);
    let before = render(&mut s, 9_600);
    // No sample loaded: a sampler note would be silent. The held wavetable note keeps sounding.
    s.set_param(Pid::Osc1Type, 1.0);
    let held = render(&mut s, 9_600);
    assert!((rms(&held) / rms(&before[4_800..]) - 1.0).abs() < 0.05, "held note kept its engine");
    s.queue_midi(0, [0x80, 60, 0]);
    render(&mut s, 48_000); // release ends
    s.queue_midi(0, [0x90, 64, 100]);
    let new = render(&mut s, 9_600);
    assert_eq!(rms(&new), 0.0, "new note uses the (empty) sampler");
}

/// Osc 2 = sampler, not mixed, modulating the wavetable on Osc 1. An extra upward route
/// (Osc 1 → silent Osc 3) moves the voice to the per-sample path: Osc 1 must sound the same.
#[test]
fn sampler_modulates_a_wavetable_carrier_on_both_paths() {
    let dir = tmp_dir("mod");
    let path = sine_wav(&dir, "a.wav", 440.0, 48_000, 1.0);
    let run = |interleave: bool, amount: f32| {
        let mut s = synth();
        s.table_loader().load_sample_blocking(1, Some(path.clone().into())).unwrap();
        s.install_pending_tables();
        for (p, v) in [(Pid::Osc2Type, 1.0), (Pid::Osc2Root, 69.0), (Pid::Osc2Loop, 1.0), (Pid::Fm2To1, amount)] {
            s.set_param(p, v);
        }
        if interleave {
            s.set_param(Pid::Fm1To3, 0.2);
        }
        s.queue_midi(0, [0x90, 57, 100]);
        render(&mut s, 9_600)
    };
    let dry = run(false, 0.0);
    let block = run(false, 0.3);
    let step = run(true, 0.3);
    let moved = dry.iter().zip(&block).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(moved > 0.05, "the sampler modulates: {moved}");
    let diff = block.iter().zip(&step).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(diff < 1e-3, "block and per-sample paths agree: {diff}");
}

/// A sampler carrier has no phase: PM/FM routes into it do nothing, AM works.
#[test]
fn sampler_carrier_takes_am_only() {
    let dir = tmp_dir("carrier");
    let run = |mode: f32, amount: f32| {
        let mut s = sampler_synth(&dir);
        for (p, v) in [(Pid::Osc2Semi, 7.0), (Pid::Fm2To1, amount), (Pid::Osc1FmMode, mode)] {
            s.set_param(p, v);
        }
        s.queue_midi(0, [0x90, 60, 100]);
        render(&mut s, 9_600)
    };
    let dry = run(0.0, 0.0);
    assert_eq!(dry, run(0.0, 0.5), "PM into a sampler is ignored");
    assert_eq!(dry, run(1.0, 0.5), "FM into a sampler is ignored");
    let am = run(2.0, 1.0);
    assert!(dry.iter().zip(&am).any(|(a, b)| (a - b).abs() > 0.05), "AM changes the sampler");
}

#[test]
fn slots_loading_the_same_sample_share_it_and_bad_files_fail() {
    let dir = tmp_dir("share");
    let path = sine_wav(&dir, "s.wav", 100.0, 48_000, 0.1);
    let mut s = synth();
    let loader = s.table_loader();
    loader.load_sample_blocking(0, Some(path.clone().into())).unwrap();
    loader.load_sample_blocking(2, Some(path.into())).unwrap();
    s.install_pending_tables();
    assert!(Arc::ptr_eq(&s.sample_map(0).zone(0).sample, &s.sample_map(2).zone(0).sample));
    assert_eq!(s.sample_map(0).zone(0).sample.len(), 4_800);
    assert_eq!(s.sample_map(1).zone(0).sample.len(), 1, "unloaded slot holds the silent placeholder");
    assert!(loader.load_sample_blocking(1, Some(dir.join("missing.wav").into())).is_err());
    loader.load_sample_blocking(0, None).unwrap();
    s.install_pending_tables();
    assert_eq!(s.sample_map(0).zone(0).sample.len(), 1);
}

/// Loading a new sample while a note of that slot holds: the note fades out (no click), then
/// the new sample is in; a note started during the fade plays the new sample.
#[test]
fn sample_swap_while_playing_is_click_free() {
    let dir = tmp_dir("swap");
    let mut s = sampler_synth(&dir);
    s.queue_midi(0, [0x90, 60, 100]);
    let before = render(&mut s, 9_600);
    let other = sine_wav(&dir, "b.wav", 330.0, 48_000, 1.0);
    s.table_loader().load_sample_blocking(0, Some(other.into())).unwrap();
    let y = render(&mut s, 4_800); // installs at the start, fades over ~2 ms
    let slope = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(slope(&y) <= slope(&before[4_800..]) * 1.2, "no click: {} vs {}", slope(&y), slope(&before[4_800..]));
    assert!(rms(&y[480..]) < 1e-6, "held note faded out and stopped");
    assert_eq!(s.sample_map(0).zone(0).sample.len(), 48_000, "new sample is in");
    s.queue_midi(0, [0x90, 69, 100]);
    let y = render(&mut s, 9_600);
    assert!(rms(&y[4_800..]) > 0.02, "next note plays the new sample");
}

/// Multi-zone map via auto_map + custom tune/gain: key ranges, velocity layers, per-zone tune
/// and gain, and shared Arc<SampleData> when two zones point at the same file.
#[test]
fn multi_zone_key_velocity_tune_gain_and_sharing() {
    let dir = tmp_dir("zones");
    let c3_soft = sine_wav(&dir, "p_C3_01_soft.wav", 261.625_58, 48_000, 1.0);
    let c3_hard = sine_wav(&dir, "p_C3_02_hard.wav", 329.627_56, 48_000, 1.0);
    let g3 = sine_wav(&dir, "p_G3.wav", 391.995_44, 48_000, 1.0);
    let mut zones = schachtel_core::zones::auto_zones(&[g3.clone(), c3_hard.clone(), c3_soft.clone()]);
    assert_eq!(zones.len(), 3);
    zones[2].tune = 50.0;
    zones[2].gain_db = -6.0206;
    // Duplicate file in an extra high zone to prove SampleData is shared via Arc.
    let mut extra = zones[0].clone();
    extra.keys = [100, 127];
    extra.vels = [0, 127];
    zones.push(extra);

    let mut s = synth();
    s.table_loader().load_sample_blocking(0, Some(schachtel_core::SampleSource::Zones(zones.clone()))).unwrap();
    s.install_pending_tables();
    assert!(Arc::ptr_eq(&s.sample_map(0).zone(0).sample, &s.sample_map(0).zone(3).sample));

    for (p, v) in [(Pid::Osc1Type, 1.0), (Pid::Osc1Root, 60.0), (Pid::AmpVel, 0.0)] {
        s.set_param(p, v);
    }

    // Soft C3 -> zone 0 (261.63 Hz).
    s.queue_midi(0, [0x90, 60, 30]);
    let y0 = render(&mut s, 9_600);
    assert!((1200.0 * (zc_hz(&y0[2_400..]) / 261.625_58).log2()).abs() < 1.0);
    s.queue_midi(0, [0x80, 60, 0]);
    render(&mut s, 48_000);

    // Hard C3 -> zone 1 (329.63 Hz).
    s.queue_midi(0, [0x90, 60, 110]);
    let y1 = render(&mut s, 9_600);
    assert!((1200.0 * (zc_hz(&y1[2_400..]) / 329.627_56).log2()).abs() < 1.0);
    s.queue_midi(0, [0x80, 60, 0]);
    render(&mut s, 48_000);

    // G3 -> zone 2 (392 Hz + 50 ct, -6 dB ≈ 0.5x RMS of zone 0).
    s.queue_midi(0, [0x90, 67, 100]);
    let y2 = render(&mut s, 9_600);
    let target_hz = 391.995_44 * 2f32.powf(50.0 / 1200.0);
    assert!((1200.0 * (zc_hz(&y2[2_400..]) / target_hz).log2()).abs() < 1.0);
    let ratio = rms(&y2[2_400..]) / rms(&y0[2_400..]);
    assert!((ratio - 0.5).abs() < 0.03, "expected ~0.5 (-6 dB), got {ratio}");

    // Patch JSON round-trip preserves both single-file and multi-zone sources.
    let mut patch = schachtel_core::Patch::default();
    patch.blobs.samples[0] = Some(schachtel_core::SampleSource::Zones(zones));
    patch.blobs.samples[1] = Some(schachtel_core::SampleSource::File(c3_soft));
    let json = patch.to_json();
    let back = schachtel_core::Patch::from_json(&json).unwrap();
    assert_eq!(back.blobs.samples, patch.blobs.samples);
}

/// After a looped sampler note finishes its amp release, swapping the sample installs immediately
/// rather than waiting on the dead voice.
#[test]
fn swap_after_released_looped_note_installs_immediately() {
    let dir = tmp_dir("idle_swap");
    let mut s = sampler_synth(&dir);
    s.set_param(Pid::AmpRelease, 0.005);
    s.queue_midi(0, [0x90, 60, 100]);
    render(&mut s, 4_800);
    s.queue_midi(0, [0x80, 60, 0]);
    render(&mut s, 9_600);
    assert_eq!(s.active_voices(), 0);
    let other = sine_wav(&dir, "new.wav", 330.0, 48_000, 0.5);
    s.table_loader().load_sample_blocking(0, Some(other.into())).unwrap();
    s.install_pending_tables();
    assert_eq!(s.sample_map(0).zone(0).sample.len(), 24_000, "swapped immediately while idle");
}

/// AM self-feedback on a >0 dBFS float WAV stays finite and bounded (modulator clamped to [-1, 1]).
#[test]
fn am_feedback_with_hot_float_sample_stays_bounded() {
    let dir = tmp_dir("am_hot");
    let path = dir.join("hot.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for _ in 0..4_800 {
        w.write_sample(4.0f32).unwrap();
    }
    w.finalize().unwrap();
    let mut s = synth();
    s.table_loader().load_sample_blocking(0, Some(path.into())).unwrap();
    s.install_pending_tables();
    for (p, v) in [(Pid::Osc1Type, 1.0), (Pid::Osc1Loop, 1.0), (Pid::Osc1FmMode, 2.0), (Pid::Fb1, 1.0)] {
        s.set_param(p, v);
    }
    s.queue_midi(0, [0x90, 60, 100]);
    let y = render(&mut s, 48_000);
    let peak = y.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak.is_finite() && peak < 10.0, "AM feedback stayed bounded: {peak}");
}

#[test]
fn sample_missing_on_restore_loads_once_the_file_appears() {
    let dir = tmp_dir("retry");
    let path = dir.join("late.wav");
    let _ = std::fs::remove_file(&path);
    let mut s = synth();
    for (p, v) in [(Pid::Osc1Type, 1.0), (Pid::Osc1Root, 60.0), (Pid::Osc1Loop, 1.0)] {
        s.set_param(p, v);
    }
    // As on a project restore: fire-and-forget, the file is not there yet.
    s.table_loader().load_sample_detached(0, Some(path.clone().into()));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(s.table_loader().take_last_error().is_some(), "the missing file is reported");
    // The drive comes back: the file appears without a new load request.
    let written = sine_wav(&dir, "late.wav", 261.625_58, 48_000, 1.0);
    assert_eq!(written, path);
    let deadline = std::time::Instant::now() + schachtel_core::SAMPLE_RETRY_EVERY * 4;
    loop {
        s.install_pending_tables();
        s.reset();
        s.queue_midi(0, [0x90, 60, 100]);
        if rms(&render(&mut s, 4_800)[2_400..]) > 0.01 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the sample was not retried");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::fs::remove_dir_all(&dir).ok();
}

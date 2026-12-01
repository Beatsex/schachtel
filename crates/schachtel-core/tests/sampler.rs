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

//! The noise source in sample mode (`noise_smp`): keytrack, transpose, one shot vs loop, random
//! start per note, and the noise color unchanged without a sample or with the mode off.

use std::path::{Path, PathBuf};

use schachtel_core::tables::NOISE_SLOT;
use schachtel_core::{ModRoute, ModSource, ModTarget};
use schachtel_core::{Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn tmp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("schachtel-nsmp-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Float WAV at 48 kHz, `secs` long: a sine at `hz`, the right channel (if stereo) at half level.
fn sine_wav(dir: &Path, name: &str, hz: f32, secs: f32, channels: u16) -> PathBuf {
    let path = dir.join(name);
    let spec = hound::WavSpec {
        channels,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..(48_000.0 * secs) as usize {
        let x = 0.5 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin();
        w.write_sample(x).unwrap();
        if channels == 2 {
            w.write_sample(0.5 * x).unwrap();
        }
    }
    w.finalize().unwrap();
    path
}

/// Only the noise source sounding, at full level, centred, no tilt.
fn noise_synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    for (p, v) in [(Pid::Osc1On, 0.0), (Pid::NoiseOn, 1.0), (Pid::NoiseLevel, 1.0), (Pid::NoiseTone, 0.0)] {
        s.set_param(p, v);
    }
    s
}

fn load(s: &mut Synth, path: &Path) {
    s.table_loader().load_sample_blocking(NOISE_SLOT, Some(path.to_path_buf().into())).unwrap();
    s.install_pending_tables();
}

fn render(s: &mut Synth, samples: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; samples], vec![0.0; samples]);
    let mut start = 0;
    while start < samples {
        let end = (start + BLOCK).min(samples);
        s.process(&mut l[start..end], &mut r[start..end]);
        start = end;
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    (l, r)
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

fn cents(hz: f32, want: f32) -> f32 {
    1200.0 * (hz / want).log2()
}

/// Pitch of `note` with the 200 Hz sample loaded (rand 0 so every note starts at 0).
fn pitch_of(params: &[(Pid, f32)], note: u8) -> f32 {
    // One folder per call: tests run in parallel and would otherwise rewrite the same file.
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = tmp_dir(&format!("pitch{n}"));
    let mut s = noise_synth();
    load(&mut s, &sine_wav(&dir, "s200.wav", 200.0, 1.0, 1));
    s.set_param(Pid::NoiseSmp, 1.0);
    s.set_param(Pid::NoiseSmpRand, 0.0);
    for &(p, v) in params {
        s.set_param(p, v);
    }
    s.queue_midi(0, [0x90, note, 100]);
    let (l, _) = render(&mut s, 24_000);
    zc_hz(&l[2_400..20_000])
}

#[test]
fn keytrack_off_plays_the_recorded_pitch_for_every_note() {
    for note in [48, 60, 84] {
        let hz = pitch_of(&[], note);
        assert!(cents(hz, 200.0).abs() < 1.0, "note {note}: {hz} Hz");
    }
}

#[test]
fn keytrack_on_follows_the_note_from_c3() {
    let hz = pitch_of(&[(Pid::NoiseSmpKt, 1.0)], 72);
    assert!(cents(hz, 400.0).abs() < 1.0, "{hz} Hz");
    let hz = pitch_of(&[(Pid::NoiseSmpKt, 1.0)], 60);
    assert!(cents(hz, 200.0).abs() < 1.0, "{hz} Hz");
}

#[test]
fn pitch_and_fine_transpose() {
    let hz = pitch_of(&[(Pid::NoiseSmpPitch, 12.0)], 60);
    assert!(cents(hz, 400.0).abs() < 1.0, "+12: {hz} Hz");
    let hz = pitch_of(&[(Pid::NoiseSmpPitch, -12.0), (Pid::NoiseSmpFine, 50.0)], 60);
    assert!(cents(hz, 100.0 * 2f32.powf(0.5 / 12.0)).abs() < 1.0, "-12 +50 ct: {hz} Hz");
}

#[test]
fn noise_pitch_mod_target_transposes() {
    let dir = tmp_dir("mod");
    let mut s = noise_synth();
    load(&mut s, &sine_wav(&dir, "s200.wav", 200.0, 1.0, 1));
    s.set_param(Pid::NoiseSmp, 1.0);
    s.set_param(Pid::NoiseSmpRand, 0.0);
    // Macro 1 at full → +0.5 × 24 st = one octave up.
    s.set_param(Pid::Macro1, 1.0);
    s.set_mod_routes(&[ModRoute {
        src: ModSource::Macro1,
        dst: ModTarget::NoisePitch,
        amount: 0.5,
        ..ModRoute::default()
    }]);
    s.queue_midi(0, [0x90, 60, 100]);
    let (l, _) = render(&mut s, 24_000);
    let hz = zc_hz(&l[2_400..20_000]);
    assert!(cents(hz, 400.0).abs() < 2.0, "{hz} Hz");
}

#[test]
fn one_shot_falls_silent_and_loop_keeps_playing() {
    let dir = tmp_dir("oneshot");
    let path = sine_wav(&dir, "short.wav", 200.0, 0.1, 1);
    for one_shot in [true, false] {
        let mut s = noise_synth();
        load(&mut s, &path);
        s.set_param(Pid::NoiseSmp, 1.0);
        s.set_param(Pid::NoiseSmpRand, 0.0);
        s.set_param(Pid::NoiseSmpOneShot, if one_shot { 1.0 } else { 0.0 });
        s.queue_midi(0, [0x90, 60, 100]);
        let (l, _) = render(&mut s, 24_000);
        let (early, late) = (rms(&l[960..3_840]), rms(&l[14_400..24_000]));
        assert!(early > 0.1, "one shot {one_shot}: sounds at first ({early})");
        if one_shot {
            assert!(late < 1e-6, "one shot ends: {late}");
        } else {
            assert!(late > 0.8 * early, "loop keeps playing: {early} then {late}");
        }
    }
}

/// Position of the first upward zero crossing after the attack's first sample (the start phase).
fn first_rise(x: &[f32]) -> f32 {
    (2..x.len())
        .find(|&i| x[i - 1] < 0.0 && x[i] >= 0.0)
        .map_or(-1.0, |i| (i - 1) as f32 + x[i - 1] / (x[i - 1] - x[i]))
}

#[test]
fn random_start_differs_per_note_and_is_reproducible() {
    let dir = tmp_dir("rand");
    let path = sine_wav(&dir, "s173.wav", 173.0, 1.0, 1);
    let take = |rand: f32| {
        let mut s = noise_synth();
        load(&mut s, &path);
        s.set_param(Pid::NoiseSmp, 1.0);
        s.set_param(Pid::NoiseSmpRand, rand);
        let mut rises = Vec::new();
        for _ in 0..4 {
            s.queue_midi(0, [0x90, 60, 100]);
            rises.push(first_rise(&render(&mut s, 2_048).0));
            s.queue_midi(0, [0x80, 60, 0]);
            render(&mut s, 48_000);
        }
        rises
    };
    let a = take(1.0);
    assert!(a.windows(2).all(|w| (w[0] - w[1]).abs() > 0.5), "each note starts elsewhere: {a:?}");
    assert_eq!(a, take(1.0), "same notes, same starts");
    let z = take(0.0);
    // A 173 Hz sine from phase 0 first rises after one period.
    assert!(z.iter().all(|&r| (r - 48_000.0 / 173.0).abs() < 0.5), "rand 0: every note from the start: {z:?}");
}

#[test]
fn stereo_sample_keeps_its_channels() {
    let dir = tmp_dir("stereo");
    let mut s = noise_synth();
    load(&mut s, &sine_wav(&dir, "st.wav", 200.0, 1.0, 2));
    s.set_param(Pid::NoiseSmp, 1.0);
    s.set_param(Pid::NoiseSmpRand, 0.0);
    // Noise Stereo off has no effect in sample mode.
    s.set_param(Pid::NoiseStereo, 0.0);
    s.queue_midi(0, [0x90, 60, 100]);
    let (l, r) = render(&mut s, 24_000);
    let ratio = rms(&r[4_800..20_000]) / rms(&l[4_800..20_000]);
    assert!((ratio - 0.5).abs() < 0.01, "right at half level: {ratio}");
}

#[test]
fn color_noise_unchanged_without_a_sample_or_with_the_mode_off() {
    let dir = tmp_dir("color");
    let path = sine_wav(&dir, "s200.wav", 200.0, 1.0, 1);
    let take = |loaded: bool, mode: bool| {
        let mut s = noise_synth();
        if loaded {
            load(&mut s, &path);
        }
        s.set_param(Pid::NoiseSmp, if mode { 1.0 } else { 0.0 });
        s.queue_midi(0, [0x90, 60, 100]);
        render(&mut s, 9_600)
    };
    let reference = take(false, false);
    assert_eq!(take(true, false), reference, "sample loaded, mode off");
    assert_eq!(take(false, true), reference, "mode on, no sample");
    assert_ne!(take(true, true), reference, "mode on with a sample plays it");
}

#[test]
fn embedded_sample_plays_without_its_file_and_survives_the_preset() {
    use schachtel_core::patch::SampleSource;
    let dir = tmp_dir("embed");
    let wav = sine_wav(&dir, "emb.wav", 200.0, 1.0, 2);
    let data = schachtel_core::ir::embed_audio(&wav, 2, 10, 3 << 20).unwrap();
    std::fs::remove_file(&wav).unwrap();
    let src = SampleSource::Embedded { name: "emb.wav".into(), data };
    // Through the preset JSON, like a saved patch.
    let json = serde_json::to_string(&src).unwrap();
    let back: SampleSource = serde_json::from_str(&json).unwrap();
    assert_eq!(back, src);
    // Older shapes still parse.
    assert!(matches!(serde_json::from_str::<SampleSource>("\"/a/b.wav\"").unwrap(), SampleSource::File(_)));

    let mut s = noise_synth();
    s.table_loader().load_sample_blocking(NOISE_SLOT, Some(back)).unwrap();
    s.install_pending_tables();
    s.set_param(Pid::NoiseSmp, 1.0);
    s.set_param(Pid::NoiseSmpRand, 0.0);
    s.queue_midi(0, [0x90, 60, 100]);
    let (l, r) = render(&mut s, 24_000);
    let ratio = rms(&r[4_800..20_000]) / rms(&l[4_800..20_000]);
    assert!((ratio - 0.5).abs() < 0.02, "the stereo sample plays from the preset: {ratio}");
    assert!((zc_hz(&l[2_400..20_000]) - 200.0).abs() < 2.0);
}

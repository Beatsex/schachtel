//! Behavioural tests of the Synth (M0/M1).

use std::sync::Arc;

use schachtel_core::{Pid, Synth, TableRef};
use schachtel_dsp::spectrum::{alias_ratio_db, bh_magnitudes};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

/// Note event: (time in samples, status, note, velocity).
type Ev = (usize, u8, u8, u8);

fn render(synth: &mut Synth, events: &[Ev], samples: usize) -> (Vec<f32>, Vec<f32>) {
    let mut l = vec![0.0; samples];
    let mut r = vec![0.0; samples];
    let mut start = 0;
    while start < samples {
        let end = (start + BLOCK).min(samples);
        for &(t, s, d1, d2) in events {
            if t >= start && t < end {
                synth.queue_midi((t - start) as u32, [s, d1, d2]);
            }
        }
        synth.process(&mut l[start..end], &mut r[start..end]);
        start = end;
    }
    (l, r)
}

fn new_synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn max_delta(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn chord_is_finite_and_below_full_scale() {
    let mut s = new_synth();
    s.set_param(Pid::Osc1Pos, 0.5);
    let ev: Vec<Ev> = [48u8, 60, 72, 84].iter().map(|&n| (0, 0x90, n, 127)).collect();
    let (l, r) = render(&mut s, &ev, 48_000);
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    let p = peak(&l).max(peak(&r));
    assert!(p > 0.05 && p < 1.0, "peak {p}");
}

#[test]
fn idle_outputs_exact_silence() {
    let mut s = new_synth();
    let (l, r) = render(&mut s, &[], 4096);
    assert!(l.iter().chain(&r).all(|&v| v == 0.0));
    // A released note ends and the synth goes idle again.
    s.set_param(Pid::AmpRelease, 0.01);
    let (l, _) = render(&mut s, &[(0, 0x90, 60, 100), (1000, 0x80, 60, 0)], 48_000);
    assert!(peak(&l[..2000]) > 0.01);
    assert_eq!(s.active_voices(), 0);
    assert!(l[40_000..].iter().all(|&v| v == 0.0));
}

#[test]
fn saw_at_midi_108_is_alias_free() {
    let mut s = new_synth();
    // Position 0.5 sits exactly on the saw (halfway between frames 31 and 32 of Basic Shapes).
    s.set_param(Pid::Osc1Pos, 0.5);
    s.set_param(Pid::Osc1Pan, 0.0);
    let (l, _) = render(&mut s, &[(0, 0x90, 108, 127)], 4800 + (1 << 15));
    let x = &l[4800..];
    let f0 = 440.0 * 2f64.powf((108.0 - 69.0) / 12.0);
    let a = alias_ratio_db(x, f0, SR as f64);
    eprintln!("alias ratio at MIDI 108: {a:.1} dB");
    assert!(a < -60.0, "aliased energy only {a} dB below harmonics");
}

#[test]
fn stealing_20_notes_into_16_voices_is_click_free() {
    let mut s = new_synth();
    s.set_param(Pid::AmpAttack, 0.005);
    let mut ev: Vec<Ev> = (0..16).map(|i| (0, 0x90, 36 + i as u8, 100)).collect();
    let steal_at = 24_000;
    ev.extend((0..4).map(|i| (steal_at, 0x90, 52 + i as u8, 100)));
    let (l, r) = render(&mut s, &ev, 48_000);
    assert_eq!(s.active_voices(), 16);
    for x in [&l, &r] {
        let before = max_delta(&x[steal_at - 2400..steal_at]);
        let after = max_delta(&x[steal_at..steal_at + 2400]);
        eprintln!("max |Δ| before {before:.5} after {after:.5}");
        assert!(after < before * 1.5 + 1e-3, "click at steal point: {after} vs {before}");
    }
}

#[test]
fn hard_steal_would_be_detected() {
    // Sanity check of the click metric: an abrupt cut of one voice is far above the threshold.
    let mut s = new_synth();
    let (l, _) = render(&mut s, &[(0, 0x90, 40, 100)], 24_000);
    let mut cut = l.clone();
    for v in cut[12_000..].iter_mut() {
        *v = 0.0;
    }
    assert!(max_delta(&cut[11_000..13_000]) > 1.5 * max_delta(&l[11_000..13_000]));
}

#[test]
fn morph_position_changes_sound_and_sweeps_continuously() {
    let ev = [(0usize, 0x90u8, 45u8, 100u8)];
    let mut a = new_synth();
    let mut b = new_synth();
    b.set_param(Pid::Osc1Pos, 1.0);
    let (la, _) = render(&mut a, &ev, 9600);
    let (lb, _) = render(&mut b, &ev, 9600);
    let diff: f32 = la.iter().zip(&lb).map(|(x, y)| (x - y).powi(2)).sum::<f32>() / la.len() as f32;
    assert!(diff.sqrt() > 0.02, "position 0 and 1 sound the same");

    // Sweep 0 → 1 over 2 s in per-block steps; block boundaries must not jump.
    let mut s = new_synth();
    let total = 96_000;
    let mut l = vec![0.0; total];
    let mut r = vec![0.0; total];
    s.queue_midi(0, [0x90, 45, 100]);
    let mut boundary_max = 0.0f32;
    let mut prev = 0.0f32;
    for (bi, start) in (0..total).step_by(BLOCK).enumerate() {
        s.set_param(Pid::Osc1Pos, bi as f32 / (total / BLOCK) as f32);
        s.process(&mut l[start..start + BLOCK], &mut r[start..start + BLOCK]);
        if start > 0 {
            boundary_max = boundary_max.max((l[start] - prev).abs());
        }
        prev = l[start + BLOCK - 1];
    }
    let overall = max_delta(&l[2400..]);
    eprintln!("sweep: max boundary Δ {boundary_max:.5}, max Δ {overall:.5}");
    assert!(boundary_max <= overall + 1e-6);
    assert!(l.iter().all(|v| v.is_finite()));
}

fn write_wav(path: &std::path::Path, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for s in samples {
        w.write_sample(*s).unwrap();
    }
    w.finalize().unwrap();
}

fn tmp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("schachtel-test-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn oscillators_are_independent() {
    let dir = tmp_dir("indep");
    // Single-cycle square (600 samples, resampled to 2048).
    let square: Vec<f32> = (0..600).map(|i| if i < 300 { 0.8 } else { -0.8 }).collect();
    let path = dir.join("square.wav");
    write_wav(&path, &square);

    let mut s = new_synth();
    s.table_loader().load_blocking(1, TableRef::File { path: path.clone() }).unwrap();
    s.install_pending_tables();
    assert_eq!(s.table(0).name(), "Basic Shapes");
    assert_eq!(s.table(1).name(), "square");

    let ev = [(0usize, 0x90u8, 57u8, 100u8)];
    // Osc 1 alone, twice: once with untouched osc 2 params, once with osc 2 params changed (off).
    let (a, _) = render(&mut s, &ev, 9600);
    let mut s2 = new_synth();
    s2.table_loader().load_blocking(1, TableRef::File { path: path.clone() }).unwrap();
    for (p, v) in [(Pid::Osc2Pos, 0.7), (Pid::Osc2Unison, 7.0), (Pid::Osc2Semi, 5.0), (Pid::Osc2Level, 1.0)] {
        s2.set_param(p, v);
    }
    let (b, _) = render(&mut s2, &ev, 9600);
    assert_eq!(a, b, "osc 2 settings leaked into osc 1");

    // Osc 2 alone with its own table sounds different from osc 1 alone.
    let mut s3 = new_synth();
    s3.table_loader().load_blocking(1, TableRef::File { path }).unwrap();
    s3.set_param(Pid::Osc1On, 0.0);
    s3.set_param(Pid::Osc2On, 1.0);
    let (c, _) = render(&mut s3, &ev, 9600);
    let diff: f32 = a.iter().zip(&c).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.len() as f32;
    assert!(diff > 0.01, "osc 2 did not use its own table");
}

#[test]
fn slots_loading_the_same_file_share_one_table() {
    let dir = tmp_dir("share");
    let saw: Vec<f32> = (0..2048 * 2).map(|i| ((i % 2048) as f32 / 1024.0) - 1.0).collect();
    let path = dir.join("saw2.wav");
    write_wav(&path, &saw);
    let mut s = new_synth();
    let loader = s.table_loader();
    loader.load_blocking(0, TableRef::File { path: path.clone() }).unwrap();
    loader.load_blocking(2, TableRef::File { path }).unwrap();
    s.install_pending_tables();
    assert!(Arc::ptr_eq(s.table(0), s.table(2)));
    assert_eq!(s.table(0).num_frames(), 2);
    assert!(!Arc::ptr_eq(s.table(0), s.table(1)));
}

#[test]
fn bad_table_files_report_errors() {
    let dir = tmp_dir("bad");
    let s = new_synth();
    let missing = s.table_loader().load_blocking(0, TableRef::File { path: dir.join("nope.wav") });
    assert!(missing.is_err());
    let odd = dir.join("odd.wav");
    write_wav(&odd, &vec![0.1; 2048 * 5 + 5]);
    assert!(s.table_loader().load_blocking(0, TableRef::File { path: odd }).is_err());
    std::fs::write(dir.join("garbage.wav"), b"RIFF....not a wav").unwrap();
    assert!(s.table_loader().load_blocking(0, TableRef::File { path: dir.join("garbage.wav") }).is_err());
}

#[test]
fn dropped_audio_imports_as_wavetables_in_every_mode() {
    use schachtel_core::WtImport;
    let dir = tmp_dir("import-modes");
    // 110 Hz tone with three harmonics, 1 s.
    let sr = 48_000.0f32;
    let tone: Vec<f32> = (0..48_000)
        .map(|i| {
            let ph = std::f32::consts::TAU * 110.0 * i as f32 / sr;
            0.5 * ph.sin() + 0.25 * (2.0 * ph).sin() + 0.1 * (3.0 * ph).sin()
        })
        .collect();
    let path = dir.join("tone.wav");
    write_wav(&path, &tone);
    let mut s = new_synth();
    let loader = s.table_loader();
    for import in [
        WtImport::PitchAverage,
        WtImport::PitchFollow,
        WtImport::ZeroSnap,
        WtImport::Fft { size: 512 },
        WtImport::Fft { size: 2048 },
        WtImport::FrameSize { samples: 436 },
    ] {
        loader.load_blocking(1, TableRef::Import { path: path.clone(), import }).unwrap();
        s.install_pending_tables();
        assert!(s.table(1).num_frames() > 10, "{import:?}: {} frames", s.table(1).num_frames());
        assert_eq!(s.table(1).name(), "tone");
        let (out, _) = render(&mut s, &[(0usize, 0x90u8, 57u8, 100u8)], 4800);
        assert!(out.iter().all(|v| v.is_finite()) && out.iter().any(|v| v.abs() > 1e-3), "{import:?} renders");
    }
    // Several short files: one single-cycle frame each.
    let a: Vec<f32> = (0..600).map(|i| if i < 300 { 0.8 } else { -0.8 }).collect();
    let b: Vec<f32> = (0..600).map(|i| (i as f32 / 300.0) - 1.0).collect();
    let (pa, pb) = (dir.join("sq.wav"), dir.join("saw.wav"));
    write_wav(&pa, &a);
    write_wav(&pb, &b);
    loader.load_blocking(2, TableRef::Cycles { paths: vec![pa, pb] }).unwrap();
    s.install_pending_tables();
    assert_eq!(s.table(2).num_frames(), 2);
    // Silence has no pitch and no spectrum: an error, not a panic.
    let quiet = dir.join("quiet.wav");
    write_wav(&quiet, &vec![0.0; 20_000]);
    assert!(loader.load_blocking(0, TableRef::Import { path: quiet.clone(), import: WtImport::PitchFollow }).is_err());
    assert!(loader.load_blocking(0, TableRef::Import { path: quiet, import: WtImport::Fft { size: 1024 } }).is_err());
}

#[test]
fn import_and_cycles_table_refs_round_trip_through_presets() {
    use schachtel_core::{Patch, WtImport};
    let mut p = Patch::default();
    p.blobs.wavetables[0] = TableRef::Import { path: "/x/vox.flac".into(), import: WtImport::Fft { size: 1024 } };
    p.blobs.wavetables[1] = TableRef::Cycles { paths: vec!["/x/a.wav".into(), "/x/b.aif".into()] };
    p.blobs.wavetables[2] = TableRef::Import { path: "/x/bass.wav".into(), import: WtImport::PitchFollow };
    let back = Patch::from_json(&p.to_json()).unwrap();
    assert_eq!(back.blobs.wavetables, p.blobs.wavetables);
}

#[test]
fn crafted_table_sources_fail_cleanly_and_unknown_kinds_load() {
    use schachtel_core::{Patch, WtImport};
    let dir = tmp_dir("crafted");
    let path = dir.join("tone.wav");
    let tone: Vec<f32> = (0..20_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    write_wav(&path, &tone);
    let s = new_synth();
    let loader = s.table_loader();
    for import in [WtImport::FrameSize { samples: 0 }, WtImport::FrameSize { samples: 1_000_000 }] {
        assert!(loader.load_blocking(0, TableRef::Import { path: path.clone(), import }).is_err(), "{import:?}");
    }
    // A crafted FFT size is clamped to a power of two in range, never a panic.
    for size in [0, 300, 1 << 30] {
        let _ = loader.load_blocking(0, TableRef::Import { path: path.clone(), import: WtImport::Fft { size } });
    }
    assert!(loader.load_blocking(0, TableRef::Cycles { paths: vec![] }).is_err());
    // The worker survives all of that.
    assert!(loader.load_blocking(0, TableRef::File { path }).is_ok());
    // A table kind from a newer version loads as the default table instead of failing the preset.
    let mut p = Patch::default();
    p.blobs.wavetables[1] = TableRef::Builtin { name: "Basic Shapes".into() };
    let json = p.to_json().replacen(r#""kind": "builtin""#, r#""kind": "from_the_future""#, 1);
    let back = Patch::from_json(&json).unwrap();
    assert!(back.blobs.wavetables.contains(&TableRef::Unknown));
    assert!(loader.load_blocking(1, TableRef::Unknown).is_ok());
}

#[test]
fn pitch_follow_survives_a_fade_out_tail() {
    use schachtel_core::WtImport;
    let dir = tmp_dir("fade");
    let sr = 48_000.0f32;
    // 0.5 s of a 220 Hz tone, then a 1 s fade to silence and a low-passed hum.
    let s: Vec<f32> = (0..72_000)
        .map(|i| {
            let ph = std::f32::consts::TAU * 220.0 * i as f32 / sr;
            let env = if i < 24_000 { 1.0 } else { (1.0 - (i - 24_000) as f32 / 48_000.0).max(0.0).powi(3) };
            env * (0.6 * ph.sin() + 0.2 * (2.0 * ph).sin())
        })
        .collect();
    let path = dir.join("fade.wav");
    write_wav(&path, &s);
    let mut syn = new_synth();
    syn.table_loader().load_blocking(0, TableRef::Import { path, import: WtImport::PitchFollow }).unwrap();
    syn.install_pending_tables();
    assert!(syn.table(0).num_frames() > 50);
}

/// Peak frequency via parabolic interpolation on a Blackman-Harris spectrum.
fn peak_hz(x: &[f32]) -> f64 {
    let m = bh_magnitudes(x);
    let (k, _) = m.iter().enumerate().skip(2).fold((0, 0.0f32), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
    let (a, b, c) = (m[k - 1].ln() as f64, m[k].ln() as f64, m[k + 1].ln() as f64);
    let delta = 0.5 * (a - c) / (a - 2.0 * b + c);
    (k as f64 + delta) * SR as f64 / x.len() as f64
}

#[test]
fn sub_is_exactly_one_or_two_octaves_below_osc1() {
    for (oct, div) in [(0.0, 2.0), (1.0, 4.0)] {
        let mut s = new_synth();
        s.set_param(Pid::Osc1On, 0.0);
        s.set_param(Pid::SubOn, 1.0);
        s.set_param(Pid::SubOct, oct);
        s.set_param(Pid::Osc1Semi, 3.0); // the sub follows osc 1's tuning
        let (l, _) = render(&mut s, &[(0, 0x90, 69, 100)], 4800 + (1 << 16));
        let f = peak_hz(&l[4800..]);
        let expected = 440.0 * 2f64.powf(3.0 / 12.0) / div;
        assert!((f / expected - 1.0).abs() < 2e-4, "sub at {f} Hz, expected {expected}");
    }
}

#[test]
fn every_sub_shape_and_noise_color_renders() {
    for shape in 0..4 {
        for color in 0..3 {
            let mut s = new_synth();
            s.set_param(Pid::SubOn, 1.0);
            s.set_param(Pid::SubShape, shape as f32);
            s.set_param(Pid::NoiseOn, 1.0);
            s.set_param(Pid::NoiseColor, color as f32);
            s.set_param(Pid::NoiseTone, 0.7);
            let (l, r) = render(&mut s, &[(0, 0x90, 50, 100)], 9600);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()));
            assert!(peak(&l) > 0.01 && peak(&l) < 1.0);
        }
    }
}

#[test]
fn unison_spreads_stereo_and_respects_quality() {
    let mut s = new_synth();
    s.set_param(Pid::Osc1Unison, 8.0);
    s.set_param(Pid::Osc1Width, 1.0);
    s.set_param(Pid::Osc1Pos, 0.5);
    let (l, r) = render(&mut s, &[(0, 0x90, 50, 100)], 9600);
    let diff: f32 = l.iter().zip(&r).map(|(a, b)| (a - b).abs()).sum();
    assert!(diff > 1.0, "unison width has no stereo effect");
    // Eco renders too (linear interpolation, unison capped at 4).
    s.set_param(Pid::Quality, 0.0);
    let (l2, _) = render(&mut s, &[(0, 0x90, 52, 100)], 4800);
    assert!(l2.iter().all(|v| v.is_finite()));
}

#[test]
fn pitch_bend_and_sustain_and_all_sound_off() {
    let mut s = new_synth();
    // Bend +2 st: A4 → B4.
    let (l, _) = render(&mut s, &[(0, 0xE0, 0x7F, 0x7F), (0, 0x90, 69, 100)], 4800 + (1 << 15));
    let f = peak_hz(&l[4800..]);
    let expected = 440.0 * 2f64.powf(2.0 * 8191.0 / 8192.0 / 12.0);
    assert!((f / expected - 1.0).abs() < 5e-4, "bent pitch {f}, expected {expected}");

    let mut s = new_synth();
    s.set_param(Pid::AmpRelease, 0.01);
    // Sustain pedal holds the note after note-off.
    let ev = [(0, 0xB0, 64, 127), (0, 0x90, 60, 100), (1000, 0x80, 60, 0)];
    render(&mut s, &ev, 24_000);
    assert_eq!(s.active_voices(), 1);
    render(&mut s, &[(0, 0xB0, 64, 0)], 24_000);
    assert_eq!(s.active_voices(), 0);
    // All sound off frees everything within a few ms.
    render(&mut s, &[(0, 0x90, 60, 100), (0, 0x90, 64, 100)], 4800);
    assert_eq!(s.active_voices(), 2);
    let (l, _) = render(&mut s, &[(0, 0xB0, 120, 0)], 4800);
    assert_eq!(s.active_voices(), 0);
    assert!(l[200..].iter().all(|&v| v == 0.0));
}

/// Max |Δ| right around `at` must not exceed the steady-state max |Δ| of `steady` by much.
fn assert_no_step(x: &[f32], at: usize, steady: std::ops::Range<usize>, what: &str) {
    let around = max_delta(&x[at - 64..at + 256]);
    let reference = max_delta(&x[steady]);
    eprintln!("{what}: max |Δ| around change {around:.5}, steady {reference:.5}");
    assert!(around <= reference * 1.3 + 1e-4, "{what}: step {around} vs steady {reference}");
}

/// Render a held note and call `change` at sample `at` (a block boundary).
fn render_with_change(setup: impl Fn(&mut Synth), change: impl Fn(&mut Synth), at: usize, total: usize) -> Vec<f32> {
    let mut s = new_synth();
    setup(&mut s);
    let mut l = vec![0.0; total];
    let mut r = vec![0.0; total];
    s.queue_midi(0, [0x90, 45, 100]);
    for start in (0..total).step_by(BLOCK) {
        if start == at {
            change(&mut s);
        }
        s.process(&mut l[start..start + BLOCK], &mut r[start..start + BLOCK]);
    }
    l
}

#[test]
fn unison_count_change_is_click_free() {
    let at = 128 * 100;
    let l = render_with_change(
        |s| {
            s.set_param(Pid::Osc1Pos, 0.25);
            s.set_param(Pid::Osc1Width, 0.0);
        },
        |s| s.set_param(Pid::Osc1Unison, 8.0),
        at,
        128 * 200,
    );
    assert_no_step(&l, at, at + 2000..at + 12000, "unison 1 → 8");
}

#[test]
fn source_on_off_and_sustain_changes_are_click_free() {
    let at = 128 * 100;
    let total = 128 * 200;
    let l = render_with_change(|_| {}, |s| s.set_param(Pid::Osc1On, 0.0), at, total);
    assert_no_step(&l, at, 2000..at - 1000, "osc 1 off");
    let l = render_with_change(|s| s.set_param(Pid::SubOn, 0.0), |s| s.set_param(Pid::SubOn, 1.0), at, total);
    assert_no_step(&l, at, at + 2000..total, "sub on");
    let l = render_with_change(|s| s.set_param(Pid::AmpDecay, 0.05), |s| s.set_param(Pid::AmpSustain, 0.1), at, total);
    assert_no_step(&l, at, 4000..at - 1000, "sustain 0.8 → 0.1");
}

#[test]
fn short_and_stolen_notes_still_sound() {
    // Note-on and note-off on the same sample.
    let mut s = new_synth();
    let (l, _) = render(&mut s, &[(0, 0x90, 60, 100), (0, 0x80, 60, 0)], 9600);
    assert!(peak(&l) > 0.01, "zero-length note was silent");

    // 16 held voices; a 17th note is pressed and released within the 2 ms steal fade.
    let mut s = new_synth();
    let mut ev: Vec<Ev> = (0..16).map(|i| (0, 0x90, 30 + i as u8, 100)).collect();
    ev.push((24_000, 0x90, 90, 127));
    ev.push((24_010, 0x80, 90, 0));
    let (with_short, _) = render(&mut s, &ev, 36_000);
    let mut s = new_synth();
    let (without, _) = render(&mut s, &ev[..16], 36_000);
    // The short note (A6) adds energy right after the steal fade.
    let diff: f32 = with_short[24_100..26_000].iter().zip(&without[24_100..26_000]).map(|(a, b)| (a - b).abs()).sum();
    assert!(diff > 1.0, "stolen-then-released note never sounded ({diff})");
}

#[test]
fn retrigger_with_new_velocity_is_click_free() {
    let at = 128 * 100;
    let l = render_with_change(|_| {}, |s| s.queue_midi(0, [0x90, 45, 20]), at, 128 * 200);
    assert_no_step(&l, at, 2000..at - 1000, "retrigger 100 → 20");
}

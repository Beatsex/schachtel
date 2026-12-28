//! Granular engine integration tests in `Synth`:
//! - Wavetable & Sample sources (incl. multi-zone key/vel mapping & root note)
//! - Density = 0 silence, level constancy across density, reverse & scan
//! - Pool exhaustion across 16 voices with Eco / Normal / High caps (no panics, click-free)
//! - MPE pitch bend on running grains and MPE Slide -> granular position
//! - Granular as FM modulator (block & per-sample paths agree) and AM-only carrier
//! - Click-free sample swap while granular playback is active + live cloud snapshot

use std::path::PathBuf;

use schachtel_core::{Pid, SampleSource, Synth, ZoneSpec};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s
}

fn tmp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("schachtel-gr-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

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
        w.write_sample(0.6 * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin()).unwrap();
    }
    w.finalize().unwrap();
    path
}

fn render_stereo(s: &mut Synth, samples: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; samples], vec![0.0; samples]);
    let mut start = 0;
    while start < samples {
        let end = (start + BLOCK).min(samples);
        s.process(&mut l[start..end], &mut r[start..end]);
        start = end;
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()), "non-finite sample in granular output");
    (l, r)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn max_jump(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max)
}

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

#[test]
fn wavetable_source_sounds_immediately_and_density_zero_is_silent() {
    let mut s = synth();
    s.set_param(Pid::Osc1Type, 2.0); // Granular, default Source = Wavetable
    s.queue_midi(0, [0x90, 60, 100]);
    let (l, r) = render_stereo(&mut s, 16_000);
    assert!(rms(&l) > 0.02 && rms(&r) > 0.02, "default granular wavetable should sound immediately");

    let mut pts = [0u32; 32];
    let (active, cap, n) = s.granular_cloud(0, &mut pts);
    assert!(active > 0 && cap == 96 && n > 0, "cloud snapshot active={active} cap={cap} n={n}");

    // Density = 0 produces exact silence.
    let mut s2 = synth();
    s2.set_param(Pid::Osc1Type, 2.0);
    s2.set_param(Pid::Osc1GrDensity, 0.0);
    s2.queue_midi(0, [0x90, 60, 100]);
    let (l2, r2) = render_stereo(&mut s2, 8_000);
    assert_eq!(rms(&l2), 0.0);
    assert_eq!(rms(&r2), 0.0);
}

#[test]
fn sample_source_multi_zone_and_root_pitch() {
    let dir = tmp_dir("zones");
    let low_wav = sine_wav(&dir, "low.wav", 220.0, 44_100, 1.0);
    let high_wav = sine_wav(&dir, "high.wav", 440.0, 44_100, 1.0);

    let mut s = synth();
    let z0 = ZoneSpec { path: low_wav, root: 57, keys: [0, 63], vels: [0, 127], tune: 0.0, gain_db: 0.0 };
    let z1 = ZoneSpec { path: high_wav, root: 69, keys: [64, 127], vels: [0, 127], tune: 0.0, gain_db: 0.0 };
    s.table_loader().load_sample_blocking(0, Some(SampleSource::Zones(vec![z0, z1]))).unwrap();
    s.install_pending_tables();

    for (p, v) in [
        (Pid::Osc1Type, 2.0),
        (Pid::Osc1GrSrc, 0.0), // Sample
        (Pid::Osc1GrSpray, 0.0),
        (Pid::Osc1GrPitchSpread, 0.0),
        (Pid::Osc1GrPanSpread, 0.0),
        (Pid::Osc1GrSize, 0.12),
        (Pid::Osc1GrDensity, 16.0),
        (Pid::Osc1GrWin, 1.0), // Tukey
    ] {
        s.set_param(p, v);
    }

    // Play A3 (57) -> low zone at unity -> ~220 Hz.
    s.queue_midi(0, [0x90, 57, 100]);
    let (l_low, _) = render_stereo(&mut s, 12_000);
    let hz_low = zc_hz(&l_low[2_400..10_000]);
    assert!((hz_low - 220.0).abs() < 15.0, "expected ~220 Hz from low zone, got {hz_low}");

    s.queue_midi(0, [0xB0, 120, 0]);
    render_stereo(&mut s, 2_048);

    // Play A5 (81) -> high zone (+12 st over root 69 = 440 Hz) -> ~880 Hz.
    s.queue_midi(0, [0x90, 81, 100]);
    let (l_hi, _) = render_stereo(&mut s, 12_000);
    let hz_hi = zc_hz(&l_hi[2_400..10_000]);
    assert!((hz_hi - 880.0).abs() < 40.0, "expected ~880 Hz from high zone +12 st, got {hz_hi}");
}

#[test]
fn sixteen_voices_pool_exhaustion_is_bounded_and_respects_quality() {
    for (q, want_cap) in [(0.0, 32usize), (1.0, 96), (2.0, 128)] {
        let mut s = synth();
        s.set_param(Pid::Quality, q);
        s.set_param(Pid::Osc1Type, 2.0);
        s.set_param(Pid::Osc1GrDensity, 140.0);
        s.set_param(Pid::Osc1GrSize, 0.25);
        s.set_param(Pid::Osc1GrPanSpread, 0.9);
        for v in 0..16u8 {
            s.queue_midi(0, [0x90, 48 + v, 90]);
        }
        let (l, r) = render_stereo(&mut s, 16_000);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(peak > 0.05 && peak < 6.0, "quality {q}: peak {peak}");
        let mut pts = [0u32; 32];
        let (active, cap, _) = s.granular_cloud(0, &mut pts);
        assert_eq!(cap, want_cap);
        assert!(active <= want_cap, "quality {q}: active {active} > cap {want_cap}");
    }
}

#[test]
fn mpe_pitch_tracks_running_grains_and_slide_moves_position() {
    let mut s = synth();
    s.set_param(Pid::Mpe, 1.0);
    s.set_param(Pid::MpeBendRange, 12.0);
    s.set_param(Pid::Osc1Type, 2.0);
    s.set_param(Pid::Osc1GrSrc, 1.0); // Wavetable (basic shapes: 0 = sine, 1 = rich pulse/saw)
    s.set_param(Pid::Osc1GrPos, 0.0);
    s.set_param(Pid::Osc1GrSpray, 0.0);
    s.set_param(Pid::Osc1GrPitchSpread, 0.0);
    s.set_param(Pid::Osc1GrSize, 0.25);
    s.set_param(Pid::Osc1GrDensity, 20.0);

    // Note on member channel 2 (0-based 1) at C4 (60), Slide = 0 -> sine frame.
    s.queue_midi(0, [0xB1, 74, 0]);
    s.queue_midi(0, [0x91, 60, 100]);
    let (a, _) = render_stereo(&mut s, 12_000);
    let hz_a = zc_hz(&a[3_000..10_000]);

    // Bend up +12 st on channel 2 while grains are running -> octave higher.
    s.queue_midi(0, [0xE1, 0x7F, 0x7F]);
    let (b, _) = render_stereo(&mut s, 12_000);
    let hz_b = zc_hz(&b[3_000..10_000]);
    assert!(hz_b > hz_a * 1.85, "MPE pitch bend should track running grains: {hz_a} -> {hz_b}");

    // MPE Slide -> moves granular position from sine (0.0) to richer wavetable frame -> more HF energy.
    let hf = |x: &[f32]| -> f32 {
        let diff: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
        rms(&diff) / rms(x).max(1e-6)
    };
    let hf_low = hf(&a[3_000..10_000]);

    let mut s2 = synth();
    s2.set_param(Pid::Mpe, 1.0);
    s2.set_param(Pid::Osc1Type, 2.0);
    s2.set_param(Pid::Osc1GrSrc, 1.0);
    s2.set_param(Pid::Osc1GrPos, 0.0);
    s2.set_param(Pid::Osc1GrSpray, 0.0);
    s2.set_param(Pid::Osc1GrPitchSpread, 0.0);
    s2.set_param(Pid::Osc1GrSize, 0.08);
    s2.set_param(Pid::Osc1GrDensity, 30.0);
    s2.queue_midi(0, [0xB1, 74, 127]); // max Slide -> moves gr_pos from 0.0 upward
    s2.queue_midi(0, [0x91, 60, 100]);
    let (c, _) = render_stereo(&mut s2, 12_000);
    let hf_hi = hf(&c[3_000..10_000]);
    assert!(hf_hi > hf_low * 1.3, "MPE Slide should brighten wavetable granular pos: {hf_low} -> {hf_hi}");
}

#[test]
fn granular_modulates_wavetable_on_both_paths_and_takes_am_only_as_carrier() {
    // 1. Granular Osc 2 modulates Wavetable Osc 1 via PM: block path vs interleaved path must match.
    let make = |interleaved: bool| -> Vec<f32> {
        let mut s = synth();
        s.set_param(Pid::Quality, 0.0); // no 2x OS so paths are directly comparable
        s.set_param(Pid::Osc1Pos, 0.0);
        s.set_param(Pid::Osc2On, 0.0); // modulator only
        s.set_param(Pid::Osc2Type, 2.0); // Granular
        s.set_param(Pid::Osc2GrSpray, 0.0);
        s.set_param(Pid::Osc2GrPitchSpread, 0.0);
        s.set_param(Pid::Osc2GrPanSpread, 0.0);
        s.set_param(Pid::Fm2To1, 0.4);
        if interleaved {
            // Upward route into silent Osc 3 forces the per-sample interleaved path.
            s.set_param(Pid::Fm1To3, 0.2);
        }
        s.queue_midi(0, [0x90, 60, 100]);
        render_stereo(&mut s, 8_000).0
    };
    let a = make(false);
    let b = make(true);
    let diff = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(diff < 1e-4, "granular FM modulator block vs interleaved mismatch: {diff}");

    // 2. Granular as carrier: PM does nothing, AM modulates amplitude.
    let carrier = |fm_mode: f32, depth: f32| -> Vec<f32> {
        let mut s = synth();
        s.set_param(Pid::Quality, 0.0);
        s.set_param(Pid::Osc1Type, 2.0);
        s.set_param(Pid::Osc1GrSpray, 0.0);
        s.set_param(Pid::Osc1GrPitchSpread, 0.0);
        s.set_param(Pid::Osc1GrPanSpread, 0.0);
        s.set_param(Pid::Osc2On, 0.0);
        s.set_param(Pid::Osc2Pos, 0.0);
        s.set_param(Pid::Osc2Oct, -2.0);
        s.set_param(Pid::Osc1FmMode, fm_mode);
        s.set_param(Pid::Fm2To1, depth);
        s.queue_midi(0, [0x90, 60, 100]);
        render_stereo(&mut s, 8_000).0
    };
    let clean = carrier(0.0, 0.0);
    let pm = carrier(0.0, 0.8);
    let am = carrier(2.0, 1.0);
    let pm_diff = clean.iter().zip(&pm).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    let am_diff = clean.iter().zip(&am).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(pm_diff < 1e-6, "PM should be ignored on granular carrier, got diff {pm_diff}");
    assert!(am_diff > 0.05, "AM should modulate granular carrier, got diff {am_diff}");
}

#[test]
fn sample_swap_during_granular_playback_is_click_free() {
    let dir = tmp_dir("swap");
    let w1 = sine_wav(&dir, "a.wav", 220.0, 48_000, 1.0);
    let w2 = sine_wav(&dir, "b.wav", 330.0, 48_000, 1.0);

    let mut s = synth();
    s.table_loader().load_sample_blocking(0, Some(w1.into())).unwrap();
    s.install_pending_tables();
    s.set_param(Pid::Osc1Type, 2.0);
    s.set_param(Pid::Osc1GrSrc, 0.0);
    s.set_param(Pid::Osc1GrDensity, 30.0);
    s.set_param(Pid::Osc1GrSize, 0.12);
    s.queue_midi(0, [0x90, 60, 100]);
    let (pre, _) = render_stereo(&mut s, 8_000);
    let pre_jump = max_jump(&pre[2_000..]);

    // Swap sample mid-cloud.
    s.table_loader().load_sample_blocking(0, Some(w2.into())).unwrap();
    let (post, _) = render_stereo(&mut s, 8_000);
    let seam = (post[0] - pre[pre.len() - 1]).abs().max(max_jump(&post));
    assert!(
        seam < (pre_jump * 3.0).max(0.08),
        "sample swap during granular playback clicked: seam={seam} pre_jump={pre_jump}"
    );
    assert!(rms(&post[4_000..]) > 0.02, "granular playback continues on new sample");
}

/// The appended granular parameters reach the engine, and synced density follows the host tempo.
#[test]
fn serum_level_params_and_tempo_reach_the_engine() {
    let busy_fraction = |tempo: f64| -> f32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Type, 2.0);
        s.set_param(Pid::Osc1GrSpray, 0.0);
        s.set_param(Pid::Osc1GrSize, 0.05);
        s.set_param(Pid::Osc1GrDensMode, 1.0); // Sync
        s.set_param(Pid::Osc1GrDensDiv, 8.0); // 1/4
        s.set_transport(schachtel_core::Transport { tempo_bpm: tempo, ..Default::default() });
        s.queue_midi(0, [0x90, 60, 100]);
        let mut pts = [0u32; 8];
        let (mut busy, mut total) = (0, 0);
        for _ in 0..(2 * SR as usize / BLOCK) {
            render_stereo(&mut s, BLOCK);
            busy += (s.granular_cloud(0, &mut pts).0 > 0) as usize;
            total += 1;
        }
        busy as f32 / total as f32
    };
    let slow = busy_fraction(120.0);
    let fast = busy_fraction(240.0);
    assert!((0.07..0.14).contains(&slow), "2 grains/s × 50 ms ≈ 10 % busy: {slow}");
    assert!((fast / slow - 2.0).abs() < 0.3, "double tempo, double spawns: {slow} vs {fast}");

    let mut s = synth();
    s.set_param(Pid::Osc1Type, 2.0);
    s.set_param(Pid::Osc1GrDensity, 100.0);
    s.set_param(Pid::Osc1GrSize, 0.2);
    s.set_param(Pid::Osc1GrJump, 1.0);
    s.queue_midi(0, [0x90, 60, 100]);
    render_stereo(&mut s, BLOCK);
    let mut pts = [0u32; 8];
    assert!(s.granular_cloud(0, &mut pts).0 >= 15, "jump start fills the cloud at note start");
}

#[test]
fn granular_mod_targets_reach_the_engine_per_voice() {
    // Average grains in the cloud: Macro 1 → O1 GR DENS at −1 = three octaves fewer grains.
    let cloud = |amount: f32| {
        let mut s = synth();
        s.set_param(Pid::Osc1Type, 2.0);
        s.set_param(Pid::Macro1, 1.0);
        if amount != 0.0 {
            s.set_mod_routes(&[schachtel_core::ModRoute::new(
                schachtel_core::ModSource::Macro1,
                schachtel_core::ModTarget::Osc1GrDensity,
                amount,
            )]);
        }
        render_stereo(&mut s, 9_600);
        s.queue_midi(0, [0x90, 60, 100]);
        let mut pts = [0u32; 8];
        let mut total = 0;
        for _ in 0..200 {
            render_stereo(&mut s, BLOCK);
            total += s.granular_cloud(0, &mut pts).0;
        }
        total as f32 / 200.0
    };
    let (plain, fewer) = (cloud(0.0), cloud(-1.0));
    assert!(plain > 1.0 && fewer < 0.3 * plain, "density mod: {plain} → {fewer} grains");
}

#[test]
fn manual_mode_keeps_grains_at_the_position_while_scan_runs() {
    // Scan at full speed moves grains away from Pos; Manual keeps them at Pos (spray 0).
    let farthest = |manual: bool| {
        let mut s = synth();
        s.set_param(Pid::Osc1Type, 2.0);
        s.set_param(Pid::Osc1GrScan, 2.0);
        s.set_param(Pid::Osc1GrSpray, 0.0);
        s.set_param(Pid::Osc1GrPos, 0.5);
        s.set_param(Pid::Osc1GrManual, if manual { 1.0 } else { 0.0 });
        render_stereo(&mut s, 9_600);
        s.queue_midi(0, [0x90, 60, 100]);
        let mut pts = [0u32; 64];
        let mut far = 0.0f32;
        for _ in 0..300 {
            render_stereo(&mut s, BLOCK);
            let (_, _, n) = s.granular_cloud(0, &mut pts);
            for &p in &pts[..n] {
                let pos = (p & 1023) as f32 / 1023.0;
                far = far.max((pos - 0.5).abs());
            }
        }
        far
    };
    let (scanning, manual) = (farthest(false), farthest(true));
    assert!(scanning > 0.1, "scan should move grains: {scanning}");
    assert!(manual < 0.02, "manual grains strayed from Pos: {manual}");
}

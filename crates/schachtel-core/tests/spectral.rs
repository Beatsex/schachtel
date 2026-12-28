//! Spectral engine integration tests in `Synth`:
//! - Wavetable & Sample sources (incl. multi-zone key/vel mapping & root note)
//! - Host latency reporting (`SPECTRAL_LATENCY` while selected or sounding in release, `0` otherwise)
//! - Freeze, Blur, Bin Shift, Tilt, Lo/Hi Cut, and Phase stereo diffusion
//! - MPE pitch bend and MPE Slide -> spectral position
//! - Spectral as FM modulator (block & per-sample paths agree) and AM-only carrier
//! - Click-free sample swap during spectral playback + live 64-band spectrum snapshot
//! - 16 voices across Eco (2x) / Normal (4x) / High (8x) overlap

use std::path::PathBuf;

use schachtel_core::{Pid, SampleSource, Synth, ZoneSpec, SPECTRAL_LATENCY, SPECTRUM_BANDS};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s
}

fn tmp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("schachtel-sp-{name}-{}", std::process::id()));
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
    assert!(l.iter().chain(&r).all(|v| v.is_finite()), "non-finite sample in spectral output");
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

fn hf_ratio(x: &[f32]) -> f32 {
    let diff: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
    rms(&diff) / rms(x).max(1e-6)
}

#[test]
fn wavetable_source_sounds_immediately_and_publishes_viz_when_enabled() {
    let mut s = synth();
    s.set_viz_enabled(true);
    assert_eq!(s.latency_samples(), 0, "random-access oscillators should have zero host PDC");

    s.set_param(Pid::Osc1Type, 3.0); // Spectral, default Source = Wavetable
    assert_eq!(s.latency_samples(), 0, "random-access spectral osc aligns at 0 host PDC");
    assert_eq!(SPECTRAL_LATENCY, 2048);

    s.queue_midi(0, [0x90, 60, 100]);
    let (l, r) = render_stereo(&mut s, 16_000);
    assert!(rms(&l[4_000..]) > 0.02 && rms(&r[4_000..]) > 0.02, "default spectral wavetable should sound immediately");

    let mut bands = [0u8; SPECTRUM_BANDS];
    assert!(s.spectral_bands(0, &mut bands), "active spectral slot should publish live bands");
    assert!(bands.iter().copied().max().unwrap_or(0) > 20, "live spectrum bands should be non-zero");

    // Muted spectral slot suppresses live spectrum readout.
    s.set_param(Pid::Osc1On, 0.0);
    assert!(!s.spectral_bands(0, &mut bands), "muted slot should not report active spectrum");
    s.set_param(Pid::Osc1On, 1.0);

    s.queue_midi(0, [0xB0, 120, 0]); // All Sound Off
    render_stereo(&mut s, 4_096);
    assert_eq!(s.active_voices(), 0);
    assert!(!s.spectral_bands(0, &mut bands));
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
        (Pid::Osc1Type, 3.0),
        (Pid::Osc1SpSrc, 0.0), // Sample
        (Pid::Osc1SpSpeed, 1.0),
        (Pid::Osc1SpBlur, 0.0),
        (Pid::Osc1SpPhase, 0.0),
    ] {
        s.set_param(p, v);
    }

    // Play A3 (57) -> low zone at unity -> ~220 Hz.
    s.queue_midi(0, [0x90, 57, 100]);
    let (l_low, _) = render_stereo(&mut s, 16_000);
    let hz_low = zc_hz(&l_low[6_000..14_000]);
    assert!((hz_low - 220.0).abs() < 15.0, "expected ~220 Hz from low zone, got {hz_low}");

    s.queue_midi(0, [0xB0, 120, 0]);
    render_stereo(&mut s, 2_048);

    // Play A5 (81) -> high zone (+12 st over root 69 = 440 Hz) -> ~880 Hz.
    s.queue_midi(0, [0x90, 81, 100]);
    let (l_hi, _) = render_stereo(&mut s, 16_000);
    let hz_hi = zc_hz(&l_hi[6_000..14_000]);
    assert!((hz_hi - 880.0).abs() < 35.0, "expected ~880 Hz from high zone +12 st, got {hz_hi}");
}

#[test]
fn freeze_shift_tilt_cuts_and_phase_diffusion() {
    // 1. Bin Shift: +200 Hz shifts a 220 Hz sine up to ~420 Hz.
    let mut s_shift = synth();
    s_shift.set_param(Pid::Osc1Type, 3.0);
    s_shift.set_param(Pid::Osc1SpPos, 0.0); // sine frame
    s_shift.set_param(Pid::Osc1SpBlur, 0.0);
    s_shift.set_param(Pid::Osc1SpShift, 200.0);
    s_shift.queue_midi(0, [0x90, 57, 100]); // A3 = 220 Hz
    let (shifted, _) = render_stereo(&mut s_shift, 16_000);
    let hz_shifted = zc_hz(&shifted[6_000..14_000]);
    assert!((hz_shifted - 420.0).abs() < 30.0, "expected ~420 Hz after +200 Hz bin shift, got {hz_shifted}");

    // 2. Lo Cut & Hi Cut attenuate out-of-band energy.
    let mut s_lo = synth();
    s_lo.set_param(Pid::Osc1Type, 3.0);
    s_lo.set_param(Pid::Osc1SpPos, 0.0); // pure sine at 220 Hz
    s_lo.set_param(Pid::Osc1SpLoCut, 2_000.0);
    s_lo.queue_midi(0, [0x90, 57, 100]);
    let (lo_cut, _) = render_stereo(&mut s_lo, 14_000);
    assert!(rms(&lo_cut[6_000..]) < 0.01, "Lo Cut 2 kHz should attenuate 220 Hz sine, rms={}", rms(&lo_cut[6_000..]));

    let mut s_hi = synth();
    s_hi.set_param(Pid::Osc1Type, 3.0);
    s_hi.set_param(Pid::Osc1SpPos, 0.0); // pure sine at ~2093 Hz (C7 = MIDI 96)
    s_hi.set_param(Pid::Osc1SpHiCut, 400.0);
    s_hi.queue_midi(0, [0x90, 96, 100]);
    let (hi_cut, _) = render_stereo(&mut s_hi, 14_000);
    assert!(rms(&hi_cut[6_000..]) < 0.01, "Hi Cut 400 Hz should attenuate ~2 kHz sine, rms={}", rms(&hi_cut[6_000..]));

    // 3. Tilt: +12 dB/oct is brighter than -12 dB/oct on a rich frame.
    let tilt_hf = |tilt: f32| -> f32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Type, 3.0);
        s.set_param(Pid::Osc1SpPos, 0.75);
        s.set_param(Pid::Osc1SpTilt, tilt);
        s.queue_midi(0, [0x90, 48, 100]);
        let (l, _) = render_stereo(&mut s, 16_000);
        hf_ratio(&l[6_000..14_000])
    };
    let dark_hf = tilt_hf(-12.0);
    let bright_hf = tilt_hf(12.0);
    assert!(bright_hf > dark_hf * 2.0, "Tilt +12 dB/oct should brighten spectrum: {dark_hf} -> {bright_hf}");

    // 4. Freeze locks the spectrum even when Pos moves from sine (0.0) to rich frame (0.9),
    //    across fast-bypass (Blur=0), Cartesian-blur (Blur=0.15), and polar-warm (Phase>0, instant latch).
    for (blur, phase, wait_hop) in [(0.0f32, 0.0f32, true), (0.15, 0.0, true), (0.15, 0.05, false)] {
        let mut s_frz = synth();
        s_frz.set_param(Pid::Osc1Type, 3.0);
        s_frz.set_param(Pid::Osc1SpPos, 0.0); // sine
        s_frz.set_param(Pid::Osc1SpBlur, blur);
        s_frz.set_param(Pid::Osc1SpPhase, phase);
        s_frz.queue_midi(0, [0x90, 60, 100]);
        let (before_frz, _) = render_stereo(&mut s_frz, 10_000);
        let hf_before = hf_ratio(&before_frz[5_000..]);

        s_frz.set_param(Pid::Osc1SpFreeze, 1.0);
        if wait_hop {
            // Fast bypass / Cartesian blur paths latch on the next hop (~512 samples) before Pos sweeps.
            render_stereo(&mut s_frz, 1_024);
        }
        s_frz.set_param(Pid::Osc1SpPos, 0.9); // bright frame — ignored while frozen
        let (while_frz, _) = render_stereo(&mut s_frz, 12_000);
        let hf_frozen = hf_ratio(&while_frz[6_000..]);
        assert!(rms(&while_frz[6_000..]) > 0.02, "blur={blur} phase={phase}: frozen spectrum should keep sounding");
        assert!(
            (hf_frozen - hf_before).abs() < hf_before * 0.35 + 0.02,
            "blur={blur} phase={phase}: frozen spectrum changed too much: {hf_before} -> {hf_frozen}"
        );

        // Unfreeze -> bright frame takes effect.
        s_frz.set_param(Pid::Osc1SpFreeze, 0.0);
        let (after_frz, _) = render_stereo(&mut s_frz, 12_000);
        let hf_unfrozen = hf_ratio(&after_frz[6_000..]);
        assert!(
            hf_unfrozen > hf_frozen * 1.5,
            "blur={blur} phase={phase}: unfreezing should reveal bright frame: {hf_frozen} -> {hf_unfrozen}"
        );
    }

    // 5. Phase = 0 (mono on wavetable) vs Phase = 1 (decorrelated stereo).
    let stereo_diff = |phase: f32| -> (f32, f32) {
        let mut s = synth();
        s.set_param(Pid::Osc1Type, 3.0);
        s.set_param(Pid::Osc1SpPos, 0.5);
        s.set_param(Pid::Osc1SpPhase, phase);
        s.queue_midi(0, [0x90, 60, 100]);
        let (l, r) = render_stereo(&mut s, 16_000);
        let diff: Vec<f32> = l[6_000..].iter().zip(&r[6_000..]).map(|(a, b)| a - b).collect();
        (rms(&l[6_000..]), rms(&diff))
    };
    let (l0, d0) = stereo_diff(0.0);
    let (l1, d1) = stereo_diff(1.0);
    assert!(d0 < 1e-5 * l0.max(1.0), "Phase=0 on mono source should stay mono: d0={d0}");
    assert!(d1 > 0.25 * l1, "Phase=1 should produce decorrelated stereo: d1={d1} l1={l1}");
}

#[test]
fn mpe_pitch_tracks_and_slide_moves_spectral_pos() {
    let mut s = synth();
    s.set_param(Pid::Mpe, 1.0);
    s.set_param(Pid::MpeBendRange, 12.0);
    s.set_param(Pid::Osc1Type, 3.0);
    s.set_param(Pid::Osc1SpSrc, 1.0);
    s.set_param(Pid::Osc1SpPos, 0.0);
    s.set_param(Pid::Osc1SpBlur, 0.0);

    // Channel 2 (0-based 1), C4 (60), Slide = 0 -> sine frame.
    s.queue_midi(0, [0xB1, 74, 0]);
    s.queue_midi(0, [0x91, 60, 100]);
    let (a, _) = render_stereo(&mut s, 14_000);
    let hz_a = zc_hz(&a[6_000..13_000]);
    let hf_low = hf_ratio(&a[6_000..13_000]);

    // Bend +12 st on channel 2 -> octave higher.
    s.queue_midi(0, [0xE1, 0x7F, 0x7F]);
    let (b, _) = render_stereo(&mut s, 14_000);
    let hz_b = zc_hz(&b[6_000..13_000]);
    assert!(hz_b > hz_a * 1.85, "MPE pitch bend should track spectral pitch: {hz_a} -> {hz_b}");

    // MPE Slide -> moves spectral position from sine (0.0) to richer frame.
    let mut s2 = synth();
    s2.set_param(Pid::Mpe, 1.0);
    s2.set_param(Pid::Osc1Type, 3.0);
    s2.set_param(Pid::Osc1SpSrc, 1.0);
    s2.set_param(Pid::Osc1SpPos, 0.0);
    s2.set_param(Pid::Osc1SpBlur, 0.0);
    s2.queue_midi(0, [0xB1, 74, 127]);
    s2.queue_midi(0, [0x91, 60, 100]);
    let (c, _) = render_stereo(&mut s2, 14_000);
    let hf_hi = hf_ratio(&c[6_000..13_000]);
    assert!(hf_hi > hf_low * 1.4, "MPE Slide should brighten spectral pos: {hf_low} -> {hf_hi}");
}

#[test]
fn spectral_modulates_wavetable_on_both_paths_and_takes_am_only_as_carrier() {
    // 1. Spectral Osc 2 modulates Wavetable Osc 1 via PM: block path vs interleaved path must match.
    let make = |interleaved: bool| -> Vec<f32> {
        let mut s = synth();
        s.set_param(Pid::Quality, 0.0); // no 2x OS so paths are directly comparable
        s.set_param(Pid::Osc1Pos, 0.0);
        s.set_param(Pid::Osc2On, 0.0); // modulator only
        s.set_param(Pid::Osc2Type, 3.0); // Spectral
        s.set_param(Pid::Osc2SpPos, 0.4);
        s.set_param(Pid::Osc2SpPhase, 0.0);
        s.set_param(Pid::Fm2To1, 0.4);
        if interleaved {
            s.set_param(Pid::Fm1To3, 0.2);
        }
        s.queue_midi(0, [0x90, 60, 100]);
        render_stereo(&mut s, 12_000).0
    };
    let a = make(false);
    let b = make(true);
    let diff = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(diff < 1e-4, "spectral FM modulator block vs interleaved mismatch: {diff}");

    // 2. Spectral as carrier: PM does nothing, AM modulates amplitude.
    let carrier = |fm_mode: f32, depth: f32| -> Vec<f32> {
        let mut s = synth();
        s.set_param(Pid::Quality, 0.0);
        s.set_param(Pid::Osc1Type, 3.0);
        s.set_param(Pid::Osc1SpPos, 0.3);
        s.set_param(Pid::Osc1SpPhase, 0.0);
        s.set_param(Pid::Osc2On, 0.0);
        s.set_param(Pid::Osc2Pos, 0.0);
        s.set_param(Pid::Osc2Oct, -2.0);
        s.set_param(Pid::Osc1FmMode, fm_mode);
        s.set_param(Pid::Fm2To1, depth);
        s.queue_midi(0, [0x90, 60, 100]);
        render_stereo(&mut s, 12_000).0
    };
    let clean = carrier(0.0, 0.0);
    let pm = carrier(0.0, 0.8);
    let am = carrier(2.0, 1.0);
    let pm_diff = clean.iter().zip(&pm).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    let am_diff = clean.iter().zip(&am).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(pm_diff < 1e-6, "PM should be ignored on spectral carrier, got diff {pm_diff}");
    assert!(am_diff > 0.05, "AM should modulate spectral carrier, got diff {am_diff}");
}

#[test]
fn sample_swap_during_spectral_playback_is_click_free() {
    let dir = tmp_dir("swap");
    let w1 = sine_wav(&dir, "a.wav", 220.0, 48_000, 1.0);
    let w2 = sine_wav(&dir, "b.wav", 330.0, 48_000, 1.0);

    let mut s = synth();
    s.table_loader().load_sample_blocking(0, Some(w1.into())).unwrap();
    s.install_pending_tables();
    s.set_param(Pid::Osc1Type, 3.0);
    s.set_param(Pid::Osc1SpSrc, 0.0);
    s.set_param(Pid::Osc1SpSpeed, 1.0);
    s.set_param(Pid::Osc1SpBlur, 0.2);
    s.queue_midi(0, [0x90, 60, 100]);
    let (pre, _) = render_stereo(&mut s, 10_000);
    let pre_jump = max_jump(&pre[4_000..]);

    s.table_loader().load_sample_blocking(0, Some(w2.into())).unwrap();
    let (post, _) = render_stereo(&mut s, 10_000);
    let seam = (post[0] - pre[pre.len() - 1]).abs().max(max_jump(&post));
    assert!(
        seam < (pre_jump * 3.5).max(0.08),
        "sample swap during spectral playback clicked: seam={seam} pre_jump={pre_jump}"
    );
    assert!(rms(&post[4_000..]) > 0.02, "spectral playback continues on new sample");
    // Also verify fast-path (Blur = 0, Speed = 1.0) sample swap does not hard-cut click.
    s.set_param(Pid::Osc1SpBlur, 0.0);
    let (pre2, _) = render_stereo(&mut s, 6_000);
    let pre2_jump = max_jump(&pre2[2_000..]);
    let w3 = sine_wav(&dir, "c.wav", 440.0, 48_000, 1.0);
    s.table_loader().load_sample_blocking(0, Some(w3.into())).unwrap();
    let (post2, _) = render_stereo(&mut s, 8_000);
    let seam2 = (post2[0] - pre2[pre2.len() - 1]).abs().max(max_jump(&post2));
    assert!(seam2 < (pre2_jump * 3.5).max(0.08), "fast-path sample swap clicked: seam={seam2} pre_jump={pre2_jump}");
}

#[test]
fn sample_pos_scrub_tracks_continuously_mid_note() {
    let dir = tmp_dir("scrub");
    let path = dir.join("two_tone.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..48_000usize {
        let hz = if i < 24_000 { 220.0 } else { 880.0 };
        w.write_sample(0.6 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()).unwrap();
    }
    w.finalize().unwrap();

    let mut s = synth();
    s.table_loader().load_sample_blocking(0, Some(path.into())).unwrap();
    s.install_pending_tables();
    s.set_param(Pid::Osc1Type, 3.0);
    s.set_param(Pid::Osc1SpSrc, 0.0);
    s.set_param(Pid::Osc1SpSpeed, 0.0);
    s.set_param(Pid::Osc1SpBlur, 0.0);
    s.set_param(Pid::Osc1SpPos, 0.25); // first half -> 220 Hz
    s.queue_midi(0, [0x90, 60, 100]);
    let (first, _) = render_stereo(&mut s, 14_000);
    let hz1 = zc_hz(&first[6_000..13_000]);
    assert!((hz1 - 220.0).abs() < 15.0, "expected ~220 Hz at Pos=0.25, got {hz1}");

    // Scrub Pos mid-note to 0.75 (second half -> 880 Hz).
    s.set_param(Pid::Osc1SpPos, 0.75);
    let (second, _) = render_stereo(&mut s, 16_000);
    let hz2 = zc_hz(&second[8_000..15_000]);
    assert!((hz2 - 880.0).abs() < 35.0, "expected ~880 Hz after scrubbing Pos->0.75 mid-note, got {hz2}");
}

#[test]
fn sixteen_voices_across_all_qualities_bounded() {
    for q in [0.0f32, 1.0, 2.0] {
        let mut s = synth();
        s.set_viz_enabled(true);
        s.set_param(Pid::Quality, q);
        s.set_param(Pid::Osc1Type, 3.0);
        s.set_param(Pid::Osc1SpPos, 0.45);
        s.set_param(Pid::Osc1SpBlur, 0.4);
        s.set_param(Pid::Osc1SpPhase, 0.5);
        for v in 0..16u8 {
            s.queue_midi(0, [0x90, 48 + v, 90]);
        }
        let (l, r) = render_stereo(&mut s, 12_000);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(peak > 0.05 && peak < 6.0, "quality {q}: peak {peak}");
        let mut bands = [0u8; SPECTRUM_BANDS];
        assert!(s.spectral_bands(0, &mut bands), "quality {q}: bands should be active");
        assert!(bands.iter().copied().max().unwrap_or(0) > 10, "quality {q}: bands should be non-zero");
    }
}

#[test]
fn spectral_filter_params_and_position_reach_the_engine() {
    // Middle C on the wavetable source: high pass far above it removes the sound.
    let level = |setup: &dyn Fn(&mut Synth), tweak: &dyn Fn(&mut Synth)| -> f32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Type, 3.0);
        s.set_param(Pid::Osc1SpBlur, 0.0);
        setup(&mut s);
        s.queue_midi(0, [0x90, 60, 100]);
        render_stereo(&mut s, 12_000);
        tweak(&mut s);
        let (l, _) = render_stereo(&mut s, 12_000);
        assert!(l.iter().all(|v| v.is_finite()));
        rms(&l[6_000..])
    };
    let off = level(&|_| {}, &|_| {});
    assert!(off > 0.05, "spectral osc sounds: {off}");
    let hp = level(
        &|s| {
            s.set_param(Pid::Osc1SpFltMode, 2.0); // High Pass
            s.set_param(Pid::Osc1SpFltCut, 8_000.0);
            s.set_param(Pid::Osc1SpFltSharp, 1.0);
        },
        &|_| {},
    );
    assert!(hp < off * 0.1, "high pass reaches the engine: off={off} hp={hp}");
    // Wavetable filter with the cutoff an octave below the note: the sine frame (Pos 0) has no
    // 2nd harmonic, the saw frame (Pos 0.5) does; turning Pos mid-note must update the mask.
    let wt_setup = |s: &mut Synth| {
        s.set_param(Pid::Osc1SpFltMode, 7.0); // Wavetable
        s.set_param(Pid::Osc1SpFltCut, 130.81);
        s.set_param(Pid::Osc1Pos, 0.0);
    };
    let sine_frame = level(&wt_setup, &|_| {});
    let saw_frame = level(&wt_setup, &|s| s.set_param(Pid::Osc1Pos, 0.5));
    assert!(saw_frame > sine_frame * 3.0, "Pos drives the wavetable mask: {sine_frame} -> {saw_frame}");
}

#[test]
fn spectral_unison_warps_and_their_mod_targets_reach_the_engine() {
    use schachtel_core::{ModRoute, ModSource, ModTarget};

    let play = |set: &dyn Fn(&mut Synth)| {
        let mut s = synth();
        s.set_param(Pid::Osc1Type, 3.0);
        s.set_param(Pid::Osc1SpBlur, 0.0);
        set(&mut s);
        s.queue_midi(0, [0x90, 69, 100]);
        render_stereo(&mut s, 24_000).0
    };
    let plain = play(&|_| {});
    let rp = rms(&plain[8_000..]);
    assert!(rp > 0.02);

    // Unison voices on the Spectral engine only run with `Spectral Unison` on: presets saved
    // before it existed (unison > 1, switch off) keep sounding the same.
    let legacy = play(&|s| {
        s.set_param(Pid::Osc1Unison, 4.0);
        s.set_param(Pid::Osc1Detune, 40.0);
    });
    assert_eq!(plain, legacy, "unison knobs alone change nothing on the Spectral engine");
    let uni = play(&|s| {
        s.set_param(Pid::Osc1Unison, 4.0);
        s.set_param(Pid::Osc1Detune, 40.0);
        s.set_param(Pid::Osc1SpUniOn, 1.0);
    });
    assert_ne!(plain, uni);
    assert!(rms(&uni[8_000..]) > rp * 0.3 && rms(&uni[8_000..]) < rp * 2.5, "unison keeps a sane level");

    // A negative Comb warp removes the fundamental of the default sine.
    let comb = |amt: f32| {
        move |s: &mut Synth| {
            s.set_param(Pid::Osc1SpWarp1Mode, 4.0);
            s.set_param(Pid::Osc1SpWarp1Amt, amt);
        }
    };
    assert!(rms(&play(&comb(-1.0))[8_000..]) < rp * 0.15, "comb −1 removes the sine");
    assert!(rms(&play(&comb(1.0))[8_000..]) > rp * 0.8, "comb +1 keeps it");

    // The same through the mod matrix: a macro at full routes −1 into the warp amount.
    let modded = play(&|s| {
        s.set_param(Pid::Osc1SpWarp1Mode, 4.0);
        s.set_param(Pid::Macro1, 1.0);
        s.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Osc1SpWarp1, -1.0)]);
    });
    assert!(rms(&modded[8_000..]) < rp * 0.15, "O1 SP WRP1 reaches the engine");
    // Filter cutoff target: a low-pass at 3 kHz pulled six octaves down silences the sine.
    let filtered = play(&|s| {
        s.set_param(Pid::Osc1SpFltMode, 1.0);
        s.set_param(Pid::Osc1SpFltCut, 3_000.0);
        s.set_param(Pid::Osc1SpFltSharp, 1.0);
        s.set_param(Pid::Macro1, 1.0);
        s.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Osc1SpFltCut, -1.0)]);
    });
    assert!(rms(&filtered[8_000..]) < rp * 0.3, "O1 SP FLT CUT reaches the engine");
}

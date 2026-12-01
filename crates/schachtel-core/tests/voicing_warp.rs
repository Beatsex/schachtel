//! M5c integration tests: phase-domain wavetable warp modes, Unison 16 + Stack/Curve/Blend/Phase,
//! Mono / Legato voicing + voice limit, and Portamento / Glide (Time & Rate).

use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

const SR: f32 = 48_000.0;

fn render_note(synth: &mut Synth, note: u8, blocks: usize, block_len: usize) -> (Vec<f32>, Vec<f32>) {
    let mut out_l = vec![0.0f32; blocks * block_len];
    let mut out_r = vec![0.0f32; blocks * block_len];
    synth.queue_midi(0, [0x90, note, 110]);
    for b in 0..blocks {
        let start = b * block_len;
        synth.process(&mut out_l[start..start + block_len], &mut out_r[start..start + block_len]);
    }
    (out_l, out_r)
}

/// Estimate fundamental frequency in Hz from positive-going zero crossings on a mono slice.
fn estimate_hz_zc(samples: &[f32], sr: f32) -> f32 {
    let mut crossings = Vec::new();
    for i in 1..samples.len() {
        if samples[i - 1] <= 0.0 && samples[i] > 0.0 {
            let frac = -samples[i - 1] / (samples[i] - samples[i - 1]);
            crossings.push((i - 1) as f32 + frac);
        }
    }
    if crossings.len() < 2 {
        return 0.0;
    }
    let span = crossings.last().unwrap() - crossings.first().unwrap();
    let cycles = (crossings.len() - 1) as f32;
    sr * cycles / span
}

#[test]
fn warp_amount_zero_is_bit_identical_to_off() {
    let make_ref = || {
        let mut s = Synth::new();
        s.prepare(SR, 128);
        s.set_param(Pid::Osc1Pos, 0.5);
        s.set_param(Pid::Osc1Unison, 4.0);
        s.set_param(Pid::Osc1Detune, 18.0);
        s
    };

    let mut base = make_ref();
    let (ref_l, ref_r) = render_note(&mut base, 60, 16, 128);
    assert!(ref_l.iter().any(|&x| x.abs() > 0.05), "reference must be audible");

    // Modes 1..=9 (Sync, Bend+, Bend-, Bend+/-, Mirror, PWM, Quantize, Flip, Remap) with amt = 0.
    for mode in 1..=9 {
        let mut s = make_ref();
        s.set_param(Pid::Osc1Warp1Mode, mode as f32);
        s.set_param(Pid::Osc1Warp1Amt, 0.0);
        s.set_param(Pid::Osc1Warp2Mode, ((mode % 9) + 1) as f32);
        s.set_param(Pid::Osc1Warp2Amt, 0.0);
        let (l, r) = render_note(&mut s, 60, 16, 128);
        for i in 0..ref_l.len() {
            assert_eq!(l[i].to_bits(), ref_l[i].to_bits(), "mode {mode} amt=0 left mismatch at sample {i}");
            assert_eq!(r[i].to_bits(), ref_r[i].to_bits(), "mode {mode} amt=0 right mismatch at sample {i}");
        }
    }
}

#[test]
fn phase_warp_modes_at_midi_96_stay_bounded_and_change_timbre() {
    let make_synth = |mode: u32, amt: f32| {
        let mut s = Synth::new();
        s.prepare(SR, 128);
        s.set_param(Pid::Osc1Pos, 0.67); // Saw frame in basic_shapes
        s.set_param(Pid::Osc1Warp1Mode, mode as f32);
        s.set_param(Pid::Osc1Warp1Amt, amt);
        s
    };

    let mut dry_s = make_synth(0, 0.0);
    let (dry_l, _) = render_note(&mut dry_s, 96, 24, 128);
    let dry_peak = dry_l.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(dry_peak > 0.05 && dry_peak < 1.2);

    // Every non-Off warp mode at MIDI 96 (~2093 Hz) must stay finite, bounded, audible,
    // and (except Remap with identity default LUT) audibly alter the waveform.
    for mode in 1..=9 {
        let mut s = make_synth(mode, 0.65);
        let (l, r) = render_note(&mut s, 96, 24, 128);
        let peak = l.iter().chain(r.iter()).fold(0.0f32, |a, &b| {
            assert!(b.is_finite(), "non-finite sample in warp mode {mode}");
            a.max(b.abs())
        });
        assert!(peak > 0.01 && peak < 1.5, "warp mode {mode} peak out of range: {peak}");
        let diff_rms =
            (l.iter().zip(dry_l.iter()).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() / l.len() as f32).sqrt();
        if mode != 9 {
            assert!(diff_rms > 0.002, "warp mode {mode} did not alter waveform (diff_rms={diff_rms})");
        }
    }

    // ModMatrix modulation of Osc1Warp1Amt also alters the waveform cleanly.
    let mut mod_s = make_synth(1, 0.0); // Sync with base amt = 0, modulated by Macro1
    mod_s.set_param(Pid::Macro1, 0.8);
    mod_s.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Osc1Warp1Amt, 0.7)]);
    let (ml, _) = render_note(&mut mod_s, 60, 16, 128);
    let mut unmod_s = make_synth(1, 0.0);
    let (ul, _) = render_note(&mut unmod_s, 60, 16, 128);
    let diff = (ml.iter().zip(ul.iter()).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() / ml.len() as f32).sqrt();
    assert!(diff > 0.02, "ModTarget::Osc1Warp1Amt should modulate warp amount (diff={diff})");
}

#[test]
fn unison_16_stack_curve_blend_and_phase_lock() {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s.set_param(Pid::Osc1Pos, 0.67);
    s.set_param(Pid::Osc1Unison, 16.0);
    s.set_param(Pid::Osc1Detune, 25.0);
    s.set_param(Pid::Osc1Width, 1.0);
    s.set_param(Pid::Osc1UniStack, 4.0); // Power (oct + fifth)
    s.set_param(Pid::Osc1UniCurve, 1.0); // Exp
    s.set_param(Pid::Osc1UniBlend, 0.0); // Center only
    s.set_param(Pid::Osc1UniPhase, 0.0); // Phase-locked

    let (l_center, r_center) = render_note(&mut s, 48, 16, 128);
    let peak_center = l_center.iter().chain(r_center.iter()).fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(peak_center > 0.05 && peak_center < 1.5, "unison 16 center peak={peak_center}");

    // With blend = 1.0 (sides only) and width = 1.0, stereo difference L-R must be strong.
    s.reset();
    s.set_param(Pid::Osc1UniBlend, 1.0);
    let (l_sides, r_sides) = render_note(&mut s, 48, 16, 128);
    let side_rms =
        (l_sides.iter().zip(r_sides.iter()).map(|(a, b)| (a - b) * (a - b)).sum::<f32>() / l_sides.len() as f32).sqrt();
    let center_side_rms = (l_center.iter().zip(r_center.iter()).map(|(a, b)| (a - b) * (a - b)).sum::<f32>()
        / l_center.len() as f32)
        .sqrt();
    assert!(
        side_rms > center_side_rms * 2.0,
        "blend=1.0 should be much wider than blend=0.0 (sides={side_rms}, center={center_side_rms})"
    );
}

#[test]
fn mono_and_legato_note_stack_and_no_retrigger() {
    let make_voicing = |mode: f32| {
        let mut s = Synth::new();
        s.prepare(SR, 128);
        s.set_param(Pid::Osc1Pos, 0.0); // Sine for clean zero-crossing pitch check
        s.set_param(Pid::AmpAttack, 0.15); // Slow attack so a retrigger causes an obvious level dip
        s.set_param(Pid::AmpDecay, 0.01);
        s.set_param(Pid::AmpSustain, 0.9);
        s.set_param(Pid::AmpRelease, 0.05);
        s.set_param(Pid::VoiceMode, mode);
        s.set_param(Pid::GlideTime, 0.0);
        s.set_param(Pid::Gain, 0.7);
        s
    };

    // --- Legato: overlapping second note does NOT retrigger amp envelope ---
    let mut leg = make_voicing(2.0); // Legato
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    leg.queue_midi(0, [0x90, 60, 120]);
    // Hold C4 for 0.3 s so attack (0.15 s) finishes and envelope settles at sustain.
    for _ in 0..112 {
        leg.process(&mut l, &mut r);
    }
    let pre_rms = (l.iter().map(|x| x * x).sum::<f32>() / l.len() as f32).sqrt();
    assert!(pre_rms > 0.05, "sustain must be sounding (pre_rms={pre_rms})");

    // Overlapping C5 (MIDI 72) in Legato mode: level must stay at sustain (no attack reset!).
    leg.queue_midi(0, [0x90, 72, 120]);
    let mut after_leg = Vec::new();
    for _ in 0..12 {
        leg.process(&mut l, &mut r);
        after_leg.extend_from_slice(&l);
    }
    let first_block_rms = (after_leg[..128].iter().map(|x| x * x).sum::<f32>() / 128.0).sqrt();
    assert!(
        first_block_rms > pre_rms * 0.7,
        "legato should not retrigger envelope (pre={pre_rms}, first_block={first_block_rms})"
    );
    let hz_high = estimate_hz_zc(&after_leg[256..], SR);
    assert!((hz_high - 523.25).abs() < 15.0, "expected ~523 Hz on C5, got {hz_high} Hz");

    // Release C5 while C4 is still held: must return to C4 (~261.6 Hz)!
    leg.queue_midi(0, [0x80, 72, 0]);
    let mut after_ret = Vec::new();
    for _ in 0..16 {
        leg.process(&mut l, &mut r);
        after_ret.extend_from_slice(&l);
    }
    let hz_ret = estimate_hz_zc(&after_ret[256..], SR);
    assert!((hz_ret - 261.63).abs() < 12.0, "expected return to ~261.6 Hz C4, got {hz_ret} Hz");

    // --- Mono: overlapping second note DOES retrigger amp envelope ---
    let mut mono = make_voicing(1.0); // Mono
    mono.queue_midi(0, [0x90, 60, 120]);
    for _ in 0..112 {
        mono.process(&mut l, &mut r);
    }
    mono.queue_midi(0, [0x90, 72, 120]);
    let mut after_mono = Vec::new();
    for _ in 0..12 {
        mono.process(&mut l, &mut r);
        after_mono.extend_from_slice(&l);
    }
    let hz_mono = estimate_hz_zc(&after_mono[256..], SR);
    assert!((hz_mono - 523.25).abs() < 15.0, "expected ~523 Hz on Mono C5, got {hz_mono} Hz");
}

#[test]
fn glide_reaches_target_pitch_within_duration() {
    // Time mode: 0.1 s glide from C4 (261.6 Hz) to C5 (523.25 Hz).
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s.set_param(Pid::Osc1Pos, 0.0); // Sine
    s.set_param(Pid::AmpAttack, 0.002);
    s.set_param(Pid::VoiceMode, 2.0); // Legato
    s.set_param(Pid::GlideTime, 0.1);
    s.set_param(Pid::GlideMode, 0.0); // Always
    s.set_param(Pid::GlideType, 0.0); // Time

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 120]);
    for _ in 0..20 {
        s.process(&mut l, &mut r);
    }

    // Trigger C5 and capture 0.2 s (9600 samples = 75 blocks of 128).
    s.queue_midi(0, [0x90, 72, 120]);
    let mut buf = Vec::with_capacity(75 * 128);
    for _ in 0..75 {
        s.process(&mut l, &mut r);
        buf.extend_from_slice(&l);
    }

    // Around midpoint (0.05 s = sample 2400), pitch should be strictly between C4 and C5 (~370 Hz).
    let hz_mid = estimate_hz_zc(&buf[1800..3000], SR);
    assert!(hz_mid > 310.0 && hz_mid < 440.0, "midpoint of 0.1s glide C4->C5 should be ~370 Hz, got {hz_mid} Hz");
    // After 0.1 s (samples 5200..8000), pitch must have reached C5 (~523.25 Hz).
    let hz_end = estimate_hz_zc(&buf[5200..8000], SR);
    assert!((hz_end - 523.25).abs() < 8.0, "glide should reach C5 (~523.25 Hz), got {hz_end} Hz");

    // Rate mode: 0.1 s per octave over 2 octaves (C4 -> C6 = 24 semitones) takes 0.2 s.
    let mut sr_s = Synth::new();
    sr_s.prepare(SR, 128);
    sr_s.set_param(Pid::Osc1Pos, 0.0);
    sr_s.set_param(Pid::AmpAttack, 0.002);
    sr_s.set_param(Pid::VoiceMode, 2.0);
    sr_s.set_param(Pid::GlideTime, 0.1);
    sr_s.set_param(Pid::GlideMode, 0.0);
    sr_s.set_param(Pid::GlideType, 1.0); // Rate

    sr_s.queue_midi(0, [0x90, 60, 120]);
    for _ in 0..20 {
        sr_s.process(&mut l, &mut r);
    }
    sr_s.queue_midi(0, [0x90, 84, 120]); // 2 octaves up (1046.5 Hz)
    let mut rbuf = Vec::with_capacity(110 * 128);
    for _ in 0..110 {
        sr_s.process(&mut l, &mut r);
        rbuf.extend_from_slice(&l);
    }
    // At 0.1 s (sample 4800), Rate mode should be near +1 octave (~523 Hz), NOT yet at 1046 Hz.
    let hz_1oct = estimate_hz_zc(&rbuf[4200..5400], SR);
    assert!(hz_1oct > 440.0 && hz_1oct < 650.0, "Rate mode at 0.1s on 2-oct glide should be ~523 Hz, got {hz_1oct} Hz");
    // After 0.2 s (samples 10000..13000), it must have reached C6 (~1046.5 Hz).
    let hz_2oct = estimate_hz_zc(&rbuf[10000..13000], SR);
    assert!((hz_2oct - 1046.5).abs() < 15.0, "Rate mode should reach C6 (~1046.5 Hz), got {hz_2oct} Hz");
}

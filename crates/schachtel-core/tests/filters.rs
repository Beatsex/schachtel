//! Filter 1 & 2 integration tests in `Synth` (M5b):
//! - Zero-cost bypass when both filters are off
//! - Serial (F1 -> F2) vs Parallel (F1 + F2) topologies
//! - Per-source routing (`F1`, `F2`, `Both`, `Direct`) for Osc 1–3, Sub, Noise
//! - Amp-envelope cutoff modulation & keyboard tracking
//! - All 12 filter types bounded and finite in polyphonic chords

use schachtel_core::{Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s
}

fn render(s: &mut Synth, samples: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; samples], vec![0.0; samples]);
    let mut i = 0;
    while i < samples {
        let e = (i + BLOCK).min(samples);
        s.process(&mut l[i..e], &mut r[i..e]);
        i = e;
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()), "non-finite sample in filter output");
    (l, r)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn hf_ratio(x: &[f32]) -> f32 {
    let diff: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
    rms(&diff) / rms(x).max(1e-6)
}

#[test]
fn serial_vs_parallel_and_per_source_direct_routing() {
    // Sawtooth at C3 (130.8 Hz): rich harmonics.
    // F1 = Ladder LP at 200 Hz (dark), F2 = SVF HP 24 at 2 kHz (bright).
    // In Serial (F1 -> F2), LP 200 Hz followed by HP 2 kHz kills almost everything.
    // In Parallel (F1 + F2 with Both routing), LP 200 Hz + HP 2 kHz both pass energy!
    let run = |parallel: bool, osc1_flt: f32| -> f32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Pos, 0.66); // saw
        s.set_param(Pid::Osc1Flt, osc1_flt);
        s.set_param(Pid::FltRouting, if parallel { 1.0 } else { 0.0 });
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Type, 0.0); // Ladder LP
        s.set_param(Pid::Flt1Cutoff, 200.0);
        s.set_param(Pid::Flt1Res, 0.0);
        s.set_param(Pid::Flt2On, 1.0);
        s.set_param(Pid::Flt2Type, 4.0); // SVF HP 24
        s.set_param(Pid::Flt2Cutoff, 2_000.0);
        s.set_param(Pid::Flt2Res, 0.0);
        s.queue_midi(0, [0x90, 48, 100]);
        let (l, _) = render(&mut s, 8_000);
        rms(&l[2_000..])
    };
    let serial = run(false, 0.0);
    let parallel_both = run(true, 2.0); // Both -> F1 + F2
    let direct = run(false, 3.0); // Direct bypasses both filters!
    assert!(serial < 0.02, "Serial LP 200 -> HP 2k should heavily attenuate, rms={serial}");
    assert!(parallel_both > serial * 6.0, "Parallel F1+F2 should sum low & high bands: {parallel_both} vs {serial}");
    assert!(direct > serial * 8.0, "Direct routing must bypass both filters: {direct} vs {serial}");

    // Split per-osc routing: Osc 1 -> F1 (killed by LP 200 -> HP 2k), Osc 2 -> Direct (passes cleanly).
    let mut split = synth();
    split.set_param(Pid::Osc1Pos, 0.66);
    split.set_param(Pid::Osc1Flt, 0.0); // F1
    split.set_param(Pid::Osc2On, 1.0);
    split.set_param(Pid::Osc2Pos, 0.0); // sine
    split.set_param(Pid::Osc2Flt, 3.0); // Direct
    split.set_param(Pid::Flt1On, 1.0);
    split.set_param(Pid::Flt1Cutoff, 200.0);
    split.set_param(Pid::Flt2On, 1.0);
    split.set_param(Pid::Flt2Type, 4.0);
    split.set_param(Pid::Flt2Cutoff, 2_000.0);
    split.queue_midi(0, [0x90, 60, 100]);
    let (l_split, _) = render(&mut split, 8_000);
    assert!(rms(&l_split[2_000..]) > 0.05, "Direct Osc 2 should pass cleanly while Osc 1 is filtered");
}

#[test]
fn env_modulation_and_keytrack_open_filter_cutoff() {
    // 1. Positive Env opens a low-cutoff Ladder LP during attack/sustain.
    let env_hf = |env_amt: f32| -> f32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Pos, 0.66); // saw
        s.set_param(Pid::AmpSustain, 1.0);
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Cutoff, 160.0);
        s.set_param(Pid::Flt1Env, env_amt);
        s.queue_midi(0, [0x90, 48, 100]);
        let (l, _) = render(&mut s, 6_000);
        hf_ratio(&l[1_000..4_000])
    };
    let closed = env_hf(0.0);
    let opened = env_hf(0.8);
    assert!(opened > closed * 2.0, "Env modulation should brighten filter: {closed} -> {opened}");

    // 2. Keytrack = 100% keeps high notes (MIDI 84 = +24 st) much brighter than Keytrack = 0%.
    let kt_rms = |kt: f32| -> f32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Pos, 0.0); // sine at C6 = 1046.5 Hz
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Cutoff, 300.0); // at C4 (60): 300 Hz; at C6 (+2 oct, kt=1): 1200 Hz!
        s.set_param(Pid::Flt1Keytrk, kt);
        s.queue_midi(0, [0x90, 84, 100]);
        let (l, _) = render(&mut s, 6_000);
        rms(&l[2_000..])
    };
    let no_kt = kt_rms(0.0);
    let full_kt = kt_rms(1.0);
    assert!(full_kt > no_kt * 5.0, "Keytrack 100% should track C6 cutoff: {no_kt} -> {full_kt}");
}

#[test]
fn every_filter_type_renders_cleanly_in_polyphonic_synth() {
    for ty in 0..18u32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Pos, 0.66);
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Type, ty as f32);
        s.set_param(Pid::Flt1Cutoff, 900.0);
        s.set_param(Pid::Flt1Res, 0.7);
        s.set_param(Pid::Flt1Drive, 6.0);
        s.set_param(Pid::Flt1Gain, 12.0); // only the shelf / bell types use it
        for note in [48u8, 55, 60, 64] {
            s.queue_midi(0, [0x90, note, 100]);
        }
        let (l, r) = render(&mut s, 6_000);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(peak > 0.005 && peak < 6.0, "filter type {ty}: peak={peak}");
    }
}

// ---- Filter split (L → F1, R → F2) and stereo spread ------------------------------------

fn saw_chord(s: &mut Synth) {
    s.set_param(Pid::Osc1Pos, 0.67); // saw frame of the basic shapes
    for n in [48u8, 55, 60] {
        s.queue_midi(0, [0x90, n, 100]);
    }
}

#[test]
fn spread_zero_is_bit_identical_for_every_filter_type() {
    for ty in 0..18 {
        let make = |spread: Option<f32>| {
            let mut s = synth();
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, ty as f32);
            s.set_param(Pid::Flt1Res, 0.6);
            if let Some(v) = spread {
                s.set_param(Pid::Flt1Spread, v);
            }
            saw_chord(&mut s);
            render(&mut s, 8192)
        };
        let (al, ar) = make(None);
        let (bl, br) = make(Some(0.0));
        assert!(al.iter().zip(&bl).all(|(x, y)| x.to_bits() == y.to_bits()), "type {ty} L");
        assert!(ar.iter().zip(&br).all(|(x, y)| x.to_bits() == y.to_bits()), "type {ty} R");
        // Mono source + no spread → L == R exactly (one shared coefficient set).
        assert!(al.iter().zip(&ar).all(|(x, y)| x.to_bits() == y.to_bits()), "type {ty} L != R");
    }
}

#[test]
fn positive_spread_makes_a_lowpass_brighter_on_the_right() {
    let mut s = synth();
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Flt1Type, 1.0); // SVF LP 12
    s.set_param(Pid::Flt1Cutoff, 800.0);
    s.set_param(Pid::Flt1Spread, 1.0);
    saw_chord(&mut s);
    let (l, r) = render(&mut s, 16384);
    let (hl, hr) = (hf_ratio(&l[4096..]), hf_ratio(&r[4096..]));
    assert!(hr > hl * 1.15, "right should be brighter: L {hl:.4} R {hr:.4}");
    // Negative spread swaps the sides.
    let mut s = synth();
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Flt1Type, 1.0);
    s.set_param(Pid::Flt1Cutoff, 800.0);
    s.set_param(Pid::Flt1Spread, -1.0);
    saw_chord(&mut s);
    let (l, r) = render(&mut s, 16384);
    assert!(hf_ratio(&l[4096..]) > hf_ratio(&r[4096..]) * 1.15);
}

#[test]
fn full_spread_stays_bounded_on_every_filter_type() {
    for ty in 0..18 {
        for sp in [-1.0f32, 1.0] {
            let mut s = synth();
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, ty as f32);
            s.set_param(Pid::Flt1Res, 0.95);
            s.set_param(Pid::Flt1Drive, 12.0);
            s.set_param(Pid::Flt1Spread, sp);
            saw_chord(&mut s);
            let (l, r) = render(&mut s, 8192);
            let pk = l.iter().chain(&r).fold(0.0f32, |a, &b| a.max(b.abs()));
            assert!(pk < 8.0, "type {ty} spread {sp}: peak {pk}");
        }
    }
}

#[test]
fn split_puts_filter_1_on_the_left_and_filter_2_on_the_right() {
    let setup = |s: &mut Synth| {
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Type, 1.0); // SVF LP 12
        s.set_param(Pid::Flt1Cutoff, 400.0);
        s.set_param(Pid::Flt2On, 1.0);
        s.set_param(Pid::Flt2Type, 3.0); // SVF HP 12
        s.set_param(Pid::Flt2Cutoff, 4000.0);
    };
    let mut s = synth();
    setup(&mut s);
    s.set_param(Pid::FltSplit, 1.0);
    saw_chord(&mut s);
    let (l, r) = render(&mut s, 16384);
    // Reference: each filter alone in Serial mode with the other one off.
    let mut f1 = synth();
    setup(&mut f1);
    f1.set_param(Pid::Flt2On, 0.0);
    saw_chord(&mut f1);
    let (f1l, _) = render(&mut f1, 16384);
    let mut f2 = synth();
    setup(&mut f2);
    f2.set_param(Pid::Flt1On, 0.0);
    saw_chord(&mut f2);
    let (_, f2r) = render(&mut f2, 16384);
    let err = |a: &[f32], b: &[f32]| a.iter().zip(b).fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(err(&l, &f1l) < 1e-5, "split left != F1 alone ({})", err(&l, &f1l));
    assert!(err(&r, &f2r) < 1e-5, "split right != F2 alone ({})", err(&r, &f2r));
    assert!(hf_ratio(&r[4096..]) > 3.0 * hf_ratio(&l[4096..]), "right (HP) must be much brighter than left (LP)");
}

#[test]
fn split_with_both_routing_feeds_each_source_once() {
    let mut a = synth();
    a.set_param(Pid::Flt1On, 1.0);
    a.set_param(Pid::Flt1Mix, 0.0); // dry filters: output must equal the unfiltered source level
    a.set_param(Pid::Flt2On, 1.0);
    a.set_param(Pid::Flt2Mix, 0.0);
    a.set_param(Pid::FltSplit, 1.0);
    a.set_param(Pid::Osc1Flt, 2.0); // Both
    saw_chord(&mut a);
    let (l, r) = render(&mut a, 8192);
    let mut b = synth();
    saw_chord(&mut b);
    let (dl, dr) = render(&mut b, 8192);
    let ratio = rms(&l[2048..]) / rms(&dl[2048..]);
    assert!((ratio - 1.0).abs() < 0.02, "Both + split doubled the source: {ratio}");
    assert!((rms(&r[2048..]) / rms(&dr[2048..]) - 1.0).abs() < 0.02);
}

/// Largest sample-to-sample step: a click shows up as a step far above the signal's slope.
fn max_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

#[test]
fn toggling_split_mid_note_is_click_free_and_settles_on_the_steady_render() {
    const BLOCKS: usize = 120;
    const AT: usize = 40; // toggle at block 40
    let setup = |s: &mut Synth, split: bool| {
        s.set_param(Pid::Osc1Pos, 0.0); // sine: a smooth source, so any step is the switch
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Type, 1.0); // SVF LP 12
        s.set_param(Pid::Flt1Cutoff, 300.0);
        s.set_param(Pid::Flt2On, 1.0);
        s.set_param(Pid::Flt2Type, 3.0); // SVF HP 12
        s.set_param(Pid::Flt2Cutoff, 2_000.0);
        s.set_param(Pid::FltSplit, if split { 1.0 } else { 0.0 });
        s.queue_midi(0, [0x90, 57, 100]);
    };
    let run = |s: &mut Synth, toggle: Option<bool>| {
        let (mut l, mut r) = (vec![0.0f32; BLOCKS * BLOCK], vec![0.0f32; BLOCKS * BLOCK]);
        for b in 0..BLOCKS {
            if b == AT {
                if let Some(t) = toggle {
                    s.set_param(Pid::FltSplit, if t { 1.0 } else { 0.0 });
                }
            }
            let i = b * BLOCK;
            s.process(&mut l[i..i + BLOCK], &mut r[i..i + BLOCK]);
        }
        (l, r)
    };
    for to_split in [true, false] {
        let mut s = synth();
        setup(&mut s, !to_split);
        let (l, r) = run(&mut s, Some(to_split));
        let mut steady = synth();
        setup(&mut steady, to_split);
        let (sl, sr) = run(&mut steady, None);
        for (name, x, st) in [("L", &l, &sl), ("R", &r, &sr)] {
            let before = max_step(&x[20 * BLOCK..AT * BLOCK]);
            let after = max_step(&st[60 * BLOCK..BLOCKS * BLOCK]);
            let around = max_step(&x[AT * BLOCK - 1..(AT + 20) * BLOCK]);
            assert!(
                around <= 1.5 * before.max(after) + 1e-4,
                "split -> {to_split}, {name}: step {around} vs steady {before} / {after}"
            );
            // 50 ms after the toggle the output is the steady-state render of the new topology.
            let tail = (AT + 20) * BLOCK..BLOCKS * BLOCK;
            let err = x[tail.clone()].iter().zip(&st[tail]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(err < 1e-3, "split -> {to_split}, {name}: differs from the steady render by {err}");
        }
    }
}

#[test]
fn dual_pair_and_offset_reach_the_filter() {
    let run = |pair: f32, offset: f32| {
        let mut s = synth();
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Type, 17.0); // Dual
        s.set_param(Pid::Flt1Pair, pair);
        s.set_param(Pid::Flt1Offset, offset);
        s.set_param(Pid::Flt1Cutoff, 1500.0);
        saw_chord(&mut s);
        let (l, _) = render(&mut s, 4096);
        l
    };
    let base = run(0.0, -12.0);
    assert!(base.iter().all(|v| v.is_finite()));
    let diff = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(diff(&base, &run(11.0, -12.0)) > 1e-3, "pair has no effect");
    assert!(diff(&base, &run(0.0, -36.0)) > 1e-3, "offset has no effect");
}

#[test]
fn wave1c_extended_filters_blend_and_env_untie_work() {
    // 1. Every extended Serum-2-parity filter type (1..=23) + Clean + Level trim renders finite audio.
    for ext in 1..=23u32 {
        let mut s = synth();
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1ExtType, ext as f32);
        s.set_param(Pid::Flt1Morph, 0.7);
        s.set_param(Pid::Flt1Clean, 1.0);
        s.set_param(Pid::Flt1Level, -3.0);
        s.set_param(Pid::Flt1Cutoff, 900.0);
        s.set_param(Pid::Flt1Res, 0.65);
        saw_chord(&mut s);
        let (l, _) = render(&mut s, 2_048);
        assert!(rms(&l) > 1e-4, "ext filter {ext} silent");
    }

    // 2. Osc1 Filter Blend crossfades between F1 (dark) and F2 (bright) in Parallel Both mode.
    let run_blend = |blend: f32| -> f32 {
        let mut s = synth();
        s.set_param(Pid::FltRouting, 1.0); // Parallel
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Type, 1.0); // SVF LP 12
        s.set_param(Pid::Flt1Cutoff, 220.0);
        s.set_param(Pid::Flt2On, 1.0);
        s.set_param(Pid::Flt2Type, 3.0); // SVF HP 12
        s.set_param(Pid::Flt2Cutoff, 2_200.0);
        s.set_param(Pid::Osc1Flt, 2.0); // Both
        s.set_param(Pid::Osc1FltBlend, blend);
        saw_chord(&mut s);
        let (l, _) = render(&mut s, 4_096);
        hf_ratio(&l[1_024..])
    };
    let f1_only = run_blend(0.0);
    let f2_only = run_blend(1.0);
    assert!(f2_only > f1_only * 2.0, "F1->F2 blend should shift spectrum: {f1_only} vs {f2_only}");

    // 3. FltEnvUntie lets high-resonance Comb/Ladder tail ring after a fast AmpEnv closes.
    let run_untie = |untie: bool| -> f32 {
        let mut s = synth();
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Type, 8.0); // Comb +
        s.set_param(Pid::Flt1Cutoff, 300.0);
        s.set_param(Pid::Flt1Res, 0.94);
        s.set_param(Pid::FltEnvUntie, if untie { 1.0 } else { 0.0 });
        s.set_param(Pid::AmpAttack, 0.001);
        s.set_param(Pid::AmpDecay, 0.015);
        s.set_param(Pid::AmpSustain, 0.0);
        s.set_param(Pid::AmpRelease, 0.005);
        s.queue_midi(0, [0x90, 48, 110]);
        let (l, _) = render(&mut s, 6_000);
        rms(&l[1_500..4_000]) // after AmpEnv decayed to 0
    };
    let gated = run_untie(false);
    let untied = run_untie(true);
    assert!(gated < 1e-4, "normal envelope should gate Comb tail: {gated}");
    assert!(untied > gated * 10.0 + 1e-3, "FltEnvUntie should preserve Comb tail: {untied} vs {gated}");
}

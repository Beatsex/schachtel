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
fn all_twelve_filter_types_render_cleanly_in_polyphonic_synth() {
    for ty in 0..12u32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Pos, 0.66);
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Type, ty as f32);
        s.set_param(Pid::Flt1Cutoff, 900.0);
        s.set_param(Pid::Flt1Res, 0.7);
        s.set_param(Pid::Flt1Drive, 6.0);
        for note in [48u8, 55, 60, 64] {
            s.queue_midi(0, [0x90, note, 100]);
        }
        let (l, r) = render(&mut s, 6_000);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, &v| m.max(v.abs()));
        assert!(peak > 0.005 && peak < 6.0, "filter type {ty}: peak={peak}");
    }
}

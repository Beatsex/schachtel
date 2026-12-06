//! Filter outputs as FM / PM / AM modulators of the oscillators (one control block of delay).

use schachtel_core::{Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc2Pos, 0.67); // saw into the filter
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Flt1Type, 1.0); // SVF LP 12
    s.set_param(Pid::Flt1Cutoff, 900.0);
    s
}

fn render(s: &mut Synth, blocks: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; blocks * BLOCK], vec![0.0f32; blocks * BLOCK]);
    s.queue_midi(0, [0x90, 57, 100]);
    s.queue_midi(0, [0x90, 64, 100]);
    for b in 0..blocks {
        let i = b * BLOCK;
        s.process(&mut l[i..i + BLOCK], &mut r[i..i + BLOCK]);
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()), "non-finite output");
    (l, r)
}

fn same(a: &[f32], b: &[f32]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, &v| m.max(v.abs()))
}

#[test]
fn amount_zero_is_bit_identical() {
    let (al, ar) = render(&mut synth(), 32);
    let mut s = synth();
    for p in [Pid::FmFlt1To1, Pid::FmFlt1To2, Pid::FmFlt1To3, Pid::FmFlt2To1, Pid::FmFlt2To2, Pid::FmFlt2To3] {
        s.set_param(p, 0.0);
    }
    let (bl, br) = render(&mut s, 32);
    assert!(same(&al, &bl) && same(&ar, &br));
}

#[test]
fn filter_pm_changes_the_carrier_and_stays_bounded() {
    let (dry, _) = render(&mut synth(), 32);
    for mode in 0..3 {
        for amt in [0.2f32, 1.0] {
            let mut s = synth();
            s.set_param(Pid::Osc1FmMode, mode as f32);
            s.set_param(Pid::FmFlt1To1, amt);
            let (l, r) = render(&mut s, 48);
            assert!(!same(&dry, &l[..dry.len()]), "mode {mode} amt {amt}: no audible effect");
            assert!(peak(&l).max(peak(&r)) < 4.0, "mode {mode} amt {amt}: peak {}", peak(&l));
        }
    }
}

#[test]
fn feedback_loop_through_the_same_osc_stays_bounded_on_every_filter_type() {
    // Osc 1 feeds Filter 1 and is phase-modulated by Filter 1's output: a closed loop.
    for ty in 0..18 {
        let mut s = synth();
        s.set_param(Pid::Osc2On, 0.0);
        s.set_param(Pid::Flt1Gain, 24.0);
        s.set_param(Pid::Flt1Type, ty as f32);
        s.set_param(Pid::Flt1Res, 0.9);
        s.set_param(Pid::FmFlt1To1, 1.0);
        let (l, r) = render(&mut s, 64);
        // The shelf / bell types boost by +24 dB (x15.8) on purpose: bound scales with it.
        let bound = if (14..=16).contains(&ty) { 4.0 * 15.85 } else { 4.0 };
        assert!(peak(&l).max(peak(&r)) < bound, "type {ty}: peak {}", peak(&l));
    }
}

#[test]
fn filters_off_means_no_modulation() {
    let mut a = synth();
    a.set_param(Pid::Flt1On, 0.0);
    let (al, _) = render(&mut a, 32);
    let mut b = synth();
    b.set_param(Pid::Flt1On, 0.0);
    b.set_param(Pid::FmFlt1To1, 0.8);
    b.set_param(Pid::FmFlt2To1, 0.8);
    let (bl, _) = render(&mut b, 32);
    assert!(same(&al, &bl));
}

#[test]
fn filter_2_route_reads_filter_2_and_works_oversampled() {
    let mut s = synth();
    s.set_param(Pid::Quality, 2.0); // High: 2x whenever PM is active
    s.set_param(Pid::Flt2On, 1.0);
    s.set_param(Pid::Flt2Type, 3.0); // SVF HP 12
    s.set_param(Pid::Osc2Flt, 1.0); // Osc 2 → F2 only
    s.set_param(Pid::FmFlt2To1, 0.5);
    let (l, _) = render(&mut s, 48);
    let mut t = synth();
    t.set_param(Pid::Quality, 2.0);
    t.set_param(Pid::Flt2On, 1.0);
    t.set_param(Pid::Flt2Type, 3.0);
    t.set_param(Pid::Osc2Flt, 1.0);
    let (m, _) = render(&mut t, 48);
    assert!(!same(&l, &m), "Filter 2 → Osc 1 had no effect");
    assert!(peak(&l) < 4.0);
}

#[test]
fn uneven_blocks_and_mid_block_events_keep_the_history_in_range() {
    // Host buffers that are not multiples of 32 and MIDI inside a block give control blocks of
    // varying length, so the history read position wraps at arbitrary offsets.
    let mut s = synth();
    s.set_param(Pid::FmFlt1To1, 0.6);
    let (mut l, mut r) = (vec![0.0f32; 77], vec![0.0f32; 77]);
    s.queue_midi(0, [0x90, 60, 100]);
    for b in 0..200u32 {
        if b % 7 == 3 {
            s.queue_midi(13 + b % 50, [0xB0, 74, (b % 128) as u8]);
        }
        s.process(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 4.0));
    }
}

/// Largest sample-to-sample step: a click shows up as a step far above the signal's slope.
fn max_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

#[test]
fn switching_a_routed_filter_off_or_on_is_click_free() {
    for mode in 0..3 {
        for (toggle, value) in [(Pid::Flt1On, 0.0f32), (Pid::Flt1On, 1.0)] {
            let mut s = synth();
            s.set_param(Pid::Osc2Pos, 0.0); // smooth sine source: no saw edges in the step metric
            s.set_param(Pid::Osc1FmMode, mode as f32);
            s.set_param(Pid::FmFlt1To1, 1.0);
            if value == 1.0 {
                s.set_param(Pid::Flt1On, 0.0);
            }
            let (mut l, mut r) = (vec![0.0f32; 80 * BLOCK], vec![0.0f32; 80 * BLOCK]);
            s.queue_midi(0, [0x90, 57, 100]);
            for b in 0..80 {
                if b == 40 {
                    s.set_param(toggle, value);
                }
                let i = b * BLOCK;
                s.process(&mut l[i..i + BLOCK], &mut r[i..i + BLOCK]);
            }
            let steady = max_step(&l[20 * BLOCK..40 * BLOCK]).max(max_step(&l[60 * BLOCK..80 * BLOCK]));
            let around = max_step(&l[40 * BLOCK - 1..60 * BLOCK]);
            assert!(
                around <= 1.5 * steady + 1e-4,
                "mode {mode}, filter on = {value}: step {around} vs steady {steady}"
            );
        }
    }
}

#[test]
fn delay_stays_constant_when_host_buffers_split_control_blocks() {
    // Osc 1 bypasses the filters: no osc → filter → osc loop, whose chaos would amplify the
    // ~1e-4 differences any FM patch shows with uneven buffers.
    let patch = |s: &mut Synth| {
        s.set_param(Pid::Osc1Flt, 3.0);
        s.set_param(Pid::FmFlt1To1, 0.8);
        s.set_param(Pid::Osc1FmMode, 1.0); // FM: most sensitive to modulator timing
    };
    let mut a = synth();
    patch(&mut a);
    let (ref_l, _) = render(&mut a, 40);

    let mut b = synth();
    patch(&mut b);
    let n = 40 * BLOCK;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    b.queue_midi(0, [0x90, 57, 100]);
    b.queue_midi(0, [0x90, 64, 100]);
    let sizes = [37usize, 5, 86, 128, 1, 63, 17, 99];
    let (mut i, mut k) = (0, 0);
    while i < n {
        let len = sizes[k % sizes.len()].min(n - i);
        b.process(&mut l[i..i + len], &mut r[i..i + len]);
        i += len;
        k += 1;
    }
    let err = ref_l.iter().zip(&l).fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(err < 3e-3, "uneven host buffers changed the filter-FM render: max error {err}");
}

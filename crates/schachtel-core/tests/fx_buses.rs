//! FX buses (M5f): sends feed two extra FX racks returned after the main rack; unused buses
//! change nothing and cost nothing.

use schachtel_core::{FxModuleId, Patch, Pid, Synth, DEFAULT_FX_ORDER, METER_CHANNELS};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth(setup: impl Fn(&mut Synth)) -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    setup(&mut s);
    s
}

/// Hold C4 for `on` blocks, release, then render `off` more blocks; returns the left channel.
fn run(s: &mut Synth, on: usize, off: usize) -> Vec<f32> {
    let mut out = Vec::new();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    s.queue_midi(0, [0x90, 60, 100]);
    for b in 0..on + off {
        if b == on {
            s.queue_midi(0, [0x80, 60, 0]);
        }
        s.process(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        out.extend_from_slice(&l);
    }
    out
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |a, &v| a.max(v.abs()))
}

#[test]
fn bus_effects_without_sends_change_nothing() {
    let plain = run(&mut synth(|_| {}), 30, 10);
    let with_racks = run(
        &mut synth(|s| {
            s.set_param(Pid::Bus1RevOn, 1.0);
            s.set_param(Pid::Bus2DlyOn, 1.0);
            s.set_param(Pid::Bus2Level, 2.0);
        }),
        30,
        10,
    );
    assert_eq!(plain, with_racks, "a bus without sends must stay silent and leave the output alone");
}

#[test]
fn a_dry_bus_returns_a_copy_of_the_send() {
    // No FX on bus 1: send 100 % at level 0 dB adds a second copy of Osc 1 (+6 dB).
    let dry = run(&mut synth(|_| {}), 30, 0);
    let sent = run(&mut synth(|s| s.set_param(Pid::Bus1SendOsc1, 1.0)), 30, 0);
    let half = run(
        &mut synth(|s| {
            s.set_param(Pid::Bus1SendOsc1, 1.0);
            s.set_param(Pid::Bus1Level, 0.0);
        }),
        30,
        0,
    );
    let tail = BLOCK * 10..;
    for (a, b) in dry[tail.clone()].iter().zip(&sent[tail.clone()]) {
        assert!((b - 2.0 * a).abs() < 1e-4, "{b} vs 2 x {a}");
    }
    // Level 0: the bus runs but returns nothing (up to the level ramp at the start).
    let err = dry[tail.clone()].iter().zip(&half[tail]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(err < 1e-6, "{err}");
}

#[test]
fn only_the_sending_source_reaches_the_bus() {
    // Osc 2 is off, so its send is silent; Osc 1's send to bus 2 is the only bus signal.
    let a = run(&mut synth(|s| s.set_param(Pid::Bus2SendOsc2, 1.0)), 20, 0);
    let dry = run(&mut synth(|_| {}), 20, 0);
    assert_eq!(a, dry);
    let mut s = synth(|s| {
        s.set_meters(true);
        s.set_param(Pid::Bus2SendOsc1, 0.5);
    });
    run(&mut s, 20, 0);
    let p = s.take_meter_peaks();
    assert_eq!(METER_CHANNELS, 9);
    assert!(p[8] > 1e-3 && p[7] == 0.0, "bus meters {p:?}");
}

#[test]
fn a_bus_reverb_tail_rings_after_release_and_then_the_synth_goes_idle() {
    let setup = |s: &mut Synth| {
        s.set_param(Pid::AmpRelease, 0.01);
        s.set_param(Pid::Bus1SendOsc1, 1.0);
        s.set_param(Pid::Bus1RevOn, 1.0);
        s.set_param(Pid::Bus1RevMix, 1.0);
        s.set_param(Pid::Bus1RevDecay, 1.0);
    };
    let dry = run(&mut synth(|s| s.set_param(Pid::AmpRelease, 0.01)), 20, 40);
    let wet = run(&mut synth(setup), 20, 40);
    let after = BLOCK * 30..BLOCK * 40; // 0.27-0.35 s after release
    assert!(peak(&dry[after.clone()]) < 1e-6);
    assert!(peak(&wet[after]) > 1e-3, "no reverb tail on the bus");
    // Long after, the tail is gone and the output is exact silence again.
    let long = run(&mut synth(setup), 20, 1200);
    assert_eq!(peak(&long[long.len() - BLOCK * 10..]), 0.0);
}

#[test]
fn bus_slot_orders_load_from_the_patch() {
    let mut p = Patch::default();
    let mut rev = DEFAULT_FX_ORDER.map(|m| m.id().to_string()).to_vec();
    rev.reverse();
    p.blobs.bus_fx_order[1] = rev;
    let back = Patch::from_json(&p.to_json()).unwrap();
    let mut s = synth(|_| {});
    s.apply_blobs(&back.blobs);
    run(&mut s, 2, 0); // let the reorder crossfade finish
    assert_eq!(s.bus_fx_order(0), &DEFAULT_FX_ORDER);
    assert_eq!(s.bus_fx_order(1)[0], FxModuleId::Utility);
    // A default patch writes no bus orders.
    assert!(!Patch::default().to_json().contains("bus_fx_order"));
}

/// A send crossing zero mid-note must not switch a 2× voice's decimator layout (that steps the
/// dry signal). Return level 0, so any difference to a synth without sends is a click.
#[test]
fn sends_crossing_zero_at_2x_do_not_click() {
    let setup = |s: &mut Synth| {
        // Strong PM on High quality: the voice runs 2× oversampled.
        s.set_param(Pid::Osc2On, 1.0);
        s.set_param(Pid::Fm2To1, 0.8);
        s.set_param(Pid::Quality, 2.0);
        s.set_param(Pid::Bus1Level, 0.0);
    };
    for start_on in [false, true] {
        let mut a = synth(setup);
        let mut b = synth(|s| {
            setup(s);
            s.set_param(Pid::Bus1SendOsc1, if start_on { 0.5 } else { 0.0 });
        });
        let (mut al, mut ar) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let (mut bl, mut br) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        a.queue_midi(0, [0x90, 60, 100]);
        b.queue_midi(0, [0x90, 60, 100]);
        let mut err = 0.0f32;
        for blk in 0..60 {
            if blk == 20 || blk == 40 {
                let on = (blk == 20) != start_on;
                b.set_param(Pid::Bus1SendOsc1, if on { 0.5 } else { 0.0 });
            }
            a.process(&mut al, &mut ar);
            b.process(&mut bl, &mut br);
            if blk < 10 {
                continue; // the return level still glides down from its default
            }
            err = al.iter().zip(&bl).chain(ar.iter().zip(&br)).fold(err, |m, (x, y)| m.max((x - y).abs()));
        }
        assert!(err < 1e-4, "send toggled at 2× (start on: {start_on}) changed the output by {err}");
    }
}

/// With its return closed, a ringing bus keeps running (and so keeps the synth awake) instead of
/// freezing its tail for later.
#[test]
fn a_closed_return_does_not_freeze_the_bus_tail() {
    let mut s = synth(|s| {
        s.set_param(Pid::Bus1RevOn, 1.0);
        s.set_param(Pid::Bus1SendOsc1, 1.0);
    });
    let _ = run(&mut s, 20, 0);
    s.queue_midi(0, [0x80, 60, 0]);
    s.set_param(Pid::Bus1Level, 0.0);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for _ in 0..30 {
        s.process(&mut l, &mut r);
    }
    // Open the return long after the release: only what still rings is heard, at a low level.
    s.set_param(Pid::Bus1Level, 1.0);
    let mut peak = 0.0f32;
    for _ in 0..4 {
        s.process(&mut l, &mut r);
        peak = l.iter().chain(&r).fold(peak, |m, x| m.max(x.abs()));
    }
    let mut fresh = synth(|s| {
        s.set_param(Pid::Bus1RevOn, 1.0);
        s.set_param(Pid::Bus1SendOsc1, 1.0);
    });
    let held = run(&mut fresh, 20, 0);
    let held_peak = held.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak < 0.5 * held_peak, "a closed return froze the tail ({peak} vs {held_peak} while held)");
}

#[test]
fn bus_returns_are_delayed_with_the_main_rack_compressor() {
    // Osc 1 heard directly and through a dry bus. A Compressor (off) in the main rack delays the
    // main path by its lookahead; the bus return must follow, so the whole output is just shifted.
    let setup = |s: &mut Synth| {
        s.set_param(Pid::Bus1SendOsc1, 1.0);
    };
    let plain = run(&mut synth(setup), 20, 5);
    let mut s = synth(setup);
    let mut order = DEFAULT_FX_ORDER;
    order[0] = FxModuleId::Comp;
    s.set_fx_order(order);
    let lat = s.latency_samples() as usize;
    assert_eq!(lat, 72);
    let delayed = run(&mut s, 20, 5);
    // Skip the 4 ms reorder crossfade at the start.
    let err = (2000..plain.len()).map(|i| (delayed[i] - plain[i - lat]).abs()).fold(0.0f32, f32::max);
    assert!(err < 1e-4, "output is not the plain output delayed: max error {err}");
}

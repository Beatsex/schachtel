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

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// Steady-state RMS of a held note (blocks 20..40).
fn held(setup: impl Fn(&mut Synth)) -> f32 {
    let out = run(&mut synth(setup), 40, 0);
    rms(&out[BLOCK * 20..])
}

/// Utility at -24 dB in the main rack: whatever passes the main rack drops by 24 dB.
fn main_rack_cut(s: &mut Synth) {
    s.set_param(Pid::FxUtilOn, 1.0);
    s.set_param(Pid::FxUtilGain, -24.0);
}

#[test]
fn filter_sends_feed_the_bus_post_filter() {
    // Osc 1 → Filter 1 (open low-pass); the main output muted by the main rack, so only the bus
    // return (Out = after the main rack) is heard.
    let base = |s: &mut Synth| {
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Cutoff, 20_000.0);
        main_rack_cut(s);
    };
    let none = held(base);
    let sent = held(|s| {
        base(s);
        s.set_param(Pid::Bus1SendFlt1, 1.0);
    });
    let other_filter = held(|s| {
        base(s);
        s.set_param(Pid::Bus1SendFlt2, 1.0); // Filter 2 is off: nothing to send
    });
    assert!(sent > 8.0 * none, "filter send must reach the bus: {sent} vs {none}");
    assert!((other_filter - none).abs() < 1e-6, "an off filter sends nothing");
    // A filter send costs nothing while it is 0.
    assert_eq!(
        run(&mut synth(base), 20, 5),
        run(
            &mut synth(|s| {
                base(s);
                s.set_param(Pid::Bus2SendFlt1, 0.0);
            }),
            20,
            5
        )
    );
}

/// RMS of what bus routing adds to a held note: the render with `send` set minus the render
/// without it (the dry path and the Utility in the racks are linear, so this isolates the bus).
fn bus_part(send: Pid, setup: impl Fn(&mut Synth)) -> f32 {
    let with = run(
        &mut synth(|s| {
            setup(s);
            s.set_param(send, 1.0);
        }),
        40,
        0,
    );
    let without = run(&mut synth(&setup), 40, 0);
    let d: Vec<f32> = with.iter().zip(&without).map(|(a, b)| a - b).collect();
    rms(&d[BLOCK * 20..])
}

#[test]
fn bus_output_routes_out_main_fx_or_other_bus() {
    let out = bus_part(Pid::Bus1SendOsc1, main_rack_cut);
    let main_fx = bus_part(Pid::Bus1SendOsc1, |s| {
        main_rack_cut(s);
        s.set_param(Pid::Bus1Out, 1.0);
    });
    let db = |x: f32| 20.0 * (x / out).log10();
    assert!((db(main_fx) + 24.0).abs() < 0.5, "Main FX runs the return through the main rack: {:.2} dB", db(main_fx));
    // Bus 1 → bus 2 with Utility -24 dB on bus 2: the return drops by 24 dB.
    let via_bus2 = bus_part(Pid::Bus1SendOsc1, |s| {
        main_rack_cut(s);
        s.set_param(Pid::Bus1Out, 2.0);
        s.set_param(Pid::Bus2UtilOn, 1.0);
        s.set_param(Pid::Bus2UtilGain, -24.0);
    });
    assert!((db(via_bus2) + 24.0).abs() < 0.5, "bus 1 → bus 2 → out: {:.2} dB", db(via_bus2));
    // Bus 2 → bus 1 (bus 2 runs first), bus 1 with Utility -24 dB.
    let via_bus1 = bus_part(Pid::Bus2SendOsc1, |s| {
        main_rack_cut(s);
        s.set_param(Pid::Bus2Out, 2.0);
        s.set_param(Pid::Bus1UtilOn, 1.0);
        s.set_param(Pid::Bus1UtilGain, -24.0);
    });
    assert!((db(via_bus1) + 24.0).abs() < 0.5, "bus 2 → bus 1 → out: {:.2} dB", db(via_bus1));
    // Both pointing at each other: no loop; bus 1 returns to Out, so this equals bus 2 → bus 1.
    let both = bus_part(Pid::Bus2SendOsc1, |s| {
        main_rack_cut(s);
        s.set_param(Pid::Bus1Out, 2.0);
        s.set_param(Pid::Bus2Out, 2.0);
        s.set_param(Pid::Bus1UtilOn, 1.0);
        s.set_param(Pid::Bus1UtilGain, -24.0);
    });
    assert!((both - via_bus1).abs() <= 1e-6 * via_bus1, "{both} vs {via_bus1}");
}

#[test]
fn direct_out_skips_the_fx_rack() {
    let base = |s: &mut Synth| {
        s.set_param(Pid::Osc1Flt, 3.0); // Direct
        main_rack_cut(s);
    };
    let through_fx = held(base);
    let direct = held(|s| {
        base(s);
        s.set_param(Pid::DirectOut, 1.0);
    });
    let dry = held(|_| {});
    assert!(direct > 8.0 * through_fx, "Direct Out must skip the main rack: {direct} vs {through_fx}");
    assert!((direct / dry - 1.0).abs() < 1e-3, "Direct Out = the dry osc: {direct} vs {dry}");
    // With a filter running, non-Direct sources still pass the rack.
    let mixed = held(|s| {
        base(s);
        s.set_param(Pid::DirectOut, 1.0);
        s.set_param(Pid::Osc1Flt, 0.0); // back to F1
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Cutoff, 20_000.0);
    });
    assert!(mixed < 0.2 * dry);
}

#[test]
fn direct_out_keeps_both_routed_sources_with_filters_off_in_parallel() {
    let base = |s: &mut Synth| {
        s.set_param(Pid::FltRouting, 1.0); // Parallel
        s.set_param(Pid::Osc1Flt, 3.0); // Direct
        s.set_param(Pid::Osc2On, 1.0);
        s.set_param(Pid::Osc2Flt, 2.0); // Both
        s.set_param(Pid::Osc2Semi, 7.0);
    };
    let off = held(base);
    let on = held(|s| {
        base(s);
        s.set_param(Pid::DirectOut, 1.0);
    });
    assert!((on / off - 1.0).abs() < 1e-4, "clean rack: Direct Out must not change the sum ({on} vs {off})");
}

/// Largest sample step in the left channel over blocks `from..to`.
fn max_step(x: &[f32], from: usize, to: usize) -> f32 {
    x[BLOCK * from..BLOCK * to].windows(2).fold(0.0f32, |a, w| a.max((w[1] - w[0]).abs()))
}

/// Hold a low sine, switch `p` to `v` at block 30 while the main rack cuts 24 dB; returns
/// (largest step around the switch, largest step in steady state before or after it).
fn switch_steps(setup: impl Fn(&mut Synth), p: Pid, v: f32) -> (f32, f32) {
    let mut s = synth(|s| {
        s.set_param(Pid::Osc1Pos, 0.0); // sine
        main_rack_cut(s);
        setup(s);
    });
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut out = Vec::new();
    s.queue_midi(0, [0x90, 48, 100]);
    for b in 0..50 {
        if b == 30 {
            s.set_param(p, v);
        }
        s.process(&mut l, &mut r);
        out.extend_from_slice(&l);
    }
    (max_step(&out, 29, 36), max_step(&out, 20, 29).max(max_step(&out, 40, 50)))
}

#[test]
fn switching_direct_out_and_bus_routes_is_click_free() {
    let (sw, steady) = switch_steps(|s| s.set_param(Pid::Osc1Flt, 3.0), Pid::DirectOut, 1.0);
    assert!(sw < 1.2 * steady, "Direct Out switch steps: {sw} vs steady {steady}");
    let (sw, steady) = switch_steps(|s| s.set_param(Pid::Bus1SendOsc1, 1.0), Pid::Bus1Out, 1.0);
    assert!(sw < 1.2 * steady, "bus route switch steps: {sw} vs steady {steady}");
    let (sw, steady) = switch_steps(
        |s| {
            s.set_param(Pid::Flt1Cutoff, 400.0);
            s.set_param(Pid::Bus1SendFlt1, 1.0);
        },
        Pid::Flt1On,
        1.0,
    );
    assert!(sw < 1.2 * steady, "filter on with a filter send steps: {sw} vs steady {steady}");
}

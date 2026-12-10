//! M5d integration tests: 10-slot reorderable FX rack, all 12 FX modules, Splitter parallel lanes,
//! partitioned FFT Convolution identity, FX tail ring-out, ModMatrix FX targets, and Patch fx_order.

use std::sync::Arc;

use schachtel_core::{
    FxModuleId, ModRoute, ModSource, ModTarget, Patch, Pid, PreparedIr, Synth, CONVOLVE_LATENCY, DEFAULT_FX_ORDER,
    FX_SLOTS,
};

const SR: f32 = 48_000.0;

#[test]
fn all_twelve_fx_modules_render_cleanly_and_bounded() {
    let fx_on_pids = [
        Pid::FxDistOn,
        Pid::FxMbOn,
        Pid::FxEqOn,
        Pid::FxChrOn,
        Pid::FxFlgOn,
        Pid::FxPhsOn,
        Pid::FxDlyOn,
        Pid::FxRevOn,
        Pid::FxConvOn,
        Pid::FxFshOn,
        Pid::FxUtilOn,
        Pid::FxSplitOn,
    ];

    for &pid in &fx_on_pids {
        let mut s = Synth::new();
        s.prepare(SR, 128);
        s.set_param(Pid::Osc1Pos, 0.5);
        s.set_param(pid, 1.0);
        // Ensure Splitter is in the 10-slot order when testing Splitter.
        if pid == Pid::FxSplitOn {
            let mut order = DEFAULT_FX_ORDER;
            order[0] = FxModuleId::Splitter;
            s.set_fx_order(order);
            s.set_param(Pid::FxSplitA, -3.0);
            s.set_param(Pid::FxSplitB, 2.0);
        }
        // Ensure FreqShifter is in the 10-slot order when testing FreqShifter.
        if pid == Pid::FxFshOn {
            let mut order = DEFAULT_FX_ORDER;
            order[0] = FxModuleId::FreqShifter;
            s.set_fx_order(order);
            s.set_param(Pid::FxFshHz, 120.0);
        }

        s.queue_midi(0, [0x90, 60, 100]);
        let mut l = vec![0.0f32; 128];
        let mut r = vec![0.0f32; 128];
        let mut peak = 0.0f32;
        for _ in 0..32 {
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite(), "non-finite sample for {pid:?}");
                peak = peak.max(x.abs());
            }
        }
        assert!(peak > 0.01 && peak < 4.0, "FX {pid:?} peak out of range: {peak}");
    }
}

#[test]
fn fx_reorder_is_click_free_and_changes_signal_chain() {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s.set_param(Pid::Osc1Pos, 0.67);
    s.set_param(Pid::FxDistOn, 1.0);
    s.set_param(Pid::FxDistDrive, 24.0);
    s.set_param(Pid::FxRevOn, 1.0);
    s.set_param(Pid::FxRevMix, 0.65);

    s.queue_midi(0, [0x90, 48, 110]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut prev = 0.0f32;
    let mut max_jump = 0.0f32;
    for blk in 0..40 {
        if blk == 15 {
            // Move Reverb before Distortion mid-note.
            let mut order = DEFAULT_FX_ORDER;
            order.swap(0, 7);
            s.set_fx_order(order);
        }
        s.process(&mut l, &mut r);
        for &x in &l {
            assert!(x.is_finite());
            if blk >= 14 {
                max_jump = max_jump.max((x - prev).abs());
            }
            prev = x;
        }
    }
    assert!(max_jump < 0.35, "mid-note FX reorder clicked (max_jump={max_jump})");
}

#[test]
fn convolve_unit_impulse_inside_synth_matches_dry_after_latency() {
    let mut dry_s = Synth::new();
    dry_s.set_param(Pid::Osc1Pos, 0.33);
    dry_s.set_param(Pid::Gain, 0.5);
    dry_s.prepare(SR, 128);

    let mut wet_s = Synth::new();
    wet_s.set_param(Pid::Osc1Pos, 0.33);
    wet_s.set_param(Pid::Gain, 0.5);
    wet_s.set_param(Pid::FxConvOn, 1.0);
    wet_s.set_param(Pid::FxConvTone, 18_000.0);
    wet_s.set_param(Pid::FxConvMix, 1.0);
    wet_s.prepare(SR, 128);
    let ir = Arc::new(PreparedIr::from_stereo(&[1.0], &[1.0], SR));
    wet_s.set_convolve_ir(Some(ir));

    let total = 2048;
    let mut dry_l = vec![0.0f32; total];
    let mut dry_r = vec![0.0f32; total];
    let mut wet_l = vec![0.0f32; total];
    let mut wet_r = vec![0.0f32; total];
    dry_s.queue_midi(0, [0x90, 60, 110]);
    wet_s.queue_midi(0, [0x90, 60, 110]);
    for off in (0..total).step_by(128) {
        dry_s.process(&mut dry_l[off..off + 128], &mut dry_r[off..off + 128]);
        wet_s.process(&mut wet_l[off..off + 128], &mut wet_r[off..off + 128]);
    }

    let mut max_err = 0.0f32;
    for i in CONVOLVE_LATENCY..total {
        max_err = max_err.max((wet_l[i] - dry_l[i - CONVOLVE_LATENCY]).abs());
        max_err = max_err.max((wet_r[i] - dry_r[i - CONVOLVE_LATENCY]).abs());
    }
    assert!(max_err < 3e-5, "Synth Convolve unit-impulse error too large: {max_err}");
}

#[test]
fn reverb_tail_rings_out_after_note_off_and_mod_matrix_drives_fx() {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s.set_param(Pid::AmpAttack, 0.002);
    s.set_param(Pid::AmpRelease, 0.005);
    s.set_param(Pid::FxRevOn, 1.0);
    s.set_param(Pid::FxRevDecay, 3.0);
    s.set_param(Pid::FxRevMix, 0.6);

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 120]);
    for _ in 0..8 {
        s.process(&mut l, &mut r);
    }
    s.queue_midi(0, [0x80, 60, 0]);
    // Wait until voice envelope finishes (active_voices == 0)
    for _ in 0..20 {
        s.process(&mut l, &mut r);
    }
    assert_eq!(s.active_voices(), 0, "voice should have finished");
    // Reverb tail must still be audible!
    s.process(&mut l, &mut r);
    let tail_peak = l.iter().chain(r.iter()).fold(0.0f32, |a, &b| a.max(b.abs()));
    assert!(tail_peak > 1e-3, "reverb tail should ring out after note-off (peak={tail_peak})");

    // Splitter parallel lane routing + ModMatrix Macro1 -> FxDistDrive.
    let mut m = Synth::new();
    m.prepare(SR, 128);
    m.set_param(Pid::Osc1Pos, 0.0); // Sine
    m.set_param(Pid::FxDistOn, 1.0);
    m.set_param(Pid::FxDistDrive, 0.0);
    m.set_param(Pid::FxDistMix, 1.0);
    m.set_param(Pid::Macro1, 1.0);
    m.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::FxDistDrive, 1.0)]);
    let mut order = DEFAULT_FX_ORDER;
    order[0] = FxModuleId::Splitter;
    order[1] = FxModuleId::Distortion;
    m.set_fx_order(order);
    m.set_param(Pid::FxDistLane, 2.0); // Lane B: only the High band is distorted
    m.set_param(Pid::FxSplitOn, 1.0);

    m.queue_midi(0, [0x90, 60, 110]);
    for _ in 0..16 {
        m.process(&mut l, &mut r);
    }
    assert!(l.iter().all(|x| x.is_finite()));

    // Patch fx_order JSON roundtrip.
    let mut patch = Patch::default();
    patch.blobs.fx_order = order.iter().map(|id| id.id().to_string()).collect();
    let json = patch.to_json();
    let back = Patch::from_json(&json).unwrap();
    assert_eq!(back.blobs.fx_order, patch.blobs.fx_order);
}

#[test]
fn compressor_in_the_rack_limits_and_reports_its_latency() {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s.set_param(Pid::Osc1Pos, 0.5);
    s.set_param(Pid::FxCompOn, 1.0);
    s.set_param(Pid::FxCompMode, 1.0);
    s.set_param(Pid::FxCompThresh, -6.0);
    s.set_param(Pid::FxCompGain, 24.0);
    // Not in the rack: not heard, no latency.
    assert_eq!(s.latency_samples(), 0);
    let mut order = DEFAULT_FX_ORDER;
    order[FX_SLOTS - 1] = FxModuleId::Comp;
    s.set_fx_order(order);
    for _ in 0..8 {
        s.process(&mut [0.0; 32], &mut [0.0; 32]);
    }
    assert_eq!(s.latency_samples(), 72);
    s.queue_midi(0, [0x90, 48, 127]);
    s.queue_midi(0, [0x90, 55, 127]);
    s.queue_midi(0, [0x90, 64, 127]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    for _ in 0..200 {
        s.process(&mut l, &mut r);
        for &x in l.iter().chain(r.iter()) {
            assert!(x.is_finite());
            peak = peak.max(x.abs());
        }
    }
    // The master gain follows the rack, so the ceiling is -6 dBFS times the output gain.
    let gain = s.param(Pid::Gain);
    let ceil = 10f32.powf(-6.0 / 20.0) * gain;
    assert!(peak > 0.5 * ceil && peak <= ceil * 1.0001, "peak {peak}, ceiling {ceil}");
    // Compress mode and off keep the latency (the delay always runs while in the rack); taking
    // it out of the rack removes it.
    s.set_param(Pid::FxCompMode, 0.0);
    assert_eq!(s.latency_samples(), 72);
    s.set_param(Pid::FxCompOn, 0.0);
    assert_eq!(s.latency_samples(), 72);
    s.set_fx_order(DEFAULT_FX_ORDER);
    for _ in 0..4 {
        s.process(&mut l, &mut r);
    }
    assert_eq!(s.latency_samples(), 0);
}

/// HF share of a render: energy of the first difference over the signal energy.
fn brightness(s: &mut Synth) -> f32 {
    s.queue_midi(0, [0x90, 48, 110]);
    let (mut l, mut r) = (vec![0.0f32; 128], vec![0.0f32; 128]);
    let (mut e, mut d, mut prev) = (0.0f64, 0.0f64, 0.0f32);
    for _ in 0..100 {
        s.process(&mut l, &mut r);
        for &x in &l {
            assert!(x.is_finite());
            e += (x * x) as f64;
            d += ((x - prev) * (x - prev)) as f64;
            prev = x;
        }
    }
    (d / e.max(1e-12)) as f32
}

#[test]
fn filter_module_in_the_rack_darkens_and_keytracks() {
    let make = |on: bool, keytrk: f32| {
        let mut s = Synth::new();
        s.prepare(SR, 128);
        s.set_param(Pid::Osc1Pos, 0.5);
        let mut order = DEFAULT_FX_ORDER;
        order[FX_SLOTS - 1] = FxModuleId::Filter;
        s.set_fx_order(order);
        s.set_param(Pid::FxFltOn, if on { 1.0 } else { 0.0 });
        s.set_param(Pid::FxFltType, 2.0); // SVF LP 24
        s.set_param(Pid::FxFltCutoff, 300.0);
        s.set_param(Pid::FxFltKeytrk, keytrk);
        s
    };
    let dry = brightness(&mut make(false, 0.0));
    let wet = brightness(&mut make(true, 0.0));
    assert!(wet < dry * 0.2, "LP 300 Hz should darken: dry {dry}, wet {wet}");
    // C3 (48) with full keytrack sits an octave below C4, so the cutoff halves: darker still.
    let tracked = brightness(&mut make(true, 1.0));
    assert!(tracked < wet * 0.8, "keytrack: wet {wet}, tracked {tracked}");
}

#[test]
fn fx_order_with_a_module_twice_is_rejected() {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    let mut custom = DEFAULT_FX_ORDER;
    custom.swap(0, 1);
    let mut patch = Patch::default();
    patch.blobs.fx_order = custom.iter().map(|id| id.id().to_string()).collect();
    patch.blobs.bus_fx_order[0] = patch.blobs.fx_order.clone();
    s.apply_blobs(&patch.blobs);
    assert_eq!(s.fx_order(), &custom);
    assert_eq!(s.bus_fx_order(0), &custom);
    // The same module in two slots would run one state twice: the main rack keeps its order,
    // a bus falls back to the default.
    let dup = patch.blobs.fx_order[0].clone();
    patch.blobs.fx_order[1] = dup.clone();
    patch.blobs.bus_fx_order[0][1] = dup;
    s.apply_blobs(&patch.blobs);
    assert_eq!(s.fx_order(), &custom);
    assert_eq!(s.bus_fx_order(0), &DEFAULT_FX_ORDER);
}

#[test]
fn signature_fx_modules_run_in_main_and_bus_racks() {
    struct SigCase<'a> {
        id: FxModuleId,
        main_on: Pid,
        bus_on: Pid,
        main_params: &'a [(Pid, f32)],
        bus_params: &'a [(Pid, f32)],
    }
    let cases = [
        SigCase {
            id: FxModuleId::Disperser,
            main_on: Pid::FxDispOn,
            bus_on: Pid::Bus1DispOn,
            main_params: &[(Pid::FxDispAmount, 24.0), (Pid::FxDispFreq, 320.0), (Pid::FxDispPinch, 4.0)],
            bus_params: &[(Pid::Bus1DispAmount, 24.0), (Pid::Bus1DispFreq, 320.0), (Pid::Bus1DispPinch, 4.0)],
        },
        SigCase {
            id: FxModuleId::Resonator,
            main_on: Pid::FxResOn,
            bus_on: Pid::Bus1ResOn,
            main_params: &[(Pid::FxResDecay, 0.9), (Pid::FxResNote, 64.0), (Pid::FxResTone, 0.4)],
            bus_params: &[(Pid::Bus1ResDecay, 0.9), (Pid::Bus1ResNote, 64.0), (Pid::Bus1ResTone, 0.4)],
        },
        SigCase {
            id: FxModuleId::TransientShaper,
            main_on: Pid::FxTransOn,
            bus_on: Pid::Bus1TransOn,
            main_params: &[(Pid::FxTransAtk, 0.8), (Pid::FxTransSus, -0.7), (Pid::FxTransClip, 1.0)],
            bus_params: &[(Pid::Bus1TransAtk, 0.8), (Pid::Bus1TransSus, -0.7), (Pid::Bus1TransClip, 1.0)],
        },
        SigCase {
            id: FxModuleId::ShaperTable,
            main_on: Pid::FxShaperOn,
            bus_on: Pid::Bus1ShaperOn,
            main_params: &[(Pid::FxShaperPreset, 2.0), (Pid::FxShaperFrame, 0.5), (Pid::FxShaperDrive, 18.0)],
            bus_params: &[(Pid::Bus1ShaperPreset, 2.0), (Pid::Bus1ShaperFrame, 0.5), (Pid::Bus1ShaperDrive, 18.0)],
        },
        SigCase {
            id: FxModuleId::TapeStop,
            main_on: Pid::FxTapeOn,
            bus_on: Pid::Bus1TapeOn,
            main_params: &[(Pid::FxTapeStop, 1.0), (Pid::FxTapeStopTm, 0.05)],
            bus_params: &[(Pid::Bus1TapeStop, 1.0), (Pid::Bus1TapeStopTm, 0.05)],
        },
        SigCase {
            id: FxModuleId::FilterTable,
            main_on: Pid::FxFlttblOn,
            bus_on: Pid::Bus1FlttblOn,
            main_params: &[(Pid::FxFlttblPreset, 2.0), (Pid::FxFlttblCutoff, 450.0), (Pid::FxFlttblQ, 2.0)],
            bus_params: &[(Pid::Bus1FlttblPreset, 2.0), (Pid::Bus1FlttblCutoff, 450.0), (Pid::Bus1FlttblQ, 2.0)],
        },
    ];

    let render = |setup: &dyn Fn(&mut Synth)| -> Vec<f32> {
        let mut s = Synth::new();
        s.prepare(SR, 128);
        s.set_param(Pid::Osc1Pos, 0.65);
        setup(&mut s);
        s.queue_midi(0, [0x90, 48, 110]);
        let (mut l, mut r) = (vec![0.0f32; 128], vec![0.0f32; 128]);
        let mut out = Vec::with_capacity(48 * 128);
        for _ in 0..48 {
            s.process(&mut l, &mut r);
            for (&xl, &xr) in l.iter().zip(r.iter()) {
                assert!(xl.is_finite() && xr.is_finite());
            }
            out.extend_from_slice(&l);
        }
        out
    };

    let main_dry = render(&|_| {});
    for case in &cases {
        let SigCase { id, main_on, bus_on, main_params, bus_params } = *case;
        let main_wet = render(&|s| {
            let mut order = DEFAULT_FX_ORDER;
            order[0] = id;
            s.set_fx_order(order);
            s.set_param(main_on, 1.0);
            for &(p, v) in main_params {
                s.set_param(p, v);
            }
        });
        let main_peak = main_wet.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
        let main_diff: f32 = main_wet.iter().zip(main_dry.iter()).map(|(a, b)| (a - b).abs()).sum();
        assert!(main_peak > 0.01, "main {id:?} silent: peak={main_peak}");
        assert!(main_diff > 1e-2, "main {id:?} had no audible effect: diff={main_diff}");

        let bus_dry = render(&|s| {
            s.set_param(Pid::Bus1SendOsc1, 1.0);
        });
        let bus_wet = render(&|s| {
            let mut order = DEFAULT_FX_ORDER;
            order[0] = id;
            s.set_param(Pid::Bus1SendOsc1, 1.0);
            s.set_bus_fx_order(0, order);
            s.set_param(bus_on, 1.0);
            for &(p, v) in bus_params {
                s.set_param(p, v);
            }
        });
        let bus_peak = bus_wet.iter().fold(0.0f32, |a, &b| a.max(b.abs()));
        let bus_diff: f32 = bus_wet.iter().zip(bus_dry.iter()).map(|(a, b)| (a - b).abs()).sum();
        assert!(bus_peak > 0.01, "bus1 {id:?} silent: peak={bus_peak}");
        assert!(bus_diff > 1e-2, "bus1 {id:?} had no audible effect: diff={bus_diff}");
    }
}

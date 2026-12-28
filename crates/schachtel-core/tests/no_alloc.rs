//! Real-time rule check: the whole process path (note on/off, stealing, CC, bend, parameter
//! changes, table and sample installation, every source on with unison, sampler slots) must not
//! allocate.
//! `assert_no_alloc` aborts the test binary on any allocation on this thread.

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use schachtel_core::{FxModuleId, Pid, Synth, TableRef, DEFAULT_FX_ORDER};

#[cfg(debug_assertions)]
#[global_allocator]
static A: AllocDisabler = AllocDisabler;

#[test]
fn process_path_does_not_allocate() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 256);
    for (p, v) in [
        (Pid::Osc2On, 1.0),
        (Pid::Osc3On, 1.0),
        (Pid::Osc1Unison, 7.0),
        (Pid::Osc2Unison, 16.0),
        (Pid::SubOn, 1.0),
        (Pid::NoiseOn, 1.0),
        (Pid::NoiseColor, 1.0),
    ] {
        s.set_param(p, v);
    }
    // A table load finishes on the worker thread; installing it happens inside process().
    let dir = std::env::temp_dir().join(format!("schachtel-noalloc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..2048 {
        w.write_sample(((i as f32 / 2048.0 * std::f32::consts::TAU).sin() * 20_000.0) as i16).unwrap();
    }
    w.finalize().unwrap();
    s.table_loader().load_blocking(2, TableRef::File { path: path.clone() }).unwrap();
    // The same file as a 2-zone sampler map on Osc 2 (installed inside process() too), ping-pong.
    let z0 = schachtel_core::ZoneSpec {
        path: path.clone(),
        root: 48,
        keys: [0, 55],
        vels: [0, 127],
        tune: -10.0,
        gain_db: -1.5,
    };
    let z1 = schachtel_core::ZoneSpec {
        path: path.clone(),
        root: 60,
        keys: [56, 127],
        vels: [0, 127],
        tune: 10.0,
        gain_db: 0.0,
    };
    s.table_loader().load_sample_blocking(1, Some(schachtel_core::SampleSource::Zones(vec![z0, z1]))).unwrap();
    s.set_param(Pid::Osc2Type, 1.0);
    s.set_param(Pid::Osc2Loop, 2.0);
    s.set_param(Pid::Fm2To1, 0.3);
    // Osc 3 as Granular (also receives a sample map so Source=Sample & Wavetable both run).
    s.table_loader().load_sample_blocking(2, Some(path.clone().into())).unwrap();
    s.set_param(Pid::Osc3Type, 2.0);
    s.set_param(Pid::Osc3GrDensity, 120.0);
    s.set_param(Pid::Osc3GrSize, 0.18);
    s.set_param(Pid::Osc3GrScan, 0.5);
    s.set_param(Pid::Osc3GrReverse, 0.4);
    s.set_param(Pid::Osc3GrPanSpread, 0.8);
    // Osc 1 gets a sample map too so Spectral can run both Wavetable and Sample sources.
    s.table_loader().load_sample_blocking(0, Some(path.into())).unwrap();
    s.set_param(Pid::Osc1Type, 3.0);
    s.set_param(Pid::Osc1SpBlur, 0.35);
    s.set_param(Pid::Osc1SpShift, 120.0);
    s.set_param(Pid::Osc1SpTilt, 4.0);
    s.set_param(Pid::Osc1SpPhase, 0.6);

    // Mix-page meters on (their accumulation must not allocate either).
    s.set_meters(true);
    // FX buses: sends from every source into both buses, delay + reverb on the bus racks.
    for (p, v) in [
        (Pid::Bus1SendOsc1, 0.5),
        (Pid::Bus1SendSub, 0.3),
        (Pid::Bus2SendOsc2, 0.4),
        (Pid::Bus2SendNoise, 0.2),
        (Pid::Bus1RevOn, 1.0),
        (Pid::Bus2DlyOn, 1.0),
        (Pid::Bus2ChrOn, 1.0),
    ] {
        s.set_param(p, v);
    }
    // Filter 1 & 2 active with Serial/Parallel + type switches inside assert_no_alloc.
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Flt2On, 1.0);
    s.set_param(Pid::Flt1Drive, 6.0);
    s.set_param(Pid::Flt1Env, 0.5);
    s.set_param(Pid::Flt1StageSat, 0.5); // ladder type 0: per-stage saturation on-path
    s.set_param(Pid::Flt2Keytrk, 0.5);

    // M5a Modulation System: Env 2/3, LFO 1-4 (incl. Sync & Chaos), Macros, Aux & Remap curves.
    s.set_param(Pid::Macro1, 0.65);
    s.set_param(Pid::Lfo1Sync, 1.0);
    s.set_param(Pid::Lfo4Shape, 6.0); // Chaos
    s.set_mod_routes(&[
        schachtel_core::ModRoute::new(schachtel_core::ModSource::Lfo1, schachtel_core::ModTarget::Flt1Cutoff, 0.4),
        schachtel_core::ModRoute::new(schachtel_core::ModSource::Env2, schachtel_core::ModTarget::Osc1Pos, 0.5),
        schachtel_core::ModRoute::new(schachtel_core::ModSource::Env3, schachtel_core::ModTarget::Flt2Cutoff, -0.35),
        schachtel_core::ModRoute::new(schachtel_core::ModSource::Lfo2, schachtel_core::ModTarget::Osc2Pan, 0.6),
        schachtel_core::ModRoute::new(schachtel_core::ModSource::Lfo3, schachtel_core::ModTarget::Osc3GrPos, 0.3),
        schachtel_core::ModRoute::new(schachtel_core::ModSource::Lfo4, schachtel_core::ModTarget::Flt1Res, 0.25),
        schachtel_core::ModRoute::new(schachtel_core::ModSource::Macro1, schachtel_core::ModTarget::Fm2To1, 0.2),
        schachtel_core::ModRoute::new(schachtel_core::ModSource::Random, schachtel_core::ModTarget::Osc1Detune, 0.2),
    ]);

    let mut l = vec![0.0f32; 256];
    let mut r = vec![0.0f32; 256];
    let mut cloud = [0u32; 32];
    let mut bands = [0u8; schachtel_core::SPECTRUM_BANDS];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..400u32 {
            if block % 10 == 0 {
                // 20 notes over time → stealing + grain pool exhaustion + spectral voice reuse.
                let note = 30 + (block / 10) as u8 % 40;
                s.queue_midi(block % 200, [0x90, note, 100]);
            }
            if block % 15 == 0 {
                s.queue_midi(3, [0x80, 30 + (block / 15) as u8 % 40, 0]);
            }
            if block == 100 {
                s.queue_midi(0, [0xB0, 64, 127]);
                s.queue_midi(0, [0xE0, 0, 0x60]);
            }
            if block == 200 {
                s.queue_midi(0, [0xB0, 64, 0]);
                s.queue_midi(5, [0xB0, 123, 0]);
            }
            if block == 300 {
                s.queue_midi(0, [0xB0, 120, 0]);
            }
            s.set_param(Pid::Osc1Pos, (block as f32 * 0.01).fract());
            s.set_param(Pid::Osc1SpPos, (block as f32 * 0.009).fract());
            s.set_param(Pid::Osc1SpTilt, ((block % 24) as f32) - 12.0);
            s.set_param(Pid::Quality, (block / 50 % 3) as f32);
            s.set_param(Pid::Osc2LoopStart, (block as f32 * 0.003).fract() * 0.5);
            s.set_param(Pid::Osc3GrPos, (block as f32 * 0.007).fract());
            s.set_param(Pid::Flt1Cutoff, 120.0 + ((block * 37) % 6000) as f32);
            if block % 40 == 0 {
                s.set_param(Pid::Osc1SpSrc, (block / 40 % 2) as f32);
                s.set_param(Pid::Osc1SpFreeze, (block / 80 % 2) as f32);
                s.set_param(Pid::Osc3GrSrc, (block / 40 % 2) as f32);
                s.set_param(Pid::Osc3GrWin, (block / 40 % 3) as f32);
                s.set_param(Pid::Flt1Type, ((block / 40 * 3 + 1) % 18) as f32); // reaches 13 (AcidDiode)
                s.set_param(Pid::Flt2Type, ((block / 40 + 3) % 18) as f32);
                s.set_param(Pid::Flt1Pair, (block / 40 % 12) as f32);
                s.set_param(Pid::Flt1Offset, (block / 40 % 9) as f32 * 12.0 - 48.0);
                s.set_param(Pid::Flt1Gain, (block / 40 % 7) as f32 * 8.0 - 24.0);
                s.set_param(Pid::FltRouting, (block / 40 % 2) as f32);
                s.set_param(Pid::Osc1Flt, (block / 40 % 4) as f32);
            }
            s.process(&mut l, &mut r);
            let _ = s.granular_cloud(2, &mut cloud);
            let _ = s.spectral_bands(0, &mut bands);
            let _ = s.latency_samples();
            peak = peak.max(l.iter().fold(0.0, |m, v| m.max(v.abs())));
        }
    });
    assert!(peak > 0.0);
    assert_eq!(s.table(2).name(), "t");
    assert_eq!(s.sample_map(1).zone(0).sample.len(), 2048);
}

#[test]
fn stretch_process_allocates_nothing() {
    let mut s = Synth::new();
    s.set_param(Pid::Osc1Type, 4.0); // Stretch (spawns worker off audio thread)
    s.set_param(Pid::Osc1StWin, 1.0); // 8192
    s.set_param(Pid::Osc1StStretch, 20.0);
    s.set_param(Pid::Osc1StSpread, 0.3);
    s.set_param(Pid::Osc1StHarm, 0.4);
    s.prepare(48_000.0, 256);

    let mut l = vec![0.0f32; 256];
    let mut r = vec![0.0f32; 256];
    s.queue_midi(0, [0x90, 60, 100]);
    s.queue_midi(0, [0x90, 64, 100]);
    s.queue_midi(0, [0x90, 67, 100]);
    // Dispatch note_on to the worker thread, then wait briefly for the first hop.
    s.process(&mut l, &mut r);
    std::thread::sleep(std::time::Duration::from_millis(60));

    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..80u32 {
            if block == 40 {
                s.set_param(Pid::Osc1StFreeze, 1.0);
                s.set_param(Pid::Osc1StTonal, 0.5);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible Stretch output in no_alloc test, peak={peak}");
}

#[test]
fn spectral_mod_process_allocates_nothing() {
    let mut s = Synth::new();
    // Osc 1: Wavetable with Spectral Warp (Odd/Even) swept live on worker thread.
    s.set_param(Pid::Osc1On, 1.0);
    s.set_param(Pid::Osc1Type, 0.0);
    s.set_param(Pid::Osc1Pos, 0.5);
    s.set_param(Pid::Osc1WtWarp, 2.0); // Odd/Even
    s.set_param(Pid::Osc1WtWarpAmt, 0.25);
    s.set_param(Pid::Osc1Level, 0.45);
    // Osc 2: Spectral vocoded by Osc 1 with Spectral Motion enabled.
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc2Type, 3.0);
    s.set_param(Pid::Osc2SpPos, 0.5);
    s.set_param(Pid::Osc2SpModSrc, 1.0); // Osc 1
    s.set_param(Pid::Osc2SpModMode, 0.0); // Vocode
    s.set_param(Pid::Osc2SpModAmt, 0.8);
    s.set_param(Pid::Osc2SpMotion, 0.6);
    s.set_param(Pid::Osc2SpMotionRate, 2.5);
    s.set_param(Pid::Osc2Level, 0.45);
    s.prepare(48_000.0, 128);

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 57, 100]);
    s.queue_midi(0, [0x90, 64, 100]);

    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..80u32 {
            // Sweep warp amount continuously and switch cross-osc mode mid-note.
            let amt = -0.8 + 1.6 * (block as f32 / 79.0);
            s.set_param(Pid::Osc1WtWarpAmt, amt);
            if block == 25 {
                s.set_param(Pid::Osc2SpModMode, 1.0); // Morph
            } else if block == 50 {
                s.set_param(Pid::Osc2SpModMode, 2.0); // Gate
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible M4d output in no_alloc test, peak={peak}");
}

#[test]
fn voicing_warp_process_allocates_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Osc1Pos, 0.67);
    s.set_param(Pid::Osc1Unison, 16.0);
    s.set_param(Pid::Osc1Detune, 22.0);
    s.set_param(Pid::Osc1Width, 1.0);
    s.set_param(Pid::Osc1UniStack, 4.0); // Power
    s.set_param(Pid::Osc1UniCurve, 1.0); // Exp
    s.set_param(Pid::Osc1UniBlend, 0.65);
    s.set_param(Pid::Osc1UniPhase, 0.25);
    s.set_param(Pid::Osc1Warp1Mode, 1.0); // Sync
    s.set_param(Pid::Osc1Warp1Amt, 0.45);
    s.set_param(Pid::Osc1Warp2Mode, 5.0); // Mirror
    s.set_param(Pid::Osc1Warp2Amt, 0.3);
    s.set_param(Pid::VoiceMode, 2.0); // Legato
    s.set_param(Pid::GlideTime, 0.12);
    s.set_param(Pid::GlideMode, 0.0);
    s.set_param(Pid::GlideType, 1.0); // Rate

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..80u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 48, 110]),
                15 => s.queue_midi(0, [0x90, 60, 115]),
                30 => s.queue_midi(0, [0x90, 67, 105]),
                45 => s.queue_midi(0, [0x80, 67, 0]),
                55 => {
                    s.set_param(Pid::VoiceMode, 1.0); // Mono
                    s.queue_midi(0, [0x90, 72, 120]);
                }
                65 => s.queue_midi(0, [0x80, 72, 0]),
                _ => {}
            }
            s.set_param(Pid::Osc1Warp1Amt, 0.2 + 0.6 * (block as f32 / 80.0));
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible M5c output in no_alloc test, peak={peak}");
}

#[test]
fn warp_high_quality_process_allocates_nothing() {
    // Quality High renders through the oversampled stepped kernel, which applies the phase warps.
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Quality, 2.0);
    s.set_param(Pid::Osc1Unison, 4.0);
    s.set_param(Pid::Osc1Warp1Mode, 2.0); // Bend +
    s.set_param(Pid::Osc1Warp1Amt, 0.5);
    s.set_param(Pid::Osc1Warp2Mode, 1.0); // Sync
    s.set_param(Pid::Osc1Warp2Amt, 0.3);
    // Osc 2 with a warp, hard-synced to Osc 1 (exercises sync_reset with warps).
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc2Sync, 1.0);
    s.set_param(Pid::Osc2Warp1Mode, 5.0); // Mirror
    s.set_param(Pid::Osc2Warp1Amt, 0.6);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..60u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 84, 110]),
                30 => s.queue_midi(0, [0x90, 60, 110]),
                _ => {}
            }
            s.set_param(Pid::Osc1Warp1Amt, 0.2 + 0.6 * (block as f32 / 60.0));
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

#[test]
fn modulator_driven_warps_allocate_nothing() {
    // PM from the sub, TZ FM upward from Osc 1 into Osc 2, AM from noise, RM self (per-sample path).
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Quality, 1.0);
    s.set_param(Pid::Osc1Unison, 3.0);
    s.set_param(Pid::Osc1Warp1Ext, 16.0);
    s.set_param(Pid::Osc1Warp1Amt, 0.4);
    s.set_param(Pid::Osc1Warp2Ext, 25.0);
    s.set_param(Pid::Osc1Warp2Amt, 0.7);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc2Warp1Ext, 21.0);
    s.set_param(Pid::Osc2Warp1Amt, 0.3);
    s.set_param(Pid::Osc2Warp2Ext, 32.0);
    s.set_param(Pid::Osc2Warp2Amt, 0.5);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..60u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 84, 110]),
                20 => s.set_param(Pid::Quality, 2.0),
                30 => s.queue_midi(0, [0x90, 60, 110]),
                45 => s.set_param(Pid::Osc2Warp1Ext, 0.0),
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

#[test]
fn fx_rack_process_allocates_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Osc1Pos, 0.5);
    s.set_param(Pid::FxDistOn, 1.0);
    s.set_param(Pid::FxMbOn, 1.0);
    s.set_param(Pid::FxEqOn, 1.0);
    s.set_param(Pid::FxChrOn, 1.0);
    s.set_param(Pid::FxDlyOn, 1.0);
    s.set_param(Pid::FxRevOn, 1.0);
    s.set_param(Pid::FxConvOn, 1.0);
    s.set_param(Pid::FxUtilOn, 1.0);
    s.set_param(Pid::FxCompOn, 1.0);
    s.set_param(Pid::FxCompMode, 1.0);
    s.set_param(Pid::FxFltOn, 1.0);
    s.set_param(Pid::FxDistShape, 2.0); // Lin Fold
    s.set_param(Pid::FxDistBias, 0.3);
    s.set_param(Pid::FxDistFlt, 1.0); // Pre
    s.set_param(Pid::FxFltType, 12.0); // Moog
    s.set_param(Pid::FxFltDrive, 12.0); // 2× oversampled path
    s.set_param(Pid::FxFltKeytrk, 1.0);

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    let mut comp_order = schachtel_core::DEFAULT_FX_ORDER;
    comp_order[2] = schachtel_core::FxModuleId::Comp;
    comp_order[3] = schachtel_core::FxModuleId::Filter;
    s.set_fx_order(comp_order);
    let mut rev_order = comp_order;
    rev_order.reverse();

    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..40u32 {
            if block == 15 {
                s.set_fx_order(rev_order);
            } else if block == 30 {
                s.set_fx_order(comp_order);
            } else if block == 35 {
                s.set_param(Pid::FxCompMode, 0.0);
                s.queue_midi(0, [0x90, 72, 110]); // keytrack jump
                s.set_param(Pid::FxDistFlt, 2.0); // Pre → Post
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible M5d FX rack output in no_alloc test, peak={peak}");
}

#[test]
fn arp_seq_process_allocates_nothing() {
    let mut s = Synth::new();
    s.set_param(Pid::ArpOn, 1.0);
    s.set_param(Pid::ArpMode, 2.0);
    s.set_param(Pid::ArpRate, 0.0); // 1/32 fast rate to trigger many steps
    s.set_param(Pid::ArpOctaves, 3.0);
    s.set_param(Pid::ArpSwing, 0.3);
    s.set_param(Pid::SeqOn, 1.0);
    s.set_param(Pid::SeqLen, 16.0);
    s.prepare(48_000.0, 128);

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 48, 110]);
    s.queue_midi(0, [0x90, 55, 110]);
    s.queue_midi(0, [0x90, 60, 110]);

    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for _ in 0..80u32 {
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible M5e arp/seq output in no_alloc test, peak={peak}");
}

#[test]
fn osc_basics_filter_split_spread_fm_env_cc_allocate_nothing() {
    use schachtel_core::{ModRoute, ModSource, ModTarget};
    let mut s = Synth::new();
    for (p, v) in [
        (Pid::Osc2On, 1.0),
        (Pid::Osc2Keytrack, 0.0),
        (Pid::Osc2Phase, 0.3),
        (Pid::Osc1KeyLo, 50.0),
        (Pid::Flt1On, 1.0),
        (Pid::Flt2On, 1.0),
        (Pid::Flt2Type, 9.0),
        (Pid::FltSplit, 1.0),
        (Pid::Flt1Spread, 0.7),
        (Pid::Flt2Spread, -0.4),
        (Pid::FmFlt1To1, 0.4),
        (Pid::FmFlt2To2, 0.3),
        (Pid::Quality, 2.0),
        (Pid::Cc2Num, 20.0),
    ] {
        s.set_param(p, v);
    }
    s.set_mod_routes(&[
        ModRoute::new(ModSource::Env4, ModTarget::Flt1Cutoff, 0.5),
        ModRoute::new(ModSource::Env6, ModTarget::Osc1Pos, 0.5),
        ModRoute::new(ModSource::Cc2, ModTarget::Flt2Cutoff, -0.5),
    ]);
    s.prepare(48_000.0, 128);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        s.queue_midi(0, [0x90, 48, 110]);
        s.queue_midi(0, [0x90, 62, 110]);
        for b in 0..80u32 {
            if b == 20 {
                s.queue_midi(5, [0xB0, 20, 90]);
                s.set_param(Pid::Flt1Spread, -1.0);
            }
            if b == 50 {
                s.queue_midi(0, [0x80, 48, 0]);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

#[test]
fn sub_osc_shapes_pitch_and_phase_modes_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::SubOn, 1.0);
    s.set_param(Pid::SubLevel, 0.8);
    s.set_param(Pid::SubShapeX, 1.0); // Rounded Rect
    s.set_param(Pid::SubOctShift, 2.0);
    s.set_param(Pid::SubCoarse, 5.0);
    s.set_param(Pid::SubPhaseMode, 1.0); // Contiguous
    s.set_param(Pid::FmSubTo1, 0.3);
    s.set_mod_routes(&[schachtel_core::ModRoute::new(
        schachtel_core::ModSource::Lfo1,
        schachtel_core::ModTarget::SubPitch,
        0.2,
    )]);

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..60u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 40, 110]),
                10 => s.queue_midi(0, [0x90, 47, 100]),
                20 => {
                    s.set_param(Pid::SubShapeX, 2.0); // Pulse
                    s.set_param(Pid::SubTrack, 1.0); // Note
                    s.set_param(Pid::SubPhaseMode, 2.0); // Random
                    s.queue_midi(0, [0x90, 52, 90]);
                }
                40 => s.queue_midi(0, [0x80, 40, 0]),
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible sub output, peak={peak}");
}

/// Reverb models, spin, diffusion, cuts and width (#69), incl. model switches mid-tail.
#[test]
fn reverb_models_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (p, v) in [
        (Pid::FxRevOn, 1.0),
        (Pid::FxRevMix, 0.6),
        (Pid::FxRevSpin, 1.0),
        (Pid::FxRevDiff, 0.9),
        (Pid::FxRevLoCut, 300.0),
        (Pid::FxRevHiCut, 6_000.0),
        (Pid::FxRevWidth, 1.6),
        (Pid::Bus1SendOsc1, 1.0),
        (Pid::Bus1RevOn, 1.0),
        (Pid::Bus1RevLoCut, 200.0),
    ] {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..72 {
            if block % 12 == 0 {
                s.set_param(Pid::FxRevType, (block / 12) as f32);
                s.set_param(Pid::Bus1RevType, (5 - block / 12) as f32);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

/// Utility polarity, high/low-pass and balance (#70), incl. filter toggles.
#[test]
fn utility_filters_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (p, v) in [(Pid::FxUtilOn, 1.0), (Pid::FxUtilInvL, 1.0), (Pid::FxUtilPan, -0.4), (Pid::FxUtilLpf, 3_000.0)] {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..40 {
            if block % 10 == 0 {
                s.set_param(Pid::FxUtilHpf, if block % 20 == 0 { 400.0 } else { 20.0 });
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

/// EQ Q and outer band types (#70), incl. type changes mid-note (crossfade path).
#[test]
fn eq_band_types_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (p, v) in [(Pid::FxEqOn, 1.0), (Pid::FxEqLoGain, 6.0), (Pid::FxEqM1Q, 6.0), (Pid::FxEqHiQ, 3.0)] {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..36 {
            if block % 6 == 0 {
                s.set_param(Pid::FxEqLoType, ((block / 6) % 3) as f32);
                s.set_param(Pid::FxEqHiType, (2 - (block / 6) % 3) as f32);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

/// Delay offsets, link, band-pass and Tap > Delay (#70), incl. mode and link changes.
#[test]
fn delay_extensions_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (p, v) in
        [(Pid::FxDlyOn, 1.0), (Pid::FxDlySync, 0.0), (Pid::FxDlyTime, 0.05), (Pid::FxDlyOffR, 1.5), (Pid::FxDlyBp, 1.0)]
    {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..48 {
            if block % 8 == 0 {
                s.set_param(Pid::FxDlyMode, ((block / 8) % 4) as f32);
                s.set_param(Pid::FxDlyLink, ((block / 8) % 2) as f32);
                s.set_param(Pid::FxDlyBp, ((block / 16) % 2) as f32);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

/// Freq shifter balance, opposite stereo, feedback delay with blur and retrig (#70).
#[test]
fn freq_shifter_extensions_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (p, v) in [
        (Pid::FxFshOn, 1.0),
        (Pid::FxFshHz, 120.0),
        (Pid::FxFshFb, 0.5),
        (Pid::FxFshBlur, 0.6),
        (Pid::FxFshRetrig, 1.0),
    ] {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..48 {
            if block % 8 == 0 {
                s.queue_midi(0, [0x90, 60 + (block / 8) as u8, 110]);
                s.set_param(Pid::FxFshDelay, if (block / 8) % 2 == 0 { 0.08 } else { 0.0 });
                s.set_param(Pid::FxFshBal, ((block / 8) % 3) as f32 * 0.5);
                s.set_param(Pid::FxFshDir, ((block / 16) % 2) as f32);
                s.set_param(Pid::FxFshSync, ((block / 24) % 2) as f32);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

/// Convolve pre-delay, attack, decay, damp and IR gain (#70), incl. shape changes.
#[test]
fn convolve_shaping_allocates_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (p, v) in [(Pid::FxConvOn, 1.0), (Pid::FxConvPre, 0.05), (Pid::FxConvGain, -3.0)] {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..48 {
            if block % 8 == 0 {
                let k = (block / 8) as f32;
                s.set_param(Pid::FxConvDecay, 1.0 - 0.15 * k);
                s.set_param(Pid::FxConvAttack, 0.05 * k);
                s.set_param(Pid::FxConvDamp, 0.2 * k);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

/// User IRs (#70 part 2): true-stereo and mono custom IRs through shape changes.
#[test]
fn convolve_true_stereo_and_mono_irs_allocate_nothing() {
    for layout in [schachtel_core::IrLayout::TrueStereo, schachtel_core::IrLayout::Mono] {
        let mut s = Synth::new();
        s.prepare(48_000.0, 128);
        s.set_param(Pid::FxConvOn, 1.0);
        let h: Vec<f32> = (0..24_000).map(|t| ((t as f32 * 0.37).sin() * (-(t as f32) / 4000.0).exp()) * 0.2).collect();
        let ir = match layout {
            schachtel_core::IrLayout::Mono => schachtel_core::PreparedIr::from_mono(&h, 48_000.0),
            _ => schachtel_core::PreparedIr::from_true_stereo([&h, &h[..12_000], &h[..6000], &h], 48_000.0),
        };
        let _ = s.set_convolve_ir(Some(std::sync::Arc::new(ir)));
        let mut l = vec![0.0f32; 128];
        let mut r = vec![0.0f32; 128];
        s.queue_midi(0, [0x90, 60, 110]);
        let mut peak = 0.0f32;
        assert_no_alloc(|| {
            for block in 0..48 {
                if block % 8 == 0 {
                    let k = (block / 8) as f32;
                    s.set_param(Pid::FxConvDecay, 1.0 - 0.15 * k);
                    s.set_param(Pid::FxConvAttack, 0.05 * k);
                    s.set_param(Pid::FxConvDamp, 0.2 * k);
                }
                s.process(&mut l, &mut r);
                for &x in l.iter().chain(r.iter()) {
                    assert!(x.is_finite());
                    peak = peak.max(x.abs());
                }
            }
        });
        assert!(peak > 0.01, "{layout:?}: expected audible output, peak={peak}");
    }
}

/// FX bus routing (#68): filter sends, bus 1 → bus 2 → main FX, and Direct Out.
#[test]
fn bus_routing_and_direct_out_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (p, v) in [
        (Pid::Flt1On, 1.0),
        (Pid::Bus1SendFlt1, 0.7),
        (Pid::Bus2SendFlt2, 0.5),
        (Pid::Flt2On, 1.0),
        (Pid::Bus1Out, 2.0),
        (Pid::Bus2Out, 1.0),
        (Pid::Bus1DlyOn, 1.0),
        (Pid::Bus2RevOn, 1.0),
        (Pid::FxChrOn, 1.0),
        (Pid::SubLevel, 0.5),
        (Pid::SubFlt, 3.0),
        (Pid::DirectOut, 1.0),
    ] {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..80 {
            match block {
                20 => s.set_param(Pid::Bus2Out, 2.0), // both at each other: loop guard
                40 => s.queue_midi(0, [0x80, 60, 0]),
                50 => s.set_param(Pid::DirectOut, 0.0),
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

/// Second FX instances (#71): placed in both racks' orders mid-stream and processed.
#[test]
fn second_fx_instances_allocate_nothing() {
    use schachtel_core::{FxModuleId, DEFAULT_FX_ORDER};
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (p, v) in [
        (Pid::FxDlyOn, 1.0),
        (Pid::FxDly2On, 1.0),
        (Pid::FxDist2On, 1.0),
        (Pid::FxFlt2On, 1.0),
        (Pid::Bus1SendOsc1, 0.6),
        (Pid::Bus1Rev2On, 1.0),
    ] {
        s.set_param(p, v);
    }
    let mut main = DEFAULT_FX_ORDER;
    main[0] = FxModuleId::Distortion2;
    main[8] = FxModuleId::Delay2;
    main[9] = FxModuleId::Filter2;
    let mut bus = DEFAULT_FX_ORDER;
    bus[7] = FxModuleId::Reverb2;
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..48 {
            if block == 8 {
                s.set_fx_order(main);
                s.set_bus_fx_order(0, bus);
            }
            if block == 30 {
                s.set_fx_order(DEFAULT_FX_ORDER);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

#[test]
fn granular_serum_features_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    let dir = std::env::temp_dir().join(format!("schachtel-noalloc-gr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("g.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..44_100 {
        let v = ((i as f32 * 0.031).sin() * 15_000.0) as i16;
        w.write_sample(v).unwrap();
        w.write_sample(-v).unwrap();
    }
    w.finalize().unwrap();
    s.table_loader().load_sample_blocking(0, Some(path.into())).unwrap();
    for (p, v) in [
        (Pid::Quality, 2.0),
        (Pid::Osc1Type, 2.0),
        (Pid::Osc1GrSrc, 0.0),
        (Pid::Osc1Unison, 6.0),
        (Pid::Osc1Detune, 30.0),
        (Pid::Osc1GrUniSpawn, 3.0), // Random
        (Pid::Osc1GrUniStart, 0.4),
        (Pid::Osc1GrUniSpan, 0.3),
        (Pid::Osc1GrJump, 1.0),
        (Pid::Osc1GrShape, 3.0), // Sinc
        (Pid::Osc1GrWinAmt, 0.7),
        (Pid::Osc1GrWinAmtRand, 0.3),
        (Pid::Osc1GrWinSkew, 0.4),
        (Pid::Osc1GrWinSkewRand, 0.5),
        (Pid::Osc1GrLenRand, 0.6),
        (Pid::Osc1GrLevelRand, 0.5),
        (Pid::Osc1GrDensMode, 2.0), // Grains
        (Pid::Osc1GrGrains, 24.0),
        (Pid::Osc1GrScan, 0.8),
        (Pid::Osc1GrScanKt, 1.0),
        (Pid::Osc1GrLoop, 2.0), // Ping-Pong
        (Pid::Osc1LoopStart, 0.2),
        (Pid::Osc1LoopEnd, 0.6),
        (Pid::Osc1Xfade, 0.3),
        (Pid::Osc1GrLoopGrains, 1.0),
    ] {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..120u32 {
            match block {
                0 => {
                    for k in 0..6u8 {
                        s.queue_midi(0, [0x90, 48 + 5 * k, 100]);
                    }
                }
                30 => {
                    s.set_param(Pid::Osc1GrDensMode, 1.0); // Sync
                    s.set_param(Pid::Osc1GrLenMode, 2.0); // Percent
                    s.set_param(Pid::Osc1GrScanMode, 2.0); // Bars
                    s.set_param(Pid::Osc1GrRevAll, 1.0);
                    s.set_param(Pid::Osc1GrMax, 9.0);
                    s.set_transport(schachtel_core::Transport { tempo_bpm: 174.0, ..Default::default() });
                }
                60 => {
                    s.set_param(Pid::Osc1GrSrc, 1.0);
                    s.set_param(Pid::Osc1GrLenMode, 1.0); // Sync
                    s.set_param(Pid::Osc1GrUniSpawn, 2.0); // Exp
                    s.queue_midi(0, [0x90, 72, 90]);
                }
                90 => s.queue_midi(0, [0x80, 48, 0]),
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible granular output, peak={peak}");
}

#[test]
fn spectral_serum_features_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    let dir = std::env::temp_dir().join(format!("schachtel-noalloc-sp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..22_050 {
        w.write_sample(((i as f32 * 0.047).sin() * 15_000.0) as i16).unwrap();
    }
    w.finalize().unwrap();
    s.table_loader().load_sample_blocking(0, Some(path.into())).unwrap();
    for (p, v) in [
        (Pid::Osc1Type, 3.0),
        (Pid::Osc1SpSrc, 0.0), // Sample
        (Pid::Osc1SpSpeed, 1.5),
        (Pid::Osc1SpBlur, 0.7),
        (Pid::Osc1SpScanRange, 2.0),
        (Pid::Osc1SpScanKt, 1.0),
        (Pid::Osc1SpLoop, 1.0), // Forward
        (Pid::Osc1LoopStart, 0.2),
        (Pid::Osc1LoopEnd, 0.6),
        (Pid::Osc1Xfade, 0.3),
        (Pid::Osc1SpTransients, 1.0),
        (Pid::Osc1SpFltMode, 4.0), // Notch
        (Pid::Osc1SpFltCut, 900.0),
    ] {
        s.set_param(p, v);
    }
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..160u32 {
            match block {
                0 => {
                    for k in 0..4u8 {
                        s.queue_midi(0, [0x90, 48 + 7 * k, 100]);
                    }
                }
                40 => {
                    s.set_param(Pid::Osc1SpLoop, 2.0); // Ping-Pong
                    s.set_param(Pid::Osc1SpScanMode, 2.0); // Bars
                    s.set_param(Pid::Osc1SpScanRev, 1.0);
                    s.set_param(Pid::Osc1SpFltMode, 6.0); // Formant
                    s.set_transport(schachtel_core::Transport { tempo_bpm: 174.0, ..Default::default() });
                }
                80 => {
                    s.set_param(Pid::Osc1SpSrc, 1.0); // Wavetable
                    s.set_param(Pid::Osc1SpFltMode, 7.0); // Wavetable mask
                    s.set_param(Pid::Osc1SpScanMode, 1.0); // Lock
                    s.queue_midi(0, [0x90, 72, 90]);
                }
                100 => s.set_param(Pid::Osc1Pos, 0.7),
                120 => s.queue_midi(0, [0x80, 48, 0]),
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible spectral output, peak={peak}");
}

#[test]
fn analog_drift_allocates_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Drift, 1.0);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc2Level, 0.5);
    s.set_param(Pid::SubOn, 1.0);
    s.set_param(Pid::SubLevel, 0.5);
    s.set_param(Pid::Macro1, 0.5);
    s.set_mod_routes(&[schachtel_core::ModRoute::new(
        schachtel_core::ModSource::Macro1,
        schachtel_core::ModTarget::Drift,
        0.5,
    )]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..60u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 45, 110]),
                10 => s.queue_midi(0, [0x90, 57, 100]),
                30 => s.set_param(Pid::Drift, 0.0),
                40 => s.set_param(Pid::Drift, 0.7),
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

#[test]
fn unison_modes_and_lane_drift_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Osc1Unison, 16.0);
    s.set_param(Pid::Osc1Detune, 0.6);
    s.set_param(Pid::Osc1UniDrift, 1.0);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..80u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 45, 110]),
                10 => s.set_param(Pid::Osc1UniMode, 3.0),
                20 => s.queue_midi(0, [0x90, 57, 100]),
                30 => s.set_param(Pid::Osc1UniMode, 1.0),
                40 => s.set_param(Pid::Osc1UniMode, 2.0),
                50 => s.set_param(Pid::Osc1UniDrift, 0.0),
                60 => s.queue_midi(0, [0x90, 64, 100]),
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

#[test]
fn wave1_features_allocate_nothing() {
    use schachtel_core::{ModCurve, ModRoute, ModSource, ModTarget};

    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Lfo9ExtShape, 1.0); // Rossler
    s.set_param(Pid::Lfo10ExtShape, 2.0); // Path
    s.set_param(Pid::Lfo10Dir, 2.0); // PingPong
    s.set_param(Pid::Lfo10Mono, 1.0);
    s.set_param(Pid::Lfo1Anchor, 1.0);
    s.set_param(Pid::Env1Delay, 0.005);
    s.set_param(Pid::Env1Hold, 0.01);
    s.set_param(Pid::Env1AtkCurve, 0.4);
    s.set_param(Pid::Env2Sync, 1.0);
    s.set_param(Pid::Env2Legato, 1.0);
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Flt1ExtType, 11.0); // Comb2
    s.set_param(Pid::Flt1Clean, 1.0);
    s.set_param(Pid::FltEnvUntie, 1.0);
    s.set_param(Pid::Osc1Flt, 2.0);
    s.set_param(Pid::Osc1FltBlend, 0.3);
    s.set_param(Pid::FxFltOn, 1.0);
    s.set_param(Pid::FxFltExtType, 16.0); // German LP
    s.set_lfo_path(9, &[(0.0, 0.0), (0.5, 1.0), (1.0, 0.2)]);
    s.set_vel_curve(&[(0.0, 0.1, 0.0), (1.0, 1.0, 0.0)]);
    s.set_note_curve(&[(0.0, 0.0, 0.0), (1.0, 1.0, 0.0)]);
    let mut r1 = ModRoute::new(ModSource::Lfo9, ModTarget::Flt1Morph, 0.5);
    r1.rise_ms = 10.0;
    r1.fall_ms = 20.0;
    r1.aux = ModSource::Alt1;
    r1.aux_curve = ModCurve::SCurve;
    let r2 = ModRoute::new(ModSource::Lfo10Y, ModTarget::Osc1FltBlend, 0.25);
    let r3 = ModRoute::new(ModSource::DiscreteRandom, ModTarget::Flt1Level, 0.2);
    let r4 = ModRoute::new(ModSource::Velocity, ModTarget::Env1Attack, 0.35);
    let r5 = ModRoute::new(ModSource::ActiveVoices, ModTarget::Env2Release, -0.25);
    s.set_mod_routes(&[r1, r2, r3, r4, r5]);
    s.set_param(Pid::VoiceLimit, 2.0);
    s.set_param(Pid::AmpRelease, 0.01);

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        s.set_lfo_path(8, &[(0.0, 0.0), (1.0, 1.0)]);
        s.set_vel_curve(&[(0.0, 0.2, 0.0), (1.0, 1.0, 0.0)]);
        s.set_note_curve(&[(0.0, 0.2, 0.0), (1.0, 0.8, 0.0)]);
        for block in 0..160u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 48, 100]),
                10 => {
                    s.set_param(Pid::Flt1ExtType, 14.0); // MgClean
                    s.set_param(Pid::Flt1Clean, 0.0);
                    s.queue_midi(0, [0x90, 55, 110]);
                }
                20 => {
                    s.set_param(Pid::Flt1ExtType, 15.0); // MgDirty
                    s.set_param(Pid::FxFltClean, 1.0);
                    s.queue_midi(0, [0x90, 60, 115]); // steals voice 0 under FltEnvUntie
                }
                30 => {
                    s.set_param(Pid::Flt1ExtType, 18.0); // RingMod
                    s.queue_midi(0, [0x90, 67, 90]); // steals again
                }
                40 => {
                    s.set_param(Pid::Flt1ExtType, 19.0); // BandReject
                    s.set_param(Pid::Flt1Clean, 1.0);
                }
                50 => {
                    s.set_param(Pid::Flt1ExtType, 21.0); // Sampled
                    s.set_param(Pid::FxFltClean, 0.0);
                    s.set_param(Pid::FltEnvUntie, 1.0);
                }
                60 => {
                    s.queue_midi(0, [0x80, 48, 0]);
                    s.queue_midi(0, [0x80, 55, 0]);
                    s.queue_midi(0, [0x80, 60, 0]);
                    s.queue_midi(0, [0x80, 67, 0]);
                }
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.001, "expected finite audible output, peak={peak}");
}

#[test]
fn warp_ext_process_allocates_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Quality, 2.0); // 2× oversampled stepped path
    s.set_param(Pid::Osc1Pos, 0.67);
    s.set_param(Pid::Osc1Unison, 4.0);
    s.set_param(Pid::Osc1Detune, 22.0);
    s.set_param(Pid::Osc1Warp1Amt, 0.6);
    s.set_param(Pid::Osc1Warp2Amt, 0.5);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc2Pos, 0.67);
    s.set_param(Pid::Osc2Unison, 2.0);
    s.set_param(Pid::Osc2Sync, 1.0);
    s.set_param(Pid::Osc2Warp1Amt, 0.6);
    s.set_param(Pid::Osc2Warp2Amt, 0.5);

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..96u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 48, 110]),
                10 => s.queue_midi(0, [0x90, 64, 115]),
                32 => s.set_param(Pid::Osc2Unison, 6.0), // unison increase mid-note
                60 => s.queue_midi(0, [0x80, 48, 0]),
                _ => {}
            }
            // Walk every self-contained ext mode (including Rectify/Tube/Diode DC + Downsample + LP/HP).
            let m = 1.0 + (block / 6) as f32 % 15.0;
            s.set_param(Pid::Osc1Warp1Ext, m);
            s.set_param(Pid::Osc1Warp2Ext, 5.0 + (block / 9) as f32 % 11.0);
            s.set_param(Pid::Osc2Warp1Ext, 14.0 + (block / 12) as f32 % 2.0); // Low / High Pass
            s.set_param(Pid::Osc2Warp2Ext, 13.0); // Downsample
            s.set_param(Pid::Osc1Warp1Amt, 0.2 + 0.7 * (block as f32 / 96.0));
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output in warp ext no_alloc test, peak={peak}");
}

#[test]
fn signature_fx_process_allocates_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Osc1Pos, 0.55);
    s.set_param(Pid::Bus1SendOsc1, 0.5);

    let mut order = DEFAULT_FX_ORDER;
    order[0] = FxModuleId::Disperser;
    order[1] = FxModuleId::Resonator;
    order[2] = FxModuleId::TransientShaper;
    order[3] = FxModuleId::ShaperTable;
    order[4] = FxModuleId::TapeStop;
    order[5] = FxModuleId::FilterTable;
    s.set_fx_order(order);
    s.set_bus_fx_order(0, order);

    for p in [
        Pid::FxDispOn,
        Pid::FxResOn,
        Pid::FxTransOn,
        Pid::FxShaperOn,
        Pid::FxTapeOn,
        Pid::FxFlttblOn,
        Pid::Bus1DispOn,
        Pid::Bus1ResOn,
        Pid::Bus1TransOn,
        Pid::Bus1ShaperOn,
        Pid::Bus1TapeOn,
        Pid::Bus1FlttblOn,
    ] {
        s.set_param(p, 1.0);
    }

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..96u32 {
            match block {
                0 => s.queue_midi(0, [0x90, 48, 110]),
                20 => s.queue_midi(0, [0x90, 64, 115]),
                64 => s.queue_midi(0, [0x80, 48, 0]),
                _ => {}
            }
            let t = block as f32 / 95.0;
            s.set_param(Pid::FxDispAmount, 2.0 + 30.0 * t);
            s.set_param(Pid::FxDispFreq, 120.0 + 2_000.0 * t);
            s.set_param(Pid::FxResNote, 48.0 + 24.0 * t);
            s.set_param(Pid::FxResKeytrk, 1.0);
            s.set_param(Pid::FxResHarm, (block / 16 % 2) as f32);
            s.set_param(Pid::FxTransAtk, -0.5 + t);
            s.set_param(Pid::FxTransPump, 0.5 * t);
            s.set_param(Pid::FxTransSus, 0.4 - 0.8 * t);
            s.set_param(Pid::FxTransClip, (block / 24 % 2) as f32);
            s.set_param(Pid::FxShaperPreset, (block / 12 % 8) as f32);
            s.set_param(Pid::FxShaperFrame, t);
            s.set_param(Pid::FxShaperEdge, (block / 10 % 2) as f32);
            s.set_param(Pid::FxShaperDc, (block / 20 % 2) as f32);
            s.set_param(Pid::FxTapeStop, if (block / 16) % 2 == 1 { 1.0 } else { 0.0 });
            s.set_param(Pid::FxFlttblPreset, (block / 12 % 8) as f32);
            s.set_param(Pid::FxFlttblFrame, t);
            s.set_param(Pid::FxFlttblCutoff, 200.0 + 4_000.0 * t);
            s.set_param(Pid::FxFlttblQ, 0.5 + 2.5 * t);
            s.set_param(Pid::FxFlttblTilt, -0.5 + t);
            s.set_param(Pid::FxFlttblPhase, (block / 24 % 2) as f32);

            s.set_param(Pid::Bus1ShaperPreset, (block / 12 % 8) as f32);
            s.set_param(Pid::Bus1FlttblPreset, (block / 12 % 8) as f32);
            s.set_param(Pid::Bus1FlttblPhase, (block / 24 % 2) as f32);

            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible output in signature_fx no_alloc test, peak={peak}");
}

#[test]
fn sampler_loop_ext_link_and_loop_start_mod_allocate_nothing() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    let dir = std::env::temp_dir().join(format!("schachtel-noalloc-lp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("l.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..44_100 {
        let v = ((i as f32 * 0.027).sin() * 15_000.0) as i16;
        w.write_sample(v).unwrap();
        w.write_sample(-v).unwrap();
    }
    w.finalize().unwrap();
    s.table_loader().load_sample_blocking(0, Some(path.into())).unwrap();
    for (p, v) in [
        (Pid::Osc1Type, 1.0),
        (Pid::Osc1Loop, 1.0),
        (Pid::Osc1LoopExt, 1.0), // Reverse
        (Pid::Osc1LoopStart, 0.3),
        (Pid::Osc1LoopEnd, 0.6),
        (Pid::Osc1Xfade, 0.25),
        (Pid::Osc1LoopLink, 1.0),
        (Pid::Osc1End, 0.9),
    ] {
        s.set_param(p, v);
    }
    s.set_mod_routes(&[schachtel_core::ModRoute::new(
        schachtel_core::ModSource::Lfo1,
        schachtel_core::ModTarget::Osc1LoopStart,
        0.2,
    )]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..200u32 {
            match block {
                0 => {
                    for k in 0..4u8 {
                        s.queue_midi(0, [0x90, 48 + 7 * k, 100]);
                    }
                }
                60 => s.set_param(Pid::Osc1LoopExt, 0.0), // Classic Forward mid-note
                100 => s.set_param(Pid::Osc1LoopLink, 0.0),
                140 => {
                    s.set_param(Pid::Osc1LoopExt, 1.0);
                    s.set_param(Pid::Osc1End, 0.5);
                }
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    assert!(peak > 0.01, "expected audible sampler output, peak={peak}");
}

/// Noise in sample mode (stereo, one shot and loop, random start, pitch modulation, keytrack),
/// with a new noise sample swapped in while notes play.
#[test]
fn noise_sample_mode_and_swap_mid_note_allocate_nothing() {
    use schachtel_core::tables::NOISE_SLOT;
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    let dir = std::env::temp_dir().join(format!("schachtel-noalloc-nsmp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = |name: &str, ch: u16, k: f32| {
        let path = dir.join(name);
        let spec = hound::WavSpec {
            channels: ch,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..22_050 {
            let v = ((i as f32 * k).sin() * 15_000.0) as i16;
            for _ in 0..ch {
                w.write_sample(v).unwrap();
            }
        }
        w.finalize().unwrap();
        path
    };
    let (a, b) = (wav("a.wav", 2, 0.031), wav("b.wav", 1, 0.07));
    let loader = s.table_loader();
    loader.load_sample_blocking(NOISE_SLOT, Some(a.into())).unwrap();
    s.install_pending_tables();
    for (p, v) in [
        (Pid::NoiseOn, 1.0),
        (Pid::NoiseLevel, 1.0),
        (Pid::NoiseSmp, 1.0),
        (Pid::NoiseSmpKt, 1.0),
        (Pid::NoiseSmpRand, 0.7),
        (Pid::NoiseTone, 0.4),
        (Pid::FmNoiseTo1, 0.3),
    ] {
        s.set_param(p, v);
    }
    s.set_mod_routes(&[schachtel_core::ModRoute::new(
        schachtel_core::ModSource::Lfo1,
        schachtel_core::ModTarget::NoisePitch,
        0.2,
    )]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    // The worker loads it off the audio thread while the notes play; `process` installs it and
    // fades the sounding notes out, then they restart on the new sample.
    let rx = loader.load_sample(NOISE_SLOT, Some(b.into()));
    assert_no_alloc(|| {
        for block in 0..300u32 {
            match block {
                0 => {
                    for k in 0..4u8 {
                        s.queue_midi(0, [0x90, 48 + 7 * k, 100]);
                    }
                }
                60 => s.set_param(Pid::NoiseSmpOneShot, 1.0),
                120 => s.set_param(Pid::NoiseSmpOneShot, 0.0),
                200 => s.queue_midi(0, [0x90, 70, 100]),
                _ => {}
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                peak = peak.max(x.abs());
            }
        }
    });
    rx.recv().unwrap().unwrap();
    assert!(peak > 0.01, "expected audible noise sample, peak={peak}");
}

/// Granular mod targets (density, size, spray, window and random amounts) under LFOs: the
/// per-voice settings swap and the spawn scheduler allocate nothing and keep spawning.
#[test]
fn granular_mod_targets_allocate_nothing() {
    use schachtel_core::{ModRoute, ModSource, ModTarget};
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Osc1Type, 2.0);
    s.set_param(Pid::Lfo1Rate, 3.0);
    let mut routes = Vec::new();
    for (src, dst) in [
        (ModSource::Lfo1, ModTarget::Osc1GrDensity),
        (ModSource::Lfo2, ModTarget::Osc1GrSize),
        (ModSource::Lfo1, ModTarget::Osc1GrSpray),
        (ModSource::Lfo2, ModTarget::Osc1GrPitchSpread),
        (ModSource::Lfo1, ModTarget::Osc1GrWinSkew),
        (ModSource::Lfo2, ModTarget::Osc1GrLenRand),
        (ModSource::Lfo1, ModTarget::Osc1GrReverse),
        (ModSource::Lfo2, ModTarget::Osc1GrWinAmtRand),
    ] {
        routes.push(ModRoute::new(src, dst, 0.8));
    }
    s.set_mod_routes(&routes);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut late = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..1500u32 {
            if block == 0 {
                for k in 0..6u8 {
                    s.queue_midi(0, [0x90, 48 + 5 * k, 100]);
                }
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                if block >= 1300 {
                    late = late.max(x.abs());
                }
            }
        }
    });
    assert!(late > 0.01, "grains still spawn after 4 s of density modulation, peak={late}");
}

#[test]
fn convolve_user_ir_install_allocates_nothing() {
    use schachtel_core::IrSource;
    let path = std::env::temp_dir().join(format!("schachtel-noalloc-ir-{}.wav", std::process::id()));
    let mut b = Vec::new();
    let n = 4800usize;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + 2 * n as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    for v in [1u16, 1] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&48_000u32.to_le_bytes());
    b.extend_from_slice(&96_000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(2 * n as u32).to_le_bytes());
    for i in 0..n {
        b.extend_from_slice(&(((i * 7919) % 2000) as i16 - 1000).to_le_bytes());
    }
    std::fs::write(&path, b).unwrap();

    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::FxConvOn, 1.0);
    s.set_param(Pid::FxConvMix, 1.0);
    s.table_loader().load_ir_blocking(0, Some(IrSource::new(&path))).unwrap();
    s.table_loader().load_ir_blocking(1, Some(IrSource::new(&path))).unwrap();
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 110]);
    assert_no_alloc(|| {
        for block in 0..20 {
            if block == 10 {
                s.queue_midi(0, [0x90, 64, 100]);
            }
            s.process(&mut l, &mut r); // block 0 installs both IRs
        }
    });
    // Replacing and clearing them while playing: the old Arcs go back to the worker.
    s.table_loader().load_ir_blocking(0, Some(IrSource { size: 200, ..IrSource::new(&path) })).unwrap();
    s.table_loader().load_ir_blocking(1, None).unwrap();
    assert_no_alloc(|| {
        for _ in 0..10 {
            s.process(&mut l, &mut r);
        }
    });
    assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
}

#[test]
fn audio_rate_lfo_process_allocates_nothing() {
    use schachtel_core::{ModRoute, ModSource, ModTarget};

    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Lfo1Mode, 1.0); // Retrig: per-voice high-rate LFO
    s.set_param(Pid::Lfo1Rate, 20.0);
    s.set_param(Pid::Lfo1Hi, 1.0); // 500 Hz
    s.set_param(Pid::Lfo2Mode, 0.0); // Free: global high-rate LFO
    s.set_param(Pid::Lfo2Sync, 0.0);
    s.set_param(Pid::Lfo2Rate, 40.0);
    s.set_param(Pid::Lfo2Hi, 1.0); // 1000 Hz, finest raster
    s.set_mod_routes(&[
        ModRoute::new(ModSource::Lfo1, ModTarget::Osc1Pitch, 0.2),
        ModRoute::new(ModSource::Lfo2, ModTarget::Flt1Cutoff, 0.3),
    ]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..120u32 {
            if block == 0 {
                s.queue_midi(0, [0x90, 48, 100]);
            }
            if block == 40 {
                s.set_param(Pid::Lfo1Hi, 0.0); // raster switches back mid-note
            }
            if block == 80 {
                s.set_param(Pid::Lfo1Hi, 1.0);
                s.queue_midi(0, [0x90, 60, 100]);
            }
            s.process(&mut l, &mut r);
            assert!(l.iter().chain(&r).all(|v| v.is_finite()));
            peak = l.iter().fold(peak, |m, v| m.max(v.abs()));
        }
    });
    assert!(peak > 0.01, "expected audible output, peak={peak}");
}

#[test]
fn clip_switching_allocates_nothing() {
    let mut s = Synth::new();
    s.set_param(Pid::ArpOn, 1.0);
    s.set_param(Pid::SeqOn, 1.0);
    s.set_param(Pid::ClipKeySwitch, 1.0);
    s.set_param(Pid::ClipKeyBase, 24.0);
    s.prepare(48_000.0, 128);
    let mut patch = schachtel_core::Patch::default();
    for i in 0..11u8 {
        patch.blobs.clips.push(schachtel_core::ClipSpec {
            mode: i % 6,
            rate: 1 + i % 5,
            len: 3 + i,
            ..Default::default()
        });
    }
    for slot in [1usize, 4, 9] {
        let notes = (0..40)
            .map(|i| schachtel_core::NoteSpec {
                start: i as f32 * 0.25,
                len: 0.2,
                key: if i % 5 == 0 { -1 } else { (i % 4) as i8 },
                vel: 90,
                strum: (i % 3) as u8,
            })
            .collect();
        patch.blobs.set_note_clip(
            slot,
            Some(schachtel_core::NoteClipSpec {
                len: 8.0,
                notes,
                chord: slot % 2 == 0,
                strums: vec![schachtel_core::StrumAreaSpec { start: 1.0, len: 2.0, dir: 1 + (slot % 2) as u8 }],
            }),
        );
    }
    s.apply_blobs(&patch.blobs);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    s.queue_midi(0, [0x90, 60, 100]);
    s.queue_midi(0, [0x90, 64, 100]);
    s.queue_midi(0, [0x90, 67, 100]);
    assert_no_alloc(|| {
        for block in 0..600u32 {
            s.set_param(Pid::ClipQuant, (block / 100 % 3) as f32);
            if block % 7 == 0 {
                s.set_param(Pid::ClipActive, 1.0 + (block / 7 % 12) as f32);
            }
            if block % 11 == 0 {
                let note = 24 + (block / 11 % 12) as u8;
                s.queue_midi(block % 100, [0x90, note, 100]);
                s.queue_midi(block % 100 + 3, [0x80, note, 0]);
            }
            s.process(&mut l, &mut r);
        }
    });
}

/// Spectral unison (lanes start and stop mid-note), warps and their mod targets: the lane
/// slots, the filter mask rebuild and the warp scratch allocate nothing.
#[test]
fn spectral_unison_warps_and_mod_targets_allocate_nothing() {
    use schachtel_core::{ModRoute, ModSource, ModTarget};
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    s.set_param(Pid::Osc1Type, 3.0);
    s.set_param(Pid::Osc1SpUniOn, 1.0);
    s.set_param(Pid::Osc1Unison, 6.0);
    s.set_param(Pid::Osc1Detune, 30.0);
    s.set_param(Pid::Osc1SpUniSpan, 0.5);
    s.set_param(Pid::Osc1SpUniW1, 0.5);
    s.set_param(Pid::Osc1SpWarp1Mode, 2.0);
    s.set_param(Pid::Osc1SpWarp2Mode, 4.0);
    s.set_param(Pid::Osc1SpFltMode, 1.0);
    s.set_param(Pid::Osc1SpFltCut, 2_000.0);
    s.set_param(Pid::Lfo1Rate, 3.0);
    s.set_mod_routes(&[
        ModRoute::new(ModSource::Lfo1, ModTarget::Osc1SpWarp1, 0.8),
        ModRoute::new(ModSource::Lfo2, ModTarget::Osc1SpWarp2, 0.8),
        ModRoute::new(ModSource::Lfo1, ModTarget::Osc1SpFltCut, 0.5),
        ModRoute::new(ModSource::Lfo2, ModTarget::Osc1SpFltMix, 0.5),
    ]);
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut late = 0.0f32;
    assert_no_alloc(|| {
        for block in 0..900u32 {
            if block == 0 {
                for k in 0..4u8 {
                    s.queue_midi(0, [0x90, 48 + 7 * k, 100]);
                }
            }
            if block == 300 {
                s.set_param(Pid::Osc1Unison, 2.0); // lanes stop
            }
            if block == 450 {
                s.set_param(Pid::Osc1Unison, 8.0); // lanes start mid-note
            }
            if block == 600 {
                s.set_param(Pid::Osc1SpUniOn, 0.0);
            }
            s.process(&mut l, &mut r);
            for &x in l.iter().chain(r.iter()) {
                assert!(x.is_finite());
                if block >= 800 {
                    late = late.max(x.abs());
                }
            }
        }
    });
    assert!(late > 0.01, "expected audible output, late peak={late}");
}

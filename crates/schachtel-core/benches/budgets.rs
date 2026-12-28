//! Benchmarks for the "Performance" budget rows in CLAUDE.md that exist so far (M1, M1b, M2).
//! 48 kHz, 128-sample blocks, one core. CPU % = time per block / (128 / 48000 s).
//!
//! Rows not benchmarked yet (feature not built): Stretch. It gets a bench in the milestone that
//! adds the feature.

use std::time::Instant;

use criterion::{criterion_group, Criterion};
use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

struct Row {
    name: &'static str,
    budget_pct: f64,
    setup: fn(&mut Synth),
    notes: usize,
    /// MPE: notes on channels 2–16 (one per channel) and fresh expression every block.
    mpe: bool,
}

/// Bend, slide and pressure on every member channel (what an MPE controller sends while playing).
fn queue_expression(s: &mut Synth, block: u32) {
    for ch in 1..16u8 {
        let v = 8192 + ((block * 37 + ch as u32 * 101) % 2048) as u16;
        s.queue_midi(0, [0xE0 | ch, (v & 0x7F) as u8, (v >> 7) as u8]);
        s.queue_midi(0, [0xB0 | ch, 74, ((block + ch as u32) % 128) as u8]);
        s.queue_midi(0, [0xD0 | ch, ((block * 3 + ch as u32) % 128) as u8, 0]);
    }
}

/// 16 routes from LFO 1-4, Env 2-3 and two macros onto osc, filter and level targets; with
/// `draw`, every route has a drawn curve and an inverted mod-wheel aux.
#[allow(unused_mut)]
fn matrix_routes(draw: bool) -> Vec<ModRoute> {
    let srcs = [
        ModSource::Lfo1,
        ModSource::Lfo2,
        ModSource::Lfo3,
        ModSource::Lfo4,
        ModSource::Env2,
        ModSource::Env3,
        ModSource::Macro1,
        ModSource::Macro2,
    ];
    let dsts = [
        ModTarget::Osc1Pos,
        ModTarget::Osc2Pos,
        ModTarget::Osc3Pos,
        ModTarget::Flt1Cutoff,
        ModTarget::Osc1Pan,
        ModTarget::Osc2Pan,
        ModTarget::Osc1Level,
        ModTarget::Osc2Level,
    ];
    (0..16)
        .map(|i| {
            let mut r = ModRoute::new(srcs[i % 8], dsts[(i * 3) % 8], 0.2);
            if draw {
                r.curve = schachtel_core::ModCurve::Custom;
                r.points =
                    schachtel_core::RouteCurvePoints::from_points([(0.0, 0.0, 0.3), (0.5, 0.8, -0.2), (1.0, 1.0, 0.0)]);
                r.aux = ModSource::ModWheel;
                r.aux_invert = true;
            }
            r
        })
        .collect()
}

/// Turns the rack Convolve on with a synthetic 4 s noise IR of `layout` (no asset files).
fn conv_noise_ir(s: &mut Synth, layout: schachtel_core::IrLayout) {
    all_sources(s, 1.0);
    s.set_param(Pid::FxConvOn, 1.0);
    let n = (4.0 * SR) as usize;
    let path = |seed: u32| -> Vec<f32> {
        let mut x = seed;
        (0..n)
            .map(|t| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32 - 0.5) * 0.02 * (-(t as f32) / SR).exp()
            })
            .collect()
    };
    let p: Vec<Vec<f32>> = (1..=4).map(path).collect();
    let ir = match layout {
        schachtel_core::IrLayout::Mono => schachtel_core::PreparedIr::from_mono(&p[0], SR),
        schachtel_core::IrLayout::Stereo => schachtel_core::PreparedIr::from_stereo(&p[0], &p[1], SR),
        schachtel_core::IrLayout::TrueStereo => {
            schachtel_core::PreparedIr::from_true_stereo([&p[0], &p[1], &p[2], &p[3]], SR)
        }
    };
    let _ = s.set_convolve_ir(Some(std::sync::Arc::new(ir)));
}

/// Osc 1 on the Spectral engine (Wavetable source, between two frames), Osc 2 and 3 off.
fn spectral_osc(s: &mut Synth) {
    s.set_param(Pid::Osc1Type, 3.0);
    s.set_param(Pid::Osc1On, 1.0);
    s.set_param(Pid::Osc1Pos, 0.37);
    s.set_param(Pid::Osc2On, 0.0);
    s.set_param(Pid::Osc3On, 0.0);
}

fn all_sources(s: &mut Synth, unison: f32) {
    for (on, uni, pos) in [
        (Pid::Osc1On, Pid::Osc1Unison, Pid::Osc1Pos),
        (Pid::Osc2On, Pid::Osc2Unison, Pid::Osc2Pos),
        (Pid::Osc3On, Pid::Osc3Unison, Pid::Osc3Pos),
    ] {
        s.set_param(on, 1.0);
        s.set_param(uni, unison);
        // Between frames: the morphing (two-frame) path, the expensive case.
        s.set_param(pos, 0.37);
    }
    s.set_param(Pid::SubOn, 1.0);
    s.set_param(Pid::NoiseOn, 1.0);
    s.set_param(Pid::NoiseColor, 1.0);
}

/// A stereo 44.1 kHz test sample (2 s, two detuned sines).
fn pad_wav() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("schachtel-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pad.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for i in 0..88_200 {
        let t = i as f32 / 44_100.0;
        w.write_sample(0.4 * (std::f32::consts::TAU * 220.0 * t).sin()).unwrap();
        w.write_sample(0.4 * (std::f32::consts::TAU * 221.0 * t).sin()).unwrap();
    }
    w.finalize().unwrap();
    path
}

/// All three oscs as samplers on [`pad_wav`], short forward loop with a wide crossfade so the
/// crossfade path runs often.
fn samplers(s: &mut Synth) {
    let path = pad_wav();
    let loader = s.table_loader();
    for slot in 0..3 {
        loader.load_sample_blocking(slot, Some(path.clone().into())).unwrap();
    }
    s.install_pending_tables();
    for (ty, lp, ls, le, xf) in [
        (Pid::Osc1Type, Pid::Osc1Loop, Pid::Osc1LoopStart, Pid::Osc1LoopEnd, Pid::Osc1Xfade),
        (Pid::Osc2Type, Pid::Osc2Loop, Pid::Osc2LoopStart, Pid::Osc2LoopEnd, Pid::Osc2Xfade),
        (Pid::Osc3Type, Pid::Osc3Loop, Pid::Osc3LoopStart, Pid::Osc3LoopEnd, Pid::Osc3Xfade),
    ] {
        for (p, v) in [(ty, 1.0), (lp, 1.0), (ls, 0.2), (le, 0.3), (xf, 0.5)] {
            s.set_param(p, v);
        }
    }
}

const ROWS: &[Row] = &[
    Row {
        name: "16v x 3 wt osc, unison 1, sub + noise",
        budget_pct: 5.0,
        setup: |s| all_sources(s, 1.0),
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, Mix-page meters on (editor)",
        budget_pct: 6.5,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_meters(true);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, MPE: 15 ch bend/slide/pressure",
        budget_pct: 5.5,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Mpe, 1.0);
        },
        notes: 15,
        mpe: true,
    },
    Row {
        name: "  same, analog drift",
        budget_pct: 5.5,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Drift, 1.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, analog drift, pos 0",
        budget_pct: 5.5,
        setup: |s| {
            all_sources(s, 1.0);
            for pos in [Pid::Osc1Pos, Pid::Osc2Pos, Pid::Osc3Pos] {
                s.set_param(pos, 0.0);
            }
            s.set_param(Pid::Drift, 1.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc, unison 4, sub + noise",
        budget_pct: 12.0,
        setup: |s| all_sources(s, 4.0),
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same + PM matrix (3>1, 2>1)",
        budget_pct: 18.0,
        setup: |s| {
            all_sources(s, 4.0);
            s.set_param(Pid::Fm3To1, 0.3);
            s.set_param(Pid::Fm2To1, 0.3);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same + PM matrix, High (2x on all)",
        budget_pct: 40.0,
        setup: |s| {
            all_sources(s, 4.0);
            s.set_param(Pid::Fm3To1, 0.3);
            s.set_param(Pid::Fm2To1, 0.3);
            s.set_param(Pid::Quality, 2.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, Quality Ultra 2x (whole voice)",
        budget_pct: 20.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Quality, 2.0);
            s.set_param(Pid::QualityUltra, 1.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, Quality Ultra 4x (whole voice)",
        budget_pct: 40.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Quality, 2.0);
            s.set_param(Pid::QualityUltra, 2.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, per-sample path (3>1 + O1 FB)",
        budget_pct: 18.0,
        setup: |s| {
            all_sources(s, 4.0);
            s.set_param(Pid::Fm3To1, 0.3);
            s.set_param(Pid::Fb1, 0.3);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, only a little O3 FB (worst case)",
        budget_pct: 18.0,
        setup: |s| {
            all_sources(s, 4.0);
            s.set_param(Pid::Fb3, 0.05);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same + hard sync Osc 2/3 (no FM)",
        budget_pct: 18.0,
        setup: |s| {
            all_sources(s, 4.0);
            s.set_param(Pid::Osc2Sync, 1.0);
            s.set_param(Pid::Osc3Sync, 1.0);
            s.set_param(Pid::Osc2Semi, 7.0);
            s.set_param(Pid::Osc3Semi, 12.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc, unison 4, warp Bend + / Sync",
        budget_pct: 16.0,
        setup: |s| {
            all_sources(s, 4.0);
            for (m1, a1, m2, a2) in [
                (Pid::Osc1Warp1Mode, Pid::Osc1Warp1Amt, Pid::Osc1Warp2Mode, Pid::Osc1Warp2Amt),
                (Pid::Osc2Warp1Mode, Pid::Osc2Warp1Amt, Pid::Osc2Warp2Mode, Pid::Osc2Warp2Amt),
                (Pid::Osc3Warp1Mode, Pid::Osc3Warp1Amt, Pid::Osc3Warp2Mode, Pid::Osc3Warp2Amt),
            ] {
                s.set_param(m1, 2.0); // Bend +
                s.set_param(a1, 0.5);
                s.set_param(m2, 1.0); // Sync
                s.set_param(a2, 0.3);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, warp Bend + / Sync, High",
        budget_pct: 40.0,
        setup: |s| {
            all_sources(s, 4.0);
            for (m1, a1, m2, a2) in [
                (Pid::Osc1Warp1Mode, Pid::Osc1Warp1Amt, Pid::Osc1Warp2Mode, Pid::Osc1Warp2Amt),
                (Pid::Osc2Warp1Mode, Pid::Osc2Warp1Amt, Pid::Osc2Warp2Mode, Pid::Osc2Warp2Amt),
                (Pid::Osc3Warp1Mode, Pid::Osc3Warp1Amt, Pid::Osc3Warp2Mode, Pid::Osc3Warp2Amt),
            ] {
                s.set_param(m1, 2.0); // Bend +
                s.set_param(a1, 0.5);
                s.set_param(m2, 1.0); // Sync
                s.set_param(a2, 0.3);
            }
            s.set_param(Pid::Quality, 2.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, warp Quantize + Mirror",
        budget_pct: 16.0,
        setup: |s| {
            all_sources(s, 4.0);
            for (m1, a1, m2, a2) in [
                (Pid::Osc1Warp1Mode, Pid::Osc1Warp1Amt, Pid::Osc1Warp2Mode, Pid::Osc1Warp2Amt),
                (Pid::Osc2Warp1Mode, Pid::Osc2Warp1Amt, Pid::Osc2Warp2Mode, Pid::Osc2Warp2Amt),
                (Pid::Osc3Warp1Mode, Pid::Osc3Warp1Amt, Pid::Osc3Warp2Mode, Pid::Osc3Warp2Amt),
            ] {
                s.set_param(m1, 7.0); // Quantize
                s.set_param(a1, 0.5);
                s.set_param(m2, 5.0); // Mirror
                s.set_param(a2, 0.3);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, warp Asym +/- + Hard Clip",
        budget_pct: 16.0,
        setup: |s| {
            all_sources(s, 4.0);
            for (e1, a1, e2, a2) in [
                (Pid::Osc1Warp1Ext, Pid::Osc1Warp1Amt, Pid::Osc1Warp2Ext, Pid::Osc1Warp2Amt),
                (Pid::Osc2Warp1Ext, Pid::Osc2Warp1Amt, Pid::Osc2Warp2Ext, Pid::Osc2Warp2Amt),
                (Pid::Osc3Warp1Ext, Pid::Osc3Warp1Amt, Pid::Osc3Warp2Ext, Pid::Osc3Warp2Amt),
            ] {
                s.set_param(e1, 4.0); // Asym +/-
                s.set_param(a1, 0.5);
                s.set_param(e2, 5.0); // Hard Clip
                s.set_param(a2, 0.5);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, warp PD (Self)",
        budget_pct: 16.0,
        setup: |s| {
            all_sources(s, 4.0);
            for (e1, a1, e2, a2) in [
                (Pid::Osc1Warp1Ext, Pid::Osc1Warp1Amt, Pid::Osc1Warp2Ext, Pid::Osc1Warp2Amt),
                (Pid::Osc2Warp1Ext, Pid::Osc2Warp1Amt, Pid::Osc2Warp2Ext, Pid::Osc2Warp2Amt),
                (Pid::Osc3Warp1Ext, Pid::Osc3Warp1Amt, Pid::Osc3Warp2Ext, Pid::Osc3Warp2Amt),
            ] {
                s.set_param(e1, 1.0); // PD (Self)
                s.set_param(a1, 0.5);
                let _ = (e2, a2);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, warp Low Pass + Downsample",
        budget_pct: 16.0,
        setup: |s| {
            all_sources(s, 4.0);
            for (e1, a1, e2, a2) in [
                (Pid::Osc1Warp1Ext, Pid::Osc1Warp1Amt, Pid::Osc1Warp2Ext, Pid::Osc1Warp2Amt),
                (Pid::Osc2Warp1Ext, Pid::Osc2Warp1Amt, Pid::Osc2Warp2Ext, Pid::Osc2Warp2Amt),
                (Pid::Osc3Warp1Ext, Pid::Osc3Warp1Amt, Pid::Osc3Warp2Ext, Pid::Osc3Warp2Amt),
            ] {
                s.set_param(e1, 14.0); // Low Pass
                s.set_param(a1, 0.5);
                s.set_param(e2, 13.0); // Downsample
                s.set_param(a2, 0.3);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, warp FM (Sub) + RM (Noise)",
        budget_pct: 18.0,
        setup: |s| {
            all_sources(s, 4.0);
            for (e1, a1, e2, a2) in [
                (Pid::Osc1Warp1Ext, Pid::Osc1Warp1Amt, Pid::Osc1Warp2Ext, Pid::Osc1Warp2Amt),
                (Pid::Osc2Warp1Ext, Pid::Osc2Warp1Amt, Pid::Osc2Warp2Ext, Pid::Osc2Warp2Amt),
                (Pid::Osc3Warp1Ext, Pid::Osc3Warp1Amt, Pid::Osc3Warp2Ext, Pid::Osc3Warp2Amt),
            ] {
                s.set_param(e1, 16.0); // FM (Sub)
                s.set_param(a1, 0.3);
                s.set_param(e2, 30.0); // RM (Noise)
                s.set_param(a2, 0.5);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, warp TZ FM (Osc 1) + AM (Osc 1) (per-sample path)",
        budget_pct: 30.0,
        setup: |s| {
            all_sources(s, 4.0);
            for (e1, a1, e2, a2) in [
                (Pid::Osc1Warp1Ext, Pid::Osc1Warp1Amt, Pid::Osc1Warp2Ext, Pid::Osc1Warp2Amt),
                (Pid::Osc2Warp1Ext, Pid::Osc2Warp1Amt, Pid::Osc2Warp2Ext, Pid::Osc2Warp2Amt),
                (Pid::Osc3Warp1Ext, Pid::Osc3Warp1Amt, Pid::Osc3Warp2Ext, Pid::Osc3Warp2Amt),
            ] {
                s.set_param(e1, 21.0); // TZ FM (Osc 1)
                s.set_param(a1, 0.2);
                s.set_param(e2, 26.0); // AM (Osc 1)
                s.set_param(a2, 0.5);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 1 wt osc, unison 16",
        budget_pct: 15.0,
        setup: |s| {
            s.set_param(Pid::Osc1Unison, 16.0);
            s.set_param(Pid::Osc1Pos, 0.37);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, Random mode + unison drift",
        budget_pct: 15.0,
        setup: |s| {
            s.set_param(Pid::Osc1Unison, 16.0);
            s.set_param(Pid::Osc1Pos, 0.37);
            s.set_param(Pid::Osc1UniMode, 3.0);
            s.set_param(Pid::Osc1UniDrift, 1.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 sampler osc, stereo, loop + xfade, sub + noise",
        budget_pct: 5.0,
        setup: |s| {
            all_sources(s, 1.0);
            samplers(s);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc, unison 1, sub + noise sample (stereo, KT, rand)",
        budget_pct: 5.5,
        setup: |s| {
            all_sources(s, 1.0);
            let loader = s.table_loader();
            loader.load_sample_blocking(schachtel_core::tables::NOISE_SLOT, Some(pad_wav().into())).unwrap();
            s.install_pending_tables();
            for (p, v) in [(Pid::NoiseSmp, 1.0), (Pid::NoiseSmpKt, 1.0), (Pid::NoiseSmpRand, 1.0)] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 1 granular osc (Sample, 96 grains)",
        budget_pct: 12.0,
        setup: |s| {
            samplers(s);
            s.set_param(Pid::Osc1Type, 2.0);
            s.set_param(Pid::Osc1GrSrc, 0.0);
            s.set_param(Pid::Osc1GrDensity, 90.0);
            s.set_param(Pid::Osc1GrSize, 0.14);
            s.set_param(Pid::Osc1GrPanSpread, 0.7);
            s.set_param(Pid::Osc1GrPitchSpread, 0.5);
            s.set_param(Pid::Osc1GrReverse, 0.3);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Baseline for Wave 3 (#93): 3D moves these routes onto the new granular targets.
        name: "16v x 1 granular osc (Sample, 96 grains) + 8 granular routes",
        budget_pct: 12.0,
        setup: |s| {
            samplers(s);
            s.set_param(Pid::Osc1Type, 2.0);
            s.set_param(Pid::Osc1GrSrc, 0.0);
            s.set_param(Pid::Osc1GrDensity, 90.0);
            s.set_param(Pid::Osc1GrSize, 0.14);
            s.set_param(Pid::Osc1GrPanSpread, 0.7);
            s.set_param(Pid::Osc1GrPitchSpread, 0.5);
            s.set_param(Pid::Osc1GrReverse, 0.3);
            let srcs = [ModSource::Lfo1, ModSource::Lfo2, ModSource::Env2, ModSource::Macro1];
            let routes: Vec<ModRoute> =
                (0..8).map(|i| ModRoute::new(srcs[i % 4], ModTarget::Osc1GrPos, 0.05)).collect();
            s.set_mod_routes(&routes);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 1 granular osc (Sample, High, unison 4, 16 grains each)",
        budget_pct: 20.0,
        setup: |s| {
            samplers(s);
            s.set_param(Pid::Quality, 2.0);
            s.set_param(Pid::Osc1Type, 2.0);
            s.set_param(Pid::Osc1GrSrc, 0.0);
            s.set_param(Pid::Osc1GrDensMode, 2.0);
            s.set_param(Pid::Osc1GrGrains, 16.0);
            s.set_param(Pid::Osc1GrSize, 0.14);
            s.set_param(Pid::Osc1Unison, 4.0);
            s.set_param(Pid::Osc1GrUniSpawn, 1.0);
            s.set_param(Pid::Osc1GrWinSkew, 0.3);
            s.set_param(Pid::Osc1GrPanSpread, 0.7);
            s.set_param(Pid::Osc1GrPitchSpread, 0.5);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 1 granular osc (Wavetable, 96 grains)",
        budget_pct: 12.0,
        setup: |s| {
            s.set_param(Pid::Osc1Type, 2.0);
            s.set_param(Pid::Osc1GrSrc, 1.0);
            s.set_param(Pid::Osc1GrPos, 0.37);
            s.set_param(Pid::Osc1GrDensity, 90.0);
            s.set_param(Pid::Osc1GrSize, 0.14);
            s.set_param(Pid::Osc1GrPanSpread, 0.7);
            s.set_param(Pid::Osc1GrPitchSpread, 0.5);
            s.set_param(Pid::Osc1GrReverse, 0.3);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "8v x 1 spectral osc (Wavetable, Normal 4x)",
        budget_pct: 15.0,
        setup: |s| {
            s.set_param(Pid::Osc1Type, 3.0);
            s.set_param(Pid::Osc1SpSrc, 1.0);
            s.set_param(Pid::Osc1SpPos, 0.37);
            s.set_param(Pid::Osc1SpBlur, 0.35);
            s.set_param(Pid::Osc1SpShift, 120.0);
            s.set_param(Pid::Osc1SpTilt, 3.0);
            s.set_param(Pid::Osc1SpPhase, 0.5);
        },
        notes: 8,
        mpe: false,
    },
    Row {
        name: "16v x 1 spectral osc (Wavetable, Normal 4x)",
        budget_pct: 30.0,
        setup: |s| {
            s.set_param(Pid::Osc1Type, 3.0);
            s.set_param(Pid::Osc1SpSrc, 1.0);
            s.set_param(Pid::Osc1SpPos, 0.37);
            s.set_param(Pid::Osc1SpBlur, 0.35);
            s.set_param(Pid::Osc1SpShift, 120.0);
            s.set_param(Pid::Osc1SpTilt, 3.0);
            s.set_param(Pid::Osc1SpPhase, 0.5);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 1 spectral osc (Sample, Normal 4x)",
        budget_pct: 30.0,
        setup: |s| {
            samplers(s);
            s.set_param(Pid::Osc1Type, 3.0);
            s.set_param(Pid::Osc1SpSrc, 0.0);
            s.set_param(Pid::Osc1SpSpeed, 1.0);
            s.set_param(Pid::Osc1SpBlur, 0.35);
            s.set_param(Pid::Osc1SpShift, 120.0);
            s.set_param(Pid::Osc1SpTilt, 3.0);
            s.set_param(Pid::Osc1SpPhase, 0.5);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 1 spectral osc (Sample, loop + transients + notch filter)",
        budget_pct: 30.0,
        setup: |s| {
            samplers(s);
            s.set_param(Pid::Osc1Type, 3.0);
            s.set_param(Pid::Osc1SpSrc, 0.0);
            s.set_param(Pid::Osc1SpSpeed, 1.0);
            s.set_param(Pid::Osc1SpBlur, 0.35);
            s.set_param(Pid::Osc1SpShift, 120.0);
            s.set_param(Pid::Osc1SpTilt, 3.0);
            s.set_param(Pid::Osc1SpPhase, 0.5);
            s.set_param(Pid::Osc1SpLoop, 1.0); // Forward
            s.set_param(Pid::Osc1LoopStart, 0.2);
            s.set_param(Pid::Osc1LoopEnd, 0.7);
            s.set_param(Pid::Osc1Xfade, 0.3);
            s.set_param(Pid::Osc1SpTransients, 1.0);
            s.set_param(Pid::Osc1SpFltMode, 4.0); // Notch
            s.set_param(Pid::Osc1SpFltCut, 900.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc, 2 filters split + spread (SVF 24)",
        budget_pct: 15.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::FltSplit, 1.0);
            for (on, ty, sp) in
                [(Pid::Flt1On, Pid::Flt1Type, Pid::Flt1Spread), (Pid::Flt2On, Pid::Flt2Type, Pid::Flt2Spread)]
            {
                s.set_param(on, 1.0);
                s.set_param(ty, 2.0);
                s.set_param(sp, 0.5);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc, filter 1 Ladder",
        budget_pct: 15.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 0.0);
            s.set_param(Pid::Flt1Res, 0.6);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Ladder with per-stage saturation (#78): 4 extra tanh per sample, 2x oversampling at quality 1.
        name: "16v x 3 wt osc, filter 1 Ladder + stage sat",
        budget_pct: 20.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 0.0);
            s.set_param(Pid::Flt1Res, 0.6);
            s.set_param(Pid::Flt1StageSat, 1.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Moog ladder (#58, coefficients after fundsp): ramped coefficients, analog-style tanh in every stage.
        name: "16v x 3 wt osc, filter 1 Moog",
        budget_pct: 15.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 12.0);
            s.set_param(Pid::Flt1Res, 0.6);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Bell EQ (#60): TPT SVF with a per-sample sqrt for the ramped gain.
        name: "16v x 3 wt osc, filter 1 Bell",
        budget_pct: 15.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 16.0);
            s.set_param(Pid::Flt1Res, 0.5);
            s.set_param(Pid::Flt1Gain, 9.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Dual SVF (#61): two serial TPT SVF stages, stage 2 an octave below.
        name: "16v x 3 wt osc, filter 1 Dual",
        budget_pct: 15.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 17.0);
            s.set_param(Pid::Flt1Res, 0.5);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Diode ladder (#59): per-sample tridiagonal solve (6 divisions per channel: 4 pivots, the feedback solve, 1 shared by the 4 saturator gains).
        name: "16v x 3 wt osc, filter 1 Acid",
        budget_pct: 15.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 13.0);
            s.set_param(Pid::Flt1Res, 0.6);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // FAT > 0 turns on the filter's 2x oversampling at Normal quality (like drive > 3 dB).
        name: "16v x 3 wt osc, filter 1 SVF 24 + FAT",
        budget_pct: 18.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 2.0);
            s.set_param(Pid::Flt1Res, 0.6);
            s.set_param(Pid::Flt1Fat, 0.6);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc, filter 1 -> osc 1 PM",
        budget_pct: 18.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 1.0);
            s.set_param(Pid::FmFlt1To1, 0.5);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc, env 4-6 + CC A routed",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_mod_routes(&[
                ModRoute::new(ModSource::Env4, ModTarget::Osc1Pos, 0.3),
                ModRoute::new(ModSource::Env5, ModTarget::Osc2Pos, 0.3),
                ModRoute::new(ModSource::Env6, ModTarget::Osc3Pos, 0.3),
                ModRoute::new(ModSource::Cc1, ModTarget::Osc1Level, 0.2),
            ]);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc + LFO 1-4, env 2-3, 16 routes",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_mod_routes(&matrix_routes(false));
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // A routed high-rate LFO drops the whole synth to a 4-sample control rate while it is used.
        name: "  same, LFO 1 high rate 500 Hz (4-sample control rate)",
        budget_pct: 48.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::Lfo1Rate, 20.0);
            s.set_param(Pid::Lfo1Hi, 1.0);
            s.set_mod_routes(&matrix_routes(false));
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same, routes with DRAW curve + inverted aux",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_mod_routes(&matrix_routes(true));
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc + FX: dist, mb, chorus, delay, reverb",
        budget_pct: 11.0,
        setup: |s| {
            all_sources(s, 1.0);
            for p in [Pid::FxDistOn, Pid::FxMbOn, Pid::FxChrOn, Pid::FxDlyOn, Pid::FxRevOn] {
                s.set_param(p, 1.0);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Reverb model path (#69): modulated, interpolated lines + both cuts + width.
        name: "16v x 3 wt osc + FX: reverb Swirl, spin, cuts, width",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [
                (Pid::FxRevOn, 1.0),
                (Pid::FxRevType, 4.0),
                (Pid::FxRevSpin, 1.0),
                (Pid::FxRevLoCut, 300.0),
                (Pid::FxRevHiCut, 6_000.0),
                (Pid::FxRevWidth, 1.6),
            ] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Utility filters (#70): invert, HPF + LPF, balance.
        name: "16v x 3 wt osc + FX: utility invert, HPF, LPF, pan",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [
                (Pid::FxUtilOn, 1.0),
                (Pid::FxUtilInvL, 1.0),
                (Pid::FxUtilHpf, 120.0),
                (Pid::FxUtilLpf, 8_000.0),
                (Pid::FxUtilPan, 0.3),
            ] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // EQ band types and Q (#70): low high-pass Q 8, high peak, narrow mids.
        name: "16v x 3 wt osc + FX: EQ lo HP Q8, hi peak, mids Q",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [
                (Pid::FxEqOn, 1.0),
                (Pid::FxEqLoType, 2.0),
                (Pid::FxEqLoQ, 8.0),
                (Pid::FxEqHiType, 1.0),
                (Pid::FxEqHiGain, 6.0),
                (Pid::FxEqM1Gain, -6.0),
                (Pid::FxEqM1Q, 4.0),
                (Pid::FxEqM2Gain, 4.0),
            ] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Delay extensions (#70): unlinked L/R times + band-pass in the loop.
        name: "16v x 3 wt osc + FX: delay L/R offsets, band-pass",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [(Pid::FxDlyOn, 1.0), (Pid::FxDlyLink, 0.0), (Pid::FxDlyOffR, 1.5), (Pid::FxDlyBp, 1.0)] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Freq shifter extensions (#70): both sidebands, opposite stereo, 120 ms feedback delay, blur.
        name: "16v x 3 wt osc + FX: freq shifter delay, balance, blur",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [
                (Pid::FxFshOn, 1.0),
                (Pid::FxFshHz, 80.0),
                (Pid::FxFshFb, 0.5),
                (Pid::FxFshBal, 0.5),
                (Pid::FxFshDir, 1.0),
                (Pid::FxFshDelay, 0.12),
                (Pid::FxFshBlur, 0.5),
            ] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Plain frequency shifter (shift + feedback), the path older presets use.
        name: "16v x 3 wt osc + FX: freq shifter plain",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [(Pid::FxFshOn, 1.0), (Pid::FxFshHz, 80.0), (Pid::FxFshFb, 0.5)] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Convolve, default and shaped (#70): attack + decay + damp + pre-delay.
        name: "16v x 3 wt osc + FX: convolve",
        budget_pct: 8.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::FxConvOn, 1.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc + FX: convolve attack, decay, damp, pre-delay",
        budget_pct: 8.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [
                (Pid::FxConvOn, 1.0),
                (Pid::FxConvAttack, 0.05),
                (Pid::FxConvDecay, 0.6),
                (Pid::FxConvDamp, 0.5),
                (Pid::FxConvPre, 0.03),
            ] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc + FX: convolve Hall",
        budget_pct: 8.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::FxConvOn, 1.0);
            s.set_param(Pid::FxConvIr, 2.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc + FX: convolve Hall, damp",
        budget_pct: 8.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [(Pid::FxConvOn, 1.0), (Pid::FxConvIr, 2.0), (Pid::FxConvDamp, 0.5)] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // User IRs (#70 part 2): 4 s of noise per path, mono / stereo / true stereo.
        name: "16v x 3 wt osc + FX: convolve 4 s mono",
        budget_pct: 8.0,
        setup: |s| conv_noise_ir(s, schachtel_core::IrLayout::Mono),
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc + FX: convolve 4 s stereo",
        budget_pct: 8.0,
        setup: |s| conv_noise_ir(s, schachtel_core::IrLayout::Stereo),
        notes: 16,
        mpe: false,
    },
    Row {
        name: "16v x 3 wt osc + FX: convolve 4 s true stereo",
        budget_pct: 8.0,
        setup: |s| conv_noise_ir(s, schachtel_core::IrLayout::TrueStereo),
        notes: 16,
        mpe: false,
    },
    Row {
        // Second instances (#71): two delays and two distortions in the main rack.
        name: "16v x 3 wt osc + FX: dist + dist2, delay + delay2",
        budget_pct: 8.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [(Pid::FxDistOn, 1.0), (Pid::FxDist2On, 1.0), (Pid::FxDlyOn, 1.0), (Pid::FxDly2On, 1.0)] {
                s.set_param(p, v);
            }
            let mut order = schachtel_core::DEFAULT_FX_ORDER;
            order[1] = schachtel_core::FxModuleId::Distortion2;
            order[8] = schachtel_core::FxModuleId::Delay2;
            s.set_fx_order(order);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Single-band compressor in Limit mode (#62): per-sample true-peak + sliding min + box.
        name: "16v x 3 wt osc + FX: compressor (Limit)",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            let mut order = schachtel_core::DEFAULT_FX_ORDER;
            order[0] = schachtel_core::FxModuleId::Comp;
            s.set_fx_order(order);
            s.set_param(Pid::FxCompOn, 1.0);
            s.set_param(Pid::FxCompMode, 1.0);
            s.set_param(Pid::FxCompGain, 12.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Distortion extras (#64): new shape, bias and the morph SVF before the drive.
        name: "16v x 3 wt osc + FX: distortion Lin Fold + pre filter",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            s.set_param(Pid::FxDistOn, 1.0);
            s.set_param(Pid::FxDistShape, 2.0);
            s.set_param(Pid::FxDistBias, 0.2);
            s.set_param(Pid::FxDistFlt, 1.0);
            s.set_param(Pid::FxDistFltMorph, 0.5);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Filter module (#63): one stereo voice filter (Moog, 2× oversampled by drive) on the sum.
        name: "16v x 3 wt osc + FX: filter (Moog, drive)",
        budget_pct: 6.0,
        setup: |s| {
            all_sources(s, 1.0);
            let mut order = schachtel_core::DEFAULT_FX_ORDER;
            order[0] = schachtel_core::FxModuleId::Filter;
            s.set_fx_order(order);
            s.set_param(Pid::FxFltOn, 1.0);
            s.set_param(Pid::FxFltType, 12.0);
            s.set_param(Pid::FxFltDrive, 12.0);
        },
        notes: 16,
        mpe: false,
    },
    Row {
        // Bus routing (#68): filter 1 sends into bus 1 (delay) → bus 2 (reverb) → main FX (chorus).
        name: "16v x 3 wt osc + filter 1 send, bus 1 > bus 2 > main FX",
        budget_pct: 12.0,
        setup: |s| {
            all_sources(s, 1.0);
            for (p, v) in [
                (Pid::Flt1On, 1.0),
                (Pid::Bus1SendFlt1, 0.5),
                (Pid::Bus1Out, 2.0),
                (Pid::Bus2Out, 1.0),
                (Pid::Bus1DlyOn, 1.0),
                (Pid::Bus2RevOn, 1.0),
                (Pid::FxChrOn, 1.0),
            ] {
                s.set_param(p, v);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row {
        name: "  same + both FX buses (same 5 FX, sends from 3 oscs)",
        budget_pct: 17.0,
        setup: |s| {
            all_sources(s, 1.0);
            for p in [
                Pid::FxDistOn,
                Pid::FxMbOn,
                Pid::FxChrOn,
                Pid::FxDlyOn,
                Pid::FxRevOn,
                Pid::Bus1DistOn,
                Pid::Bus1MbOn,
                Pid::Bus1ChrOn,
                Pid::Bus1DlyOn,
                Pid::Bus1RevOn,
                Pid::Bus2DistOn,
                Pid::Bus2MbOn,
                Pid::Bus2ChrOn,
                Pid::Bus2DlyOn,
                Pid::Bus2RevOn,
            ] {
                s.set_param(p, 1.0);
            }
            for p in [Pid::Bus1SendOsc1, Pid::Bus1SendOsc2, Pid::Bus2SendOsc3, Pid::Bus2SendOsc1] {
                s.set_param(p, 0.5);
            }
        },
        notes: 16,
        mpe: false,
    },
    Row { name: "8 voices × 1 Spectral osc, FFT 2048", budget_pct: 15.0, setup: spectral_osc, notes: 8, mpe: false },
    Row {
        name: "8 voices × 1 Spectral osc, Spectral Unison on with 1 lane",
        budget_pct: 15.0,
        setup: |s| {
            spectral_osc(s);
            s.set_param(Pid::Osc1SpUniOn, 1.0);
        },
        notes: 8,
        mpe: false,
    },
    Row {
        name: "8 voices × 1 Spectral osc, Spectral Unison 4",
        budget_pct: 20.0,
        setup: |s| {
            spectral_osc(s);
            s.set_param(Pid::Osc1SpUniOn, 1.0);
            s.set_param(Pid::Osc1Unison, 4.0);
            s.set_param(Pid::Osc1Detune, 20.0);
        },
        notes: 8,
        mpe: false,
    },
    Row {
        name: "8 voices × 1 Spectral osc, Stretch + Smear warps and Bin Shift",
        budget_pct: 15.0,
        setup: |s| {
            spectral_osc(s);
            s.set_param(Pid::Osc1SpWarp1Mode, 2.0);
            s.set_param(Pid::Osc1SpWarp1Amt, 0.3);
            s.set_param(Pid::Osc1SpWarp2Mode, 3.0);
            s.set_param(Pid::Osc1SpWarp2Amt, 0.5);
            s.set_param(Pid::Osc1SpShift, 50.0);
            s.set_param(Pid::Osc1SpMotion, 0.0);
        },
        notes: 8,
        mpe: false,
    },
    Row { name: "idle (no notes)", budget_pct: 0.1, setup: |_| {}, notes: 0, mpe: false },
];

fn make(row: &Row) -> (Synth, Vec<f32>, Vec<f32>) {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    (row.setup)(&mut s);
    for i in 0..row.notes {
        let ch = if row.mpe { 1 + i as u8 } else { 0 };
        s.queue_midi(0, [0x90 | ch, 36 + i as u8 * 3, 100]);
    }
    let mut l = vec![0.0; BLOCK];
    let mut r = vec![0.0; BLOCK];
    // Past the attack/decay into sustain, smoothers settled.
    for _ in 0..(SR as usize / BLOCK) {
        s.process(&mut l, &mut r);
    }
    assert_eq!(s.active_voices(), row.notes);
    (s, l, r)
}

fn benches(c: &mut Criterion) {
    let mut g = c.benchmark_group("budget");
    let filters = row_filters();
    for row in ROWS {
        // Skip the setup (1 s of audio per row) for rows the filter excludes.
        if !matches_filters(&filters, row) {
            continue;
        }
        let (mut s, mut l, mut r) = make(row);
        let mut block = 0u32;
        g.bench_function(row.name.trim(), |b| {
            b.iter(|| {
                if row.mpe {
                    block += 1;
                    queue_expression(&mut s, block);
                }
                s.process(&mut l, &mut r)
            })
        });
    }
    g.finish();
}

criterion_group!(group, benches);

/// Lower-cased row filters from the command line (criterion's filter argument).
fn row_filters() -> Vec<String> {
    std::env::args().skip(1).filter(|a| !a.starts_with('-') && a != "--bench").map(|a| a.to_ascii_lowercase()).collect()
}

/// Whether `row` matches any filter (no filter = every row).
fn matches_filters(filters: &[String], row: &Row) -> bool {
    filters.is_empty() || filters.iter().any(|f| row.name.to_ascii_lowercase().contains(f))
}

fn summary() {
    let filters = row_filters();
    let block_s = BLOCK as f64 / SR as f64;
    println!("\nBudget summary (48 kHz, {BLOCK}-sample blocks, one core):");
    println!("{:<42} {:>12} {:>9} {:>9}  ", "row", "µs/block", "CPU %", "budget %");
    for row in ROWS {
        if !matches_filters(&filters, row) {
            continue;
        }
        let (mut s, mut l, mut r) = make(row);
        let iters = 20_000;
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for i in 0..iters {
                if row.mpe {
                    queue_expression(&mut s, i as u32);
                }
                s.process(&mut l, &mut r);
                std::hint::black_box(&l);
            }
            best = best.min(t.elapsed().as_secs_f64() / iters as f64);
        }
        let pct = best / block_s * 100.0;
        let ok = if pct <= row.budget_pct { "ok" } else { "OVER" };
        println!("{:<42} {:>12.2} {:>9.3} {:>9.1}  {ok}", row.name, best * 1e6, pct, row.budget_pct);
    }
}

fn main() {
    group();
    Criterion::default().configure_from_args().final_summary();
    summary();
}

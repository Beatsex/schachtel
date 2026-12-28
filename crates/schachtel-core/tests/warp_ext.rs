//! Wave 2 (2A-1a): extended phase-warp modes (`osc*_warp{1,2}_ext`) through the whole synth.

use schachtel_core::{Pid, Synth};
use schachtel_dsp::spectrum::{alias_ratio_db, bh_magnitudes};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth(setup: impl Fn(&mut Synth)) -> Synth {
    let mut s = Synth::new();
    s.set_param(Pid::Osc1Pos, 0.5); // saw frame of Basic Shapes
    s.set_param(Pid::Osc1Pan, 0.0);
    setup(&mut s);
    // Prepare after configuring initial params so smoothers snap cleanly before Note 1.
    s.prepare(SR, BLOCK);
    s
}

fn render(s: &mut Synth, note: u8, samples: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; samples], vec![0.0; samples]);
    s.queue_midi(0, [0x90, note, 110]);
    for start in (0..samples).step_by(BLOCK) {
        let end = (start + BLOCK).min(samples);
        s.process(&mut l[start..end], &mut r[start..end]);
    }
    (l, r)
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn rms_diff(a: &[f32], b: &[f32]) -> f32 {
    (a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>() / a.len() as f32).sqrt()
}

#[test]
fn classic_ext_is_bit_identical_to_the_legacy_path() {
    for quality in [1.0, 2.0] {
        let legacy = |s: &mut Synth| {
            s.set_param(Pid::Quality, quality);
            s.set_param(Pid::Osc1Unison, 4.0);
            s.set_param(Pid::Osc1Detune, 18.0);
            s.set_param(Pid::Osc1Warp1Mode, 2.0); // Bend +
            s.set_param(Pid::Osc1Warp1Amt, 0.5);
            s.set_param(Pid::Osc1Warp2Mode, 1.0); // Sync
            s.set_param(Pid::Osc1Warp2Amt, 0.3);
        };
        let (rl, rr) = render(&mut synth(legacy), 60, 4096);
        assert!(peak(&rl) > 0.05);
        // Explicit Classic, and modulator-driven modes on a slot with amount 0, change nothing.
        let (l, r) = render(
            &mut synth(|s| {
                legacy(s);
                s.set_param(Pid::Osc1Warp1Ext, 0.0);
                s.set_param(Pid::Osc2Warp1Ext, 16.0);
            }),
            60,
            4096,
        );
        assert!(l.iter().zip(&rl).all(|(a, b)| a.to_bits() == b.to_bits()), "quality {quality}");
        assert!(r.iter().zip(&rr).all(|(a, b)| a.to_bits() == b.to_bits()), "quality {quality}");
    }
}

fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).fold(0.0f32, |m, (x, y)| m.max((x - y).abs()))
}

#[test]
fn every_modulator_driven_mode_is_finite_and_audible() {
    let (dl, _) = render(&mut synth(|_| {}), 60, 4096);
    for quality in [0.0, 1.0, 2.0] {
        for ext in 16..=33 {
            let (l, r) = render(
                &mut synth(|s| {
                    s.set_param(Pid::Quality, quality);
                    s.set_param(Pid::Osc1Unison, 3.0);
                    s.set_param(Pid::Osc2Pos, 0.25);
                    s.set_param(Pid::Osc3Pos, 0.75);
                    s.set_param(Pid::Osc3Oct, 1.0);
                    s.set_param(Pid::Osc1Warp1Mode, 1.0); // ignored: ext overrides the legacy mode
                    s.set_param(Pid::Osc1Warp1Ext, ext as f32);
                    s.set_param(Pid::Osc1Warp1Amt, 0.6);
                }),
                60,
                4096,
            );
            assert!(l.iter().chain(&r).all(|x| x.is_finite()), "ext {ext} q {quality}");
            assert!(peak(&l) < 2.0, "ext {ext} q {quality}: peak {}", peak(&l));
            if quality == 1.0 {
                assert!(rms_diff(&l, &dl) > 1e-3, "ext {ext}: no audible change");
            }
        }
    }
}

/// A warp and the matching FM route (same modulator, amount and index) sound the same.
fn assert_matches_route(ext: f32, amt: f32, route: Pid, mode: f32, extra: impl Fn(&mut Synth), tol: f32) {
    for quality in [0.0, 1.0, 2.0] {
        let base = |s: &mut Synth| {
            s.set_param(Pid::Quality, quality);
            s.set_param(Pid::Osc1Unison, 2.0);
            s.set_param(Pid::Osc2Pos, 0.2);
            extra(s);
        };
        let (wl, wr) = render(
            &mut synth(|s| {
                base(s);
                s.set_param(Pid::Osc1Warp2Ext, ext);
                s.set_param(Pid::Osc1Warp2Amt, amt);
            }),
            57,
            6000,
        );
        let (rl, rr) = render(
            &mut synth(|s| {
                base(s);
                s.set_param(Pid::Osc1FmMode, mode);
                s.set_param(route, amt);
            }),
            57,
            6000,
        );
        assert!(peak(&rl) > 0.05);
        let d = max_diff(&wl, &rl).max(max_diff(&wr, &rr));
        assert!(d < tol, "ext {ext} vs {route:?} at quality {quality}: max diff {d}");
    }
}

#[test]
fn fm_sub_warp_equals_the_pm_route() {
    assert_matches_route(16.0, 0.3, Pid::FmSubTo1, 0.0, |_| {}, 1e-4);
}

#[test]
fn fm_osc2_warp_equals_the_pm_route() {
    assert_matches_route(19.0, 0.25, Pid::Fm2To1, 0.0, |_| {}, 1e-4);
}

#[test]
fn fm_self_warp_equals_feedback() {
    assert_matches_route(18.0, 0.4, Pid::Fb1, 0.0, |_| {}, 1e-4);
}

#[test]
fn tz_fm_warp_equals_the_linear_fm_route() {
    // Osc 2 modulates Osc 1 (downward: block path; at High quality: per-sample 2× path).
    assert_matches_route(22.0, 0.2, Pid::Fm2To1, 1.0, |_| {}, 1e-3);
}

#[test]
fn rm_warp_equals_the_am_route() {
    assert_matches_route(29.0, 1.0, Pid::FmSubTo1, 2.0, |_| {}, 1e-5);
    assert_matches_route(32.0, 0.7, Pid::Fm2To1, 2.0, |_| {}, 1e-5);
}

#[test]
fn am_warp_at_full_amount_follows_the_unipolar_modulator() {
    // AM gain at amount 1 is (1 + m)/2, the RM gain at amount 0.5.
    let run = |ext: f32, amt: f32| {
        render(
            &mut synth(|s| {
                s.set_param(Pid::Quality, 0.0);
                s.set_param(Pid::Osc2Pos, 0.2);
                if ext > 0.0 {
                    s.set_param(Pid::Osc1Warp1Ext, ext);
                    s.set_param(Pid::Osc1Warp1Amt, amt);
                }
            }),
            57,
            6000,
        )
        .0
    };
    let am = run(27.0, 1.0);
    let rm = run(32.0, 1.0);
    let half = run(32.0, 0.5);
    // am_gain(1, m) = (1 + m)/2 = rm_gain(0.5, m).
    assert!(max_diff(&am, &half) < 1e-5, "{}", max_diff(&am, &half));
    assert!(rms_diff(&am, &rm) > 1e-3);
}

#[test]
fn tz_fm_warp_switching_off_keeps_the_phase_continuous() {
    // Ext switches from TZ FM back to Classic mid-note: the integrated offset moves into the
    // oscillator phase, so the first sample after the switch continues the waveform.
    let mut s = synth(|s| {
        s.set_param(Pid::Quality, 0.0);
        s.set_param(Pid::Osc1Pos, 0.0); // sine-like frame keeps the sample-to-sample step small
        s.set_param(Pid::Osc1Warp1Ext, 22.0);
        s.set_param(Pid::Osc1Warp1Amt, 0.05);
    });
    let (mut l, mut r) = (vec![0.0; 8192], vec![0.0; 8192]);
    s.queue_midi(0, [0x90, 48, 110]);
    for start in (0..8192).step_by(BLOCK) {
        if start == 4096 {
            s.set_param(Pid::Osc1Warp1Ext, 0.0);
        }
        s.process(&mut l[start..start + BLOCK], &mut r[start..start + BLOCK]);
    }
    let max_step = |x: &[f32]| x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    let before = max_step(&l[3000..4096]);
    let at = (l[4096] - l[4095]).abs();
    assert!(at < 2.0 * before + 1e-3, "step at switch {at} vs typical {before}");
}

#[test]
fn every_self_contained_ext_mode_is_finite_bounded_and_audible() {
    let (dl, _) = render(&mut synth(|_| {}), 69, 8192);
    for ext in 1..=15 {
        for slot in [1, 2] {
            let (l, r) = render(
                &mut synth(|s| {
                    s.set_param(Pid::Osc1Unison, 3.0);
                    s.set_param(Pid::Osc1Detune, 14.0);
                    let (e, a) = if slot == 1 {
                        (Pid::Osc1Warp1Ext, Pid::Osc1Warp1Amt)
                    } else {
                        (Pid::Osc1Warp2Ext, Pid::Osc1Warp2Amt)
                    };
                    s.set_param(e, ext as f32);
                    s.set_param(a, 0.7);
                }),
                69,
                8192,
            );
            assert!(l.iter().chain(&r).all(|v| v.is_finite()), "ext {ext} slot {slot}");
            let p = peak(&l).max(peak(&r));
            assert!(p > 0.02 && p < 1.0, "ext {ext} slot {slot}: peak {p}");
        }
        // Unison 1 for a fair comparison with the dry render.
        let (l, _) = render(
            &mut synth(|s| {
                s.set_param(Pid::Osc1Warp1Ext, ext as f32);
                s.set_param(Pid::Osc1Warp1Amt, 0.7);
            }),
            69,
            8192,
        );
        assert!(rms_diff(&l, &dl) > 0.002, "ext {ext} did not change the output");
    }
}

#[test]
fn hard_clip_at_midi_108_stays_alias_free() {
    // 1st-order ADAA on HardClip + Quality High 2× stepped oversampling suppresses aliasing to
    // -48.6 dB at MIDI 108 (4186 Hz, 16× hard clip) vs un-oversampled Eco (-23.9 dB), and
    // -50.1 dB at MIDI 96 (2093 Hz).
    let alias_for = |note: u8, quality: f32| {
        let mut dry_s = synth(|s| {
            s.set_param(Pid::Quality, quality);
        });
        let (dry, _) = render(&mut dry_s, note, 4800 + (1 << 15));
        let mut s = synth(|s| {
            s.set_param(Pid::Quality, quality);
            s.set_param(Pid::Osc1Warp1Ext, 5.0); // Hard Clip
            s.set_param(Pid::Osc1Warp1Amt, 1.0);
        });
        let (l, _) = render(&mut s, note, 4800 + (1 << 15));
        assert!(rms_diff(&l[4800..], &dry[4800..]) > 0.02, "Hard Clip skipped at note {note} quality {quality}");
        let f0 = 440.0 * 2f64.powf((note as f64 - 69.0) / 12.0);
        alias_ratio_db(&l[4800..], f0, SR as f64)
    };
    let a108_eco = alias_for(108, 0.0);
    let a108_high = alias_for(108, 2.0);
    let a96_high = alias_for(96, 2.0);
    eprintln!(
        "Hard Clip a=1 alias ratio: MIDI 108 Eco={a108_eco:.1} dB High={a108_high:.1} dB; MIDI 96 High={a96_high:.1} dB"
    );
    assert!(a108_high < -45.0, "MIDI 108 High alias {a108_high} dB");
    assert!(a108_high < a108_eco - 15.0, "High ({a108_high}) did not suppress enough vs Eco ({a108_eco})");
    assert!(a96_high < -48.0, "MIDI 96 High alias {a96_high} dB");
}

#[test]
fn ext_modes_run_on_high_quality_and_hard_sync_stepped_path() {
    let dry_hi = render(
        &mut synth(|s| {
            s.set_param(Pid::Quality, 2.0);
        }),
        69,
        4096,
    )
    .0;
    for ext in [1u32, 4, 5, 7, 8, 11, 13, 14, 15] {
        let (l, r) = render(
            &mut synth(|s| {
                s.set_param(Pid::Quality, 2.0);
                s.set_param(Pid::Osc1Warp1Ext, ext as f32);
                s.set_param(Pid::Osc1Warp1Amt, 0.7);
            }),
            69,
            4096,
        );
        assert!(l.iter().chain(&r).all(|v| v.is_finite()));
        assert!(rms_diff(&l, &dry_hi) > 0.002, "ext {ext} skipped on High quality stepped path");
    }
    let dry_sync = render(
        &mut synth(|s| {
            s.set_param(Pid::Osc1Level, 0.0);
            s.set_param(Pid::Osc2On, 1.0);
            s.set_param(Pid::Osc2Pos, 0.5);
            s.set_param(Pid::Osc2Sync, 1.0);
            s.set_param(Pid::Osc2Semi, 7.0);
        }),
        57,
        4096,
    )
    .0;
    let (sync_ext, _) = render(
        &mut synth(|s| {
            s.set_param(Pid::Osc1Level, 0.0);
            s.set_param(Pid::Osc2On, 1.0);
            s.set_param(Pid::Osc2Pos, 0.5);
            s.set_param(Pid::Osc2Sync, 1.0);
            s.set_param(Pid::Osc2Semi, 7.0);
            s.set_param(Pid::Osc2Warp1Ext, 8.0); // Tube
            s.set_param(Pid::Osc2Warp1Amt, 0.8);
        }),
        57,
        4096,
    );
    assert!(rms_diff(&sync_ext, &dry_sync) > 0.005, "ext mode skipped under Osc2Sync");
}

#[test]
fn dc_producing_modes_have_dc_removed() {
    for quality in [1.0, 2.0] {
        for ext in [7u32, 8, 11] {
            let (l, r) = render(
                &mut synth(|s| {
                    s.set_param(Pid::Quality, quality);
                    s.set_param(Pid::Osc1Warp1Ext, ext as f32);
                    s.set_param(Pid::Osc1Warp1Amt, 0.9);
                }),
                57,
                48_000,
            );
            let mean_l = l[24_000..].iter().sum::<f32>() / 24_000.0;
            let mean_r = r[24_000..].iter().sum::<f32>() / 24_000.0;
            assert!(
                mean_l.abs() < 1e-3 && mean_r.abs() < 1e-3,
                "quality {quality} ext {ext} left DC mean=({mean_l}, {mean_r})"
            );
        }
    }
}

#[test]
fn amount_near_zero_has_no_step_click() {
    for ext in [6u32, 7, 8, 9, 14, 15] {
        let mut s = synth(|s| {
            s.set_param(Pid::Osc1Pos, 0.0); // sine
            s.set_param(Pid::Osc1Warp1Ext, ext as f32);
            s.set_param(Pid::Osc1Warp1Amt, 0.0);
        });
        s.queue_midi(0, [0x90, 57, 100]);
        let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        let mut prev = 0.0f32;
        for blk in 0..24 {
            if blk == 8 {
                s.set_param(Pid::Osc1Warp1Amt, 0.002);
            } else if blk > 8 {
                s.set_param(Pid::Osc1Warp1Amt, 0.002 * (blk - 7) as f32);
            }
            s.process(&mut l, &mut r);
            if blk >= 8 {
                let first_jump = (l[0] - prev).abs();
                assert!(first_jump < 0.06, "ext {ext} blk {blk} clicked at amount crossfade: jump={first_jump}");
            }
            prev = l[BLOCK - 1];
        }
    }
}

#[test]
fn downsample_is_chunk_size_invariant_and_clamps_on_drop() {
    let run_chunks = |chunk: usize| {
        let mut s = synth(|s| {
            s.set_param(Pid::Osc1Warp1Ext, 13.0);
            s.set_param(Pid::Osc1Warp1Amt, 0.8);
        });
        let total = 4096;
        let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
        s.queue_midi(0, [0x90, 60, 110]);
        let mut pos = 0;
        while pos < total {
            let end = (pos + chunk).min(total);
            s.process(&mut l[pos..end], &mut r[pos..end]);
            pos = end;
        }
        l
    };
    // Multiples of CONTROL_BLOCK (32) match bit-for-bit; non-multiples split the control-block
    // envelope ramp (S&H holds any tiny rounding delta for one hold period). Exact engine S&H
    // chunk invariance is verified in `wavetable::tests::downsample_ext_is_chunk_size_invariant`.
    let ref_128 = run_chunks(128);
    for chunk in [32usize, 64] {
        let got = run_chunks(chunk);
        assert!(got.iter().zip(&ref_128).all(|(a, b)| a.to_bits() == b.to_bits()), "chunk {chunk}");
    }
    for chunk in [13usize, 37] {
        let got = run_chunks(chunk);
        let err = got.iter().zip(&ref_128).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(err < 3e-3, "chunk {chunk} differed by {err}");
    }

    // Dropping amount from 1.0 -> 0.0 clamps remaining hold counter promptly instead of stalling.
    let mut s = synth(|s| {
        s.set_param(Pid::Osc1Warp1Ext, 13.0);
        s.set_param(Pid::Osc1Warp1Amt, 1.0);
    });
    s.queue_midi(0, [0x90, 60, 110]);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    s.process(&mut l, &mut r);
    s.set_param(Pid::Osc1Warp1Amt, 0.0);
    s.process(&mut l, &mut r);
    // After 1 control block at a=0, consecutive samples must not all be flat-held.
    let mut flat = true;
    for w in l[32..].windows(2) {
        if (w[0] - w[1]).abs() > 1e-6 {
            flat = false;
            break;
        }
    }
    assert!(!flat, "Downsample remained stuck on stale hold count after drop to 0");
}

#[test]
fn lane_state_resets_on_note_on_and_unison_increase() {
    for ext in [13u32, 14] {
        let mut s = synth(|s| {
            s.set_param(Pid::AmpRelease, 0.002);
            s.set_param(Pid::Osc1Unison, 3.0);
            s.set_param(Pid::Osc1Detune, 15.0);
            s.set_param(Pid::Osc1UniPhase, 0.0);
            s.set_param(Pid::Osc1Warp1Ext, ext as f32);
            s.set_param(Pid::Osc1Warp1Amt, 0.85);
        });
        let (a, _) = render(&mut s, 60, 2048);
        s.queue_midi(0, [0x80, 60, 0]);
        let (mut l, mut r) = ([0.0f32; 2048], [0.0f32; 2048]);
        for start in (0..2048).step_by(BLOCK) {
            s.process(&mut l[start..start + BLOCK], &mut r[start..start + BLOCK]);
        }
        let (b, _) = render(&mut s, 60, 2048);
        assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()), "ext {ext} note-on state leaked");
    }

    let mut s = synth(|s| {
        s.set_param(Pid::Osc1Unison, 1.0);
        s.set_param(Pid::Osc1Detune, 20.0);
        s.set_param(Pid::Osc1Warp1Ext, 14.0);
        s.set_param(Pid::Osc1Warp1Amt, 0.7);
    });
    s.queue_midi(0, [0x90, 60, 110]);
    let (mut l, mut r) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    for blk in 0..24 {
        match blk {
            6 => s.set_param(Pid::Osc1Unison, 4.0),
            12 => s.set_param(Pid::Osc1Unison, 2.0),
            18 => s.set_param(Pid::Osc1Unison, 6.0),
            _ => {}
        }
        s.process(&mut l, &mut r);
        assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 1.0));
    }
}

#[test]
fn low_pass_at_full_amount_darkens_the_upper_harmonics() {
    let harmonic = |s: &mut Synth, h: usize| {
        let n = 1 << 15;
        let (l, _) = render(s, 57, 4800 + n);
        let m = bh_magnitudes(&l[4800..]);
        let f0 = 220.0f32;
        let k = (f0 * h as f32 / (SR / n as f32)).round() as usize;
        m[k - 2..=k + 2].iter().cloned().fold(0.0f32, f32::max)
    };
    let mut dry = synth(|_| {});
    let mut lp = synth(|s| {
        s.set_param(Pid::Osc1Warp1Ext, 14.0); // Low Pass, a = 1: cutoff at the note
        s.set_param(Pid::Osc1Warp1Amt, 1.0);
    });
    for h in 4..=7 {
        let (dh, lh) = (harmonic(&mut dry, h), harmonic(&mut lp, h));
        let ratio_db = 20.0 * (lh / dh).log10();
        eprintln!("Low Pass a=1, harmonic {h}: {ratio_db:.1} dB vs dry");
        assert!(ratio_db < -10.0, "harmonic {h} only {ratio_db} dB down");
    }
}

#[test]
fn high_pass_ext_is_bounded_and_thins_fundamental() {
    let n = 1 << 15;
    let harmonic1 = |s: &mut Synth| {
        let (l, _) = render(s, 57, 4800 + n);
        let m = bh_magnitudes(&l[4800..]);
        let k = (220.0f32 / (SR / n as f32)).round() as usize;
        let fund = m[k - 2..=k + 2].iter().cloned().fold(0.0f32, f32::max);
        (fund, peak(&l))
    };
    let (df, dp) = harmonic1(&mut synth(|_| {}));
    let (hf, hp) = harmonic1(&mut synth(|s| {
        s.set_param(Pid::Osc1Warp1Ext, 15.0);
        s.set_param(Pid::Osc1Warp1Amt, 0.9);
    }));
    let ratio_db = 20.0 * (hf / df).log10();
    assert!(dp > 0.05 && hp < 1.0);
    assert!(ratio_db < -6.0, "High Pass fundamental only {ratio_db:.1} dB vs dry");
}

// --- #127: PD driven by another signal (`osc*_warp*_pdsrc`) ---

/// PD offsets the phase by `a·π/2·m`; a PM route of amount `r` by `10·r·m`: `a = r·10/(π/2)` matches them.
fn pd_amount_for_route(r: f32) -> f32 {
    r * 10.0 / std::f32::consts::FRAC_PI_2
}

/// PD from `pdsrc` and the PM route from the same signal sound the same (all quality modes).
fn assert_pd_matches_route(pdsrc: f32, route: Pid, extra: impl Fn(&mut Synth), tol: f32) {
    let r = 0.08;
    for quality in [0.0, 1.0, 2.0] {
        let base = |s: &mut Synth| {
            s.set_param(Pid::Quality, quality);
            s.set_param(Pid::Osc1Unison, 2.0);
            s.set_param(Pid::Osc2Pos, 0.2);
            extra(s);
        };
        let (wl, wr) = render(
            &mut synth(|s| {
                base(s);
                s.set_param(Pid::Osc1Warp2Ext, 1.0); // PD
                s.set_param(Pid::Osc1Warp2PdSrc, pdsrc);
                s.set_param(Pid::Osc1Warp2Amt, pd_amount_for_route(r));
            }),
            57,
            6000,
        );
        let (rl, rr) = render(
            &mut synth(|s| {
                base(s);
                s.set_param(Pid::Osc1FmMode, 0.0);
                s.set_param(route, r);
            }),
            57,
            6000,
        );
        assert!(peak(&rl) > 0.05);
        let d = max_diff(&wl, &rl).max(max_diff(&wr, &rr));
        assert!(d < tol, "pdsrc {pdsrc} vs {route:?} at quality {quality}: max diff {d}");
    }
}

#[test]
fn pd_from_sub_equals_the_scaled_pm_route() {
    assert_pd_matches_route(4.0, Pid::FmSubTo1, |_| {}, 1e-3);
}

#[test]
fn pd_from_osc2_equals_the_scaled_pm_route() {
    assert_pd_matches_route(2.0, Pid::Fm2To1, |_| {}, 1e-3);
}

#[test]
fn pd_from_noise_is_deterministic_and_changes_the_tone() {
    // A random modulator: only the stream layout of the PM route differs, so no sample match.
    let run = || {
        render(
            &mut synth(|s| {
                s.set_param(Pid::Osc1Warp2Ext, 1.0);
                s.set_param(Pid::Osc1Warp2PdSrc, 5.0);
                s.set_param(Pid::Osc1Warp2Amt, 0.3);
            }),
            57,
            4096,
        )
        .0
    };
    let (a, b) = (run(), run());
    assert!(max_diff(&a, &b) == 0.0);
    let (base, _) = render(&mut synth(|_| {}), 57, 4096);
    assert!(rms_diff(&a, &base) > 1e-2);
}

#[test]
fn pd_from_filter_equals_the_scaled_pm_route() {
    assert_pd_matches_route(6.0, Pid::FmFlt1To1, |s| s.set_param(Pid::Flt1On, 1.0), 1e-3);
}

#[test]
fn pd_source_is_ignored_unless_ext_is_pd() {
    let (bl, br) = render(&mut synth(|_| {}), 60, 4096);
    let (l, r) = render(
        &mut synth(|s| {
            s.set_param(Pid::Osc1Warp1PdSrc, 4.0);
            s.set_param(Pid::Osc1Warp1Amt, 0.8); // Classic ext + Off mode: no effect
            s.set_param(Pid::Osc2Warp2PdSrc, 2.0);
        }),
        60,
        4096,
    );
    assert!(l.iter().zip(&bl).all(|(a, b)| a.to_bits() == b.to_bits()));
    assert!(r.iter().zip(&br).all(|(a, b)| a.to_bits() == b.to_bits()));
}

#[test]
fn pd_from_own_wave_is_unchanged_by_the_new_parameter() {
    let setup = |s: &mut Synth| {
        s.set_param(Pid::Osc1Warp1Ext, 1.0);
        s.set_param(Pid::Osc1Warp1Amt, 0.7);
    };
    let (a, _) = render(&mut synth(setup), 60, 4096);
    let (b, _) = render(
        &mut synth(|s| {
            setup(s);
            s.set_param(Pid::Osc1Warp1PdSrc, 0.0);
        }),
        60,
        4096,
    );
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

#[test]
fn every_pd_source_is_finite_bounded_and_audible() {
    let (dl, _) = render(&mut synth(|_| {}), 60, 4096);
    for quality in [0.0, 1.0, 2.0] {
        for src in 1..=7 {
            let (l, r) = render(
                &mut synth(|s| {
                    s.set_param(Pid::Quality, quality);
                    s.set_param(Pid::Osc1Unison, 3.0);
                    s.set_param(Pid::Osc2Pos, 0.25);
                    s.set_param(Pid::Osc3Pos, 0.75);
                    s.set_param(Pid::Flt1On, 1.0);
                    s.set_param(Pid::Flt2On, 1.0);
                    s.set_param(Pid::Osc1Warp1Ext, 1.0);
                    s.set_param(Pid::Osc1Warp1PdSrc, src as f32);
                    s.set_param(Pid::Osc1Warp1Amt, 1.0);
                }),
                60,
                4096,
            );
            assert!(l.iter().chain(&r).all(|x| x.is_finite()), "src {src} q {quality}");
            assert!(peak(&l) < 2.0, "src {src} q {quality}: peak {}", peak(&l));
            assert!(peak(&l) > 0.05, "src {src} q {quality}: silent");
            assert!(rms_diff(&l, &dl) > 1e-3, "src {src} q {quality}: no audible change");
        }
    }
}

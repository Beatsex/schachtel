//! Integration tests for M4d Spectral Modulation:
//! - Wavetable spectral warps (quantized cache + continuous crossfade + non-blocking live sweep)
//! - Cross-osc spectral modulation (Vocode, Morph, Gate)
//! - Spectral motion (per-bin interpolated LFO field)
//! - Mod-matrix targets for Wavetable Warp, Spectral, and Stretch parameters.

use schachtel_core::{ModCurve, ModRoute, ModSource, ModTarget, Pid, Synth};
use schachtel_dsp::spectrum::hann_magnitudes;

fn render(s: &mut Synth, blocks: usize, block_len: usize) -> (Vec<f32>, Vec<f32>) {
    let mut out_l = Vec::with_capacity(blocks * block_len);
    let mut out_r = Vec::with_capacity(blocks * block_len);
    let mut l = vec![0.0f32; block_len];
    let mut r = vec![0.0f32; block_len];
    for _ in 0..blocks {
        s.process(&mut l, &mut r);
        out_l.extend_from_slice(&l);
        out_r.extend_from_slice(&r);
    }
    (out_l, out_r)
}

fn dominant_hz(signal: &[f32], sr: f32) -> f32 {
    let n = 4096usize.min(signal.len());
    let start = signal.len() - n;
    let mag = hann_magnitudes(&signal[start..]);
    let (bin, _) = mag.iter().enumerate().skip(1).max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap();
    bin as f32 * sr / n as f32
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

#[test]
fn vocode_with_identical_carrier_and_modulator_matches_carrier() {
    let sr = 48_000.0;
    let setup = |mod_src: f32| {
        let mut s = Synth::new();
        s.set_offline(true);
        s.set_param(Pid::Osc1On, 1.0);
        s.set_param(Pid::Osc1Type, 3.0); // Spectral
        s.set_param(Pid::Osc1SpSrc, 1.0); // Wavetable
        s.set_param(Pid::Osc1SpPos, 0.5); // Saw frame
        s.set_param(Pid::Osc1SpBlur, 0.0);
        s.set_param(Pid::Osc1SpModSrc, mod_src);
        s.set_param(Pid::Osc1SpModMode, 0.0); // Vocode
        s.set_param(Pid::Osc1SpModAmt, 1.0);
        s.set_param(Pid::Osc1Level, 0.8);
        // Osc 2 plays the exact same wavetable frame & pitch, muted in mixer so only Osc 1 is heard.
        s.set_param(Pid::Osc2On, 0.0);
        s.set_param(Pid::Osc2Type, 0.0); // Wavetable
        s.set_param(Pid::Osc2Pos, 0.5);
        s.set_param(Pid::AmpAttack, 0.002);
        s.set_param(Pid::AmpSustain, 1.0);
        s.prepare(sr, 128);
        s.queue_midi(0, [0x90, 60, 110]);
        render(&mut s, 80, 128).0
    };

    let car = setup(0.0); // Mod Src = Off
    let voc = setup(2.0); // Mod Src = Osc 2
    assert!(voc.iter().all(|v| v.is_finite()));

    // Compare steady-state spectra (last 4096 samples): vocode(X, X) must closely match X.
    let tail_c = &car[car.len() - 4096..];
    let tail_v = &voc[voc.len() - 4096..];
    let mc = hann_magnitudes(tail_c);
    let mv = hann_magnitudes(tail_v);
    let mut dot = 0.0f64;
    let mut nc = 0.0f64;
    let mut nv = 0.0f64;
    for (a, b) in mc.iter().zip(mv.iter()) {
        dot += (*a as f64) * (*b as f64);
        nc += (*a as f64) * (*a as f64);
        nv += (*b as f64) * (*b as f64);
    }
    let cosine = dot / (nc.sqrt() * nv.sqrt()).max(1e-12);
    assert!(cosine > 0.96, "vocode(X, X) spectral cosine similarity too low: {cosine:.4}");
}

#[test]
fn morph_endpoints_zero_and_one_match_carrier_and_modulator() {
    let sr = 48_000.0;
    let run = |mod_src: f32, mod_amt: f32| {
        let mut s = Synth::new();
        s.set_offline(true);
        s.set_param(Pid::Osc1On, 1.0);
        s.set_param(Pid::Osc1Type, 3.0); // Spectral
        s.set_param(Pid::Osc1SpSrc, 1.0); // Wavetable
        s.set_param(Pid::Osc1SpPos, 0.0); // Sine at C4 (~261.6 Hz)
        s.set_param(Pid::Osc1SpBlur, 0.0);
        s.set_param(Pid::Osc1SpModSrc, mod_src);
        s.set_param(Pid::Osc1SpModMode, 1.0); // Morph
        s.set_param(Pid::Osc1SpModAmt, mod_amt);
        s.set_param(Pid::Osc1Level, 0.8);
        // Osc 2: Sine one octave higher (+12 st => C5 ~523.3 Hz), muted in mixer.
        s.set_param(Pid::Osc2On, 0.0);
        s.set_param(Pid::Osc2Type, 0.0);
        s.set_param(Pid::Osc2Pos, 0.0);
        s.set_param(Pid::Osc2Oct, 1.0);
        s.set_param(Pid::AmpAttack, 0.002);
        s.set_param(Pid::AmpSustain, 1.0);
        s.prepare(sr, 128);
        s.queue_midi(0, [0x90, 60, 110]);
        render(&mut s, 80, 128).0
    };

    let dry = run(0.0, 0.0);
    let m0 = run(2.0, 0.0);
    let m1 = run(2.0, 1.0);

    // Endpoint 0: bit-identical to dry carrier.
    assert_eq!(dry, m0, "Morph at 0.0 must match dry carrier exactly");

    // Endpoint 1: dominant spectral peak moves to Osc 2 (+12 st ≈ 523.3 Hz).
    let hz_dry = dominant_hz(&dry, sr);
    let hz_m1 = dominant_hz(&m1, sr);
    assert!(
        (hz_m1 / hz_dry - 2.0).abs() < 0.08,
        "Morph at 1.0 should move dominant peak to modulator (+12 st): dry={hz_dry:.1} Hz, m1={hz_m1:.1} Hz"
    );
}

#[test]
fn spectral_gate_and_motion_shape_spectrum_cleanly() {
    let sr = 48_000.0;
    // Gate: Osc 1 sawtooth gated by Osc 2 pure sine at +12 st suppresses Osc 1 fundamental.
    let mut s = Synth::new();
    s.set_offline(true);
    s.set_param(Pid::Osc1On, 1.0);
    s.set_param(Pid::Osc1Type, 3.0); // Spectral
    s.set_param(Pid::Osc1SpSrc, 1.0);
    s.set_param(Pid::Osc1SpPos, 0.5); // Saw
    s.set_param(Pid::Osc1SpBlur, 0.0);
    s.set_param(Pid::Osc1SpModSrc, 2.0); // Osc 2
    s.set_param(Pid::Osc1SpModMode, 2.0); // Gate
    s.set_param(Pid::Osc1SpModAmt, 1.0);
    s.set_param(Pid::Osc2On, 0.0);
    s.set_param(Pid::Osc2Pos, 0.0); // Sine
    s.set_param(Pid::Osc2Oct, 1.0); // +12 st
    s.set_param(Pid::AmpAttack, 0.002);
    s.set_param(Pid::AmpSustain, 1.0);
    s.prepare(sr, 128);
    s.queue_midi(0, [0x90, 60, 110]);
    let gated = render(&mut s, 80, 128).0;
    let hz_gated = dominant_hz(&gated, sr);
    assert!(
        (hz_gated - 523.25).abs() < 35.0,
        "Spectral Gate by +12 st sine should select ~523 Hz harmonic (got {hz_gated:.1} Hz)"
    );

    // Motion: per-bin LFO field modulates spectrum over time without NaN/Inf.
    let run_motion = |depth: f32| {
        let mut s = Synth::new();
        s.set_offline(true);
        s.set_param(Pid::Osc1Type, 3.0);
        s.set_param(Pid::Osc1SpPos, 0.5);
        s.set_param(Pid::Osc1SpMotion, depth);
        s.set_param(Pid::Osc1SpMotionRate, 6.0);
        s.set_param(Pid::AmpAttack, 0.002);
        s.set_param(Pid::AmpSustain, 1.0);
        s.prepare(sr, 128);
        s.queue_midi(0, [0x90, 60, 110]);
        render(&mut s, 100, 128).0
    };
    let still = run_motion(0.0);
    let moving = run_motion(1.0);
    assert!(moving.iter().all(|v| v.is_finite()));
    let diff = rms(&still.iter().zip(moving.iter()).map(|(a, b)| a - b).collect::<Vec<_>>());
    assert!(diff > 0.01, "Spectral Motion should audibly modulate the spectrum (diff RMS={diff:.5})");
}

#[test]
fn wavetable_warp_cache_crossfade_is_continuous() {
    let sr = 48_000.0;
    let mut s = Synth::new();
    s.set_offline(true);
    s.set_param(Pid::Osc1Type, 0.0); // Wavetable
    s.set_param(Pid::Osc1Pos, 0.5); // Saw
    s.set_param(Pid::Osc1WtWarp, 2.0); // Odd/Even
    s.set_param(Pid::Osc1WtWarpAmt, -1.0);
    s.set_param(Pid::AmpAttack, 0.002);
    s.set_param(Pid::AmpSustain, 1.0);
    s.prepare(sr, 128);
    s.queue_midi(0, [0x90, 57, 110]);

    let mut all = Vec::new();
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    // Sweep warp amount continuously from -1.0 to +1.0 across 120 blocks (~320 ms).
    for i in 0..120 {
        let amt = -1.0 + 2.0 * (i as f32 / 119.0);
        s.set_param(Pid::Osc1WtWarpAmt, amt);
        s.process(&mut l, &mut r);
        all.extend_from_slice(&l);
    }
    assert!(all.iter().all(|v| v.is_finite()));
    // Check steady-state (after attack) for absence of step discontinuities / clicks.
    let steady = &all[1024..];
    let max_delta = steady.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(max_delta < 0.25, "warp cache crossfade had a click/discontinuity: max_delta={max_delta:.4}");
}

#[test]
fn mod_matrix_targets_modulate_warp_spectral_and_stretch() {
    let sr = 48_000.0;

    // 1. Macro 1 -> Osc1WtWarpAmt (Tilt) changes output deterministically.
    let run_wt = |m1: f32| {
        let mut s = Synth::new();
        s.set_offline(true);
        s.set_param(Pid::Osc1Type, 0.0);
        s.set_param(Pid::Osc1Pos, 0.5);
        s.set_param(Pid::Osc1WtWarp, 1.0); // Tilt
        s.set_param(Pid::Osc1WtWarpAmt, 0.0);
        s.set_param(Pid::Macro1, m1);
        s.set_mod_routes(&[ModRoute {
            src: ModSource::Macro1,
            aux: ModSource::None,
            dst: ModTarget::Osc1WtWarpAmt,
            amount: 0.9,
            curve: ModCurve::Linear,
            bipolar: false,
            muted: false,
            ..ModRoute::default()
        }]);
        s.prepare(sr, 128);
        s.queue_midi(0, [0x90, 60, 110]);
        render(&mut s, 30, 128).0
    };
    let wt0 = run_wt(0.0);
    let wt1 = run_wt(1.0);
    let wt_diff = rms(&wt0.iter().zip(wt1.iter()).map(|(a, b)| a - b).collect::<Vec<_>>());
    assert!(wt_diff > 0.02, "ModMatrix -> Osc1WtWarpAmt had no effect (diff={wt_diff:.5})");

    // 2. Macro 1 -> Osc1SpShift shifts Spectral bin frequency.
    let run_sp = |m1: f32| {
        let mut s = Synth::new();
        s.set_offline(true);
        s.set_param(Pid::Osc1Type, 3.0);
        s.set_param(Pid::Osc1SpPos, 0.0); // Sine
        s.set_param(Pid::Macro1, m1);
        s.set_mod_routes(&[ModRoute {
            src: ModSource::Macro1,
            aux: ModSource::None,
            dst: ModTarget::Osc1SpShift,
            amount: 0.5, // +250 Hz
            curve: ModCurve::Linear,
            bipolar: false,
            muted: false,
            ..ModRoute::default()
        }]);
        s.prepare(sr, 128);
        s.queue_midi(0, [0x90, 60, 110]);
        render(&mut s, 60, 128).0
    };
    let hz0 = dominant_hz(&run_sp(0.0), sr);
    let hz1 = dominant_hz(&run_sp(1.0), sr);
    assert!(
        (hz1 - hz0 - 250.0).abs() < 40.0,
        "ModMatrix -> Osc1SpShift expected +250 Hz shift (got {hz0:.1} -> {hz1:.1} Hz)"
    );

    // 3. Macro 1 -> Osc1StOctHi modulates PaulStretch upper-octave mix.
    let run_st = |m1: f32| {
        let mut s = Synth::new();
        s.set_offline(true);
        s.set_param(Pid::Osc1Type, 4.0); // Stretch
        s.set_param(Pid::Osc1StWin, 0.0); // 4096
        s.set_param(Pid::Osc1StPos, 0.0);
        s.set_param(Pid::Macro1, m1);
        s.set_mod_routes(&[ModRoute {
            src: ModSource::Macro1,
            aux: ModSource::None,
            dst: ModTarget::Osc1StOctHi,
            amount: 1.0,
            curve: ModCurve::Linear,
            bipolar: false,
            muted: false,
            ..ModRoute::default()
        }]);
        s.prepare(sr, 128);
        s.queue_midi(0, [0x90, 60, 110]);
        render(&mut s, 100, 128).0
    };
    let st0 = run_st(0.0);
    let st1 = run_st(1.0);
    let st_diff = rms(&st0.iter().zip(st1.iter()).map(|(a, b)| a - b).collect::<Vec<_>>());
    assert!(st_diff > 0.005, "ModMatrix -> Osc1StOctHi had no effect (diff={st_diff:.5})");
}

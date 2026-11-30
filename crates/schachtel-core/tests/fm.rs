//! FM / PM / AM tests (CLAUDE.md "4a"): amount 0 is bit-identical, sine → sine sidebands follow
//! the Bessel functions, AM at depth 1 is a ring modulator, switching FM off never clicks.

use schachtel_core::{Pid, Synth};
use schachtel_dsp::spectrum::bh_magnitudes;
use schachtel_dsp::wavetable::{basic_shapes, FRAME_SIZE};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;
/// Carrier: A3 = 220 Hz on Osc 1 (sine frame).
const NOTE: u8 = 57;
const FC: f64 = 220.0;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s
}

/// Osc 2 as a sine modulator a fifth above the carrier, not mixed (switched off).
fn with_modulator(s: &mut Synth) -> f64 {
    s.set_param(Pid::Osc2Semi, 7.0);
    2f64.powf(7.0 / 12.0) * FC
}

fn render(s: &mut Synth, samples: usize) -> Vec<f32> {
    let mut l = vec![0.0; samples];
    let mut r = vec![0.0; samples];
    let mut start = 0;
    while start < samples {
        let end = (start + BLOCK).min(samples);
        s.process(&mut l[start..end], &mut r[start..end]);
        start = end;
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    l
}

fn note_on(s: &mut Synth) {
    s.queue_midi(0, [0x90, NOTE, 100]);
}

/// Amplitude of the band-limited sine frame (the modulator's peak).
fn sine_amp() -> f64 {
    basic_shapes().frame(0, 0)[1 + FRAME_SIZE / 4] as f64
}

/// Bessel function of the first kind J_n(x) (power series; fine for x < 10).
fn bessel_j(n: i32, x: f64) -> f64 {
    let n = n.unsigned_abs() as i32;
    let mut sum = 0.0;
    let mut term = (x / 2.0).powi(n) / (1..=n).map(f64::from).product::<f64>();
    for m in 0..40 {
        sum += term;
        term *= -(x / 2.0).powi(2) / ((m + 1) as f64 * (m + 1 + n) as f64);
    }
    sum
}

/// Energy-summed magnitude around `freq` (±4 bins: no scalloping error).
fn level_at(m: &[f32], len: usize, freq: f64) -> f64 {
    let bin = SR as f64 / len as f64;
    let k = (freq / bin).round() as usize;
    (k - 4..=k + 4).map(|i| (m[i] as f64).powi(2)).sum::<f64>().sqrt()
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// Steady-state spectrum (after 0.2 s) of a held note.
fn spectrum(s: &mut Synth) -> (Vec<f32>, usize) {
    note_on(s);
    let n = 1 << 16;
    let x = render(s, 9600 + n);
    (bh_magnitudes(&x[9600..]), n)
}

/// Sidebands at |fc + k·fm| for k = -2..=2 relative to the carrier, compared to |J_k(β)/J_0(β)|.
fn assert_bessel(m: &[f32], len: usize, fm: f64, beta: f64) {
    let c = level_at(m, len, FC);
    for k in [-2i32, -1, 1, 2] {
        let f = (FC + k as f64 * fm).abs();
        let got = db(level_at(m, len, f) / c);
        let want = db((bessel_j(k, beta) / bessel_j(0, beta)).abs());
        assert!((got - want).abs() < 0.5, "sideband k={k} at {f:.1} Hz: {got:.2} dB, Bessel {want:.2} dB");
    }
}

#[test]
fn amount_zero_is_bit_identical_to_no_fm() {
    let base = {
        let mut s = synth();
        with_modulator(&mut s);
        note_on(&mut s);
        render(&mut s, 24_000)
    };
    // A route is active (FM path engaged, noise runs as a modulator), but into an osc that is
    // neither heard nor modulating anything: Osc 1 must not change by a single bit.
    let mut s = synth();
    with_modulator(&mut s);
    s.set_param(Pid::FmNoiseTo3, 1.0);
    s.prepare(SR, BLOCK); // apply without smoothing
    note_on(&mut s);
    assert!(render(&mut s, 24_000) == base);
}

#[test]
fn amount_zero_is_bit_identical_with_two_audible_oscs() {
    let setup = |s: &mut Synth| {
        s.set_param(Pid::Osc2On, 1.0);
        s.set_param(Pid::Osc2Semi, 7.0);
        s.set_param(Pid::Osc2Pos, 0.6);
    };
    let base = {
        let mut s = synth();
        setup(&mut s);
        s.prepare(SR, BLOCK);
        note_on(&mut s);
        render(&mut s, 24_000)
    };
    let mut s = synth();
    setup(&mut s);
    s.set_param(Pid::FmNoiseTo3, 1.0);
    s.prepare(SR, BLOCK);
    note_on(&mut s);
    assert!(render(&mut s, 24_000) == base);
}

#[test]
fn switching_between_pm_and_fm_mode_does_not_click() {
    let mut s = synth();
    with_modulator(&mut s);
    s.set_param(Pid::Fm2To1, 0.05);
    s.prepare(SR, BLOCK);
    note_on(&mut s);
    let steady = render(&mut s, 9600);
    let typical = steady[4800..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    for mode in [1.0, 0.0, 1.0] {
        s.set_param(Pid::Osc1FmMode, mode);
        let x = render(&mut s, 2400);
        let worst = x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(worst < typical * 1.5, "mode {mode}: step {worst} vs typical {typical}");
    }
}

#[test]
fn stacked_am_routes_never_boost_the_level() {
    let peak_of = |routes: &[Pid]| {
        let mut s = synth();
        s.set_param(Pid::Osc1FmMode, 2.0);
        s.set_param(Pid::Osc2Semi, 5.0);
        s.set_param(Pid::Osc3Semi, -7.0);
        for p in routes {
            s.set_param(*p, 1.0);
        }
        s.prepare(SR, BLOCK);
        note_on(&mut s);
        render(&mut s, 24_000)[4800..].iter().fold(0.0f32, |m, v| m.max(v.abs()))
    };
    let dry = peak_of(&[]);
    let stacked = peak_of(&[Pid::Fm2To1, Pid::Fm3To1, Pid::FmSubTo1, Pid::FmNoiseTo1]);
    assert!(stacked <= dry * 1.01, "AM routes boosted the level: {stacked} vs {dry}");
}

#[test]
fn pm_sine_sidebands_follow_bessel() {
    let mut s = synth();
    let fm = with_modulator(&mut s);
    s.set_param(Pid::Fm2To1, 0.15);
    s.prepare(SR, BLOCK);
    let (m, n) = spectrum(&mut s);
    // Index = 10 · amount · modulator peak.
    assert_bessel(&m, n, fm, 10.0 * 0.15 * sine_amp());
    // The modulator itself is not heard.
    assert!(db(level_at(&m, n, fm) / level_at(&m, n, FC)) < -60.0);
}

#[test]
fn fm_mode_sine_sidebands_follow_bessel() {
    let mut s = synth();
    let fm = with_modulator(&mut s);
    s.set_param(Pid::Fm2To1, 0.1);
    s.set_param(Pid::Osc1FmMode, 1.0);
    s.prepare(SR, BLOCK);
    let (m, n) = spectrum(&mut s);
    // Linear FM: peak deviation = 10 · amount · peak · fc, index β = deviation / fm.
    assert_bessel(&m, n, fm, 10.0 * 0.1 * sine_amp() * FC / fm);
}

#[test]
fn am_at_full_depth_is_a_ring_modulator() {
    let mut s = synth();
    let fm = with_modulator(&mut s);
    s.set_param(Pid::Fm2To1, 1.0);
    s.set_param(Pid::Osc1FmMode, 2.0);
    s.prepare(SR, BLOCK);
    let (m, n) = spectrum(&mut s);
    let side = level_at(&m, n, fm - FC).min(level_at(&m, n, fm + FC));
    assert!(db(level_at(&m, n, FC) / side) < -60.0, "carrier not suppressed");
    assert!((db(level_at(&m, n, fm - FC) / level_at(&m, n, fm + FC))).abs() < 0.5);
}

#[test]
fn all_routes_at_full_stay_bounded() {
    let mut s = synth();
    for p in [Pid::Osc2On, Pid::Osc3On, Pid::SubOn, Pid::NoiseOn] {
        s.set_param(p, 1.0);
    }
    for p in [
        Pid::Fm3To2,
        Pid::Fm3To1,
        Pid::Fm2To1,
        Pid::FmSubTo1,
        Pid::FmSubTo2,
        Pid::FmSubTo3,
        Pid::FmNoiseTo1,
        Pid::FmNoiseTo2,
        Pid::FmNoiseTo3,
    ] {
        s.set_param(p, 1.0);
    }
    for mode in 0..3 {
        s.set_param(Pid::Osc1FmMode, mode as f32);
        s.set_param(Pid::Osc2FmMode, ((mode + 1) % 3) as f32);
        s.prepare(SR, BLOCK);
        for (i, n) in [36u8, 60, 96, 108].iter().enumerate() {
            s.queue_midi(i as u32, [0x90, *n, 127]);
        }
        let x = render(&mut s, 24_000);
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 4.0, "mode {mode}: peak {peak}");
    }
}

#[test]
fn switching_fm_mode_off_does_not_click() {
    // Noise as linear-FM modulator: the integrated phase offset is a random walk, so when the
    // route goes to 0 it is left at an arbitrary value. It must carry over, not jump back to 0.
    let mut s = synth();
    s.set_param(Pid::FmNoiseTo1, 0.3);
    s.set_param(Pid::Osc1FmMode, 1.0);
    s.prepare(SR, BLOCK);
    note_on(&mut s);
    render(&mut s, 9600);
    s.set_param(Pid::FmNoiseTo1, 0.0);
    let x = render(&mut s, 9600);
    let amp = x[4800..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let bound = amp * TAU_F * 220.0 / SR * 1.3;
    // The route reaches 0 after 480 samples; include the step into that block.
    let worst = x[448..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(worst < bound, "step {worst} > {bound} after the FM route went to 0");
}

const TAU_F: f32 = std::f32::consts::TAU;

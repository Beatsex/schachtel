//! FM / PM / AM tests (CLAUDE.md "4a"): amount 0 is bit-identical, sine → sine sidebands follow
//! the Bessel functions, AM at depth 1 is a ring modulator, switching FM off or between modes
//! never clicks.

use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};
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

/// Largest second difference in `x`: a click (a step in level or slope) shows up here far
/// above the smooth signal around it.
fn max_curve(x: &[f32]) -> f32 {
    x.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max)
}

/// Switch a carrier's FM mode mid-note through `switches` (mode, samples rendered after the
/// switch; short holds switch again mid-fade): the curvature after every switch stays near the
/// steady state of the modes involved (the route amounts dip instead of the level stepping).
fn assert_mode_switch_is_click_free(setup: impl Fn(&mut Synth), mode_pid: Pid, switches: &[(f32, usize)]) {
    let mut s = synth();
    setup(&mut s);
    s.prepare(SR, BLOCK);
    note_on(&mut s);
    render(&mut s, 9600);
    // Steady state of each mode involved.
    let mut typical = 0.0f32;
    for &(mode, _) in switches {
        s.set_param(mode_pid, mode);
        typical = typical.max(max_curve(&render(&mut s, 4800)[2400..]));
    }
    // The last two samples before a switch belong to the window that sees it.
    let mut x = render(&mut s, 2400)[2398..].to_vec();
    for &(mode, hold) in switches {
        s.set_param(mode_pid, mode);
        x.extend(render(&mut s, hold));
    }
    let worst = max_curve(&x);
    assert!(worst < typical * 1.2, "{switches:?}: curvature {worst} vs steady {typical}");
}

/// Osc 2 (a fifth up) modulates Osc 1 by 0.6.
fn pm_2_to_1(s: &mut Synth) {
    with_modulator(s);
    s.set_param(Pid::Fm2To1, 0.6);
}

/// PM → AM → PM → AM → FM → AM → PM; uneven holds move each switch to another point of the
/// modulator's cycle.
const AM_SWITCHES: [(f32, usize); 6] = [(2.0, 2423), (0.0, 2446), (2.0, 2469), (1.0, 2492), (2.0, 2515), (0.0, 2538)];

#[test]
fn switching_into_and_out_of_am_does_not_click() {
    assert_mode_switch_is_click_free(pm_2_to_1, Pid::Osc1FmMode, &AM_SWITCHES);
}

#[test]
fn switching_into_and_out_of_am_does_not_click_per_sample() {
    // Osc 2 self-feedback forces the per-sample path.
    let setup = |s: &mut Synth| {
        pm_2_to_1(s);
        s.set_param(Pid::Fb2, 0.05);
    };
    assert_mode_switch_is_click_free(setup, Pid::Osc1FmMode, &AM_SWITCHES);
}

#[test]
fn switching_mode_of_a_mod_matrix_fm_route_does_not_click() {
    // The FM 2>1 knob stays at 0; only Macro 1 through the matrix drives the route.
    let setup = |s: &mut Synth| {
        with_modulator(s);
        s.set_param(Pid::Macro1, 0.6);
        s.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Fm2To1, 1.0)]);
    };
    assert_mode_switch_is_click_free(setup, Pid::Osc1FmMode, &AM_SWITCHES);
}

#[test]
fn switching_osc2_mode_does_not_click() {
    let setup = |s: &mut Synth| {
        s.set_param(Pid::Osc1On, 0.0);
        s.set_param(Pid::Osc2On, 1.0);
        s.set_param(Pid::Osc3Semi, 7.0);
        s.set_param(Pid::Fm3To2, 0.6);
    };
    assert_mode_switch_is_click_free(setup, Pid::Osc2FmMode, &AM_SWITCHES);
}

#[test]
fn switching_mode_again_mid_fade_does_not_click() {
    // Back and forth within the 2.5 ms dip, then to a third mode mid-dip.
    let switches = [(2.0, 60), (0.0, 60), (2.0, 2400), (1.0, 50), (2.0, 2400)];
    assert_mode_switch_is_click_free(pm_2_to_1, Pid::Osc1FmMode, &switches);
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

fn render_lr(s: &mut Synth, samples: usize) -> (Vec<f32>, Vec<f32>) {
    let mut l = vec![0.0; samples];
    let mut r = vec![0.0; samples];
    let mut start = 0;
    while start < samples {
        let end = (start + BLOCK).min(samples);
        s.process(&mut l[start..end], &mut r[start..end]);
        start = end;
    }
    (l, r)
}

#[test]
fn per_sample_path_matches_block_path() {
    // 2 > 1 PM renders on the block path. Adding feedback on Osc 3 (which runs, but is neither
    // heard nor modulating anything) switches the voice to the per-sample path: the output must
    // stay the same up to float rounding.
    let run = |fb3: bool| {
        let mut s = synth();
        with_modulator(&mut s);
        s.set_param(Pid::Osc1Unison, 3.0);
        s.set_param(Pid::Osc1Pos, 0.4);
        s.set_param(Pid::Fm2To1, 0.2);
        if fb3 {
            s.set_param(Pid::Fb3, 0.5);
        }
        s.prepare(SR, BLOCK);
        note_on(&mut s);
        render_lr(&mut s, 24_000)
    };
    let (a, b) = (run(false), run(true));
    let err = a.0.iter().chain(&a.1).zip(b.0.iter().chain(&b.1)).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(err < 1e-4, "per-sample path differs by {err}");
}

#[test]
fn upward_route_sidebands_follow_bessel() {
    // Osc 1 (not heard) modulates Osc 2 a fifth below it: one sample late, same spectrum.
    let mut s = synth();
    s.set_param(Pid::Osc1On, 0.0);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc1Semi, 7.0);
    s.set_param(Pid::Fm1To2, 0.15);
    s.prepare(SR, BLOCK);
    let (m, n) = spectrum(&mut s);
    let fm = 2f64.powf(7.0 / 12.0) * FC;
    assert_bessel(&m, n, fm, 10.0 * 0.15 * sine_amp());
    assert!(db(level_at(&m, n, fm) / level_at(&m, n, FC)) < -60.0, "modulator heard");
}

#[test]
fn feedback_turns_a_sine_into_a_saw_like_spectrum_and_stays_bounded() {
    let harmonics = |fb: f32| {
        let mut s = synth();
        s.set_param(Pid::Fb1, fb);
        s.prepare(SR, BLOCK);
        let (m, n) = spectrum(&mut s);
        let h1 = level_at(&m, n, FC);
        [2.0, 3.0, 4.0].map(|k| db(level_at(&m, n, k * FC) / h1))
    };
    let dry = harmonics(0.0);
    assert!(dry.iter().all(|h| *h < -80.0), "sine has harmonics: {dry:?}");
    let fb = harmonics(0.5);
    // Every harmonic present, falling with order (saw-like), not noise.
    assert!(fb[0] > -30.0 && fb[0] > fb[1] && fb[1] > fb[2] && fb[2] > -60.0, "feedback harmonics {fb:?}");
    // Full feedback in every mode stays finite and bounded.
    for mode in 0..3 {
        let mut s = synth();
        s.set_param(Pid::Fb1, 1.0);
        s.set_param(Pid::Fm1To2, 1.0);
        s.set_param(Pid::Fm2To3, 1.0);
        s.set_param(Pid::Fm3To1, 1.0);
        s.set_param(Pid::Osc2On, 1.0);
        s.set_param(Pid::Osc3On, 1.0);
        for p in [Pid::Osc1FmMode, Pid::Osc2FmMode, Pid::Osc3FmMode] {
            s.set_param(p, mode as f32);
        }
        s.prepare(SR, BLOCK);
        for (i, k) in [36u8, 72, 108].iter().enumerate() {
            s.queue_midi(i as u32, [0x90, *k, 127]);
        }
        let x = render(&mut s, 24_000);
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 2.0, "mode {mode}: peak {peak}");
    }
}

#[test]
fn feedback_on_and_off_does_not_click() {
    let mut s = synth();
    s.set_param(Pid::Osc1Pos, 0.5);
    s.prepare(SR, BLOCK);
    note_on(&mut s);
    let steady = render(&mut s, 9600);
    let typical = steady[4800..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    // The voice switches to the per-sample path in the first block after feedback goes on, and
    // back once the 10 ms ramp to 0 has ended (sample 480). At both points the amount is ~0, so
    // the waveform must continue like the dry one.
    for (fb, window) in [(0.4, 0..64), (0.0, 448..544)] {
        s.set_param(Pid::Fb1, fb);
        let x = render(&mut s, 4800);
        let worst = x[window].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(worst < typical * 1.2, "feedback {fb}: step {worst} vs typical {typical}");
    }
}

/// Osc 2 hard-synced to a silent Osc 1 at `note`, Osc 2 `ratio_semis` above, sine (pos 0) or saw.
fn synced(note: u8, ratio_semis: f32, pos: f32) -> Vec<f32> {
    let mut s = synth();
    s.set_param(Pid::Osc1On, 0.0);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc2Sync, 1.0);
    s.set_param(Pid::Osc2Semi, ratio_semis);
    s.set_param(Pid::Osc2Pos, pos);
    s.prepare(SR, BLOCK);
    s.queue_midi(0, [0x90, note, 100]);
    render(&mut s, 9600 + (1 << 16))[9600..].to_vec()
}

#[test]
fn hard_sync_locks_osc2_to_osc1s_period() {
    let x = synced(NOTE, 7.3, 0.0);
    let n = x.len();
    let m = bh_magnitudes(&x);
    let strongest = (1..8).map(|k| level_at(&m, n, k as f64 * FC)).fold(0.0, f64::max);
    // Osc 2's own (free-running) frequency is gone: only harmonics of Osc 1's 220 Hz remain.
    let free = FC * 2f64.powf(7.3 / 12.0);
    assert!(db(level_at(&m, n, free) / strongest) < -50.0, "free-running component left");
    assert!(db(level_at(&m, n, 1.5 * FC) / strongest) < -50.0, "inharmonic component");
}

#[test]
fn hard_sync_is_band_limited() {
    // A synced sine at a high pitch (E6): the naive reset is a hard step every master cycle
    // (aliases at -23 dB). The PolyBLEP correction brings them to about -38 dB.
    let f0 = 440.0 * 2f64.powf((88.0 - 69.0) / 12.0);
    let x = synced(88, 9.0, 0.0);
    let alias = schachtel_dsp::spectrum::alias_ratio_db(&x, f0, SR as f64);
    assert!(alias < -35.0, "alias {alias} dB");
}

#[test]
fn hard_sync_toggling_and_heavy_use_stay_clean() {
    // Osc 2 synced (unison 3, PM from noise on it, its level automated, bend glide), sync
    // toggled on and off mid-note: no step larger than the synced waveform's own, no NaN.
    let mut s = synth();
    s.set_param(Pid::Osc1On, 0.0);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc2Sync, 1.0);
    s.set_param(Pid::Osc2Semi, 7.3);
    s.set_param(Pid::Osc2Unison, 3.0);
    s.set_param(Pid::FmNoiseTo2, 0.02);
    s.prepare(SR, BLOCK);
    note_on(&mut s);
    let steady = render(&mut s, 9600);
    let typical = steady[4800..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    for (i, on) in [0.0, 1.0, 0.0, 1.0].into_iter().enumerate() {
        s.set_param(Pid::Osc2Sync, on);
        // Pitch glide up and back (bend), crossing mipmap levels, while toggling.
        let v = if i % 2 == 0 { 0x3FFF } else { 0x2000 };
        s.queue_midi(0, [0xE0, (v & 0x7F) as u8, (v >> 7) as u8]);
        let x = render(&mut s, 2400);
        let worst = x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(worst < typical * 1.6, "sync {on}: step {worst} vs typical {typical}");
    }
}

/// Alias ratio (dB) of Osc 1 (sine, note `note`) phase-modulated by Osc 2 at ratio 1 (silent)
/// with `amount`, at `quality` (0 Eco, 1 Normal, 2 High).
fn pm_alias_db(note: u8, amount: f32, quality: f32) -> f32 {
    let mut s = synth();
    s.set_param(Pid::Quality, quality);
    s.set_param(Pid::Fm2To1, amount);
    s.prepare(SR, BLOCK);
    s.queue_midi(0, [0x90, note, 100]);
    let x = render(&mut s, 9600 + (1 << 16));
    let f0 = 440.0 * 2f64.powf((note as f64 - 69.0) / 12.0);
    schachtel_dsp::spectrum::alias_ratio_db(&x[9600..], f0, SR as f64)
}

#[test]
fn oversampling_suppresses_fm_aliasing() {
    // PM index 5 on E7 (Carson bandwidth 0.39 fs): without oversampling (Eco) the sidebands fold
    // back at about -56 dB; Normal and High oversample this voice.
    let (eco, normal, high) = (pm_alias_db(100, 0.5, 0.0), pm_alias_db(100, 0.5, 1.0), pm_alias_db(100, 0.5, 2.0));
    assert!(eco > -60.0, "test case should alias without oversampling: {eco}");
    assert!(normal < -80.0 && high < -80.0, "eco {eco}, normal {normal}, high {high}");
    // Below the Normal threshold (0.33 fs) there is no oversampling and no audible aliasing
    // (Eco differs only by its linear interpolation, which on the decimated high-pitch mipmaps
    // (≥ 1024 samples per cycle) sits a few dB above Hermite, still below -80 dB).
    for (note, amt) in [(48u8, 0.1f32), (96, 0.4), (84, 1.0)] {
        let (e, n) = (pm_alias_db(note, amt, 0.0), pm_alias_db(note, amt, 1.0));
        assert!(e < -80.0 && n < -80.0 && (e - n).abs() < 6.0, "note {note} amount {amt}: eco {e}, normal {n}");
    }
}

#[test]
fn entering_oversampling_mid_note_does_not_click() {
    // A nearly pure sine (tiny PM) on E6; Quality switches Eco → High mid-note, so the voice
    // starts oversampling while its waveform stays the same. Without the crossfade the
    // decimator's ~2-sample delay would show as a step about twice the sine's own. Also when a
    // MIDI event splits the control block right after the switch (a 1-sample block).
    for split in [None, Some(1u32), Some(3)] {
        let mut s = synth();
        s.set_param(Pid::Fm2To1, 0.02);
        s.set_param(Pid::Quality, 0.0);
        s.prepare(SR, BLOCK);
        s.queue_midi(0, [0x90, 88, 100]);
        let steady = render(&mut s, 9600);
        let typical = steady[4800..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        s.set_param(Pid::Quality, 2.0);
        if let Some(at) = split {
            s.queue_midi(at, [0xB0, 7, 100]); // volume CC: ignored, only splits the block
        }
        let x = render(&mut s, 960);
        let worst = x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(worst < typical * 1.1, "split {split:?}: step {worst} vs {typical}");
    }
}

/// #74: FM with the modulator at half the carrier frequency (ratio 1:2) leaves DC on the
/// carrier (-36 dBFS here without the blocker); the per-voice DC blocker removes it.
#[test]
fn fm_one_to_two_has_no_dc() {
    let mut s = synth();
    s.set_param(Pid::Osc2Oct, -1.0); // modulator an octave below: sideband fc - 2·fm lands on 0 Hz
    s.set_param(Pid::Osc1FmMode, 1.0); // FM: the integrated (cosine) modulator puts the fold-over at 0 Hz in phase
    s.set_param(Pid::Fm2To1, 1.0);
    note_on(&mut s);
    let x = render(&mut s, 48_000);
    let tail = &x[24_000..];
    let mean = tail.iter().map(|&v| v as f64).sum::<f64>() / tail.len() as f64;
    let rms = (tail.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / tail.len() as f64).sqrt();
    assert!(rms > 0.01, "expected sound, rms {rms}");
    assert!(mean.abs() < 1e-3, "DC left after the blocker: {mean} (rms {rms})");
}

/// #74: the DC blocker (5 Hz) costs a low carrier almost nothing: a 30 Hz sine loses < 0.5 dB.
#[test]
fn dc_blocker_keeps_a_30_hz_carrier() {
    let level = |route: f32| {
        let mut s = synth();
        // A route from the noise into Osc 1 engages the blocker on Osc 1; at this tiny amount
        // the phase noise itself is far below the measured level.
        s.set_param(Pid::FmNoiseTo1, route);
        s.prepare(SR, BLOCK);
        s.queue_midi(0, [0x90, 23, 100]); // B0 ≈ 30.9 Hz
        let x = render(&mut s, 96_000);
        let t = &x[48_000..];
        (t.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / t.len() as f64).sqrt()
    };
    let (plain, blocked) = (level(0.0), level(1e-4));
    let loss = db(plain / blocked);
    assert!(loss.abs() < 0.5, "30 Hz loss {loss:.2} dB");
}

/// #74: when an FM route ends, the DC blocker keeps running for its hold and then blends back
/// to the unblocked signal; on a low note (where the blocked and unblocked signals differ most)
/// the end of the hold leaves no kink (measured: 20 ms fade ≈ 10× the steady second
/// difference, a hard switch ≈ 220×).
#[test]
fn dc_blocker_hold_ends_without_a_step() {
    let mut s = synth();
    s.set_param(Pid::FmNoiseTo1, 1e-4);
    s.prepare(SR, BLOCK);
    s.queue_midi(0, [0x90, 23, 100]); // B0 ≈ 30.9 Hz
    render(&mut s, 48_000);
    s.set_param(Pid::FmNoiseTo1, 0.0);
    let x = render(&mut s, 48_000); // the hold (0.5 s) ends inside this render
                                    // A kink shows in the second difference, which a 31 Hz sine keeps tiny. The window starts
                                    // after the route's own phase noise has gone and holds the end of the hold (~24_000).
    let d2 = |v: &[f32]| v.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max);
    let (base, worst) = (d2(&x[36_000..]), d2(&x[12_000..36_000]));
    assert!(worst < base * 30.0, "kink {worst} vs steady {base} around the end of the DC blocker hold");
}

/// #74: a voice reused for a new FM note starts its DC blocker clean (no thump from the last
/// note's state): its first 50 ms match a fresh synth's.
#[test]
fn reused_voice_starts_its_dc_blocker_clean() {
    let setup = |s: &mut Synth| {
        s.set_param(Pid::VoiceLimit, 1.0);
        s.set_param(Pid::Osc2Oct, -1.0);
        s.set_param(Pid::Osc1FmMode, 1.0);
        s.set_param(Pid::Fm2To1, 1.0);
        s.prepare(SR, BLOCK);
    };
    let mut fresh = synth();
    setup(&mut fresh);
    note_on(&mut fresh);
    let want = render(&mut fresh, 2400);
    let mut s = synth();
    setup(&mut s);
    s.queue_midi(0, [0x90, 45, 100]);
    render(&mut s, 24_000);
    s.queue_midi(0, [0x80, 45, 0]);
    render(&mut s, 96_000); // released and idle; its hold is frozen
    note_on(&mut s);
    let got = render(&mut s, 2400);
    let diff = got.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(diff < 1e-3, "reused voice differs from a fresh one by {diff}");
}

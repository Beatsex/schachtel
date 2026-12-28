//! High-rate (audio-rate) LFOs (#79): `lfoN_hi` runs the free rate 25x faster and switches the
//! modulation to a finer control rate while such an LFO is routed.

use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

const SR: f32 = 48_000.0;

fn render(s: &mut Synth, samples: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0; samples], vec![0.0; samples]);
    let mut pos = 0;
    while pos < samples {
        let n = (samples - pos).min(128);
        s.process(&mut l[pos..pos + n], &mut r[pos..pos + n]);
        pos += n;
    }
    l
}

/// Largest DFT magnitude within +-12 Hz of `hz`.
fn peak(x: &[f32], hz: f32) -> f32 {
    (-6..=6).map(|k| mag(x, hz + k as f32 * 2.0)).fold(0.0, f32::max)
}

/// Magnitude of the DFT at `hz` (Goertzel-free direct sum, Hann windowed).
fn mag(x: &[f32], hz: f32) -> f32 {
    let n = x.len();
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
        let a = std::f64::consts::TAU * hz as f64 * i as f64 / SR as f64;
        re += *v as f64 * w * a.cos();
        im -= *v as f64 * w * a.sin();
    }
    ((re * re + im * im).sqrt() * 2.0 / n as f64) as f32
}

fn setup(hi: bool, target: ModTarget, amount: f32) -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s.set_param(Pid::AmpSustain, 1.0);
    s.set_param(Pid::Lfo1Mode, 1.0); // Retrig: per-voice LFO
    s.set_param(Pid::Lfo1Sync, 0.0);
    s.set_param(Pid::Lfo1Rate, 20.0); // 20 Hz, or 500 Hz with the high-rate switch
    s.set_param(Pid::Lfo1Hi, if hi { 1.0 } else { 0.0 });
    if target == ModTarget::Flt1Cutoff {
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Cutoff, 1000.0);
        s.set_param(Pid::Flt1Res, 0.0);
    }
    s.set_mod_routes(&[ModRoute::new(ModSource::Lfo1, target, amount)]);
    s.queue_midi(0, [0x90, 83, 110]); // B5 = 987.77 Hz
    s
}

const F0: f32 = 987.766;

#[test]
fn pitch_route_makes_sidebands_at_the_lfo_rate() {
    let sideband = |hi: bool| {
        let mut s = setup(hi, ModTarget::Osc1Pitch, 0.1);
        let x = render(&mut s, 24_000);
        let x = &x[8_000..];
        let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt().max(1e-9);
        let lo = peak(x, F0 - 500.0) / rms;
        let hi_sb = peak(x, F0 + 500.0) / rms;
        (lo.max(hi_sb), peak(x, F0) / peak(x, F0 - 500.0).max(1e-9))
    };
    let (off, _) = sideband(false);
    let (on, carrier_over_sb) = sideband(true);
    assert!(on > 0.06, "500 Hz LFO should create strong FM sidebands, got {on}");
    assert!(off < 0.01, "20 Hz LFO must not reach F0 +- 500 Hz, got {off}");
    // Theory: peak deviation 2.4 st -> beta = F0 (2^0.2 - 1) / 500 = 0.274, J0/J1 = 7.3.
    assert!((carrier_over_sb - 7.3).abs() < 1.5, "J0/J1 off from theory: {carrier_over_sb}");
}

#[test]
fn cutoff_route_makes_sidebands_at_the_lfo_rate() {
    let sideband = |hi: bool| {
        let mut s = setup(hi, ModTarget::Flt1Cutoff, 0.25);
        let x = render(&mut s, 24_000);
        let x = &x[8_000..];
        let carrier = mag(x, F0).max(1e-9);
        (peak(x, F0 - 500.0).max(peak(x, F0 + 500.0))) / carrier
    };
    let off = sideband(false);
    let on = sideband(true);
    assert!(on > 5.0 * off.max(0.005) && on > 0.03, "cutoff sidebands: on={on}, off={off}");
}

#[test]
fn unrouted_hi_switch_is_bit_identical() {
    let run = |hi: bool| {
        let mut s = Synth::new();
        s.prepare(SR, 128);
        s.set_param(Pid::Lfo1Hi, if hi { 1.0 } else { 0.0 });
        s.set_mod_routes(&[ModRoute::new(ModSource::Lfo2, ModTarget::Osc1Pitch, 0.2)]);
        s.queue_midi(0, [0x90, 60, 100]);
        render(&mut s, 6_000)
    };
    assert_eq!(run(false), run(true));
}

#[test]
fn output_is_finite_and_buffer_size_independent() {
    for hi in [false, true] {
        buffer_independent(hi);
    }
}

fn buffer_independent(hi: bool) {
    let run = |chunk: usize| {
        let mut s = setup(hi, ModTarget::Osc1Pitch, 0.5);
        let n = 9_600;
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        let mut pos = 0;
        while pos < n {
            let m = (n - pos).min(chunk);
            s.process(&mut l[pos..pos + m], &mut r[pos..pos + m]);
            pos += m;
        }
        l
    };
    let a = run(128);
    let b = run(64);
    assert!(a.iter().all(|v| v.is_finite()));
    let first = a.iter().zip(&b).position(|(x, y)| x != y);
    assert_eq!(first, None, "output must not depend on host buffer size (multiples of the grid)");
}

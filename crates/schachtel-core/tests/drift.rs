//! Analog Drift: off is bit-identical, bounded pitch wander, per-voice independence,
//! determinism and the mod target.

use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn osc1_only() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s.set_param(Pid::Osc1On, 1.0);
    s.set_param(Pid::Osc2On, 0.0);
    s.set_param(Pid::Osc3On, 0.0);
    s.set_param(Pid::SubOn, 0.0);
    s.set_param(Pid::NoiseLevel, 0.0);
    s.set_param(Pid::AmpAttack, 0.0005);
    s.set_param(Pid::AmpSustain, 1.0);
    s.set_param(Pid::Osc1Level, 0.5);
    render(&mut s, 8);
    s
}

fn render(s: &mut Synth, blocks: usize) -> Vec<f32> {
    let mut l = vec![0.0f32; blocks * BLOCK];
    let mut r = vec![0.0f32; blocks * BLOCK];
    for b in 0..blocks {
        let a = b * BLOCK;
        s.process(&mut l[a..a + BLOCK], &mut r[a..a + BLOCK]);
    }
    l
}

/// Cents of each 0.25 s window of `x` relative to `hz`, from positive-going zero crossings.
fn window_cents(x: &[f32], hz: f32) -> Vec<f32> {
    x.chunks_exact(12_000)
        .map(|w| {
            let mut c = Vec::new();
            for i in 1..w.len() {
                if w[i - 1] <= 0.0 && w[i] > 0.0 {
                    c.push((i - 1) as f32 - w[i - 1] / (w[i] - w[i - 1]));
                }
            }
            let f = SR * (c.len() - 1) as f32 / (c[c.len() - 1] - c[0]);
            1200.0 * (f / hz).log2()
        })
        .collect()
}

fn four_seconds(drift: f32, mac: bool) -> Vec<f32> {
    let mut s = osc1_only();
    if mac {
        s.set_param(Pid::Macro1, 1.0);
        s.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Drift, drift)]);
    } else {
        s.set_param(Pid::Drift, drift);
    }
    s.queue_midi(0, [0x90, 69, 100]);
    render(&mut s, 4 * 48_000 / BLOCK)
}

fn spread(c: &[f32]) -> (f32, f32) {
    let c = &c[1..];
    (c.iter().cloned().fold(f32::MAX, f32::min), c.iter().cloned().fold(f32::MIN, f32::max))
}

#[test]
fn drift_zero_is_bit_identical() {
    // Same patch; one synth had drift raised and lowered again before any note.
    let a = four_seconds(0.0, false);
    let mut s = osc1_only();
    s.set_param(Pid::Drift, 1.0);
    render(&mut s, 4);
    s.set_param(Pid::Drift, 0.0);
    render(&mut s, 400);
    s.queue_midi(0, [0x90, 69, 100]);
    let b = render(&mut s, 4 * 48_000 / BLOCK);
    // Fresh synth for the same timeline: notes start at the same sample offset.
    let mut f = osc1_only();
    render(&mut f, 404);
    f.queue_midi(0, [0x90, 69, 100]);
    let c = render(&mut f, 4 * 48_000 / BLOCK);
    assert!(b.iter().zip(&c).all(|(x, y)| x.to_bits() == y.to_bits()), "drift 0 changed the render");
    assert!(a.iter().all(|v| v.is_finite()));
}

#[test]
fn drift_one_wanders_within_bounds() {
    let off = window_cents(&four_seconds(0.0, false), 440.0);
    let (olo, ohi) = spread(&off);
    assert!(olo.abs() < 0.5 && ohi.abs() < 0.5, "drift 0 not steady: {olo}..{ohi}");
    let on = window_cents(&four_seconds(1.0, false), 440.0);
    let (lo, hi) = spread(&on);
    eprintln!("drift 1: cents {lo:.2} .. {hi:.2}");
    assert!(lo > -12.0 && hi < 12.0, "out of bounds: {lo}..{hi}");
    assert!(hi - lo > 1.0, "drift is constant: {lo}..{hi}");
}

#[test]
fn successive_voices_drift_differently() {
    // Voices of a chord get consecutive note counters, so their seeds differ: the same pitch
    // played as the 1st and as the 2nd note must wander differently.
    let first = window_cents(&four_seconds(1.0, false), 440.0);
    let mut s = osc1_only();
    s.set_param(Pid::Drift, 1.0);
    s.queue_midi(0, [0x90, 40, 100]);
    render(&mut s, 8);
    s.queue_midi(0, [0x80, 40, 0]);
    render(&mut s, 2000);
    s.queue_midi(0, [0x90, 69, 100]);
    let second = window_cents(&render(&mut s, 4 * 48_000 / BLOCK), 440.0);
    let d: f32 = first.iter().zip(&second).skip(1).map(|(a, b)| (a - b).abs()).sum();
    assert!(d > 1.0, "voices drift identically: {first:?} vs {second:?}");
}

#[test]
fn drift_is_deterministic() {
    let a = four_seconds(1.0, false);
    let b = four_seconds(1.0, false);
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

#[test]
fn drift_mod_target_raises_deviation() {
    let (lo, hi) = spread(&window_cents(&four_seconds(1.0, true), 440.0));
    assert!(hi - lo > 1.0, "mod target had no effect: {lo}..{hi}");
    assert!(lo > -12.0 && hi < 12.0);
}

// ---- chunking independence, bit-identity with voices sounding, other sources ----------------

/// Renders `total` samples of note 69 at drift 1 using `block`-sized host buffers; `cc_at` adds an
/// unmapped CC event at that sample offset of the first block that contains it.
fn chunked(block: usize, total: usize, cc_at: Option<usize>) -> Vec<f32> {
    chunked_at(block, total, cc_at, 1.0)
}

fn chunked_at(block: usize, total: usize, cc_at: Option<usize>, drift: f32) -> Vec<f32> {
    let mut s = Synth::new();
    s.prepare(SR, block.max(BLOCK));
    s.set_param(Pid::Osc1On, 1.0);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Osc3On, 1.0);
    s.set_param(Pid::SubOn, 1.0);
    s.set_param(Pid::AmpAttack, 0.0005);
    s.set_param(Pid::AmpSustain, 1.0);
    s.set_param(Pid::Drift, drift);
    // Settle the amount smoother (10 ms) before the note, in fixed 128 blocks, so the staircase
    // of an amount ramp does not enter the comparison.
    render(&mut s, 8);
    let mut out = Vec::new();
    let mut l = vec![0.0f32; block];
    let mut r = vec![0.0f32; block];
    let mut done = 0;
    while done < total {
        if done == 0 {
            s.queue_midi(0, [0x90, 69, 100]);
        }
        if let Some(c) = cc_at {
            if (done..done + block).contains(&c) {
                s.queue_midi((c - done) as u32, [0xB0, 20, 64]);
            }
        }
        s.process(&mut l, &mut r);
        out.extend_from_slice(&l);
        done += block;
    }
    out.truncate(total);
    out
}

/// Positive-going zero-crossing times of `x` in samples.
fn crossings(x: &[f32]) -> Vec<f32> {
    (1..x.len())
        .filter(|&i| x[i - 1] <= 0.0 && x[i] > 0.0)
        .map(|i| (i - 1) as f32 - x[i - 1] / (x[i] - x[i - 1]))
        .collect()
}

// Drift holds its pitch constant within each chunk (the value at the chunk end), so the
// staircase differs a little between chunkings: the output differs by ~2e-4 (-75 dB) after
// 0.6 s, whereas at drift 0 it is bit-level identical. A drift step landing at a different
// sample or at another speed (the bug this guards against: stepping once per chunk) moves the
// pitch by cents and the samples by 0.1 or more, hence the tolerances below.
#[test]
fn drift_does_not_depend_on_host_buffer_size() {
    let n = 30_000;
    let base = chunked(128, n, None);
    let bc = crossings(&base);
    for (name, other) in [
        ("100", chunked(100, n, None)),
        ("37", chunked(37, n, None)),
        ("128 + CC at 5000", chunked(128, n, Some(5000))),
        ("100 + CC at 5033", chunked(100, n, Some(5033))),
    ] {
        let max_diff = base.iter().zip(&other).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(max_diff < 1e-3, "{name}: samples differ by {max_diff}");
        let oc = crossings(&other);
        assert_eq!(bc.len(), oc.len(), "{name}: crossing count");
        let mean = bc.iter().zip(&oc).map(|(a, b)| (a - b).abs()).sum::<f32>() / bc.len() as f32;
        assert!(mean < 0.05, "{name}: zero crossings differ by {mean} samples on average");
    }
}

/// Mean period in samples over the positive-going zero crossings of `x`.
fn mean_period(x: &[f32]) -> f32 {
    let mut c = Vec::new();
    for i in 1..x.len() {
        if x[i - 1] <= 0.0 && x[i] > 0.0 {
            c.push((i - 1) as f32 - x[i - 1] / (x[i] - x[i - 1]));
        }
    }
    (c[c.len() - 1] - c[0]) / (c.len() - 1) as f32
}

fn macro_route(amount: f32, macro1: f32) -> Vec<f32> {
    let mut s = osc1_only();
    s.set_param(Pid::Drift, 0.0);
    s.set_param(Pid::Macro1, macro1);
    s.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Drift, amount)]);
    s.queue_midi(0, [0x90, 69, 100]);
    render(&mut s, 2 * 48_000 / BLOCK)
}

#[test]
fn drift_amount_clamped_to_zero_is_bit_identical() {
    // Route -1 with Macro1 = 1 pulls the amount to -1, clamped to 0; with Macro1 = 0 it adds 0.
    let a = macro_route(-1.0, 1.0);
    let b = macro_route(-1.0, 0.0);
    assert!(a.iter().any(|v| v.abs() > 0.01));
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

#[test]
fn drift_ramped_to_zero_has_the_exact_zero_drift_period() {
    let mut s = osc1_only();
    s.set_param(Pid::Drift, 0.5);
    s.queue_midi(0, [0x90, 69, 100]);
    render(&mut s, 24_000 / BLOCK);
    s.set_param(Pid::Drift, 0.0);
    render(&mut s, 2 * 48_000 / BLOCK); // let the smoother settle
    let tail = render(&mut s, 48_000 / BLOCK);
    let reference = four_seconds(0.0, false);
    let (p, p0) = (mean_period(&tail), mean_period(&reference[48_000..]));
    assert!((p - p0).abs() < 1e-3, "period {p} vs {p0}");
}

fn only_osc(osc: u8) -> Synth {
    let mut s = osc1_only();
    s.set_param(Pid::Osc1On, if osc == 1 { 1.0 } else { 0.0 });
    s.set_param(Pid::Osc2On, if osc == 2 { 1.0 } else { 0.0 });
    s.set_param(Pid::Osc3On, if osc == 3 { 1.0 } else { 0.0 });
    s.set_param(Pid::Osc2Level, 0.5);
    s.set_param(Pid::Osc3Level, 0.5);
    s
}

fn cents_spread(mut s: Synth, note: u8, hz: f32) -> (f32, f32) {
    s.queue_midi(0, [0x90, note, 100]);
    spread(&window_cents(&render(&mut s, 4 * 48_000 / BLOCK), hz))
}

#[test]
fn osc2_and_osc3_drift_too() {
    let cents = |osc: u8, drift: f32| {
        let mut s = only_osc(osc);
        s.set_param(Pid::Drift, drift);
        s.queue_midi(0, [0x90, 69, 100]);
        window_cents(&render(&mut s, 4 * 48_000 / BLOCK), 440.0)
    };
    for osc in [2u8, 3] {
        let (off, on) = (cents(osc, 0.0), cents(osc, 1.0));
        let dev: Vec<f32> = on.iter().zip(&off).map(|(a, b)| a - b).collect();
        let m = dev.iter().skip(1).fold(0.0f32, |m, d| m.max(d.abs()));
        assert!(m > 0.3 && m < 11.5, "osc {osc} deviation from drift 0: {dev:?}");
    }
}

#[test]
fn sub_drifts_only_when_it_follows_osc1() {
    let sub_only = |track_note: bool| {
        let mut s = osc1_only();
        s.set_param(Pid::Osc1On, 0.0);
        s.set_param(Pid::SubOn, 1.0);
        s.set_param(Pid::SubLevel, 0.5);
        s.set_param(Pid::SubTrack, if track_note { 1.0 } else { 0.0 });
        s.set_param(Pid::Drift, 1.0);
        cents_spread(s, 69, 220.0)
    };
    let (flo, fhi) = sub_only(false);
    assert!(fhi - flo > 1.0, "sub following Osc 1 does not drift: {flo}..{fhi}");
    let (nlo, nhi) = sub_only(true);
    assert!(nhi - nlo < 0.5, "sub on the played note drifts: {nlo}..{nhi}");
}

#[test]
fn drift_with_positive_route_stays_within_the_bound() {
    let mut s = osc1_only();
    s.set_param(Pid::Drift, 1.0);
    s.set_param(Pid::Macro1, 1.0);
    s.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Drift, 1.0)]);
    let (lo, hi) = cents_spread(s, 69, 440.0);
    // 8 ct wander + 3 ct fixed offset.
    assert!(lo > -11.5 && hi < 11.5, "beyond the 11 ct bound: {lo}..{hi}");
}

#[test]
fn host_buffer_size_noise_exists_without_drift_too() {
    // Reference for the tolerance above: the same comparison at drift 0.
    let a = chunked_at(128, 30_000, None, 0.0);
    let b = chunked_at(37, 30_000, None, 0.0);
    let m = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    let (ca, cb) = (crossings(&a), crossings(&b));
    let mean = ca.iter().zip(&cb).map(|(a, b)| (a - b).abs()).sum::<f32>() / ca.len() as f32;
    eprintln!("drift 0, block 37 vs 128: max sample diff {m}, mean crossing diff {mean}");
    assert!(m < 1e-5);
}

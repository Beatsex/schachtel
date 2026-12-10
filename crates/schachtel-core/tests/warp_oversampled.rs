//! Phase warps must also apply on the oversampled (2x, stepped) wavetable path: Quality High, or
//! high notes at Normal. Before the fix the stepped kernel skipped the warp slots.

use schachtel_core::{Pid, Synth};

const SR: f32 = 48_000.0;
const NOTE: u8 = 84;
const BLOCKS: usize = 64;
const BLOCK: usize = 128;

fn render(quality: f32, mode: u32, amt: f32) -> Vec<f32> {
    render_with(quality, mode, amt, |_| {})
}

fn render_with(quality: f32, mode: u32, amt: f32, extra: impl FnOnce(&mut Synth)) -> Vec<f32> {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s.set_param(Pid::Quality, quality);
    extra(&mut s);
    s.set_param(Pid::Osc1Pos, 0.5);
    s.set_param(Pid::Osc1Warp1Mode, mode as f32);
    s.set_param(Pid::Osc1Warp1Amt, amt);
    s.queue_midi(0, [0x90, NOTE, 110]);
    let mut out = vec![0.0f32; BLOCKS * BLOCK];
    let mut r = vec![0.0f32; BLOCK];
    for b in 0..BLOCKS {
        s.process(&mut out[b * BLOCK..(b + 1) * BLOCK], &mut r);
    }
    // Skip the attack / crossfade into 2x.
    out.split_off(BLOCKS * BLOCK / 2)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Level (linear) of harmonic `k` of `f0` via a single-bin DFT.
fn harmonic(x: &[f32], f0: f32, k: usize) -> f32 {
    let w = std::f32::consts::TAU * f0 * k as f32 / SR;
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let a = (w * i as f32) as f64;
        re += *v as f64 * a.cos();
        im += *v as f64 * a.sin();
    }
    (re.hypot(im) * 2.0 / x.len() as f64) as f32
}

#[test]
fn warps_apply_on_the_oversampled_path() {
    let f0 = 440.0 * 2f32.powf((NOTE as f32 - 69.0) / 12.0);
    // Harmonic fingerprint (the time-domain difference is not used: the 2x path has a different
    // latency and band limit).
    let harms = |x: &[f32], n: usize| -> Vec<f32> { (1..=n).map(|k| harmonic(x, f0, k)).collect() };
    let dist = |a: &[f32], b: &[f32]| -> f32 { a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum() };
    let mut fails: Vec<String> = Vec::new();
    for mode in 1..=9u32 {
        let eco = render(0.0, mode, 0.6);
        let eco_h = harms(&eco, 4);
        let eco_dry = render(0.0, mode, 0.0);
        let eco_shift: f32 = harms(&eco, 12).iter().zip(harms(&eco_dry, 12)).map(|(a, b)| (a - b).abs()).sum();
        assert!(eco_shift > 0.01, "mode {mode}: warp must change the Eco spectrum, {eco_shift}");
        for (name, q) in [("Normal", 1.0), ("High", 2.0)] {
            let warped = render(q, mode, 0.6);
            let dry = render(q, mode, 0.0);
            // The warp is audible on the 2x path: about as far from the unwarped patch as Eco is.
            let shift: f32 = harms(&warped, 12).iter().zip(harms(&dry, 12)).map(|(a, b)| (a - b).abs()).sum();
            if shift <= 0.25 * eco_shift {
                fails.push(format!("mode {mode} {name}: warp inaudible on 2x path ({shift} vs {eco_shift})"));
            }
            // The warped 2x render is clearly closer to the warped Eco render than the unwarped
            // one is (fails if the warp is skipped on the 2x path).
            let d_warped = dist(&harms(&warped, 4), &eco_h);
            let d_dry = dist(&harms(&dry, 4), &eco_h);
            if d_warped >= 0.5 * d_dry {
                fails.push(format!("mode {mode} {name}: warped {d_warped} vs unwarped {d_dry} from Eco"));
            }
            // And it matches the Eco render: overall level and the lowest harmonics agree (Eco and
            // 2x pick different band limits for the upper ones).
            let (rw, re) = (rms(&warped), rms(&eco));
            if (rw - re).abs() >= 0.1 * re {
                fails.push(format!("mode {mode} {name}: rms {rw} vs Eco {re}"));
            }
            for (k, (w, e)) in harms(&warped, 4).iter().zip(&eco_h).enumerate() {
                if (w - e).abs() >= 0.25 * e + 0.01 {
                    fails.push(format!("mode {mode} {name}: harmonic {} {w} vs Eco {e}", k + 1));
                }
            }
        }
    }
    assert!(fails.is_empty(), "{} failing cases:\n{}", fails.len(), fails.join("\n"));
}

#[test]
fn unwarped_oversampled_matches_zero_amount_warp() {
    // A warp at amount 0 takes the unwarped branch. At High with a PM route from Osc 2 (and a
    // variant with hard sync on Osc 2) both renders go through begin_steps / step / sync_reset
    // and must be bit-identical (and finite).
    let pm = |s: &mut Synth| {
        s.set_param(Pid::Osc2On, 1.0);
        s.set_param(Pid::Fm2To1, 0.3);
    };
    let sync = |s: &mut Synth| {
        pm(s);
        s.set_param(Pid::Osc2Sync, 1.0);
    };
    for (name, extra) in [("pm", &pm as &dyn Fn(&mut Synth)), ("sync", &sync)] {
        let base = render_with(2.0, 0, 0.0, extra);
        for mode in 1..=9u32 {
            let zero = render_with(2.0, mode, 0.0, extra);
            assert_eq!(base.len(), zero.len());
            for (i, (a, b)) in base.iter().zip(&zero).enumerate() {
                assert_eq!(a.to_bits(), b.to_bits(), "{name} mode {mode} sample {i}");
            }
        }
        assert!(rms(&base) > 0.01 && base.iter().all(|x| x.is_finite()), "{name}");
    }
}

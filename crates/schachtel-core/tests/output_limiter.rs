//! The safety limiter on the final output: a hot patch never exceeds the ceiling. (Below the
//! ceiling it passes bit-identical: `schachtel-dsp` unit test plus the unchanged golden render.)

use schachtel_core::{Pid, Synth};
use schachtel_dsp::output::LIMIT_CEILING;

fn render(s: &mut Synth, blocks: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; 128], vec![0.0f32; 128]);
    let mut out = Vec::with_capacity(blocks * 256);
    for _ in 0..blocks {
        s.process(&mut l, &mut r);
        out.extend_from_slice(&l);
        out.extend_from_slice(&r);
    }
    out
}

fn chord(s: &mut Synth) {
    for n in [36u8, 48, 55, 60, 64, 67, 72, 79] {
        s.queue_midi(0, [0x90, n, 127]);
    }
}

#[test]
fn hot_patch_stays_below_the_ceiling() {
    let mut s = Synth::new();
    s.prepare(48_000.0, 128);
    for (on, lvl) in [(Pid::Osc1On, Pid::Osc1Level), (Pid::Osc2On, Pid::Osc2Level), (Pid::Osc3On, Pid::Osc3Level)] {
        s.set_param(on, 1.0);
        s.set_param(lvl, 1.0);
    }
    s.set_param(Pid::Gain, 2.0);
    chord(&mut s);
    let out = render(&mut s, 400);
    let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(out.iter().all(|x| x.is_finite()));
    assert!(peak <= LIMIT_CEILING + 1.0e-6, "peak {peak} above the ceiling {LIMIT_CEILING}");
    assert!(peak > 0.9 * LIMIT_CEILING, "the patch should hit the limiter (peak {peak})");
}

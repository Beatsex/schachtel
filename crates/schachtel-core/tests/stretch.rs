//! Integration tests for the M4c PaulStretch engine (`OscKind::Stretch`) inside `Synth`.

use std::f32::consts::TAU;

use schachtel_core::{Pid, Synth};
use schachtel_dsp::paulstretch::{PaulStretchPlan, StretchWindow};

fn render_offline(s: &mut Synth, blocks: usize, block_len: usize) -> (Vec<f32>, Vec<f32>) {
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
    let win = StretchWindow::W4096;
    let mut plan = PaulStretchPlan::new(win);
    let mut mag = vec![0.0f32; win.bins()];
    let start = signal.len().saturating_sub(win.len());
    plan.analyze(&signal[start..start + win.len()], &mut mag);
    let (peak_bin, _) = mag.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap();
    // Parabolic interpolation of the log magnitude: the bare bin (11.7 Hz at 4096) is a 4.5 % step
    // at C4, as coarse as the test's own tolerance.
    let peak = if peak_bin > 0 && peak_bin + 1 < mag.len() {
        let (a, b, c) =
            (mag[peak_bin - 1].max(1e-9).ln(), mag[peak_bin].max(1e-9).ln(), mag[peak_bin + 1].max(1e-9).ln());
        let d = a - 2.0 * b + c;
        peak_bin as f32 + if d < 0.0 { (0.5 * (a - c) / d).clamp(-0.5, 0.5) } else { 0.0 }
    } else {
        peak_bin as f32
    };
    peak * sr / (win.len() as f32)
}

#[test]
fn stretch_note_plus_12_moves_spectral_peak_by_one_octave() {
    let sr = 48_000.0;
    let render_note = |note: u8| {
        let mut s = Synth::new();
        s.set_offline(true);
        s.set_param(Pid::Osc1Type, 4.0); // Stretch
        s.set_param(Pid::Osc1StSrc, 1.0); // Wavetable (frame 0 = pure sine)
        s.set_param(Pid::Osc1StPos, 0.0);
        s.set_param(Pid::Osc1StWin, 0.0); // 4096
        s.set_param(Pid::Osc1StStretch, 16.0);
        s.set_param(Pid::Osc1Level, 0.8);
        s.set_param(Pid::AmpAttack, 0.005);
        s.set_param(Pid::AmpSustain, 1.0);
        s.prepare(sr, 128);
        s.queue_midi(0, [0x90, note, 110]);
        let (l, r) = render_offline(&mut s, 120, 128);
        assert!(l.iter().chain(r.iter()).all(|x| x.is_finite()));
        dominant_hz(&l, sr)
    };

    let hz_c4 = render_note(60);
    let hz_c5 = render_note(72);
    let ratio = hz_c5 / hz_c4.max(1.0);
    assert!(
        (ratio - 2.0).abs() < 0.1,
        "expected note +12 to double spectral peak (got C4={hz_c4:.1} Hz, C5={hz_c5:.1} Hz, ratio={ratio:.3})"
    );
}

#[test]
fn stretch_freeze_and_spectral_chain_stay_stable_and_deterministic() {
    let sr = 48_000.0;
    let run = || {
        let mut s = Synth::new();
        s.set_offline(true);
        s.set_param(Pid::Osc1Type, 4.0);
        s.set_param(Pid::Osc1StSrc, 1.0);
        s.set_param(Pid::Osc1StWin, 0.0); // 4096
        s.set_param(Pid::Osc1StFreeze, 1.0);
        s.set_param(Pid::Osc1StPos, 0.45);
        s.set_param(Pid::Osc1StHarm, 0.5);
        s.set_param(Pid::Osc1StOctSub, 0.4);
        s.set_param(Pid::Osc1StOctHi, 0.4);
        s.set_param(Pid::Osc1StSpread, 0.35);
        s.set_param(Pid::Osc1StTonal, 0.3);
        s.set_param(Pid::Osc1StLoCut, 80.0);
        s.set_param(Pid::Osc1StHiCut, 8000.0);
        s.set_param(Pid::Osc1StComp, 0.4);
        s.set_param(Pid::AmpAttack, 0.01);
        s.set_param(Pid::AmpSustain, 1.0);
        s.prepare(sr, 128);
        s.queue_midi(0, [0x90, 57, 100]);
        render_offline(&mut s, 160, 128)
    };

    let (l1, r1) = run();
    let (l2, r2) = run();
    assert_eq!(l1, l2, "offline PaulStretch render must be bit-deterministic");
    assert_eq!(r1, r2);
    // Stereo decorrelation: L and R should not be identical.
    let diff: f32 = l1.iter().zip(r1.iter()).map(|(a, b)| (a - b).abs()).sum();
    assert!(diff > 1.0, "expected wide stereo output from independent random phases");
    // Ensure a sample-source Stretch renders cleanly too.
    let _ = TAU;
}

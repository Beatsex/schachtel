//! Sub oscillator: extended shapes, octave shift, coarse, pitch source, phase modes.

use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

/// Synth with only the sub audible (sine, -1 oct from Osc 1, full level, instant attack).
fn sub_only() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s.set_param(Pid::Osc1On, 0.0);
    s.set_param(Pid::SubOn, 1.0);
    s.set_param(Pid::SubLevel, 1.0);
    s.set_param(Pid::AmpAttack, 0.0005);
    s.set_param(Pid::AmpSustain, 1.0);
    // Let the 5 ms source on/off fades settle before the first note.
    render(&mut s, 4);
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

fn note(s: &mut Synth, n: u8, blocks: usize) -> Vec<f32> {
    s.queue_midi(0, [0x90, n, 100]);
    render(s, blocks)
}

/// Fundamental from positive-going zero crossings (skips the first 2048 samples).
fn hz(x: &[f32]) -> f32 {
    let x = &x[2048..];
    let mut c = Vec::new();
    for i in 1..x.len() {
        if x[i - 1] <= 0.0 && x[i] > 0.0 {
            c.push((i - 1) as f32 - x[i - 1] / (x[i] - x[i - 1]));
        }
    }
    SR * (c.len() - 1) as f32 / (c[c.len() - 1] - c[0])
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

fn close(a: f32, b: f32) -> bool {
    (a / b - 1.0).abs() < 0.002
}

#[test]
fn defaults_follow_osc1_one_octave_down() {
    let mut s = sub_only();
    assert!(close(hz(&note(&mut s, 69, 80)), 220.0));
    // Osc 1 octave up moves the sub along (pitch source Osc 1) …
    let mut s = sub_only();
    s.set_param(Pid::Osc1Oct, 1.0);
    assert!(close(hz(&note(&mut s, 69, 80)), 440.0));
    // … but not when it follows the note.
    let mut s = sub_only();
    s.set_param(Pid::Osc1Oct, 1.0);
    s.set_param(Pid::SubTrack, 1.0);
    assert!(close(hz(&note(&mut s, 69, 80)), 220.0));
}

#[test]
fn octave_shift_and_coarse_transpose() {
    for (oct, shift, coarse, want) in [
        (0.0, 1.0, 0.0, 440.0),  // -1 + 1 = 0 oct
        (0.0, 2.0, 0.0, 880.0),  // +1 oct
        (1.0, -2.0, 0.0, 27.5),  // -2 - 2 = -4 oct
        (1.0, -3.0, 0.0, 27.5),  // clamped at -4 oct
        (0.0, 0.0, 7.0, 329.63), // -1 oct + fifth
        (0.0, 0.0, -12.0, 110.0),
    ] {
        let mut s = sub_only();
        s.set_param(Pid::SubOct, oct);
        s.set_param(Pid::SubOctShift, shift);
        s.set_param(Pid::SubCoarse, coarse);
        let f = hz(&note(&mut s, 69, 120));
        assert!(close(f, want), "oct {oct} shift {shift} coarse {coarse}: {f} Hz, want {want}");
    }
}

#[test]
fn sub_pitch_mod_target_transposes() {
    let mut s = sub_only();
    s.set_param(Pid::Macro1, 1.0);
    // Amount 0.5 × 24 st = +12 st.
    s.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::SubPitch, 0.5)]);
    assert!(close(hz(&note(&mut s, 69, 80)), 440.0));
}

#[test]
fn extended_shapes_play_and_differ() {
    let mut base = sub_only();
    let sine = note(&mut base, 45, 40);
    for x in [1.0, 2.0] {
        let mut s = sub_only();
        s.set_param(Pid::SubShapeX, x);
        let y = note(&mut s, 45, 40);
        assert!(y.iter().all(|v| v.is_finite() && v.abs() < 1.5));
        assert!(rms(&y[2048..]) > 0.1, "shape {x} silent");
        let diff: f32 = sine.iter().zip(&y).map(|(a, b)| (a - b).abs()).sum();
        assert!(diff > 1.0, "shape {x} sounds like the sine");
    }
}

#[test]
fn start_phase_sets_the_first_half_cycle() {
    // 220 Hz sub: phase 0.25 starts at the positive peak, 0.75 at the negative one.
    let first = |phase: f32| {
        let mut s = sub_only();
        s.set_param(Pid::SubPhase, phase);
        note(&mut s, 69, 1)[..40].iter().sum::<f32>()
    };
    assert!(first(0.25) > 1.0);
    assert!(first(0.75) < -1.0);
}

#[test]
fn random_phase_differs_per_note() {
    let mut s = sub_only();
    s.set_param(Pid::SubPhaseMode, 2.0);
    let a = note(&mut s, 69, 1)[..40].iter().sum::<f32>();
    s.queue_midi(0, [0x80, 69, 0]);
    render(&mut s, 100);
    let b = note(&mut s, 69, 1)[..40].iter().sum::<f32>();
    assert!((a - b).abs() > 0.5, "two random starts look the same: {a} {b}");
}

#[test]
fn contiguous_continues_the_previous_note() {
    // Two MPE voices on the same note, the second starting half a sub cycle later: Retrigger
    // starts it in anti-phase (cancels), Contiguous takes the first voice's phase (adds up).
    let level = |mode: f32| {
        let mut s = sub_only();
        s.set_param(Pid::Mpe, 1.0);
        s.set_param(Pid::SubPhaseMode, mode);
        s.queue_midi(0, [0x91, 69, 100]);
        s.queue_midi(109, [0x92, 69, 100]); // 220 Hz: half a cycle = 109.09 samples
        let y = render(&mut s, 40);
        rms(&y[2048..])
    };
    let (retrig, contiguous) = (level(0.0), level(1.0));
    assert!(contiguous > 10.0 * retrig, "retrigger {retrig}, contiguous {contiguous}");
}

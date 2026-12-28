//! Scan Rate, Phase Memory and the initial-phase target (#92).

use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;
const NOTE: u8 = 57;

fn synth(setup: impl Fn(&mut Synth)) -> Synth {
    let mut s = Synth::new();
    setup(&mut s);
    s.prepare(SR, BLOCK);
    s
}

fn render(s: &mut Synth, n: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for start in (0..n).step_by(BLOCK) {
        let end = (start + BLOCK).min(n);
        s.process(&mut l[start..end], &mut r[start..end]);
    }
    assert!(l.iter().chain(&r).all(|v| v.is_finite()));
    l
}

fn rms_diff(a: &[f32], b: &[f32]) -> f32 {
    (a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>() / a.len() as f32).sqrt()
}

#[test]
fn scan_rate_moves_the_position_and_zero_changes_nothing() {
    let note = |setup: &dyn Fn(&mut Synth)| {
        let mut s = synth(|s| {
            s.set_param(Pid::Osc1Pos, 0.0);
            setup(s);
        });
        s.queue_midi(0, [0x90, NOTE, 100]);
        render(&mut s, 48_000)
    };
    let still = note(&|_| {});
    let still2 = note(&|s| s.set_param(Pid::Osc1Scan, 0.0));
    assert_eq!(still, still2);
    let scanning = note(&|s| s.set_param(Pid::Osc1Scan, 2.0));
    assert!(rms_diff(&still, &scanning) > 0.01, "scan changed nothing");
    let backwards = note(&|s| s.set_param(Pid::Osc1Scan, -2.0));
    assert!(backwards.iter().all(|v| v.abs() <= 1.5));
}

#[test]
fn initial_phase_target_shifts_the_start_of_the_note() {
    let start = |amount: f32| {
        let mut s = synth(|s| s.set_param(Pid::Osc1Pos, 0.0));
        s.set_mod_routes(&[ModRoute::new(ModSource::Fixed, ModTarget::Osc1InitPhase, amount)]);
        s.queue_midi(0, [0x90, NOTE, 100]);
        render(&mut s, 4096)
    };
    let plain: f32 = start(0.0)[..100].iter().sum();
    let half: f32 = start(0.5)[..100].iter().sum();
    assert!(plain > 0.0 && half < 0.0, "plain {plain}, half-cycle shift {half}");
    // Same note again is repeatable.
    assert_eq!(start(0.5), start(0.5));
}

#[test]
fn phase_memory_continues_the_previous_notes_phase() {
    let second_note = |mem: bool| {
        let mut s = synth(|s| {
            s.set_param(Pid::Osc1Pos, 0.0);
            s.set_param(Pid::Osc1PhaseMem, if mem { 1.0 } else { 0.0 });
        });
        s.queue_midi(0, [0x90, NOTE, 100]);
        render(&mut s, 5000);
        s.queue_midi(0, [0x80, NOTE, 0]);
        render(&mut s, 48_000);
        s.queue_midi(0, [0x90, NOTE, 100]);
        render(&mut s, 2048)
    };
    let off = second_note(false);
    let on = second_note(true);
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    assert!(
        rms_diff(&off, &on) > 0.2 * rms(&off),
        "phase memory changed nothing: rms {} diff {}",
        rms(&off),
        rms_diff(&off, &on)
    );
    assert_eq!(on, second_note(true));
}

//! Global voice control: per-note random offsets, envelope/LFO scaling, silence on transport stop.
use schachtel_core::{Pid, Synth, Transport};

const SR: f32 = 48_000.0;

fn render(s: &mut Synth, n: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
    for (a, b) in l.chunks_mut(128).zip(r.chunks_mut(128)) {
        s.process(a, b);
    }
    (l, r)
}

fn note(setup: impl FnOnce(&mut Synth)) -> (Vec<f32>, Vec<f32>) {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    setup(&mut s);
    s.queue_midi(0, [0x90, 60, 100]);
    render(&mut s, 9600)
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum()
}

#[test]
fn each_random_amount_changes_the_note() {
    let dry = note(|_| {});
    for pid in [Pid::VoicePanRand, Pid::VoiceDetuneRand, Pid::VoiceEnvRand] {
        assert!(note(|s| s.set_param(pid, 1.0)) != dry, "{pid:?}");
    }
    let flt = |s: &mut Synth| {
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Cutoff, 500.0);
    };
    let cut = note(|s| {
        flt(s);
        s.set_param(Pid::VoiceCutoffRand, 1.0);
    });
    assert!(cut != note(flt));
    let (l, r) = note(|s| s.set_param(Pid::VoicePanRand, 1.0));
    assert!((energy(&l) - energy(&r)).abs() > 0.01 * energy(&l));
}

#[test]
fn env_scale_stretches_the_attack() {
    let attack = |scale: f32| {
        note(|s| {
            s.set_param(Pid::AmpAttack, 0.05);
            s.set_param(Pid::EnvScale, scale);
        })
    };
    assert!(energy(&attack(4.0).0[..2400]) < 0.5 * energy(&attack(1.0).0[..2400]));
}

#[test]
fn transport_stop_silences_tails_only_when_asked() {
    let tail = |mute: f32| {
        let mut s = Synth::new();
        s.prepare(SR, 128);
        s.set_param(Pid::AmpRelease, 5.0);
        s.set_param(Pid::StopOnTransport, mute);
        s.set_transport(Transport { playing: true, ..Transport::default() });
        s.queue_midi(0, [0x90, 60, 100]);
        render(&mut s, 4800);
        s.set_transport(Transport::default());
        render(&mut s, 4800);
        energy(&render(&mut s, 4800).0)
    };
    assert!(tail(0.0) > 0.0);
    assert_eq!(tail(1.0), 0.0);
}

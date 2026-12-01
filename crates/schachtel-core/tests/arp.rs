//! M5e integration tests: Arpeggiator & 32-step Sequencer inside Synth (latch, swing,
//! sequencer transpose/tie/mod lanes driving ModMatrix, and PatchBlobs::seq_steps JSON roundtrip).

use schachtel_core::{ModRoute, ModSource, ModTarget, Patch, Pid, SeqStep, SeqStepSpec, Synth};

const SR: f32 = 48_000.0;

#[test]
fn arp_latch_and_step_sequencer_mod_lanes_render_cleanly() {
    let mut s = Synth::new();
    s.set_param(Pid::Osc1Pos, 0.67);
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Flt1Cutoff, 600.0);
    s.set_param(Pid::Flt1Res, 0.45);
    s.set_param(Pid::ArpOn, 1.0);
    s.set_param(Pid::ArpMode, 2.0); // Up-Down
    s.set_param(Pid::ArpRate, 2.0); // 1/16
    s.set_param(Pid::ArpOctaves, 2.0);
    s.set_param(Pid::ArpGate, 0.6);
    s.set_param(Pid::ArpSwing, 0.25);
    s.set_param(Pid::ArpLatch, 1.0);
    s.set_param(Pid::SeqOn, 1.0);
    s.set_param(Pid::SeqLen, 4.0);
    s.prepare(SR, 128);

    let steps = [
        SeqStep {
            on: true,
            velocity: 1.0,
            transpose: 0,
            gate: 0.8,
            tie: false,
            probability: 1.0,
            mod1: 0.1,
            mod2: 0.2,
        },
        SeqStep { on: true, velocity: 0.8, transpose: 7, gate: 0.9, tie: true, probability: 1.0, mod1: 0.9, mod2: 0.8 },
        SeqStep {
            on: true,
            velocity: 0.9,
            transpose: 12,
            gate: 0.7,
            tie: false,
            probability: 1.0,
            mod1: 0.5,
            mod2: 1.0,
        },
        SeqStep {
            on: false,
            velocity: 0.5,
            transpose: 0,
            gate: 0.5,
            tie: false,
            probability: 1.0,
            mod1: 0.0,
            mod2: 0.0,
        },
    ];
    s.set_seq_steps(&steps);
    s.set_mod_routes(&[
        ModRoute::new(ModSource::SeqMod1, ModTarget::Flt1Cutoff, 0.65),
        ModRoute::new(ModSource::SeqMod2, ModTarget::Osc1Pos, 0.35),
    ]);

    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    // Press C4 + G4, then immediately release — Latch must keep the arp running!
    s.queue_midi(0, [0x90, 60, 110]);
    s.queue_midi(0, [0x90, 67, 110]);
    s.process(&mut l, &mut r);
    s.queue_midi(0, [0x80, 60, 0]);
    s.queue_midi(0, [0x80, 67, 0]);

    let mut peak = 0.0f32;
    for _ in 0..120 {
        s.process(&mut l, &mut r);
        for &x in l.iter().chain(r.iter()) {
            assert!(x.is_finite());
            peak = peak.max(x.abs());
        }
    }
    assert!(peak > 0.05 && peak < 2.0, "latched arp+seq should stay audible & bounded (peak={peak})");

    // Patch JSON roundtrip for seq_steps.
    let mut patch = Patch::default();
    patch.blobs.seq_steps = steps.iter().copied().map(SeqStepSpec::from).collect();
    let json = patch.to_json();
    let back = Patch::from_json(&json).unwrap();
    assert_eq!(back.blobs.seq_steps.len(), 4);
    assert_eq!(back.blobs.seq_steps[1].transpose, 7);
    assert!(back.blobs.seq_steps[1].tie);
    assert!(!back.blobs.seq_steps[3].on);
}

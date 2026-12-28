//! Wave 6 tests: 12 arp / sequence clips (storage, preset format, switching by key and automation).

use schachtel_core::{ArpMode, ClipData, ClipSpec, Patch, Pid, Synth, NUM_CLIPS};

const SR: f32 = 48_000.0;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.set_param(Pid::ArpOn, 1.0);
    s.prepare(SR, 128);
    s
}

fn run(s: &mut Synth, blocks: usize) -> f32 {
    let mut l = vec![0.0f32; 128];
    let mut r = vec![0.0f32; 128];
    let mut peak = 0.0f32;
    for _ in 0..blocks {
        s.process(&mut l, &mut r);
        for &x in l.iter().chain(r.iter()) {
            assert!(x.is_finite());
            peak = peak.max(x.abs());
        }
    }
    peak
}

#[test]
fn patch_without_clips_keeps_the_old_format_and_defaults() {
    let patch = Patch::default();
    let json = patch.to_json();
    assert!(!json.contains("clips"), "a patch that uses only clip 1 writes no clip data");
    let back = Patch::from_json(&json).unwrap();
    assert!(back.blobs.clips.is_empty());
    let mut s = synth();
    s.apply_blobs(&back.blobs);
    assert_eq!(s.active_clip(), 0);
    for c in 2..=NUM_CLIPS {
        assert_eq!(s.clip(c), Some(&ClipData::default()));
    }
}

#[test]
fn clips_roundtrip_through_the_preset_and_old_clips_do_not_leak() {
    let mut data = ClipData { mode: ArpMode::Chord, rate_div: 5, seq_len: 7, ..Default::default() };
    data.steps[3].transpose = 12;
    data.steps[3].on = false;
    let mut patch = Patch::default();
    patch.blobs.clips = vec![ClipSpec::default(), ClipSpec::from(&data)];
    let back = Patch::from_json(&patch.to_json()).unwrap();
    assert_eq!(back.blobs.clips.len(), 2);

    let mut s = synth();
    s.apply_blobs(&back.blobs);
    assert_eq!(s.clip(2), Some(&ClipData::default()));
    assert_eq!(s.clip(3), Some(&data));
    assert_eq!(s.clip(4), Some(&ClipData::default()));

    // Loading a patch with no clips resets every stored clip.
    s.apply_blobs(&Patch::default().blobs);
    assert_eq!(s.clip(3), Some(&ClipData::default()));
}

#[test]
fn clip_active_automation_switches_clip() {
    let mut s = synth();
    run(&mut s, 2);
    assert_eq!(s.active_clip(), 0);
    s.set_param(Pid::ClipActive, 5.0);
    run(&mut s, 1);
    assert_eq!(s.active_clip(), 4);
    s.set_param(Pid::ClipActive, 1.0);
    run(&mut s, 1);
    assert_eq!(s.active_clip(), 0);
}

#[test]
fn key_switch_selects_clips_and_does_not_sound() {
    let mut s = synth();
    s.set_param(Pid::ClipKeySwitch, 1.0);
    s.set_param(Pid::ClipKeyBase, 24.0);
    run(&mut s, 1);
    s.queue_midi(0, [0x90, 24 + 6, 100]);
    let peak = run(&mut s, 40);
    assert_eq!(s.active_clip(), 6);
    assert!(peak < 1e-6, "key-switch notes are silent (peak={peak})");
    s.queue_midi(0, [0x80, 24 + 6, 0]);
    run(&mut s, 1);
    // Notes outside the 12 keys play normally.
    s.queue_midi(0, [0x90, 60, 100]);
    assert!(run(&mut s, 80) > 0.01);
    assert_eq!(s.active_clip(), 6);
    // Key switch off: the same key plays.
    s.set_param(Pid::ClipKeySwitch, 0.0);
    s.queue_midi(0, [0x80, 60, 0]);
    run(&mut s, 80);
    s.queue_midi(0, [0x90, 24 + 2, 100]);
    run(&mut s, 80);
    assert_eq!(s.active_clip(), 6);
}

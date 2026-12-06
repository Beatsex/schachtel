//! Modulation envelopes 4–6 and the selectable MIDI CC sources (CC A–D).

use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s
}

fn render(s: &mut Synth, blocks: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; blocks * BLOCK], vec![0.0f32; blocks * BLOCK]);
    for b in 0..blocks {
        let i = b * BLOCK;
        s.process(&mut l[i..i + BLOCK], &mut r[i..i + BLOCK]);
    }
    l
}

fn hz(x: &[f32]) -> f32 {
    let mut c = Vec::new();
    for i in 1..x.len() {
        if x[i - 1] <= 0.0 && x[i] > 0.0 {
            c.push((i - 1) as f32 - x[i - 1] / (x[i] - x[i - 1]));
        }
    }
    assert!(c.len() > 2, "no periodic signal");
    SR * (c.len() - 1) as f32 / (c[c.len() - 1] - c[0])
}

/// Route `src` → Osc 1 pitch at +12 semitones for a source value of 1.
fn pitch_route(s: &mut Synth, src: ModSource) {
    let mut r = ModRoute::new(src, ModTarget::Osc1Pitch, 0.5);
    r.bipolar = false;
    s.set_mod_routes(&[r]);
}

#[test]
fn env_4_5_6_each_drive_their_own_route() {
    let pids = [
        (ModSource::Env4, Pid::Env4Attack, Pid::Env4Decay, Pid::Env4Sustain),
        (ModSource::Env5, Pid::Env5Attack, Pid::Env5Decay, Pid::Env5Sustain),
        (ModSource::Env6, Pid::Env6Attack, Pid::Env6Decay, Pid::Env6Sustain),
    ];
    for (src, a, d, su) in pids {
        // Sustain 1, fast attack: octave up while held.
        let mut s = synth();
        s.set_param(a, 0.001);
        s.set_param(d, 0.01);
        s.set_param(su, 1.0);
        pitch_route(&mut s, src);
        s.queue_midi(0, [0x90, 60, 100]);
        let f = hz(&render(&mut s, 40)[2048..]);
        assert!((f - 523.25).abs() < 3.0, "{src:?} sustain 1: {f} Hz");
        // Sustain 0, fast decay: back at the base pitch.
        let mut s = synth();
        s.set_param(a, 0.001);
        s.set_param(d, 0.005);
        s.set_param(su, 0.0);
        pitch_route(&mut s, src);
        s.queue_midi(0, [0x90, 60, 100]);
        let f = hz(&render(&mut s, 60)[4096..]);
        assert!((f - 261.63).abs() < 2.0, "{src:?} sustain 0: {f} Hz");
    }
}

#[test]
fn unused_new_envelopes_change_nothing() {
    let mut a = synth();
    a.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Osc1Pos, 0.0)]);
    a.queue_midi(0, [0x90, 64, 100]);
    let x = render(&mut a, 24);
    let mut b = synth();
    b.set_mod_routes(&[ModRoute::new(ModSource::Macro1, ModTarget::Osc1Pos, 0.0)]);
    b.set_param(Pid::Env5Attack, 3.0);
    b.set_param(Pid::Env6Sustain, 0.1);
    b.queue_midi(0, [0x90, 64, 100]);
    let y = render(&mut b, 24);
    assert!(x.iter().zip(&y).all(|(p, q)| p.to_bits() == q.to_bits()));
}

#[test]
fn cc_source_follows_the_selected_controller_only() {
    let mut s = synth();
    s.set_param(Pid::Cc1Num, 20.0);
    pitch_route(&mut s, ModSource::Cc1);
    s.queue_midi(0, [0xB0, 20, 127]); // CC 20 full → +12 st
    s.queue_midi(0, [0x90, 60, 100]);
    let f = hz(&render(&mut s, 40)[2048..]);
    assert!((f - 523.25).abs() < 3.0, "CC 20 = 127 should raise an octave: {f}");

    // Another controller on CC A's slot does nothing; CC D picks it up.
    let mut s = synth();
    s.set_param(Pid::Cc1Num, 20.0);
    s.set_param(Pid::Cc4Num, 21.0);
    pitch_route(&mut s, ModSource::Cc1);
    s.queue_midi(0, [0xB3, 21, 127]); // other channel, other CC
    s.queue_midi(0, [0x90, 60, 100]);
    let f = hz(&render(&mut s, 40)[2048..]);
    assert!((f - 261.63).abs() < 2.0, "CC 21 must not move CC A: {f}");
    let mut s = synth();
    s.set_param(Pid::Cc4Num, 21.0);
    pitch_route(&mut s, ModSource::Cc4);
    s.queue_midi(0, [0xB3, 21, 127]);
    s.queue_midi(0, [0x90, 60, 100]);
    let f = hz(&render(&mut s, 40)[2048..]);
    assert!((f - 523.25).abs() < 3.0, "CC D should follow CC 21 on any channel: {f}");
}

#[test]
fn reset_all_controllers_clears_cc_sources() {
    let mut s = synth();
    s.set_param(Pid::Cc1Num, 20.0);
    pitch_route(&mut s, ModSource::Cc1);
    s.queue_midi(0, [0xB0, 20, 127]);
    s.queue_midi(0, [0xB0, 121, 0]);
    s.queue_midi(0, [0x90, 60, 100]);
    let f = hz(&render(&mut s, 40)[2048..]);
    assert!((f - 261.63).abs() < 2.0, "CC 121 should reset CC A: {f}");
}

#[test]
fn source_index_is_the_discriminant_for_every_source() {
    for s in ModSource::ALL {
        assert_eq!(ModSource::from_index(s as usize), s, "{s:?}");
    }
    assert_eq!(ModSource::from_index(9999), ModSource::None);
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, &v| m.max(v.abs()))
}

#[test]
fn cc_source_steps_are_smoothed() {
    let mut s = synth();
    s.set_param(Pid::Osc1Level, 0.0);
    s.set_param(Pid::Cc1Num, 20.0);
    let mut r = ModRoute::new(ModSource::Cc1, ModTarget::Osc1Level, 1.0);
    r.bipolar = false;
    s.set_mod_routes(&[r]);
    s.queue_midi(0, [0x90, 69, 127]);
    let _ = render(&mut s, 20);
    s.queue_midi(0, [0xB0, 20, 127]);
    let x = render(&mut s, 40);
    let full = peak(&x[30 * BLOCK..]);
    assert!(full > 0.05, "the CC must open the osc: {full}");
    // 1 ms after the jump: still clearly below full (raw 7-bit steps would be there after 32 samples).
    let early = peak(&x[40..96]);
    assert!(early < 0.6 * full, "CC step not smoothed: {early} vs {full}");
    // 40 ms later it has arrived.
    let late = peak(&x[1920..2400]);
    assert!(late > 0.95 * full, "smoothing too slow: {late} vs {full}");
}

#[test]
fn mod_wheel_steps_are_smoothed() {
    let mut s = synth();
    s.set_param(Pid::Osc1Level, 0.0);
    let mut r = ModRoute::new(ModSource::ModWheel, ModTarget::Osc1Level, 1.0);
    r.bipolar = false;
    s.set_mod_routes(&[r]);
    s.queue_midi(0, [0x90, 69, 127]);
    let _ = render(&mut s, 20);
    s.queue_midi(0, [0xB0, 1, 127]);
    let x = render(&mut s, 40);
    let full = peak(&x[30 * BLOCK..]);
    assert!(full > 0.05, "the mod wheel must open the osc: {full}");
    // 1 ms after the jump: still clearly below full (an unsmoothed wheel is there after 32 samples).
    let early = peak(&x[40..96]);
    assert!(early < 0.6 * full, "mod wheel step not smoothed: {early} vs {full}");
    // The level rises without a step: the envelope (peak over one 128-sample window, longer than
    // a period) grows by less than a fifth of full scale per 32-sample control block.
    for b in 1..60 {
        let (prev, cur) = (peak(&x[(b - 1) * 32..(b - 1) * 32 + 128]), peak(&x[b * 32..b * 32 + 128]));
        assert!(cur - prev < 0.2 * full, "mod wheel jumps at control block {b}: {prev} -> {cur}");
    }
    // 40 ms later it has arrived.
    let late = peak(&x[1920..2400]);
    assert!(late > 0.95 * full, "smoothing too slow: {late} vs {full}");
}

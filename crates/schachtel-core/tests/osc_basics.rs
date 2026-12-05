//! Per-osc keytrack on/off, start phase and key range.

use schachtel_core::{Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    // Default: only Osc 1 on, position 0 = sine.
    s
}

fn render_note(s: &mut Synth, note: u8, blocks: usize) -> Vec<f32> {
    let mut l = vec![0.0f32; blocks * BLOCK];
    let mut r = vec![0.0f32; blocks * BLOCK];
    s.queue_midi(0, [0x90, note, 100]);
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

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |a, &b| a.max(b.abs()))
}

#[test]
fn keytrack_on_follows_the_key() {
    let f60 = hz(&render_note(&mut synth(), 60, 40)[2048..]);
    let f72 = hz(&render_note(&mut synth(), 72, 40)[2048..]);
    assert!((f60 - 261.63).abs() < 1.0, "C4 = {f60}");
    assert!((f72 / f60 - 2.0).abs() < 0.01, "octave ratio {}", f72 / f60);
}

#[test]
fn keytrack_off_holds_c4_plus_offsets_on_every_key() {
    for note in [36u8, 60, 84] {
        let mut s = synth();
        s.set_param(Pid::Osc1Keytrack, 0.0);
        let f = hz(&render_note(&mut s, note, 40)[2048..]);
        assert!((f - 261.63).abs() < 1.0, "note {note}: {f} Hz");
    }
    // Octave/semi offsets still apply to a fixed-pitch osc.
    let mut s = synth();
    s.set_param(Pid::Osc1Keytrack, 0.0);
    s.set_param(Pid::Osc1Oct, 1.0);
    let f = hz(&render_note(&mut s, 40, 40)[2048..]);
    assert!((f - 523.25).abs() < 2.0, "C5 expected, got {f}");
}

#[test]
fn keytrack_off_ignores_glide() {
    let mut s = synth();
    s.set_param(Pid::Osc1Keytrack, 0.0);
    s.set_param(Pid::VoiceMode, 1.0); // Mono
    s.set_param(Pid::GlideTime, 0.5);
    let _ = render_note(&mut s, 48, 20);
    // Second note glides for 0.5 s; a fixed-pitch osc must stay at C4 throughout.
    let x = render_note(&mut s, 84, 40);
    let f = hz(&x[256..BLOCK * 20]);
    assert!((f - 261.63).abs() < 1.5, "glide moved a fixed osc: {f} Hz");
}

#[test]
fn key_range_mutes_notes_outside_and_keeps_notes_inside() {
    let mut s = synth();
    s.set_param(Pid::Osc1KeyLo, 64.0);
    s.set_param(Pid::Osc1KeyHi, 72.0);
    assert_eq!(peak(&render_note(&mut s, 60, 20)), 0.0, "below the range must be silent");
    let mut s = synth();
    s.set_param(Pid::Osc1KeyLo, 64.0);
    s.set_param(Pid::Osc1KeyHi, 72.0);
    assert_eq!(peak(&render_note(&mut s, 80, 20)), 0.0, "above the range must be silent");
    let mut s = synth();
    s.set_param(Pid::Osc1KeyLo, 64.0);
    s.set_param(Pid::Osc1KeyHi, 72.0);
    assert!(peak(&render_note(&mut s, 64, 20)) > 0.05, "inside the range must sound");
}

#[test]
fn key_range_full_is_bit_identical_to_default() {
    let a = render_note(&mut synth(), 67, 24);
    let mut s = synth();
    s.set_param(Pid::Osc1KeyLo, 0.0);
    s.set_param(Pid::Osc1KeyHi, 127.0);
    s.set_param(Pid::Osc1Keytrack, 1.0);
    s.set_param(Pid::Osc1Phase, 0.0);
    let b = render_note(&mut s, 67, 24);
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

#[test]
fn start_phase_half_inverts_a_sine() {
    let a = render_note(&mut synth(), 60, 16);
    let mut s = synth();
    s.set_param(Pid::Osc1Phase, 0.5);
    let b = render_note(&mut s, 60, 16);
    assert!(peak(&a) > 0.05);
    let err = a.iter().zip(&b).fold(0.0f32, |m, (x, y)| m.max((x + y).abs()));
    assert!(err < 1e-3 * peak(&a).max(1.0), "phase 0.5 should invert the sine, max |a+b| = {err}");
}

#[test]
fn start_phase_quarter_starts_near_the_crest_without_nan() {
    let mut s = synth();
    s.set_param(Pid::Osc1Phase, 0.25);
    s.set_param(Pid::Osc1Unison, 4.0);
    s.set_param(Pid::Osc1UniPhase, 1.0);
    let x = render_note(&mut s, 60, 16);
    assert!(x.iter().all(|v| v.is_finite()));
    assert!(peak(&x) > 0.05 && peak(&x) < 1.0);
}

fn max_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

#[test]
fn key_range_change_while_a_note_sounds_fades_instead_of_clicking() {
    for (from, to) in [(127.0f32, 50.0f32), (50.0, 127.0)] {
        let mut s = synth();
        s.set_param(Pid::Osc1KeyHi, from);
        let (mut l, mut r) = (vec![0.0f32; 60 * BLOCK], vec![0.0f32; 60 * BLOCK]);
        s.queue_midi(0, [0x90, 60, 100]);
        for b in 0..60 {
            if b == 30 {
                s.set_param(Pid::Osc1KeyHi, to);
            }
            let i = b * BLOCK;
            s.process(&mut l[i..i + BLOCK], &mut r[i..i + BLOCK]);
        }
        let sounding = if from > to { &l[10 * BLOCK..30 * BLOCK] } else { &l[40 * BLOCK..60 * BLOCK] };
        let steady = max_step(sounding);
        let around = max_step(&l[30 * BLOCK - 1..40 * BLOCK]);
        assert!(steady > 1e-3, "the note must sound on one side of the change");
        assert!(around <= 1.5 * steady, "key hi {from} -> {to}: step {around} vs steady {steady}");
    }
}

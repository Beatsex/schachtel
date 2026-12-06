//! MPE and expression tests (CLAUDE.md "4e. MPE tests"), driven by raw MIDI bytes.

use schachtel_core::{Pid, Synth};
use schachtel_dsp::spectrum::bh_magnitudes;

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

type Ev = (usize, [u8; 3]);

fn synth(mpe: bool) -> Synth {
    let mut s = Synth::new();
    s.set_param(Pid::Mpe, if mpe { 1.0 } else { 0.0 });
    s.set_param(Pid::AmpRelease, 1.0);
    s.prepare(SR, BLOCK);
    s
}

fn render(s: &mut Synth, events: &[Ev], samples: usize) -> Vec<f32> {
    let mut l = vec![0.0; samples];
    let mut r = vec![0.0; samples];
    let mut start = 0;
    while start < samples {
        let end = (start + BLOCK).min(samples);
        for (t, b) in events {
            if *t >= start && *t < end {
                s.queue_midi((t - start) as u32, *b);
            }
        }
        s.process(&mut l[start..end], &mut r[start..end]);
        start = end;
    }
    l
}

/// Pitch-bend message for `semis` at bend range `range` on MIDI channel index `ch`.
fn bend(ch: u8, semis: f32, range: f32) -> ([u8; 3], f32) {
    let v = (8192.0 + semis / range * 8192.0).round().clamp(0.0, 16383.0) as u16;
    let actual = (v as f32 - 8192.0) / 8192.0 * range;
    ([0xE0 | ch, (v & 0x7F) as u8, (v >> 7) as u8], actual)
}

fn hz(note: f32) -> f64 {
    440.0 * 2f64.powf((note as f64 - 69.0) / 12.0)
}

/// Strongest spectral peak within ±15 % of `near` (Hz), parabolic interpolation.
fn peak_near(x: &[f32], near: f64) -> f64 {
    let m = bh_magnitudes(x);
    let bin = SR as f64 / x.len() as f64;
    let lo = ((near / 1.15) / bin) as usize;
    let hi = ((near * 1.15) / bin) as usize;
    let k = (lo..=hi).max_by(|&a, &b| m[a].total_cmp(&m[b])).unwrap();
    let (a, b, c) = (m[k - 1].ln() as f64, m[k].ln() as f64, m[k + 1].ln() as f64);
    (k as f64 + 0.5 * (a - c) / (a - 2.0 * b + c)) * bin
}

fn assert_hz(measured: f64, expected: f64, what: &str) {
    assert!((measured / expected - 1.0).abs() < 5e-4, "{what}: {measured:.2} Hz, expected {expected:.2}");
}

#[test]
fn member_bend_moves_only_its_voice() {
    let mut s = synth(true);
    let (b, semis) = bend(1, 7.0, 48.0);
    let ev = [(0, [0x91, 57, 100]), (0, [0x92, 69, 100]), (4800, b)];
    let x = render(&mut s, &ev, 9600 + (1 << 15));
    let x = &x[9600..];
    assert_hz(peak_near(x, hz(57.0 + semis)), hz(57.0 + semis), "bent voice (ch 2)");
    assert_hz(peak_near(x, hz(69.0)), hz(69.0), "other voice (ch 3)");
}

#[test]
fn master_bend_moves_all_voices() {
    let mut s = synth(true);
    let (b, semis) = bend(0, 2.0, 2.0);
    let ev = [(0, [0x91, 57, 100]), (0, [0x92, 69, 100]), (4800, b)];
    let x = render(&mut s, &ev, 9600 + (1 << 15));
    let x = &x[9600..];
    assert_hz(peak_near(x, hz(57.0 + semis)), hz(57.0 + semis), "voice on ch 2");
    assert_hz(peak_near(x, hz(69.0 + semis)), hz(69.0 + semis), "voice on ch 3");
}

#[test]
fn expression_before_note_on_applies_at_note_on() {
    let mut s = synth(true);
    let (b, semis) = bend(1, -5.0, 48.0);
    // Bend and pressure arrive before the note-on on the same channel (as MPE controllers send).
    let ev = [(0, b), (0, [0xD1, 127, 0]), (0, [0x91, 69, 100])];
    let x = render(&mut s, &ev, 480 + (1 << 14));
    // From the very start (after a 10 ms attack window) the pitch is already bent.
    assert_hz(peak_near(&x[480..], hz(69.0 + semis)), hz(69.0 + semis), "initial bend");
    let v = s.voice_expressions().into_iter().flatten().next().unwrap();
    assert!((v.pressure - 1.0).abs() < 1e-3, "initial pressure {}", v.pressure);
}

#[test]
fn rpn0_sets_bend_range_and_rpn6_sets_zones() {
    // RPN 0 = 12 semitones on member channel 2, then full bend up → +12 st.
    let mut s = synth(true);
    let (b, _) = bend(1, 12.0, 12.0);
    let rpn0 = [[0xB1, 101, 0], [0xB1, 100, 0], [0xB1, 6, 12], [0xB1, 38, 0]];
    let mut ev: Vec<Ev> = rpn0.iter().map(|m| (0, *m)).collect();
    ev.push((0, [0x91, 57, 100]));
    ev.push((4800, b));
    let x = render(&mut s, &ev, 9600 + (1 << 15));
    let expected = hz(57.0 + 12.0 * 8191.0 / 8192.0);
    assert_hz(peak_near(&x[9600..], expected), expected, "RPN 0 range 12");

    // RPN 6 on ch 16: upper zone with 15 members. Ch 16 is now the master for ch 15's note;
    // ch 1 is no longer a master.
    let mut s = synth(true);
    let rpn6 = [[0xBF, 101, 0], [0xBF, 100, 6], [0xBF, 6, 15]];
    let mut ev: Vec<Ev> = rpn6.iter().map(|m| (0, *m)).collect();
    ev.push((0, [0x9E, 57, 100]));
    ev.push((4800, bend(15, 2.0, 2.0).0)); // upper master: moves the note
    ev.push((4800, bend(0, -2.0, 2.0).0)); // old lower master: must not
    let x = render(&mut s, &ev, 9600 + (1 << 15));
    let expected = hz(57.0 + 2.0 * 8191.0 / 8192.0);
    assert_hz(peak_near(&x[9600..], expected), expected, "RPN 6 upper zone");
}

#[test]
fn second_note_on_the_same_channel_steals() {
    let mut s = synth(true);
    render(&mut s, &[(0, [0x91, 60, 100]), (0, [0x92, 67, 100])], 4800);
    assert_eq!(s.active_voices(), 2);
    render(&mut s, &[(0, [0x91, 64, 100])], 960);
    // The old note on ch 2 faded out (2 ms) and was freed; ch 3 keeps sounding.
    assert_eq!(s.active_voices(), 2);
    // Without MPE the same notes stack up (three voices).
    let mut s = synth(false);
    render(&mut s, &[(0, [0x91, 60, 100]), (0, [0x92, 67, 100]), (2400, [0x91, 64, 100])], 4800);
    assert_eq!(s.active_voices(), 3);
}

#[test]
fn zone_size_zero_keeps_channels_polyphonic() {
    let mut s = synth(true);
    // RPN 6 on ch 1 with 0 members (lower zone off), then a chord on ch 1: all three notes sound.
    let mut ev: Vec<Ev> = [[0xB0, 101, 0], [0xB0, 100, 6], [0xB0, 6, 0]].iter().map(|m| (0, *m)).collect();
    ev.extend([(0, [0x90, 60, 100]), (0, [0x90, 64, 100]), (0, [0x90, 67, 100])]);
    render(&mut s, &ev, 4800);
    assert_eq!(s.active_voices(), 3);
}

#[test]
fn pressure_starts_at_zero_on_a_reused_channel() {
    let mut s = synth(true);
    // Full pressure, key up without a final pressure 0, then the next note on the same channel.
    let ev = [(0, [0x91, 60, 100]), (0, [0xD1, 127, 0]), (2400, [0x81, 60, 64]), (4800, [0x91, 62, 100])];
    render(&mut s, &ev, 4800 + 64);
    let v = s.voice_expressions()[1].expect("new note on voice 1");
    assert!(v.pressure < 1e-3, "pressure {}", v.pressure);
}

#[test]
fn stolen_voice_ignores_the_next_notes_initial_expression() {
    let mut s = synth(true);
    render(&mut s, &[(0, [0x91, 57, 100])], 4800);
    // The controller sends the next note's initial bend (+24 st) on the same channel, then the
    // note-on. The old note fades out (2 ms) at its own pitch; only the new note is bent.
    let (b, semis) = bend(1, 24.0, 48.0);
    render(&mut s, &[(0, b), (0, [0x91, 60, 100])], 32);
    let ex = s.voice_expressions();
    let old = ex[0].expect("old note still fading");
    let new = ex[1].expect("new note");
    assert_eq!(old.pitch, 0.0, "fading note followed the new bend");
    assert!((new.pitch - semis).abs() < 1e-3);
}

#[test]
fn bend_keeps_tracking_during_release() {
    let mut s = synth(true);
    let (b, semis) = bend(1, 12.0, 48.0);
    let ev = [(0, [0x91, 57, 100]), (4800, [0x81, 57, 64]), (6000, b)];
    let x = render(&mut s, &ev, 9600 + (1 << 14));
    assert_eq!(s.active_voices(), 1, "still in its 1 s release");
    assert_hz(peak_near(&x[9600..], hz(57.0 + semis)), hz(57.0 + semis), "bend in release");
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn non_mpe_maps_mod_wheel_and_aftertouch() {
    let note = [0x90, 45, 100];
    // Mod wheel → slide → wavetable position (default amount +0.25): brighter.
    let plain = render(&mut synth(false), &[(0, note)], 9600);
    let wheel = render(&mut synth(false), &[(0, [0xB0, 1, 127]), (0, note)], 9600);
    let h3 = |x: &[f32]| {
        let m = bh_magnitudes(&x[4800..4800 + 4096]);
        let bin = SR / 4096.0;
        m[(3.0 * 110.0 / bin).round() as usize]
    };
    assert!(h3(&wheel) > 10.0 * h3(&plain), "mod wheel did not move the position");

    // Channel aftertouch and poly aftertouch → pressure → +3.5 dB at amount 0.5, full pressure.
    let at = render(&mut synth(false), &[(0, note), (0, [0xD0, 127, 0])], 9600);
    let poly = render(&mut synth(false), &[(0, note), (0, [0xA0, 45, 127])], 9600);
    let base = rms(&plain[4800..]);
    for (x, what) in [(&at, "channel aftertouch"), (&poly, "poly aftertouch")] {
        let ratio = rms(&x[4800..]) / base;
        assert!((ratio - 1.5).abs() < 0.02, "{what}: level ratio {ratio}");
    }
}

#[test]
fn lift_changes_release_time() {
    let tail = |lift: u8| {
        let mut s = synth(false);
        s.set_param(Pid::LiftAmt, 1.0);
        let x = render(&mut s, &[(0, [0x90, 57, 100]), (4800, [0x80, 57, lift])], 48_000);
        rms(&x[12_000..24_000])
    };
    let (fast, neutral, slow) = (tail(127), tail(64), tail(1));
    assert!(fast < neutral * 0.5 && neutral < slow * 0.5, "fast {fast} neutral {neutral} slow {slow}");
}

#[test]
fn fourteen_bit_bend_sweep_is_monotonic_and_click_free() {
    let mut s = synth(false);
    s.set_param(Pid::BendRange, 12.0);
    s.prepare(SR, BLOCK);
    let mut ev: Vec<Ev> = vec![(0, [0x90, 57, 100])];
    // 0 → +12 st in 256 steps of 32 (14-bit), one message every 64 samples.
    for i in 0..256usize {
        let v = (8192 + i * 32 + 31).min(16383) as u16;
        ev.push((4800 + i * 64, [0xE0, (v & 0x7F) as u8, (v >> 7) as u8]));
    }
    let x = render(&mut s, &ev, 4800 + 256 * 64 + 4800);
    // Rising zero crossings (interpolated) → periods must shrink monotonically.
    let mut crossings = vec![];
    for i in 4800..x.len() - 4800 {
        if x[i - 1] < 0.0 && x[i] >= 0.0 {
            crossings.push(i as f64 - 1.0 + (-x[i - 1] / (x[i] - x[i - 1])) as f64);
        }
    }
    let periods: Vec<f64> = crossings.windows(2).map(|w| w[1] - w[0]).collect();
    for w in periods.windows(2) {
        assert!(w[1] <= w[0] * 1.001, "period grew during an upward sweep: {} → {}", w[0], w[1]);
    }
    assert!(periods.first().unwrap() / periods.last().unwrap() > 1.9, "sweep did not reach an octave");
    // Click-free: no sample step larger than a full-scale sine at the top pitch can produce.
    let amp = x[4800..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let max_step = x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    let bound = amp * 2.0 * std::f32::consts::PI * 2.0 * 220.0 / SR;
    assert!(max_step <= bound * 1.05, "step {max_step} > bound {bound}");
}

#[test]
fn dense_midi_does_not_cut_the_bend_ramp_short() {
    // One jump of +7 st, then events that only split the control blocks (poly aftertouch on a
    // key nobody plays) on the next 32 samples: the pitch must glide exactly as without them.
    // Non-MPE (master bend) and MPE (member channel 2, a second bend mid-ramp).
    for mpe in [false, true] {
        let run = |dense: bool| {
            let mut s = synth(mpe);
            s.set_param(Pid::BendRange, 12.0);
            s.prepare(SR, BLOCK);
            let ch = if mpe { 1 } else { 0 };
            let range = if mpe { 48.0 } else { 12.0 };
            let mut ev: Vec<Ev> = vec![(0, [0x90 | ch, 57, 100]), (4_800, bend(ch, 7.0, range).0)];
            if mpe {
                ev.push((4_816, bend(ch, 3.0, range).0));
            }
            if dense {
                ev.extend((1..32).filter(|i| *i != 16).map(|i| (4_800 + i, [0xA0, 99, i as u8])));
            }
            render(&mut s, &ev, 9_600)
        };
        let (sparse, dense) = (run(false), run(true));
        // Split blocks interpolate the frequency piecewise, so a small rounding difference is
        // left (≈ 0.0015); a ramp completed within the first split sample differs by ≈ 0.02.
        let diff = sparse.iter().zip(&dense).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(diff < 0.003, "mpe {mpe}: the extra events changed the bend: max difference {diff}");
    }
}

#[test]
fn lift_reaches_a_note_released_during_its_steal_fade() {
    let tail = |lift: u8| {
        let mut s = synth(false);
        s.set_param(Pid::LiftAmt, 1.0);
        s.set_param(Pid::VoiceLimit, 1.0);
        s.prepare(SR, BLOCK);
        // Note 60 steals the only voice; its key goes up while the old note still fades (~2 ms).
        let ev = [(0, [0x90, 57, 100]), (4_800, [0x90, 60, 100]), (4_830, [0x80, 60, lift])];
        rms(&render(&mut s, &ev, 48_000)[12_000..24_000])
    };
    let (fast, neutral, slow) = (tail(127), tail(64), tail(1));
    assert!(fast < neutral * 0.5 && neutral < slow * 0.5, "fast {fast} neutral {neutral} slow {slow}");
}

//! Mix-page level meters: each source lands in its own channel, metering never changes the sound.

use schachtel_core::{Pid, Synth, METER_CHANNELS};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

fn synth(setup: impl Fn(&mut Synth)) -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    setup(&mut s);
    s
}

/// Render a held C4 for `blocks` blocks; returns the left output and the meter peaks of the
/// last block.
fn run(s: &mut Synth, blocks: usize) -> (Vec<f32>, [f32; METER_CHANNELS]) {
    let mut out = Vec::new();
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    s.queue_midi(0, [0x90, 60, 100]);
    let mut peaks = [0.0; METER_CHANNELS];
    for _ in 0..blocks {
        s.process(&mut l, &mut r);
        out.extend_from_slice(&l);
        peaks = s.take_meter_peaks();
    }
    (out, peaks)
}

fn on(peaks: &[f32; METER_CHANNELS]) -> Vec<usize> {
    (0..METER_CHANNELS).filter(|&i| peaks[i] > 1e-4).collect()
}

#[test]
fn each_source_meters_on_its_own_channel() {
    // Default patch: only Osc 1 sounds.
    let mut s = synth(|s| s.set_meters(true));
    let (out, p) = run(&mut s, 40);
    assert_eq!(on(&p), [0], "{p:?}");
    let out_peak = out[out.len() - BLOCK..].iter().fold(0.0f32, |a, &x| a.max(x.abs()));
    // Osc 1's meter is its share of the output before master gain (-6 dB default) and FX.
    assert!(p[0] > out_peak * 0.5 && p[0] < out_peak * 4.0, "osc1 {} vs out {out_peak}", p[0]);

    let mut s = synth(|s| {
        s.set_meters(true);
        s.set_param(Pid::Osc1On, 0.0);
        s.set_param(Pid::Osc2On, 1.0);
        s.set_param(Pid::SubOn, 1.0);
        s.set_param(Pid::NoiseOn, 1.0);
    });
    assert_eq!(on(&run(&mut s, 40).1), [1, 3, 4]);

    // Filter 1 on: its output gets a meter; serial F2 off stays silent.
    let mut s = synth(|s| {
        s.set_meters(true);
        s.set_param(Pid::Flt1On, 1.0);
    });
    assert_eq!(on(&run(&mut s, 40).1), [0, 5]);
}

#[test]
fn meters_off_measure_nothing_and_metering_keeps_the_sound() {
    let setup = |meter: bool| {
        move |s: &mut Synth| {
            s.set_meters(meter);
            s.set_param(Pid::Osc2On, 1.0);
            s.set_param(Pid::Osc3On, 1.0);
            s.set_param(Pid::SubOn, 1.0);
            s.set_param(Pid::Osc1Unison, 4.0);
        }
    };
    let (a, pa) = run(&mut synth(setup(false)), 60);
    let (b, _) = run(&mut synth(setup(true)), 60);
    assert_eq!(pa, [0.0; METER_CHANNELS]);
    // Each osc renders onto its own bus while metering, so the sum differs only by rounding.
    let err = a.iter().zip(&b).fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(err < 1e-5, "metering changed the output by {err}");
    // The same with filters on and the oscs routed apart (the path that always splits).
    let setup_f = |meter: bool| {
        move |s: &mut Synth| {
            setup(meter)(s);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt2On, 1.0);
            s.set_param(Pid::Osc2Flt, 1.0);
        }
    };
    let (a, _) = run(&mut synth(setup_f(false)), 60);
    let (b, pb) = run(&mut synth(setup_f(true)), 60);
    assert_eq!(a, b, "split path must stay bit-identical");
    assert_eq!(on(&pb), [0, 1, 2, 3, 5, 6]);
}

#[test]
fn toggling_meters_mid_note_at_2x_does_not_click() {
    // Strong PM on High quality: the voice runs 2× oversampled with the oscs summed.
    let setup = |s: &mut Synth| {
        s.set_param(Pid::Osc2On, 1.0);
        s.set_param(Pid::Fm2To1, 0.8);
        s.set_param(Pid::Quality, 2.0);
    };
    let mut a = synth(setup);
    let mut b = synth(setup);
    let (mut al, mut ar) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let (mut bl, mut br) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    a.queue_midi(0, [0x90, 60, 100]);
    b.queue_midi(0, [0x90, 60, 100]);
    let mut err = 0.0f32;
    let mut metered = 0.0f32;
    for blk in 0..60 {
        // Open the Mix page at block 20, close it at block 40.
        b.set_meters((20..40).contains(&blk));
        a.process(&mut al, &mut ar);
        b.process(&mut bl, &mut br);
        metered = metered.max(b.take_meter_peaks()[0]);
        err = al.iter().zip(&bl).fold(err, |m, (x, y)| m.max((x - y).abs()));
    }
    assert!(err < 1e-5, "meters changed the 2× output by {err}");
    assert!(metered > 1e-3, "osc 1 meter stayed silent at 2×");
}

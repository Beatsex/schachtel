//! Pitch quantizer (#92): modulated pitch snaps to the scale; Off and amount 0 change nothing.

use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;
const NOTE: u8 = 57; // A3 = 220 Hz, sine frame

/// Rendered frequency of Osc 1 in Hz (positive-going zero crossings over one second),
/// with Osc 1 pitch modulated by `semis` semitones through a fixed route.
fn freq(semis: f32, setup: impl Fn(&mut Synth)) -> f64 {
    let mut s = Synth::new();
    setup(&mut s);
    s.prepare(SR, BLOCK);
    s.set_mod_routes(&[ModRoute::new(ModSource::Fixed, ModTarget::Osc1Pitch, semis / 24.0)]);
    s.queue_midi(0, [0x90, NOTE, 100]);
    let n = SR as usize;
    let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
    for start in (0..n).step_by(BLOCK) {
        let end = (start + BLOCK).min(n);
        s.process(&mut l[start..end], &mut r[start..end]);
    }
    assert!(l.iter().all(|v| v.is_finite()));
    // Skip the attack, count rising zero crossings in the second half.
    let x = &l[n / 2..];
    let up = x.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
    up as f64 * 2.0
}

fn ratio_semis(f: f64, base: f64) -> f64 {
    12.0 * (f / base).log2()
}

#[test]
fn major_scale_snaps_a_modulated_pitch() {
    let base = freq(0.0, |_| {});
    let free = ratio_semis(freq(3.4, |_| {}), base);
    assert!((free - 3.4).abs() < 0.25, "unquantized {free}");
    let q = |scale: f32, amt: f32| {
        move |s: &mut Synth| {
            s.set_param(Pid::Osc1PqScale, scale);
            s.set_param(Pid::Osc1PqAmt, amt);
        }
    };
    let snapped = ratio_semis(freq(3.4, q(2.0, 1.0)), base); // Major: 3.4 -> 4
    assert!((snapped - 4.0).abs() < 0.25, "major {snapped}");
    let off = ratio_semis(freq(3.4, q(0.0, 1.0)), base);
    assert!((off - 3.4).abs() < 0.25, "off {off}");
    let none = ratio_semis(freq(3.4, q(2.0, 0.0)), base);
    assert!((none - 3.4).abs() < 0.25, "amount 0 {none}");
}

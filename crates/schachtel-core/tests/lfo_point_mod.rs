//! Breakpoint modulation of custom LFO curves (`Lfo*Point` targets): a global source moves one
//! point, the live curve follows, unmodulated curves stay bit-identical, and the audio path
//! never allocates.

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use schachtel_core::{ModRoute, ModSource, ModTarget, Pid, Synth};

#[cfg(debug_assertions)]
#[global_allocator]
static A: AllocDisabler = AllocDisabler;

const SR: f32 = 48_000.0;

/// Rising-zero-crossing pitch of a held note while LFO 1 (custom, flat at the middle) drives
/// Osc 1 pitch and Macro 1 moves both breakpoints of that curve.
fn pitch(macro1: f32, with_point_routes: bool) -> f32 {
    let mut s = Synth::new();
    s.prepare(SR, 512);
    s.set_param(Pid::Lfo1Shape, 7.0);
    s.set_param(Pid::Lfo1Mode, 0.0);
    s.set_lfo_curve(0, &[(0.0, 0.5, 0.0), (1.0, 0.5, 0.0)]);
    s.set_param(Pid::Macro1, macro1);
    let mut routes = vec![ModRoute::new(ModSource::Lfo1, ModTarget::Osc1Pitch, 0.5)];
    if with_point_routes {
        for point in 0..2 {
            let mut r = ModRoute::new(ModSource::Macro1, ModTarget::Lfo1Point, 1.0);
            r.point = point;
            routes.push(r);
        }
    }
    s.set_mod_routes(&routes);
    s.queue_midi(0, [0x90, 60, 100]);
    let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let mut all = Vec::new();
    for _ in 0..(SR as usize / 512 + 40) {
        assert_no_alloc(|| s.process(&mut l, &mut r));
        all.extend_from_slice(&l);
    }
    let tail = &all[SR as usize / 5..];
    let rising = tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
    rising as f32 * SR / tail.len() as f32
}

#[test]
fn macro_moves_curve_breakpoints_live() {
    let flat = pitch(0.0, true);
    let up = pitch(1.0, true);
    // Both points rise from the middle to the top: LFO +1, Osc 1 pitch +12 semitones.
    assert!((up / flat - 2.0).abs() < 0.1, "flat {flat} Hz, up {up} Hz");
}

#[test]
fn macro_without_point_routes_leaves_the_curve_alone() {
    let a = pitch(0.0, false);
    let b = pitch(1.0, false);
    assert!((a - b).abs() < 0.5, "{a} vs {b}");
}

#[test]
fn removing_the_routes_restores_the_base_curve() {
    let mut s = Synth::new();
    s.prepare(SR, 256);
    s.set_lfo_curve(0, &[(0.0, 0.5, 0.0), (1.0, 0.5, 0.0)]);
    s.set_param(Pid::Macro1, 1.0);
    s.queue_midi(0, [0x90, 60, 100]);
    let mut r = ModRoute::new(ModSource::Macro1, ModTarget::Lfo1Point, 1.0);
    r.point = 0;
    s.set_mod_routes(&[r, ModRoute::new(ModSource::Lfo1, ModTarget::Osc1Pitch, 0.1)]);
    let (mut l, mut rr) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for _ in 0..4 {
        assert_no_alloc(|| s.process(&mut l, &mut rr));
    }
    assert!(s.lfo_curve_value(0, 0.0) > 0.9, "{}", s.lfo_curve_value(0, 0.0));
    s.set_mod_routes(&[ModRoute::new(ModSource::Lfo1, ModTarget::Osc1Pitch, 0.1)]);
    for _ in 0..4 {
        assert_no_alloc(|| s.process(&mut l, &mut rr));
    }
    assert!(s.lfo_curve_value(0, 0.0).abs() < 1e-3, "{}", s.lfo_curve_value(0, 0.0));
}

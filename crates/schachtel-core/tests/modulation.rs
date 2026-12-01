//! Integration tests for M5a Modulation System (Env 2–3, LFO 1–4, 8 Macros, 64-slot Mod Matrix
//! with Aux scaling & Remap curves).

use schachtel_core::{
    Clock, InternalClock, ModCurve, ModRoute, ModSource, ModTarget, Patch, Pid, Synth, MAX_MOD_ROUTES,
};

const SR: f32 = 48_000.0;

fn synth() -> Synth {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s
}

fn render_with_clock(s: &mut Synth, samples: usize, clock: Option<&mut InternalClock>) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; samples], vec![0.0; samples]);
    let mut pos = 0;
    let mut clk = clock;
    while pos < samples {
        let n = (samples - pos).min(128);
        if let Some(c) = clk.as_deref_mut() {
            s.set_transport(c.transport());
            c.advance(n, SR);
        }
        s.process(&mut l[pos..pos + n], &mut r[pos..pos + n]);
        pos += n;
    }
    (l, r)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn hf_ratio(x: &[f32]) -> f32 {
    let total = x.iter().map(|v| v * v).sum::<f32>().max(1e-12);
    let diff = x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>();
    diff / total
}

#[test]
fn macro_and_aux_source_modulate_filter_cutoff() {
    let run = |macro1: f32, mod_wheel: u8| -> f32 {
        let mut s = synth();
        s.set_param(Pid::Osc1Pos, 0.66); // saw
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Cutoff, 160.0);
        s.set_param(Pid::Macro1, macro1);
        let mut route = ModRoute::new(ModSource::Macro1, ModTarget::Flt1Cutoff, 0.9);
        route.aux = ModSource::ModWheel;
        route.curve = ModCurve::Linear;
        s.set_mod_routes(&[route]);
        s.queue_midi(0, [0xB0, 1, mod_wheel]);
        s.queue_midi(0, [0x90, 48, 100]);
        let (l, _) = render_with_clock(&mut s, 8_000, None);
        hf_ratio(&l[2_000..])
    };

    // Aux (ModWheel) = 0 -> route has no effect even when Macro 1 = 1.0.
    let baseline = run(0.0, 127);
    let aux_zero = run(1.0, 0);
    assert!(
        (aux_zero - baseline).abs() < 1e-4,
        "Aux = 0 should silence route: baseline={baseline}, aux_zero={aux_zero}"
    );

    // Aux = 127 + Macro 1 = 1.0 -> opens Filter 1 cutoff dramatically.
    let opened = run(1.0, 127);
    assert!(opened > baseline * 2.5, "Macro 1 + Aux should brighten filter: {baseline} -> {opened}");
}

#[test]
fn env2_and_lfo1_modulate_cutoff_and_amp() {
    // Env 2 with fast attack + zero sustain creates a pluck on Filter 1 cutoff even when Amp sustains.
    let mut s = synth();
    s.set_param(Pid::Osc1Pos, 0.66);
    s.set_param(Pid::AmpSustain, 1.0);
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Flt1Cutoff, 140.0);
    s.set_param(Pid::Env2Attack, 0.002);
    s.set_param(Pid::Env2Decay, 0.15);
    s.set_param(Pid::Env2Sustain, 0.0);
    s.set_mod_routes(&[ModRoute::new(ModSource::Env2, ModTarget::Flt1Cutoff, 0.9)]);
    s.reset();
    s.queue_midi(0, [0x90, 48, 100]);
    let (l, _) = render_with_clock(&mut s, 12_000, None);
    let early = hf_ratio(&l[100..1_000]);
    let late = hf_ratio(&l[9_000..12_000]);
    assert!(early > late * 2.0, "Env 2 pluck should be brighter early than late: {early} vs {late}");

    // LFO 1 in Sync mode creates audible tremolo on AmpLevel.
    let mut t = synth();
    t.set_param(Pid::AmpSustain, 1.0);
    t.set_param(Pid::Lfo1Shape, 3.0); // Square
    t.set_param(Pid::Lfo1Mode, 0.0); // Free
    t.set_param(Pid::Lfo1Sync, 1.0); // Sync
    t.set_param(Pid::Lfo1Div, 5.0); // 1/8 note = 0.5 beats = 0.25 s at 120 BPM
    let mut r = ModRoute::new(ModSource::Lfo1, ModTarget::AmpLevel, 0.8);
    r.bipolar = true;
    t.set_mod_routes(&[r]);
    t.queue_midi(0, [0x90, 60, 100]);
    let mut clk = InternalClock { tempo_bpm: 120.0, beats: 0.0, playing: true };
    let (tl, _) = render_with_clock(&mut t, 12_000, Some(&mut clk)); // 0.25 s = 1 full 1/8 cycle
    let first_half = rms(&tl[1_000..5_000]); // Square = +1 -> Amp ~1.8x
    let second_half = rms(&tl[7_000..11_000]); // Square = -1 -> Amp ~0.2x
    assert!(
        first_half > second_half * 3.0,
        "Synced square LFO tremolo should modulate amplitude: {first_half} vs {second_half}"
    );
}

#[test]
fn muted_64_routes_are_bit_identical_to_empty_matrix() {
    let mut a = synth();
    let mut b = synth();
    let muted: Vec<ModRoute> = (0..MAX_MOD_ROUTES)
        .map(|_| {
            let mut r = ModRoute::new(ModSource::Lfo1, ModTarget::Flt1Cutoff, 0.5);
            r.muted = true;
            r
        })
        .collect();
    b.set_mod_routes(&muted);

    a.queue_midi(0, [0x90, 60, 100]);
    b.queue_midi(0, [0x90, 60, 100]);
    let (la, ra) = render_with_clock(&mut a, 2_048, None);
    let (lb, rb) = render_with_clock(&mut b, 2_048, None);
    assert_eq!(la, lb);
    assert_eq!(ra, rb);
}

#[test]
fn patch_roundtrips_mod_routes_in_json() {
    let mut p = Patch::default();
    let mut r1 = ModRoute::new(ModSource::Lfo2, ModTarget::Flt1Cutoff, -0.45);
    r1.aux = ModSource::Macro1;
    r1.curve = ModCurve::SCurve;
    p.blobs.mod_routes.push(r1);
    let json = p.to_json();
    let back = Patch::from_json(&json).unwrap();
    assert_eq!(back.blobs.mod_routes, p.blobs.mod_routes);
}

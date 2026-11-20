//! Benchmarks for the "Performance" budget rows in CLAUDE.md that exist so far (M1).
//! 48 kHz, 128-sample blocks, one core. CPU % = time per block / (128 / 48000 s).
//!
//! Rows not benchmarked yet (feature not built): PM matrix, Spectral, Stretch, LFO/env matrix,
//! FX rack, Convolve. They get a bench in the milestone that adds the feature.

use std::time::Instant;

use criterion::{criterion_group, Criterion};
use schachtel_core::{Pid, Synth};

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;

struct Row {
    name: &'static str,
    budget_pct: f64,
    setup: fn(&mut Synth),
    notes: usize,
}

fn all_sources(s: &mut Synth, unison: f32) {
    for (on, uni, pos) in [
        (Pid::Osc1On, Pid::Osc1Unison, Pid::Osc1Pos),
        (Pid::Osc2On, Pid::Osc2Unison, Pid::Osc2Pos),
        (Pid::Osc3On, Pid::Osc3Unison, Pid::Osc3Pos),
    ] {
        s.set_param(on, 1.0);
        s.set_param(uni, unison);
        // Between frames: the morphing (two-frame) path, the expensive case.
        s.set_param(pos, 0.37);
    }
    s.set_param(Pid::SubOn, 1.0);
    s.set_param(Pid::NoiseOn, 1.0);
    s.set_param(Pid::NoiseColor, 1.0);
}

const ROWS: &[Row] = &[
    Row { name: "16v x 3 wt osc, unison 1, sub + noise", budget_pct: 5.0, setup: |s| all_sources(s, 1.0), notes: 16 },
    Row { name: "16v x 3 wt osc, unison 4, sub + noise", budget_pct: 12.0, setup: |s| all_sources(s, 4.0), notes: 16 },
    Row {
        name: "16v x 1 wt osc, unison 16",
        budget_pct: 15.0,
        setup: |s| {
            s.set_param(Pid::Osc1Unison, 16.0);
            s.set_param(Pid::Osc1Pos, 0.37);
        },
        notes: 16,
    },
    Row { name: "idle (no notes)", budget_pct: 0.1, setup: |_| {}, notes: 0 },
];

fn make(row: &Row) -> (Synth, Vec<f32>, Vec<f32>) {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    (row.setup)(&mut s);
    for i in 0..row.notes {
        s.queue_midi(0, [0x90, 36 + i as u8 * 3, 100]);
    }
    let mut l = vec![0.0; BLOCK];
    let mut r = vec![0.0; BLOCK];
    // Past the attack/decay into sustain, smoothers settled.
    for _ in 0..(SR as usize / BLOCK) {
        s.process(&mut l, &mut r);
    }
    assert_eq!(s.active_voices(), row.notes);
    (s, l, r)
}

fn benches(c: &mut Criterion) {
    let mut g = c.benchmark_group("budget");
    for row in ROWS {
        let (mut s, mut l, mut r) = make(row);
        g.bench_function(row.name, |b| b.iter(|| s.process(&mut l, &mut r)));
    }
    g.finish();
}

criterion_group!(group, benches);

fn summary() {
    let block_s = BLOCK as f64 / SR as f64;
    println!("\nBudget summary (48 kHz, {BLOCK}-sample blocks, one core):");
    println!("{:<42} {:>12} {:>9} {:>9}  ", "row", "µs/block", "CPU %", "budget %");
    for row in ROWS {
        let (mut s, mut l, mut r) = make(row);
        let iters = 20_000;
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..iters {
                s.process(&mut l, &mut r);
                std::hint::black_box(&l);
            }
            best = best.min(t.elapsed().as_secs_f64() / iters as f64);
        }
        let pct = best / block_s * 100.0;
        let ok = if pct <= row.budget_pct { "ok" } else { "OVER" };
        println!("{:<42} {:>12.2} {:>9.3} {:>9.1}  {ok}", row.name, best * 1e6, pct, row.budget_pct);
    }
}

fn main() {
    group();
    Criterion::default().configure_from_args().final_summary();
    summary();
}

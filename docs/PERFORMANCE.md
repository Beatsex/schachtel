# Performance (CPU as low as possible)

CPU is a feature. Every change to audio code must keep or improve the benchmark numbers; report before/after.

**Budgets** (release build, Apple M1 / recent x86, 48 kHz, 128-sample block, one core):
| Patch | Target |
|---|---|
| 16 voices × 3 wavetable oscs, unison 1, sub + noise | < 5 % |
| same, Analog Drift 100 % (also with Position 0) | < 5.5 % |
| same, noise plays a stereo sample (keytrack, random start) | < 5.5 % |
| same, unison 4 | < 12 % |
| same + PM matrix active (2 routes) | < 18 % |
| 8 voices × 1 Spectral osc, FFT 2048 | < 15 % |
| same, Spectral Unison on with 1 lane (equals unison off) | < 15 % |
| same, Spectral Unison 4 (4 lanes per voice) | < 20 % |
| same, Stretch + Smear warps and Bin Shift | < 15 % |
| 16 voices × 1 Stretch osc, W = 2^16 (audio thread only; worker reported separately) | < 3 % audio, < 20 % worker |
| 4 LFOs + 4 envs per voice, 16 voices, 16 active matrix routes (on top of row 1) | + < 1 % |
| all 10 LFOs + 6 envs active, 64 active routes | + < 3 % |
| same 16-route row with one high-rate LFO (500 Hz) routed: control rate 32 -> 4 samples, all voices | < 48 % (about 8x the control-rate cost; only while a high-rate LFO is routed) |
| 1 osc unison 16, 16 voices | < 15 % |
| FX rack: distortion, multiband comp, chorus, delay, reverb | < 6 % |
| Convolve, 3 s stereo IR | < 4 % |
| Idle (no notes) | ~0 % (early-out) |

**Rules**
- **Do no work you don't hear:** idle voices are skipped (envelope finished → voice off), silent/disabled sources skipped, FM interleaved path only when a route is non-zero, oversampling only on voices that need it, mod matrix evaluates only active routes, early-out of `perform` when no voice is active (write zeros).
- **Control rate vs audio rate:** modulation (envelopes, LFOs, matrix) at a 32-sample control rate with linear ramps in between. Only FM/PM and amplitude are audio-rate.
- **Static dispatch:** `enum` engines, match once per block, never per sample. No trait objects, closures or `Option` checks inside sample loops.
- **SIMD:** structure-of-arrays layout; process unison voices (and where possible polyphony voices) in SIMD lanes via the `wide` crate (stable Rust). Inner loops branch-free, bounds checks hoisted (iterate slices of known length, `chunks_exact`).
- **Cheap math:** sine/wavetable via table lookup; pitch → frequency via fast `exp2` approximation at control rate; filter coefficients at control rate; no `powf`/`sin`/`exp` per sample. Wavetable frames carry guard samples so interpolation needs no wrap branch.
- **FFT:** `realfft` (half the cost of a complex FFT), power-of-two sizes, plans and scratch buffers reused, analysis shared across voices whenever the source/position is the same, heavy FFTs on the worker thread (Stretch, wavetable warp rebuilds, table loading).
- **Memory:** f32 everywhere in audio paths, contiguous buffers, no pointer chasing per sample, hot per-voice state in one cache-friendly struct.
- **Quality setting** (`Quality`: Eco / Normal / High): Eco = linear interpolation, no FM oversampling, unison ≤ 4, spectral overlap 2×; Normal = Hermite, 2× FM oversampling above threshold, overlap 4×; High = Hermite, 2× oversampling always while FM active, overlap 4–8×. Default Normal.
- **Quality Ultra** (`quality_ultra`: Off / 2x / 4x, appended after the freeze): whole-voice oscillator and filter oversampling with the halfband stages (4x = two cascaded stages). Latched per note; Off costs nothing and is bit-identical to before (`tests/quality_ultra.rs`). Combs, phaser, flangers, Scream and sampled filter types stay at 1x (parallel with an oversampled filter they are offset by a few samples). Container numbers (default row 8.4-9.3 %): Ultra 2x ~3.1x and 4x ~5.8x that row; bench rows `Quality Ultra 2x/4x`.
- **Build profile** (`Cargo.toml`): `[profile.release] opt-level = 3, lto = "fat", codegen-units = 1, debug = 1` (symbols for profiling). Keep `panic = "unwind"` so `catch_unwind` at the FFI boundary works. Planned targets (not set up yet: no target-cpu flags and no `multiversion` today): `aarch64` with `-C target-cpu=apple-m1`; `x86_64` baseline `x86-64-v2` with runtime dispatch for AVX2 hot loops (`multiversion` crate) — never `target-cpu=native` in shipped builds.
- **Measure, don't guess:** `criterion` benches per engine and per budget row above (`cargo bench -p schachtel-core --bench budgets`); profile with `cargo flamegraph` (Linux) or Instruments (macOS). Real check: the DAW's CPU meter with 4 instances (in Live for the Live edition).

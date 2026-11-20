# Project
**schachtel** is a polyphonic software synthesizer written in Rust with four sound engines: **wavetable**, **granular**, **spectral** (FFT resynthesis) and **sampler**. It ships as a CLAP + VST3 plugin and a standalone app. Goal: a clean, real-time-safe instrument that sounds good and can be tested in a DAW.

# Stack
- Rust (stable, edition 2021), Cargo workspace
- Plugin framework: `nih-plug` (CLAP, VST3, standalone via `nih_plug_xtask`)
- GUI: `nih_plug_egui`
- FFT: `realfft` / `rustfft` (plans and buffers created once, outside the audio thread)
- Sample loading: `symphonia` (WAV/FLAC/AIFF/MP3), `hound` for test fixtures
- Lock-free handoff to the audio thread: `rtrb` (ring buffer) and `arc-swap` / `triple_buffer`
- Tests/benches: built-in `cargo test`, `criterion`, `approx`

# Layout
```
crates/
  schachtel-dsp/      # pure DSP, no plugin deps: oscillators, filters, envelopes, LFOs, windows, interpolation
  schachtel-engines/  # wavetable, granular, spectral, sampler engines + voice allocator
  schachtel-plugin/   # nih-plug wrapper: params, MIDI, voice routing, state save/load
  schachtel-gui/      # egui editor (talks to plugin only via params + lock-free queues)
xtask/                # nih_plug_xtask bundler
assets/wavetables/    # factory tables (2048-sample frames)
tests/                # offline render tests + golden files
```
Every engine implements one trait (in `schachtel-engines`):
```rust
pub trait Engine {
    fn prepare(&mut self, sample_rate: f32, max_block: usize); // allocate here, never in process
    fn note_on(&mut self, voice: usize, note: u8, velocity: f32);
    fn note_off(&mut self, voice: usize);
    fn process(&mut self, voice: usize, out: &mut [f32; 2], block: usize, mods: &ModFrame);
    fn reset(&mut self);
}
```

# Commands
- Build: `cargo build --workspace`
- Test: `cargo test --workspace`
- Lint: `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check`
- Bench: `cargo bench -p schachtel-engines`
- Bundle plugin: `cargo xtask bundle schachtel-plugin --release` → `target/bundled/`
- Run standalone: `cargo run -p schachtel-plugin --release --bin schachtel-standalone`
- Allocation check: build tests/standalone with nih-plug feature `assert_process_allocs` in debug

# Real-time rules (non-negotiable)
Inside `process()` and anything it calls:
- **No allocation** (`Vec::push` past capacity, `Box::new`, `String`, `format!`, `collect`), **no locks** (`Mutex`, `RwLock`), **no I/O**, **no logging**, **no panics** on valid input (no `unwrap` on fallible paths, no unchecked indexing that can go out of bounds).
- Allocate everything in `prepare()` / `initialize()` sized for `max_block`, max voices, max grains, max FFT size.
- Samples and wavetables load on a background thread (nih-plug `task_executor`), then are swapped in via `arc-swap` / `rtrb`. The old buffer is dropped **off** the audio thread.
- Smooth every audible parameter (nih-plug `Smoother`), ~5–20 ms. No zipper noise.
- Flush denormals (FTZ/DAZ) at the top of `process()`.
- Output must never contain NaN/Inf; clamp/sanitize at the engine boundary in debug builds with `debug_assert!`.

# DSP conventions
- Internal sample type `f32`; phase accumulators in `f64` where drift matters (wavetable, sampler position).
- **Wavetable:** frames of 2048 samples, up to 256 frames. Build band-limited mipmaps per octave via FFT (zero harmonics above Nyquist) at load time. Frame morph = linear crossfade between adjacent frames; read with cubic Hermite interpolation.
- **Granular:** fixed grain pool (default 128 grains/voice-group, preallocated). Params: position, spray, size, density, pitch, pitch-spread, pan-spread, window shape (Hann / Tukey / Gauss from precomputed LUTs). Grain scheduler is sample-accurate; grains read from a sample or a wavetable frame.
- **Spectral:** STFT, default FFT 2048 / hop 512 (4× overlap), Hann analysis + synthesis windows with correct overlap-add normalization. Phase vocoder with identity phase locking for time-stretch/pitch-shift; spectral freeze, blur, bin shift, spectral filter/tilt. Report latency with `context.set_latency_samples()` whenever FFT size changes.
- **Sampler:** key/velocity zones, root note, start/end, forward + ping-pong loops with crossfade, cubic Hermite interpolation, per-zone tuning/gain. In-RAM samples first; disk streaming is a later milestone.
- **Voices:** fixed max polyphony (default 16), oldest-note voice stealing with a short (~2 ms) fade-out to avoid clicks. Support nih-plug polyphonic modulation IDs.
- Gain in linear internally, dB only in the UI. Frequencies in Hz, times in seconds in the API.

# Code style
- `cargo fmt` defaults; clippy clean with `-D warnings`.
- DSP crates contain **no** nih-plug types — they must be testable without a host.
- Public DSP items get a one-line doc comment that states units and ranges.
- No `unsafe` unless measured as necessary; every `unsafe` block has a `// SAFETY:` comment.
- Parameter IDs are stable strings once released — never rename them (breaks saved projects).

# Testing & definition of done
1. `cargo test --workspace` and clippy pass.
2. Offline render tests: each engine renders a fixed MIDI sequence to a buffer; assert no NaN/Inf, peak < 0 dBFS, and compare against golden files with tolerance.
3. Aliasing test: wavetable saw at C8 — energy above Nyquist-folded region below threshold (FFT of render).
4. Spectral null test: analysis→synthesis with no processing reconstructs the input (after latency) to < -90 dB error.
5. Allocation test: `assert_process_allocs` build plays notes without panicking.
6. **Final check: load the bundled CLAP/VST3 in a DAW (Bitwig/Reaper/Ableton) and play it.** A feature is not done until it works there — no clicks on note on/off, no CPU spikes, automation works, state reloads.
- Before committing audio code, run the `dsp-reviewer` subagent on the diff.

# Workflow
Explore → Plan → Code → Commit. One engine or feature per branch/commit series. Commit messages in imperative mood (`Add granular grain scheduler`).

# Status & open items
- [ ] M0: workspace, nih-plug skeleton, sine voice, MIDI, CI (fmt, clippy, test)
- [ ] M1: wavetable engine with mipmaps + frame morph
- [ ] M2: sampler engine (zones, loops)
- [ ] M3: granular engine (from sample + wavetable source)
- [ ] M4: spectral engine (STFT resynth, freeze, stretch, shift)
- [ ] M5: mod matrix (2 env, 2 LFO, velocity, mod wheel → any param), filter, FX (chorus, delay, reverb)
- [ ] M6: egui editor with wavetable/spectrum display, preset system
- [ ] Later: disk streaming, MPE, oversampling, wavetable import from audio

# References
- @README.md
- @PROMPT.md (kickoff prompt for building the project)
- nih-plug: https://github.com/robbert-vdh/nih-plug

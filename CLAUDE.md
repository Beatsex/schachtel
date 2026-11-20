# Project
**schachtel** is a polyphonic **Max for Live instrument** for Ableton Live. The DSP is written in Rust and runs inside a Max external (`schachtel~`). Each voice has **3 oscillators + 1 sub osc + 1 noise**; every oscillator can run one of five engines: **wavetable**, **granular**, **spectral** (FFT resynthesis), **stretch** (PaulStretch-style extreme time-stretch, modeled on PaulXStretch) or **sampler**. The Max for Live device (`.amxd`) provides the Live UI, MIDI input, automation and sample drag-and-drop. Goal: a clean, real-time-safe instrument that sounds good and works in Live.

# Stack
- Rust (stable, edition 2021), Cargo workspace
- Max external in Rust: [`median`](https://github.com/Cycling74/median) (Cycling '74's Rust wrappers for the Max SDK), crate type `cdylib`
- Max 8.6+/Max 9 bundled with Live 12 Suite (or Live Standard + M4L)
- FFT: `realfft` / `rustfft` (plans and buffers created once, never on the audio thread)
- Wavetable file loading: `hound` (WAV); samples come from Max `buffer~`
- Lock-free handoff to the audio thread: `rtrb` (ring buffer), `arc-swap`
- Tests/benches: `cargo test`, `criterion`, `approx`, `assert_no_alloc`

# Targets & platforms
- macOS: `.mxo` bundle, universal (`aarch64-apple-darwin` + `x86_64-apple-darwin`, merged with `lipo`)
- Windows: `.mxe64` (the `cdylib` `.dll` renamed)
- The cloud/Linux container **cannot build or load the external**. There: build and test the pure DSP crates only. The external is built and tested on the user's Mac/PC with Live.

# Layout
```
crates/
  schachtel-dsp/      # pure DSP, no Max deps: oscillators, filters, envelopes, LFOs, windows, interpolation
  schachtel-engines/  # wavetable, granular, spectral, sampler engines + voice allocator
  schachtel-max/      # median wrapper -> schachtel~ external: inlets/messages, attributes, buffer~ access
device/
  schachtel.amxd      # the Max for Live instrument device (edited in Max from Live)
  schachtel.maxpat    # same patch as plain JSON for readable diffs
  externals/          # built schachtel~.mxo / .mxe64 copied here so the device finds them
assets/wavetables/    # factory tables (2048-sample frames)
scripts/              # build_mac.sh (universal .mxo), build_win.ps1 (.mxe64)
tests/                # offline render tests + golden files
```
# Voice architecture
Each of the 16 voices has **5 sound sources** mixed into the filter/FX chain:

| Source | What it is | Key params |
|---|---|---|
| **Osc 1, 2, 3** | Each slot picks an engine: **Wavetable** (default) / Granular / Spectral / Stretch / Sampler | type, level, pan, octave (-3..+3), semi (±24), fine (±100 ct), engine params (wavetable: table, position, unison 1–8, detune, width, warp) |
| **Sub osc** | Simple band-limited osc tracking **Osc 1's pitch** | shape (sine / triangle / square / saw), octave (-1 / -2), level, pan |
| **Noise** | Noise generator | color (white / pink / brown), tone (tilt filter), stereo (mono/decorrelated), level, pan |

- All three oscs are independent: each has its **own wavetable** (or sample/buffer for sampler/granular/spectral) and its own params. Osc slots that share the same source file share the read-only data (`Arc`), never copies.
- Osc 2/3 can **sync** to Osc 1 (hard sync, band-limited via PolyBLEP-style correction on the reset) and Osc 1 can be **FM/PM** target of Osc 2 (wavetable engine only, amount 0–1). Later milestone; reserve the params now.
- Mixer: per-source level (linear internally, dB in UI), pan, on/off. A source that is off or at level 0 is **not processed** (saves CPU).
- Sub osc and noise are cheap DSP in `schachtel-dsp`, not full engines.
- **CPU budget:** 16 voices × 3 oscs. Spectral is the expensive engine — when 2+ osc slots use Spectral, cap spectral voices (default 8) and document it. Measure with `criterion`: target < 25 % of one core at 48 kHz/128 samples with 16 voices of 3 wavetable oscs, unison 4.

Every oscillator engine implements one trait (in `schachtel-engines`); each voice holds 3 slots of `Box<dyn Engine>` created at prepare time (switching engine type swaps a preallocated instance, never allocates on the audio thread):
```rust
pub trait Engine {
    fn prepare(&mut self, sample_rate: f32, max_block: usize); // allocate here, never in perform
    fn note_on(&mut self, voice: usize, note: u8, velocity: f32);
    fn note_off(&mut self, voice: usize);
    fn process(&mut self, voice: usize, out: &mut [f32; 2], block: usize, mods: &ModFrame);
    fn reset(&mut self);
}
```

# Commands
- Test DSP (any OS, incl. Linux container): `cargo test -p schachtel-dsp -p schachtel-engines`
- Lint: `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check`
- Bench: `cargo bench -p schachtel-engines`
- Build external (macOS): `scripts/build_mac.sh` → `device/externals/schachtel~.mxo`
- Build external (Windows): `scripts/build_win.ps1` → `device/externals/schachtel~.mxe64`
- Follow median's README for the exact bundle/packaging steps; don't guess Info.plist or export symbols.

# Max / Max for Live architecture
- **One external, internal polyphony.** `schachtel~` owns all 16 voices and the voice allocator. Don't use `poly~` — voice stealing, glide and engine state stay in Rust.
- **Outlets:** 2 signal outlets (L/R) → `plugout~ 1 2`. One message outlet for UI feedback (e.g. current wavetable frame, grain count) — throttled, sent via `defer_low`, never per sample.
- **MIDI:** `midiin` → `midiparse` → messages into the external: `note <pitch> <vel>`, `bend <-1..1>`, `cc <num> <val>`, `allnotesoff`. Note messages are queued (`rtrb`) and applied at the start of the next perform block.
- **Parameters:** every user-facing parameter is a `live.dial` / `live.numbox` / `live.menu` / `live.tab` in the device, connected to an attribute or message on the external. Those `live.*` objects are what Live automates, maps to Push and saves with the set.
  - Parameter **Long Names are stable once released** — renaming breaks automation and saved sets.
  - Set Type, Range, Unit Style, Initial Value and "Parameter Visibility: Automated and Stored" on each.
  - The external smooths every audible parameter itself (5–20 ms). Max's message rate is not audio rate.
- **Samples:** `live.drop` → `buffer~ ---schachtel_src` (the `---` prefix makes the name unique per device instance). The external references the buffer by name via median's buffer API and reads it in perform with the buffer locked for the block; re-scan when Max sends buffer-modified notifications.
- **Wavetables:** a file path message (`wavetable <path>`) loads on a background thread; mipmaps are built there; the result is swapped in with `arc-swap`. The old table is dropped off the audio thread.
- **Latency:** the spectral engine adds FFT latency. Report it to Live via M4L's device latency mechanism if available in the user's Max version (verify in Max docs, don't assume); otherwise document the latency in the device info text.
- **Distribution:** freeze the device (Max editor → Freeze) so the `.mxo`/`.mxe64` and factory wavetables are embedded in the `.amxd`.

# Real-time rules (non-negotiable)
Inside the `perform64` routine and everything it calls:
- **No allocation** (`Vec::push` past capacity, `Box::new`, `String`, `format!`, `collect`), **no locks** (other than Max's own buffer lock for the block), **no file I/O**, **no `post`/logging**, **no panics** (a panic unwinding into Max crashes Live — wrap the external entry points in `catch_unwind` as a last resort, and don't rely on it).
- Allocate everything in `dsp64` (when Max tells us sample rate and max vector size) sized for max block, max voices, max grains, max FFT size. Handle sample-rate/vector-size changes by re-preparing there, not in perform.
- Never call Max API functions that aren't thread-safe from the audio thread; send UI updates with `defer_low`/`schedule`.
- Flush denormals (FTZ/DAZ) at the top of perform.
- Output must never contain NaN/Inf; `debug_assert!` at the engine boundary.

# DSP conventions
- Internal sample type `f32` (Max signals are `f64`; convert at the external boundary). Phase accumulators in `f64` where drift matters (wavetable, sampler position).
- **Wavetable:** frames of 2048 samples, up to 256 frames. Band-limited mipmaps per octave via FFT (zero harmonics above Nyquist) at load time. Frame morph = crossfade between adjacent frames; cubic Hermite interpolation.
- **Granular:** fixed grain pool (128, preallocated). Params: position, spray, size, density, pitch, pitch-spread, pan-spread, window shape (Hann / Tukey / Gauss LUTs). Sample-accurate scheduler; grains read from the `buffer~` sample or a wavetable frame.
- **Spectral:** STFT, default FFT 2048 / hop 512, Hann analysis + synthesis windows with correct overlap-add normalization. Phase vocoder with identity phase locking for time-stretch/pitch-shift; spectral freeze, blur, bin shift, spectral filter/tilt.
- **Stretch (PaulStretch / PaulXStretch-style):** extreme time-stretch of the `buffer~` source into evolving pads/drones.
  - **Algorithm:** take a Hann-windowed (or Kaiser-ish "Paul" window) frame of size `W` (2^12 … 2^18, default 2^16) at the current read position → FFT → keep magnitudes, **replace every phase with a random phase** → IFFT → window → overlap-add with hop `W/2` (or `W/4`). The read position advances by `hop / stretch` per output frame. Stretch 1× … 10 000×, plus **Freeze** (position stops advancing; new random phases keep it alive).
  - **Pitch per note** is done in the spectrum: resample the magnitude array by the note's ratio (`2^((note-root)/12)`) before phase randomization. No resampling of the output, no formant smear beyond what the algorithm already does.
  - **Spectral chain** (each stage on/off, order fixed in v1): Harmonics (keep N harmonics of a fundamental with a bandwidth), Pitch shift, Frequency shift, Octave mix (-2/-1/0/+1/+1.5/+2 levels), Spread (magnitude smoothing across bins), Tonal ↔ Noise (keep peaks vs. residual), Filter (low/high cut), Spectral compressor. Plus Onset sensitivity (shorten stretch on transients) and Loop start/end on the source.
  - **Threading:** big FFTs must not run on the audio thread. A **worker thread** (spawned in the external's `new`, joined in `free`) renders frames ahead into per-voice `rtrb` ring buffers; the audio thread only reads/overlap-adds. Analysis (window + FFT + magnitudes at a given position) is **cached and shared** across voices reading the same position; each voice only does magnitude resample + random phases + IFFT. If a frame isn't ready (underrun), output silence with a short fade and count it — never block.
  - Note-on latency ≈ one frame compute (target < 10 ms at W = 2^16); fade the voice in when its first frame arrives.
  - **Memory:** preallocate buffers for the max window, but only for osc slots set to Stretch; switching a slot to Stretch allocates on the worker thread and swaps in.
  - RNG for phases: per-voice xorshift, seeded per note, deterministic in tests.
- **Sampler:** key/velocity zones, root note, start/end, forward + ping-pong loops with crossfade, cubic Hermite interpolation, per-zone tune/gain.
- **Voices:** 16 max, oldest-note stealing with a ~2 ms fade-out (no clicks).
- Gain linear internally, dB only in the UI. Hz and seconds in the API.

# Licensing (PaulXStretch)
- PaulXStretch's C++ source is **GPL-3.0**. The original Paulstretch algorithm (Paul Nasca's paulstretch_python) is public domain.
- **Default: clean-room.** Implement Stretch from the algorithm description above and the public-domain Python reference. **Do not copy or translate code from the PaulXStretch repository** — doing so would make schachtel GPL-3.0. Feature ideas (the spectral chain) are fine to reimplement.
- If the project is ever declared GPL-3.0, this rule can be lifted — only the user decides that.

# Code style
- `cargo fmt` defaults; clippy clean with `-D warnings`.
- `schachtel-dsp` and `schachtel-engines` contain **no** median/Max types — they must build and test on Linux without the Max SDK.
- `schachtel-max` stays thin: parse messages/attributes, own the queues, call the engines.
- Public DSP items get a one-line doc comment with units and ranges.
- No `unsafe` outside `schachtel-max` FFI glue; every `unsafe` block has a `// SAFETY:` comment.

# Testing & definition of done
1. DSP tests + clippy pass (runs in the Linux container).
2. Offline render tests: each engine renders a fixed note sequence; assert no NaN/Inf, peak < 0 dBFS, compare to golden files with tolerance.
3. Aliasing test: wavetable saw at MIDI 108 — aliased energy ≥ 60 dB below the fundamental.
4. Spectral null test: analysis → synthesis with no processing reconstructs input (after latency) to < -90 dB error.
4b. Stretch tests: long-term average magnitude spectrum of a stretched sine/chord matches the source within tolerance; note +12 moves the spectral peak by one octave; Freeze output stays stable in level; no underruns at W = 2^16 with 16 voices in a release-build bench.
5. Allocation test: render through `assert_no_alloc` — no allocation in the process path.
6. External builds on macOS (and Windows if targeted) and loads in Max without errors in the Max Console.
7. **Final check: load `schachtel.amxd` in Ableton Live and play it.** Not done until: no clicks on note on/off, no CPU spikes in Live's CPU meter, every `live.*` parameter automates, state reloads after saving and reopening the Live set, two instances on two tracks don't share buffers.
- Before committing audio code, run the `dsp-reviewer` subagent on the diff.

# Workflow
Explore → Plan → Code → Commit. One engine or feature per commit series. Commit messages in imperative mood (`Add granular grain scheduler`). Commit `schachtel.maxpat` alongside `.amxd` changes so patch diffs are readable.

# Status & open items
- [ ] M0: workspace, median `schachtel~` skeleton (voice with 3 osc slots + sub + noise + mixer, sine in each slot), note messages, minimal `.amxd`, build scripts, CI for DSP crates
- [ ] M1: wavetable engine (mipmaps, frame morph, unison) in all 3 osc slots, each with its own table; sub osc shapes; noise colors; mixer live.* params
- [ ] M2: sampler engine reading `buffer~` from `live.drop`
- [ ] M3: granular engine (sample + wavetable source)
- [ ] M4: spectral engine (STFT resynth, freeze, stretch, shift) + latency handling
- [ ] M4c: Stretch engine (PaulStretch core, worker thread, freeze, per-note pitch) → then spectral chain stages
- [ ] M4b: osc sync (2/3 → 1) and FM (2 → 1)
- [ ] M5: mod matrix (2 env, 2 LFO, velocity, mod wheel → params), filter, FX
- [ ] M6: device UI polish (wavetable/spectrum display via `jsui` or `live.scope~`), presets via Live's device presets, frozen release build
- [ ] Later: MPE, Push 3 parameter banks, wavetable import from audio

# References
- @README.md
- @PROMPT.md (kickoff + milestone prompts)
- median: https://github.com/Cycling74/median
- Paulstretch algorithm (public domain reference): https://github.com/paulnasca/paulstretch_python
- PaulXStretch (GPL-3.0 — features only, don't copy code): https://sourceforge.net/projects/paulxstretch/
- Max for Live production guidelines: https://github.com/Ableton/maxdevtools/tree/main/m4l-production-guidelines

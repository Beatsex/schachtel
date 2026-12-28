# Architecture

Stack, layout, hosts and the DSP design of schachtel. Moved out of CLAUDE.md; the hard rules (real-time, performance, legal) stay there.

## Stack
- Rust (stable, edition 2021), Cargo workspace
- Max external in Rust (Live edition, L-track; crate not created yet): [`median`](https://github.com/Cycling74/median) (Cycling '74's Rust wrappers for the Max SDK), crate type `cdylib`
- Plugin + standalone: [`nih-plug`](https://github.com/robbert-vdh/nih-plug) (ISC; pinned rev, **vendored** in `vendor/nih-plug` with two state-loading fixes — see `vendor/nih-plug/SCHACHTEL_PATCHES.md`; upstream is in maintenance mode, community fork: nice-plug) for CLAP + standalone, `default-features = false` so the GPLv3 VST3 bindings are never compiled; [`clap-wrapper`](https://github.com/free-audio/clap-wrapper) for VST3/AUv2; validation with `clap-validator`, `pluginval`, `auval`
- Webview for the editor in plugin/standalone: **`wry` (≥ 0.57.3) in a `baseview` child window, own integration** (decided Nov 2026, see docs/UI_UX.md §10a); macOS + Windows first, Linux plugin shows the host's generic view for now
- Live edition: Max 8.6+/Max 9 bundled with Live 12 Suite (or Live Standard + M4L)
- FFT: `realfft` / `rustfft` (plans and buffers created once, never on the audio thread)
- Audio file loading (wavetables and sampler samples in plugin/standalone, on the worker thread): WAV through our own chunk reader, AIFF/FLAC/MP3/Ogg Vorbis through `symphonia` (`schachtel-core/src/audio.rs`). In the Live edition samples come from Max `buffer~`
- Lock-free handoff to the audio thread: `rtrb` (ring buffer). Tables/samples travel worker → audio thread through one `rtrb` queue and the replaced `Arc` travels back through a second one, so the audio thread never frees memory (`arc-swap` was not used: its first `load()` on a new thread can allocate a thread-local debt node).
- Tests/benches: `cargo test`, `criterion`, `approx`, `assert_no_alloc`

## Targets & platforms
- **Max external (L-track):** macOS `.mxo` (universal `aarch64` + `x86_64` via `lipo`), Windows `.mxe64`.
- **Plugins:** `.clap` (nih-plug, ISC) on macOS/Windows/Linux; **VST3** and **AUv2** produced from the CLAP with **clap-wrapper** (free-audio; MIT/Apache SDKs — VST3 SDK is MIT since v3.8, Oct 2025). Do **not** use nih-plug's own VST3 export unless its bindings are confirmed non-GPL at that time (it historically used GPLv3 `vst3-sys`, which would force schachtel to be GPL). AU needs macOS; AUv3 later if wanted.
- **Standalone:** macOS app, Windows exe, Linux binary. **Decided in M0: nih-plug's standalone wrapper** — same Rust crate and cargo build as the CLAP, no CMake, JACK/ALSA/CoreAudio/WASAPI + MIDI already wired; limitation: device selection only via CLI flags, no in-app settings UI yet (P2 adds that, or revisits clap-wrapper's standalone).
- **The Linux container** can build and test the DSP crates, `schachtel-render`, the web editor, and the **CLAP plugin incl. `clap-validator`**. It cannot build/load the Max external, VST3/AU bundles for Mac, or run Live — those are built and tested on the user's Mac/PC.
- **Signing:** macOS builds (external, plugins, app) need codesigning + notarization for distribution; Windows optional signing. Script it in `scripts/`, secrets never in the repo.

## Layout
```
crates/
  schachtel-dsp/      # pure DSP, no host deps: oscillators, filters, envelopes, LFOs, windows, interpolation
  schachtel-engines/  # wavetable, granular, spectral, sampler, stretch engines + voice allocator + arp
  schachtel-core/     # host-agnostic synth: Synth struct (process/note/param API), PARAM REGISTRY (ids, names, ranges, units,
                      #   smoothing, Push/short names), Patch + .schachtel preset format, transport/clock trait, sample-source trait
  schachtel-plugin/   # nih-plug CLAP plugin + standalone (thin adapter over schachtel-core); page.rs inlines the editor
  schachtel-render/   # offline render CLI (tests, previews, loudness, sound matching)
  schachtel-import/   # preset/wavetable importers (Vital, Serum 2, WAV tables) -> Patch + ImportReport
  schachtel-max/      # (L-track, not created yet) median wrapper -> schachtel~ external
tools/gen-params/     # generates the plugin param declarations (and later the live.* specs) from the registry
tools/gen-notices/    # generates the third-party notices the Windows installer, the macOS beta zip and the Linux zip ship
vendor/nih-plug/      # patched nih-plug (see SCHACHTEL_PATCHES.md)
wrapper/              # clap-wrapper CMake project for VST3/AU
ui/editor/            # web editor: plain HTML/JS on the design system; dev.html = browser mock, e2e.mjs = Playwright checks
assets/presets/       # factory presets (.schachtel); a render test checks every file
docs/UI_UX.md         # UI/UX plan — source of truth for everything UI
docs/formats/         # our own notes on third-party file formats (no copied code) + GAPS.md
docs/STATUS.md        # open items per milestone + milestone log (what was built, numbers, fixed findings)
docs/*.md             # specs moved out of CLAUDE.md (index in CLAUDE.md "Where to read more")
installer/           # Windows installer, macOS beta zip and Linux zip files incl. THIRD_PARTY_NOTICES.txt
prototypes/          # throwaway UI prototypes (not shipped)
scripts/              # wrap_clap.sh / .ps1 (VST3/AU); later build_mac.sh / build_win.ps1 for the external
tests/golden/         # golden render files
device/               # (L-track, not created yet) schachtel.amxd + .maxpat, externals/, ui/ strip visuals
```
Built-in wavetables are generated in code (no factory table files). Top-level docs: `README.md` (users), `BUILDING.md`, `CONTRIBUTING.md` (DCO, compatibility freeze), `CHANGELOG.md`, `DESIGN.md` (editor design language).

## Hosts & formats (one core, three front ends)
- **`schachtel-core` owns everything audible and every parameter.** Front ends are thin adapters: they translate host events (MIDI/MPE/CLAP note expressions, parameter changes, transport, sample loading) into core calls and nothing else. A feature implemented in a front end instead of the core is a bug.
- **One parameter registry** (`schachtel-core::params`): stable string IDs, display names, ranges, units, default, smoothing time, automatable flag, Push/short name. `tools/gen-params` generates the M4L `live.*` objects and the plugin's parameter list from it. **IDs never change once released** (automation + presets in every host depend on them). Frozen from the public beta v0.2.0 on (ticket #21): ID, range/step/skew, option order (choice lists never grow — add a new parameter instead) and default; display/short names, unit text and smoothing may change. Preset format: every version reads all older ones via per-version migrations. Plugin parameter count: keep automatable set focused, as in M4L.
- **Presets:** `.schachtel` = JSON `Patch` (params by ID + blobs: LFO shapes, routes, wavetables by path or embedded, sample paths) + metadata. Same file loads in M4L, plugin and standalone. M4L additionally keeps Live `.adv` presets working (the `.schachtel` blob lives in a `pattr`). Plugin host state = the same `Patch` serialized.
- **Host differences, handled in the adapters:**
  | Concern | Max for Live | Plugin (CLAP/VST3/AU) | Standalone |
  |---|---|---|---|
  | Parameters/automation | `live.*` objects | host parameters (CLAP param events with sample offsets; VST3/AU via clap-wrapper) | internal only (MIDI learn) |
  | Tempo / beat position | `plugsync~`/`transport` → core clock | host transport info per block | internal clock (tempo field) + optional Ableton Link (EXPLORE) |
  | MPE / expression | MIDI per channel | MIDI MPE; **CLAP polyphonic note expressions + polyphonic modulation** mapped to the same per-voice sources | MIDI MPE from device |
  | Microtuning | Live 12 tuning via ±48 MPE bend | **Scala `.scl`/`.kbm` loading + MTS-ESP client** (moved to NEXT) | same as plugin |
  | Samples / wavetables | `live.drop` → `buffer~` | file dialog / drag-and-drop onto the editor → core sample loader (WAV/AIFF/FLAC via symphonia) | same as plugin |
  | Latency (spectral) | M4L mechanism (verify) | report to host (`set_latency_samples`) | n/a |
  | Editor | device strip + `jweb` editor window | `ui/editor` in a `wry` webview (macOS/Windows; Linux shows the host's generic view) | planned (P2): same web editor in the app window; today no editor window |
- **Real-time rules and Performance budgets apply identically** in all front ends; benches run on the core, so numbers are host-independent.
- **The sampler/granular/stretch "source" is a trait** in core: M4L implements it over a locked `buffer~`, plugin/standalone over an owned `Arc<[f32]>` handed over through `rtrb` (see Stack).

## Voice architecture
Each of the 16 voices has **5 sound sources** mixed into the filter/FX chain:

| Source | What it is | Key params |
|---|---|---|
| **Osc 1, 2, 3** | Each slot picks an engine: **Wavetable** (default) / Granular / Spectral / Stretch / Sampler | type, level, pan, octave (-3..+3), semi (±24), fine (±100 ct), phase + random phase, keytrack on/off, filter routing (F1 / F2 / both / direct), engine params (wavetable: table, position, unison 1–16, detune, blend, width, stack, 2 warp slots) |
| **Sub osc** | Simple band-limited osc tracking **Osc 1's pitch** | shape (sine / triangle / square / saw), octave (-1 / -2), level, pan |
| **Noise** | Noise generator | color (white / pink / brown), tone (tilt filter), stereo (mono/decorrelated), level, pan |

- All three oscs are independent: each has its **own wavetable** (or sample/buffer for sampler/granular/spectral) and its own params. Osc slots that share the same source file share the read-only data (`Arc`), never copies.
- Osc 2/3 can **hard-sync** to Osc 1 (band-limited reset, PolyBLEP-style correction).
- Oscs can modulate each other with **FM / PM / AM** (see "FM / PM / AM") and spectrally (see "Spectral modulation").
- Mixer: per-source level (linear internally, dB in UI), pan, on/off. A source that is off or at level 0 is **not processed** — unless it is used as a modulator (then it runs but isn't mixed).
- Sub osc and noise are cheap DSP in `schachtel-dsp`, not full engines.
- CPU rules and budgets: see "Performance".

Every oscillator engine implements one trait (in `schachtel-engines`). Voices hold engines as an **`enum OscEngine { Wavetable(..), Granular(..), Spectral(..), Stretch(..), Sampler(..) }`**, not `Box<dyn Engine>` — static dispatch once per block lets the compiler inline and vectorize the inner loops. Each slot keeps a preallocated instance of each engine type it may switch to (or gets one from the worker thread); switching never allocates on the audio thread.
```rust
pub trait Engine {
    fn prepare(&mut self, sample_rate: f32, max_block: usize); // allocate here, never in perform
    fn note_on(&mut self, voice: usize, note: u8, velocity: f32, seed: u32); // seed: deterministic random start phases
    fn note_off(&mut self, voice: usize);
    /// `pm`: per-sample phase/frequency modulation input in radians (None = no FM, fast path).
    /// Adds one control block (≤ 32 samples) of `voice` into `out` (stereo slices, equal length).
    fn process(&mut self, voice: usize, out: [&mut [f32]; 2], mods: &ModFrame, pm: Option<&[f32]>);
    fn reset(&mut self);
}
```

## FM / PM / AM
- **Mod matrix 3 × 3 + feedback:** every osc (and the sub osc and noise) can modulate Osc 1/2/3. Each route has an amount (0–1, mapped to modulation index 0–~10) and is modulatable by the mod matrix (envelopes, velocity, LFOs).
- **Modes per carrier:** `PM` (default — phase modulation, pitch stays stable, DX-style), `FM` (linear through-zero FM), `AM` (amplitude/ring: `carrier × (1 - d + d·mod)`; d = 1 → ring mod).
- **Self-feedback** per osc (0–1) with one-sample delay and a one-pole lowpass on the feedback path (DX-style, tames noise).
- **Carriers:** wavetable engine and sub osc (they have a phase). **Modulators:** any source — granular, spectral, stretch, sampler and noise outputs can modulate a wavetable carrier (audio-rate PM from a sample/pad = rich textures). Non-phase engines as carriers only accept AM.
- **Processing order:** Osc 3 → 2 → 1 in a fixed order; routes "upwards" (e.g. 1 → 3) and feedback use the previous sample (one-sample delay). When any route is active the voice runs a **per-sample interleaved path**; when all amounts are 0 it runs the per-block fast path (no cost for FM when unused).
- **Aliasing:** FM sidebands go past Nyquist. The carrier's mipmap level is chosen from the *instantaneous* frequency estimate, and voices with FM index above a threshold run **2× oversampled** (polyphase halfband IIR up/down) — only those voices, only while FM is active. Quality setting decides (see "Performance").

## Spectral modulation
All spectral modulation runs at **control rate** (per frame / per 32–64 samples), never per sample per bin.
1. **Wavetable spectral warps** (in the wavetable engine, since every frame is already stored as harmonics): harmonic tilt / spectral filter, odd ↔ even balance, harmonic stretch (inharmonic partials), harmonic shift, harmonic phase randomize, spectral morph between frames (interpolating magnitudes instead of crossfading waveforms). The modified table is rebuilt from harmonics by IFFT on the **worker thread**, results are **cached by quantized parameter value** (e.g. 128 steps) and the audio thread crossfades between the two nearest cached tables. Global (non-per-voice) warp settings → one shared table for all voices.
2. **Cross-osc spectral modulation** (in the Spectral engine): use another osc as spectral modulator — **vocode** (carrier phases × modulator magnitudes, with band smoothing), **spectral morph** (interpolate magnitudes between two oscs), **spectral gate/AM** (modulator magnitude gates carrier bins).
3. **Spectral motion:** per-bin slow random/LFO fields over magnitudes (shimmer, drift), bin-shift and tilt LFOs. Fields are generated at frame rate from a small number of control points, interpolated across bins.
4. **Mod-matrix targets:** every spectral and stretch parameter (freeze, blur, shift, tilt, spread, octave mix, chain stages) is a mod-matrix target, applied once per STFT frame.

## DSP conventions
- Internal sample type `f32` (Max signals are `f64`; convert at the external boundary). Phase accumulators in `f64` where drift matters (wavetable, sampler position).
- **Wavetable:** frames of 2048 samples, up to 256 frames. Band-limited mipmaps, three per octave (28 levels, top harmonic 1023 down to 1; the chosen level keeps ≥ 0.79 × Nyquist), via FFT at load time. A level is stored decimated to the smallest power of two ≥ 16 samples per kept harmonic (at least 1024, at most 2048), so it is exact and holds mipmap memory to ≈ 1.8× the old one-per-octave layout. Phases stay in 2048-sample units; `FrameRef::locate` maps them onto the level's cycle. Frame morph = crossfade between adjacent frames; cubic Hermite interpolation.
- **Granular:** fixed grain pool (256, preallocated; Eco 32 / Normal 96 / High 128, 256 with unison). Params: position, spray, size, density, pitch, pitch-spread, pan-spread, window shape (10 LUTs, amount and skew warp per grain), per-grain random length / level / window, density and length modes (free, tempo-synced, grain count / percent of period), jump start, per-voice grain limit, scan range / reverse / key track / tempo lock, scan loop region with looping grains, grain unison with spawn patterns. Sample-accurate scheduler (each grain carries its start delay); grains read from the `buffer~` sample or a wavetable frame. Synced density and scan run free from note-on (not locked to the host beat grid).
- **Spectral:** STFT, default FFT 2048 / hop 512, Hann analysis + synthesis windows with correct overlap-add normalization. Phase vocoder with identity phase locking for time-stretch/pitch-shift; spectral freeze, blur, bin shift, spectral filter/tilt. Scan speed takes a range (×1/2/4), reverse, key track, tempo lock or one pass per bar division; a loop region (Forward with equal-power crossfade, read position kept unfolded so the vocoder's hop displacement stays exact across the seam; or Ping-Pong). Transients: positive spectral flux > 60 % of the previous frame's energy marks an onset (≤ 1 per 40 ms, decided on channel 0 for both channels), which skips the blur and resets synthesis phases. The spectral filter mask (LP/HP/BP/Notch/Comb/Formant, or the current wavetable frame's first 64 harmonics placed at multiples of the cutoff) is folded into the cached per-bin gain, so it costs nothing per hop.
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

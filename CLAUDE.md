# Project
**schachtel** is a polyphonic **Max for Live instrument** for Ableton Live. The DSP is written in Rust and runs inside a Max external (`schachtel~`). Each voice has **3 oscillators + 1 sub osc + 1 noise**, cross-modulated by **FM / PM / AM** and **spectral modulation**, fully playable with **MPE**, with CPU kept as low as possible; every oscillator can run one of five engines: **wavetable**, **granular**, **spectral** (FFT resynthesis), **stretch** (PaulStretch-style extreme time-stretch, modeled on PaulXStretch) or **sampler**.

**The plugin is the main product.** schachtel ships as front ends over one shared core (see "Hosts & formats"), built in this order:
1. **Plugin (main)** — **CLAP**, **VST3**, **AU (v2)** for every DAW (Bitwig, Reaper, Logic, Cubase, FL Studio, Studio One, Live, …).
2. **Standalone app** (macOS, Windows, Linux) with audio/MIDI device selection — same build as the plugin.
3. **Live edition (later)** — Max for Live device (`.amxd`) on the same core for the deepest Live integration (device strip, Live tuning, Push, `live.*` automation).
Where this file describes Max-specific mechanisms (`live.*`, `buffer~`, `defer_low`, `plugsync~`), they apply to the Live edition; the plugin uses the equivalents in the "Hosts & formats" table.
Same sound, same presets (`.schachtel`), same editor UI everywhere. Goal: a clean, real-time-safe instrument that sounds good in any host.

# Stack
- Rust (stable, edition 2021), Cargo workspace
- Max external in Rust: [`median`](https://github.com/Cycling74/median) (Cycling '74's Rust wrappers for the Max SDK), crate type `cdylib`
- Plugin + standalone: [`nih-plug`](https://github.com/robbert-vdh/nih-plug) (ISC; pinned rev, **vendored** in `vendor/nih-plug` with two state-loading fixes — see `vendor/nih-plug/SCHACHTEL_PATCHES.md`; upstream is in maintenance mode, community fork: nice-plug) for CLAP + standalone, `default-features = false` so the GPLv3 VST3 bindings are never compiled; [`clap-wrapper`](https://github.com/free-audio/clap-wrapper) for VST3/AUv2; validation with `clap-validator`, `pluginval`, `auval`
- Webview for the editor in plugin/standalone: **`wry` (≥ 0.57.3) in a `baseview` child window, own integration** (decided Nov 2026, see docs/UI_UX.md §10a); macOS + Windows first, Linux plugin shows the host's generic view for now
- Max 8.6+/Max 9 bundled with Live 12 Suite (or Live Standard + M4L)
- FFT: `realfft` / `rustfft` (plans and buffers created once, never on the audio thread)
- Wavetable file loading: `hound` (WAV); samples come from Max `buffer~`
- Lock-free handoff to the audio thread: `rtrb` (ring buffer). Tables/samples travel worker → audio thread through one `rtrb` queue and the replaced `Arc` travels back through a second one, so the audio thread never frees memory (`arc-swap` was not used: its first `load()` on a new thread can allocate a thread-local debt node).
- Tests/benches: `cargo test`, `criterion`, `approx`, `assert_no_alloc`

# Targets & platforms
- **Max external:** macOS `.mxo` (universal `aarch64` + `x86_64` via `lipo`), Windows `.mxe64`.
- **Plugins:** `.clap` (nih-plug, ISC) on macOS/Windows/Linux; **VST3** and **AUv2** produced from the CLAP with **clap-wrapper** (free-audio; MIT/Apache SDKs — VST3 SDK is MIT since v3.8, Oct 2025). Do **not** use nih-plug's own VST3 export unless its bindings are confirmed non-GPL at that time (it historically used GPLv3 `vst3-sys`, which would force schachtel to be GPL). AU needs macOS; AUv3 later if wanted.
- **Standalone:** macOS app, Windows exe, Linux binary. **Decided in M0: nih-plug's standalone wrapper** — same Rust crate and cargo build as the CLAP, no CMake, JACK/ALSA/CoreAudio/WASAPI + MIDI already wired; limitation: device selection only via CLI flags, no in-app settings UI yet (P2 adds that, or revisits clap-wrapper's standalone).
- **The Linux container** can build and test the DSP crates, `schachtel-render`, the web editor, and the **CLAP plugin incl. `clap-validator`**. It cannot build/load the Max external, VST3/AU bundles for Mac, or run Live — those are built and tested on the user's Mac/PC.
- **Signing:** macOS builds (external, plugins, app) need codesigning + notarization for distribution; Windows optional signing. Script it in `scripts/`, secrets never in the repo.

# Layout
```
crates/
  schachtel-dsp/      # pure DSP, no host deps: oscillators, filters, envelopes, LFOs, windows, interpolation
  schachtel-engines/  # wavetable, granular, spectral, sampler engines + voice allocator
  schachtel-core/     # host-agnostic synth: Synth struct (process/note/param API), PARAM REGISTRY (ids, names, ranges, units,
                      #   smoothing, Push/short names), Patch + .schachtel preset format, transport/clock trait, sample-source trait
  schachtel-max/      # median wrapper -> schachtel~ external (thin adapter over schachtel-core)
  schachtel-plugin/   # nih-plug CLAP plugin + standalone (thin adapter over schachtel-core); clap-wrapper config for VST3/AU
  schachtel-render/   # offline render CLI (tests, previews, loudness, sound matching)
tools/gen-params/     # generates live.* specs for the .maxpat AND plugin param declarations from the registry
  schachtel-import/   # preset/wavetable importers (Vital, Serum, Phase Plant, WAV tables) -> Patch + ImportReport
docs/formats/         # our own notes on third-party file formats (no copied code)
device/
  schachtel.amxd      # the Max for Live instrument device (edited in Max from Live)
  schachtel.maxpat    # same patch as plain JSON for readable diffs
  externals/          # built schachtel~.mxo / .mxe64 copied here so the device finds them
assets/wavetables/    # factory tables (2048-sample frames)
assets/presets/       # factory presets (.schachtel); a render test checks every file
device/ui/            # v8ui/jsui strip visuals, bridge.js, built editor.html (single file)
ui/                   # web editor source: TypeScript + Vite + Svelte 5, WebGL2; mock bridge for browser dev
docs/UI_UX.md         # UI/UX plan — source of truth for everything UI
scripts/              # build_mac.sh (universal .mxo), build_win.ps1 (.mxe64)
tests/                # offline render tests + golden files
```
# Hosts & formats (one core, three front ends)
- **`schachtel-core` owns everything audible and every parameter.** Front ends are thin adapters: they translate host events (MIDI/MPE/CLAP note expressions, parameter changes, transport, sample loading) into core calls and nothing else. A feature implemented in a front end instead of the core is a bug.
- **One parameter registry** (`schachtel-core::params`): stable string IDs, display names, ranges, units, default, smoothing time, automatable flag, Push/short name. `tools/gen-params` generates the M4L `live.*` objects and the plugin's parameter list from it. **IDs never change once released** (automation + presets in every host depend on them). Plugin parameter count: keep automatable set focused, as in M4L.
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
  | Editor | device strip + `jweb` editor window | same web editor in a webview (e.g. `wry` / nih-plug webview integration) | same web editor in the app window |
- **Real-time rules and Performance budgets apply identically** in all front ends; benches run on the core, so numbers are host-independent.
- **The sampler/granular/stretch "source" is a trait** in core: M4L implements it over a locked `buffer~`, plugin/standalone over an owned `Arc<[f32]>` swapped via `arc-swap`.

# Voice architecture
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

# FM / PM / AM
- **Mod matrix 3 × 3 + feedback:** every osc (and the sub osc and noise) can modulate Osc 1/2/3. Each route has an amount (0–1, mapped to modulation index 0–~10) and is modulatable by the mod matrix (envelopes, velocity, LFOs).
- **Modes per carrier:** `PM` (default — phase modulation, pitch stays stable, DX-style), `FM` (linear through-zero FM), `AM` (amplitude/ring: `carrier × (1 - d + d·mod)`; d = 1 → ring mod).
- **Self-feedback** per osc (0–1) with one-sample delay and a one-pole lowpass on the feedback path (DX-style, tames noise).
- **Carriers:** wavetable engine and sub osc (they have a phase). **Modulators:** any source — granular, spectral, stretch, sampler and noise outputs can modulate a wavetable carrier (audio-rate PM from a sample/pad = rich textures). Non-phase engines as carriers only accept AM.
- **Processing order:** Osc 3 → 2 → 1 in a fixed order; routes "upwards" (e.g. 1 → 3) and feedback use the previous sample (one-sample delay). When any route is active the voice runs a **per-sample interleaved path**; when all amounts are 0 it runs the per-block fast path (no cost for FM when unused).
- **Aliasing:** FM sidebands go past Nyquist. The carrier's mipmap level is chosen from the *instantaneous* frequency estimate, and voices with FM index above a threshold run **2× oversampled** (polyphase halfband IIR up/down) — only those voices, only while FM is active. Quality setting decides (see "Performance").

# Spectral modulation
All spectral modulation runs at **control rate** (per frame / per 32–64 samples), never per sample per bin.
1. **Wavetable spectral warps** (in the wavetable engine, since every frame is already stored as harmonics): harmonic tilt / spectral filter, odd ↔ even balance, harmonic stretch (inharmonic partials), harmonic shift, harmonic phase randomize, spectral morph between frames (interpolating magnitudes instead of crossfading waveforms). The modified table is rebuilt from harmonics by IFFT on the **worker thread**, results are **cached by quantized parameter value** (e.g. 128 steps) and the audio thread crossfades between the two nearest cached tables. Global (non-per-voice) warp settings → one shared table for all voices.
2. **Cross-osc spectral modulation** (in the Spectral engine): use another osc as spectral modulator — **vocode** (carrier phases × modulator magnitudes, with band smoothing), **spectral morph** (interpolate magnitudes between two oscs), **spectral gate/AM** (modulator magnitude gates carrier bins).
3. **Spectral motion:** per-bin slow random/LFO fields over magnitudes (shimmer, drift), bin-shift and tilt LFOs. Fields are generated at frame rate from a small number of control points, interpolated across bins.
4. **Mod-matrix targets:** every spectral and stretch parameter (freeze, blur, shift, tilt, spread, octave mix, chain stages) is a mod-matrix target, applied once per STFT frame.

# Sound-design feature set (Serum 2–class)
Target depth comparable to flagship soft synths like Serum 2. **Feature ideas only** — our own design, names, UI and code; no copied assets, presets, wavetables or look.

## Modulation sources
- **10 LFO slots** (4 shown by default, "+" adds more; each per-voice or global; inactive LFOs cost nothing):
  - Shapes: drawable multi-point editor (curve per segment, grid snap 1–32) + presets Sine, Triangle, Saw, Square, **S&H**, **Smooth random**, **Chaos** (Lorenz / Rössler attractor, computed at control rate).
  - Modes: **Free**, **Trigger** (restart on note), **Envelope** (one-shot, holds last value).
  - Rate: Hz or tempo-synced (1/64 … 8 bars, straight/dotted/triplet), phase offset, **delay** + **rise** (fade-in), smooth, unipolar/bipolar.
- **6 envelope slots** (4 shown by default): Env 1 = amp (fixed), the rest free. DAHDSR with a curve per segment, velocity sensitivity, optional loop (AD loop) for rhythmic shapes.
- **Voice sources:** velocity, note/keytrack, per-note random (new value at note-on), mod wheel, pitch bend, aftertouch, the 5 MPE dimensions, 8 macros.
- **Step sequencer lanes** (from the Arp/Seq, below) as mod sources.

## Mod matrix
- **64 route slots**, only active ones evaluated. Per route: source, target, amount (bipolar), **aux source** (scales the amount — e.g. mod wheel controls LFO depth), **remap curve** (drawable), unipolar/bipolar, mute, per-voice/global.
- Route amounts are themselves targets (modulate modulation).
- Every continuous parameter of every engine, filter, FX slot, LFO (rate, shape morph), envelope (times) and the arp is a target.

## Oscillator extras
- **Warp modes** (wavetable engine, 2 slots per osc): Sync, Bend +/−/±, Mirror, PWM, Quantize (bit/sample reduction of the frame), Flip, **Remap** (drawable phase curve). FM/PM/AM from other oscs lives in the FM matrix. Warps that reshape phase run inside the phase→table lookup (no extra pass); band-limiting via mipmap choice from effective frequency.
- **Unison** up to 16 voices per osc: detune curve (linear/exp), blend (center vs. sides level), stereo width, **stack** (octave / fifth stacks), random start phase.
- **Voicing:** poly / mono / legato, glide (time, always / legato only, constant time vs. constant rate), voice count limit per patch (1–16).

## Filters
- **2 filters**, routing **serial / parallel**; each source picks F1, F2, both or direct.
- Types: LP/HP/BP/Notch 12 & 24 dB, **ladder** (nonlinear, 4-pole), SVF, **comb** (+/−), **formant/vowel** morph, **phaser-style** allpass filter, plus drive and keytrack. Coefficients at control rate; zero-delay-feedback (TPT) structures for modulation stability.

## FX rack
- **10 slots, reorderable**, each on/off and with a mix control; all parameters modulatable. Modules: Distortion (tube, soft/hard clip, diode, fold, bitcrush), **Multiband compressor** (3-band, upward + downward), EQ (4-band parametric), Chorus, Flanger, Phaser, Delay (stereo / ping-pong / tape, tempo-synced), Reverb (algorithmic), **Convolve** (IR from a `buffer~`, partitioned FFT convolution, IR ≤ 4 s), **Frequency shifter**, Utility (gain, width, mono-bass).
- **Splitter** slot: split the chain into two parallel lanes (low/high band, L/R or mid/side) and sum back.
- Disabled slots cost nothing; reordering swaps preallocated modules (no allocation).

## Arpeggiator & step sequencer
- **Arp** (runs inside `schachtel~` on incoming notes, before voice allocation): modes Up, Down, Up-Down, As played, Random, Chord; rate (synced), octaves 1–4, gate, swing, latch, retrigger.
- **Step sequencer**: 1–32 steps, per step on/off, velocity, transpose, gate, tie; per-step probability. Doubles as **2 mod lanes** (each step a value) usable as mod sources.
- **Tempo & transport:** needs Live's tempo and beat position sample-accurately. Get them in the device from `plugsync~` / `transport` (verify the exact outputs in the Max docs) and feed them to the external (a signal inlet for beat position, or per-block messages). Arp, synced LFOs, delays and the sequencer all read the same clock.

# Preset import (Vital, Serum, Phase Plant)
Users can open presets from other synths and get the closest schachtel patch plus a report of what was mapped, approximated or dropped. Import is a **translation**, never a promise of identical sound: architectures differ.

## Crate & flow
- New crate **`crates/schachtel-import`** (pure Rust, no Max deps, builds/tests on Linux). `fn import(bytes, file_name) -> Result<(Patch, ImportReport), ImportError>`.
- Runs **off the audio thread** (worker thread or main thread via `defer_low`), triggered by `import <path>` on `schachtel~` or a file dropped on the editor/`live.drop`.
- The resulting `Patch` is applied **through the `live.*` parameters** (the external outputs `param <long name> <value>` lists; the device sets them) plus `pattr` blobs for non-numeric state, so automation, undo and Live presets stay consistent. Apply as one batch.
- Embedded wavetables/samples are written as WAV files to a user folder (`~/Documents/schachtel/Imported/<preset>/`) and referenced by path; never into the Live set as huge blobs.
- **Mapping tables** per format are declarative (`crates/schachtel-import/maps/<format>.toml`): source parameter → schachtel parameter + conversion (units, curves, ranges, enum maps). Every conversion has a unit test.
- **ImportReport**: counts + per-item list (mapped / approximated with reason / dropped with reason), shown in the editor and saved next to the imported preset.

## Formats (tiers — feasibility decided by the I0 spike)
| Format | Container (to be verified in I0) | Expected fidelity |
|---|---|---|
| **Vital** `.vital` | JSON text, wavetables embedded as encoded sample data | High — similar architecture (3 wavetable oscs, sampler, 2 filters, envelopes, LFOs, matrix, macros, FX) |
| **Wavetables** — Serum-style `.wav` (`clm ` chunk with frame size), Vital wavetable exports, plain WAV | WAV | Exact |
| **Serum 1** `.fxp` | VST2 preset chunk with Serum's own opaque data | Unknown until I0; medium–high if decodable |
| **Serum 2** `.SerumPreset` | **Verified:** `XferJson` + JSON header + zstd-compressed **CBOR** with named parameters; not encrypted; wavetables referenced by path into the user's Serum folder. See `docs/formats/serum2.md` | High for oscs/env/LFO shapes/matrix/macros; needs a defaults table + mod-source ID table (black-box) |
| **Phase Plant** `.phaseplant` | Proprietary | Unknown until I0; low–medium (modular, unlimited generators/modulators → lossy) |

## Rules (legal + ethics — non-negotiable)
- **Interoperability only:** read the user's own preset files to convert them. Allowed methods: public documentation, the file bytes themselves, and **black-box differential analysis** (the user saves presets that differ in one setting; we diff the files).
- **No decompiling or disassembling** Serum, Phase Plant or Vital binaries. **No circumventing encryption, signatures or DRM** — if a format is encrypted or signed, stop and report; that format is not supported.
- **Vital is GPL-3.0:** its source may be read to understand the *file format's field names and units*; **do not copy or translate Vital code** into schachtel (same rule as PaulXStretch). Write a short format note in `docs/formats/vital.md` in our own words, then implement from that note.
- **No third-party presets or wavetables in the repo**, tests or factory content (they are copyrighted by their authors/vendors). Test fixtures are synthetic files we generate, or minimal presets the user creates themselves and explicitly allows us to use locally (git-ignored, `tests/fixtures/private/`).
- Name the formats factually in the UI ("Import Vital preset"); no vendor logos or branding.
- If any format turns out to be legally or technically off-limits, the feature ships without it — the user decides.

## Superset goal (missing features get added)
- **If an imported preset uses a feature schachtel doesn't have, that's a gap to close, not a permanent loss.** Every such feature gets a row in `docs/formats/GAPS.md` with a state: HAVE / PLANNED (with milestone) / APPROX (deliberate nearest match) / OUT (only the user decides OUT).
- Until a PLANNED gap ships, the importer approximates or drops it and the report links to the GAPS row. When the feature ships, re-importing the same preset must map it (keep the original file path in the imported preset's metadata so "Re-import" works).
- Batch imports write `gap-stats.json` (how many presets use each missing feature) → that count orders the PLANNED work.
- New gap features follow every rule here (real-time, Performance budgets, tests). Adding them must not slow patches that don't use them (inactive = no CPU).

## Mapping notes
- Slot counts sized for lossless import of Serum 2 and Vital: **10 LFOs, 6 envelopes, 8 macros, 64 mod slots** (UI shows 4 LFOs / 4 envs by default; "+" reveals more; inactive slots cost nothing). Phase Plant can exceed these → report the overflow.
- Unknown/unsupported fields never fail the import; only an unreadable container does (`ImportError`).
- Versioning: detect the source format version and keep a per-version map; unknown newer versions import best-effort with a warning.

# Commands
- Test DSP (any OS, incl. Linux container): `cargo test -p schachtel-dsp -p schachtel-engines`
- Lint: `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check`
- Bench: `cargo bench -p schachtel-core --bench budgets` (budget rows; prints a CPU-% summary table at the end)
- Regenerate plugin params after changing the registry: `cargo run -p gen-params` (a test fails if the generated file is stale)
- Render a patch offline: `cargo run -p schachtel-render --release -- --patch p.schachtel --notes notes.json --out out.wav` (re-bless golden files: `SCHACHTEL_BLESS=1 cargo test -p schachtel-render`)
- Build external (macOS): `scripts/build_mac.sh` → `device/externals/schachtel~.mxo`
- Build external (Windows): `scripts/build_win.ps1` → `device/externals/schachtel~.mxe64`
- Follow median's README for the exact bundle/packaging steps; don't guess Info.plist or export symbols.
- Plugin (any OS; Linux container OK for CLAP): `cargo xtask bundle schachtel-plugin --release` → `target/bundled/schachtel.clap`; validate with `clap-validator validate target/bundled/schachtel.clap`
- VST3 / AU: `scripts/wrap_clap.sh [--install]` (Linux/macOS) or `scripts\wrap_clap.ps1 [-Install]` (Windows, VS 2022 Build Tools) → `target/bundled/schachtel.{clap,vst3,component}`; the VST3/AU load the `.clap` at runtime, so install both
- Standalone: `cargo run -p schachtel-plugin --release --bin schachtel-standalone`
- Web editor (any OS, incl. Linux container): `cd ui && npm ci && npm run dev` (mock bridge in the browser), `npm test` (Vitest), `npm run e2e` (Playwright, `--trace off`), `npm run build` → `device/ui/editor.html`

# UI / UX
Full plan: @docs/UI_UX.md. Non-negotiables:
- Surfaces: the 169 px **device strip** (M4L only; native `live.*` + `v8ui` visuals) and the **Editor** — one web UI (`ui/`) used in M4L (`jweb` window), in the plugin (webview) and in the standalone app. The editor talks to its host only through `ui/src/protocol.ts` with one bridge adapter per front end (Max, plugin, mock).
- In M4L every parameter is a `live.*` object = single source of truth (automation, undo, Push, presets); the editor changes parameters only through them; incoming values use `set` (no feedback loops); non-numeric state lives in `pattr` blobs. In the plugin the host parameters are the source of truth (begin/perform/end-edit gestures for automation recording and undo).
- UI never touches the audio thread. Viz data: decimated (≤ 256 points), ≤ 30 Hz, via `defer_low`, only for visible displays. Closed editor = 0 CPU.
- Follow Live's theme; tokens shared between strip and editor; WCAG AA contrast; reduce-motion setting; keyboard-navigable editor.
- Every `live.*` object gets an Info View annotation and a Push short name.

# Max / Max for Live architecture
- **One external, internal polyphony.** `schachtel~` owns all 16 voices and the voice allocator. Don't use `poly~` — voice stealing, glide and engine state stay in Rust.
- **Outlets:** 2 signal outlets (L/R) → `plugout~ 1 2`. One message outlet for UI feedback (e.g. current wavetable frame, grain count) — throttled, sent via `defer_low`, never per sample.
- **MIDI:** `midiin` → **raw MIDI bytes** into the external (`midi <status> <d1> <d2>` lists, or one byte per message — pick what median handles cleanly). Parsing (including MPE, channels, 14-bit bend, RPNs) happens in Rust, not in `midiparse`/`mpeparse`, so per-channel/per-note data is never lost. Events are queued (`rtrb`) and applied at the start of the next perform block. Plus `allnotesoff` / `panic` messages. See "MPE".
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

# MPE (MIDI Polyphonic Expression)
Full MPE support, plus a non-MPE fallback for normal keyboards.

- **Live side:** Live 11+ sends MPE to devices per note on its own MIDI channel (from MPE controllers and from MPE/note-expression data in clips). The M4L device must be **MPE-enabled** so Live passes per-note channels through — check the Max docs for the exact device/patcher setting in the user's Max version and set it; don't assume. Verify with an MPE clip that member-channel data arrives in the external.
- **Parser (Rust, `schachtel-engines::midi`):** MPE **Lower Zone** (master ch 1, member ch 2–16) and **Upper Zone** (master ch 16, members 15 → down); zone config from the **MPE Configuration Message (RPN 6)** or the device's manual setting. 14-bit pitch bend. RPN 0 pitch-bend-range per channel: default **±48 semitones on member channels, ±2 on the master channel**, both settable in the UI.
- **Per-note dimensions** (each a per-voice mod source):
  | Dimension | MIDI | Range | Default routing |
  |---|---|---|---|
  | **Pitch** | member-channel pitch bend | ± bend range | note pitch (always on) |
  | **Slide / Timbre** | CC 74 on member channel | 0–1 | Osc 1–3 wavetable position (+), spectral tilt |
  | **Pressure** | channel pressure on member channel (or poly aftertouch in non-MPE) | 0–1 | amp + FM amount |
  | **Strike** | note-on velocity | 0–1 | amp, filter |
  | **Lift** | note-off velocity | 0–1 | release time |
  Master-channel bend, CC and pressure apply to **all** voices (combined with per-note values).
- **Voice ↔ channel mapping:** each voice remembers its channel + note. Member-channel messages go only to the voice(s) on that channel. Expression that arrives **before** the note-on on that channel (MPE controllers send initial bend/CC74/pressure first) is stored per channel and applied at note-on. A voice keeps reacting to pitch bend **during its release** (no pitch jump on release).
- **Initial values:** Slide starts at the controller's last CC74 for the channel or 0.5 if none; Pressure at 0; Pitch at 0.
- **Smoothing:** 7-bit CC74/pressure is steppy — smooth at control rate (one-pole, ~5–10 ms); pitch bend smoothed with linear ramps across the 32-sample control block so glides are zipper-free even under FM.
- **Non-MPE mode** (`MPE` param off): all channels treated as one; pitch bend (±2 default, settable), mod wheel (CC 1), channel aftertouch and poly aftertouch drive global/per-voice equivalents of the same mod sources, so patches work with both.
- **Stealing:** in MPE, a new note on a channel that still has a sounding voice steals that voice (one note per member channel). Polyphony stays 16.
- **Mod matrix:** Pitch / Slide / Pressure / Strike / Lift are sources for **any** target — FM/PM amounts, spectral warps, stretch position/freeze, granular density, etc. Each route has amount and curve (linear / exp / S).
- **CPU:** MPE values are control-rate per voice; nothing per sample except the pitch ramp already needed. Per-voice spectral-warp modulation uses the shared quantized warp cache (voices with the same quantized value share a table).
- **Device UI:** `MPE` on/off, zone (Lower/Upper/Auto from RPN 6), bend range (member, master), per-dimension amount and curve, and a small per-voice expression display (defer_low, ~30 Hz).

# Performance (CPU as low as possible)
CPU is a feature. Every change to audio code must keep or improve the benchmark numbers; report before/after.

**Budgets** (release build, Apple M1 / recent x86, 48 kHz, 128-sample block, one core):
| Patch | Target |
|---|---|
| 16 voices × 3 wavetable oscs, unison 1, sub + noise | < 5 % |
| same, unison 4 | < 12 % |
| same + PM matrix active (2 routes) | < 18 % |
| 8 voices × 1 Spectral osc, FFT 2048 | < 15 % |
| 16 voices × 1 Stretch osc, W = 2^16 (audio thread only; worker reported separately) | < 3 % audio, < 20 % worker |
| 4 LFOs + 4 envs per voice, 16 voices, 16 active matrix routes (on top of row 1) | + < 1 % |
| all 10 LFOs + 6 envs active, 64 active routes | + < 3 % |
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
- **Build profile** (`Cargo.toml`): `[profile.release] opt-level = 3, lto = "fat", codegen-units = 1, debug = 1` (symbols for profiling). Keep `panic = "unwind"` so `catch_unwind` at the FFI boundary works. Targets: `aarch64` with `-C target-cpu=apple-m1`; `x86_64` baseline `x86-64-v2` with runtime dispatch for AVX2 hot loops (`multiversion` crate) — never `target-cpu=native` in shipped builds.
- **Measure, don't guess:** `criterion` benches per engine and per budget row above (`cargo bench -p schachtel-core --bench budgets`); profile with `cargo flamegraph` (Linux) or Instruments (macOS). Real check: Live's CPU meter with the device on 4 tracks.

# Licensing (PaulXStretch)
- PaulXStretch's C++ source is **GPL-3.0**. The original Paulstretch algorithm (Paul Nasca's paulstretch_python) is public domain.
- **Default: clean-room.** Implement Stretch from the algorithm description above and the public-domain Python reference. **Do not copy or translate code from the PaulXStretch repository** — doing so would make schachtel GPL-3.0. Feature ideas (the spectral chain) are fine to reimplement.
- If the project is ever declared GPL-3.0, this rule can be lifted — only the user decides that.

# Code style
- `cargo fmt` defaults; clippy clean with `-D warnings`.
- `schachtel-dsp`, `schachtel-engines` and `schachtel-core` contain **no** median/Max or plugin-framework types — they must build and test on Linux without the Max SDK.
- `schachtel-max` and `schachtel-plugin` stay thin adapters over `schachtel-core`.
- Public DSP items get a one-line doc comment with units and ranges.
- No `unsafe` outside FFI glue (`schachtel-max`, and the plugin editor's window/param glue in `schachtel-plugin/src/editor.rs`); every `unsafe` block has a `// SAFETY:` comment.

# Testing & definition of done
1. DSP tests + clippy pass (runs in the Linux container).
2. Offline render tests: each engine renders a fixed note sequence; assert no NaN/Inf, peak < 0 dBFS, compare to golden files with tolerance.
3. Aliasing test: wavetable saw at MIDI 108 — aliased energy ≥ 60 dB below the fundamental.
4. Spectral null test: analysis → synthesis with no processing reconstructs input (after latency) to < -90 dB error.
4a. FM/PM tests: amount 0 equals no-FM output bit-for-bit (fast path); sine→sine PM with index I produces Bessel sideband levels within tolerance; feedback 1.0 stays bounded; aliasing with oversampling below threshold.
4b. Spectral-mod tests: vocode with identical carrier/modulator ≈ carrier; morph 0/1 equals the endpoints; warp cache crossfade has no discontinuity.
4e. MPE tests: bend on a member channel moves only that voice; master bend moves all; expression sent before note-on is applied at note-on; RPN 0 / RPN 6 change bend range / zones; second note on the same channel steals; bend during release keeps tracking; non-MPE mode maps CC1/aftertouch correctly; 14-bit bend sweep is monotonic and click-free in the render.
4f. Modulation tests: LFO sync stays phase-locked to the beat clock over 64 bars; Envelope-mode LFO holds its last value; chaos LFO bounded and deterministic with a fixed seed; aux source 0 → route has no effect; remap curve identity = no change; 64 routes with 0 active cost < 0.1 %.
4g. Filter/FX/Arp tests: filters stable under full-range audio-rate cutoff modulation (no NaN, bounded); serial vs. parallel routing sums correctly; FX reorder is click-free and allocation-free; convolution with a unit impulse = identity (after latency); arp output note order matches each mode for a fixed chord; swing/gate timing sample-accurate against the clock.
4h. Import tests: each conversion in the mapping tables has a unit test (units, ranges, enum maps); synthetic fixture files round-trip through the parser; malformed/truncated files return `ImportError` without panicking (fuzz the parsers with `cargo fuzz` or proptest); unknown fields are reported, never fatal; importing never touches the audio thread (assert_no_alloc path untouched).
4c. Performance: every budget row in "Performance" has a criterion bench; a change that makes one >10 % slower needs a stated reason.
4d. Stretch tests: long-term average magnitude spectrum of a stretched sine/chord matches the source within tolerance; note +12 moves the spectral peak by one octave; Freeze output stays stable in level; no underruns at W = 2^16 with 16 voices in a release-build bench.
5. Allocation test: render through `assert_no_alloc` — no allocation in the process path.
6. External builds on macOS (and Windows if targeted) and loads in Max without errors in the Max Console.
6b. Plugin: `clap-validator` passes on the CLAP; pluginval (VST3/AU) passes at strictness 5+; `auval -v aumu` passes on macOS; state save/reload round-trips the full Patch; parameter automation sample-accurate; a `.schachtel` preset saved in one front end loads identically (bit-identical render via `schachtel-render`) in the others.
6c. Host matrix before release: Bitwig (CLAP), Reaper (CLAP/VST3), Logic (AU), Cubase (VST3), FL Studio (VST3), Live (VST3/AU **and** M4L), standalone on all three OSes.
7. **Final check: load the plugin in a DAW and play it** (CLAP in Bitwig or Reaper; VST3/AU once P1 exists). Not done until: no clicks on note on/off, no CPU spikes in the DAW's meter, every parameter automates, state reloads after saving and reopening the project, two instances don't share sample/table buffers. For Live-edition work (L-track) the same check applies to `schachtel.amxd` in Live.
- Before committing audio code, run the `dsp-reviewer` subagent on the diff.

# Workflow
Explore → Plan → Code → Commit. One engine or feature per commit series. Commit messages in imperative mood (`Add granular grain scheduler`). Commit `schachtel.maxpat` alongside `.amxd` changes so patch diffs are readable.

# Status & open items
**Order: plugin first.** M0 → M1 → P1 → M1c/M1b → P2/P3 → M2–M5 → I-track → P4/P5 → L-track (Live edition) → M6.
- [x] M0: workspace, `schachtel-core` (Synth API, param registry, Patch), voice with 3 osc slots + sub + noise + mixer (sine in each slot), CLAP plugin + standalone skeleton (nih-plug), `schachtel-render`, CI on Linux incl. clap-validator
- [ ] P-track (plugin & standalone): P1 VST3/AU via clap-wrapper (right after M1) → P2 standalone polish (audio/MIDI devices, internal clock) → P3 web editor in the plugin/app webview → P4 host extras (CLAP note expressions/poly-mod, Scala/MTS-ESP, latency) → P5 signing/notarization + host matrix test
  - P1 in progress: `wrapper/CMakeLists.txt` + `scripts/wrap_clap.sh` / `wrap_clap.ps1` build `schachtel.vst3` (+ `.component` on macOS) that load `schachtel.clap` from the CLAP folders at runtime (install both). Linux VST3: pluginval strictness 5 passes. Windows/macOS builds + pluginval/auval run in CI (not yet run at the time of writing). Vendor shown in hosts: "beatsexuell"; AU codes `aumu Scht Btsx`. Licenses: `docs/LICENSES.md`. Open: single-file VST3 with the CLAP embedded (P5), user test in Live/Cubase/Logic.
- [ ] L-track (Live edition, after M5): L0 `schachtel~` external (median) + generated `.maxpat` → L1 Live integration (MPE-enabled device, plugsync~, live.drop/buffer~, pattr Patch, Push banks, Live tuning) → L2 device strip + jweb editor + frozen device
- [x] M1: wavetable engine (mipmaps, frame morph, unison) in all 3 osc slots, each with its own table; sub osc shapes; noise colors; mixer live.* params
  - Done (Linux container): 58 tests, clap-validator 36 passed / 0 failed / 8 skipped (features not built yet), budgets: 3.3 % (unison 1), 8.3 % (unison 4), 8.4 % (1 osc unison 16), idle ~0 % on the container CPU. dsp-reviewer findings fixed: stuck note (pedal + pending steal), blocking `initialize` on state restore, swallowed short/stolen notes (3 ms minimum gate), clicks on retrigger velocity / sustain changes / source on-off / unison count; control blocks follow a global 32-sample grid (render bit-identical for host buffers that are multiples of 32, ≤ 1.3e-6 otherwise). Not yet done: DAW listening test (user, Windows/Mac), macOS/Windows bundles.
  - Open (deliberately deferred): no output limiter; FTZ/DAZ only inside nih-plug's wrapper (current DSP produces no denormals); one mipmap per octave; `osc*_type` not registered until a second engine exists (adding options would change host normalization).
- [x] M2: sampler engine (plugin: WAV + key/velocity zones; M4L `buffer~`/`live.drop` moves to L1)
  - Done (Linux container): 143 workspace tests (incl. multi-zone playback, `smpl` chunk + filename auto-mapping, JSON/plugin-state round-trips, `assert_no_alloc`, AM hot-sample stability), clippy/fmt clean, editor checked in headless Chrome across all 4 themes. `SamplerEngine` (`schachtel-engines`: Hermite/linear, f64 position, Off / Forward with equal-power crossfade / Ping-Pong, loop points movable while notes play, end fade scaled by speed, `SampleMap` with key/velocity zones, nearest-zone gap fallback, per-zone root/tune/gain) in every osc slot via `osc*_type` (Wavetable / Sampler; per voice at note-on, held notes keep their engine); params `osc*_root/start/loop/loop_start/loop_end/xfade`; WAV samples loaded on the worker (shared `Arc<SampleData>` across slots and zones, `blobs.samples` accepts a path or a zone list); auto-mapping from WAV `smpl` chunk or file names (`C3` = 60, same-root velocity layers, midpoint key splits); editor: engine selector, drop one/many WAVs or a folder on an osc's sample box, **Zones** dialog with mini key × velocity map and editable table (root, key/vel range, tune cents, gain dB, remove zone; paths stay on the plugin side). A sampler carrier takes AM only (no phase), its output modulates other oscs on both FM paths. Loading/editing a sample while notes of that slot sound fades them out over 2 ms (click-free; deferred notes fade in on the new map); swaps advance per 32-sample control block and install immediately once voices finish. Render loop runs edge-free stretches branch-free (bit-identical to the per-sample loop). Loop/start changes while a note sounds duck over 64 samples when the read head would move, enter a crossfade mid-way, or toggle `LoopMode::Off` inside the end fade. dsp-reviewer findings fixed: AM modulator clamped to `[−1, 1]` (prevents feedback blowup on >0 dBFS float WAVs), swap fade anchored to `swap_left` + overflow-safe, deferred notes fade in (`DUCK`), `reset()` clears `swap_left` + top-of-block swap flush, `LoopMode::Off` toggle duck inside `END_FADE`, Hermite trailing-guard margin on all loop modes, `fm.for_voice` skipped when `!fm.any` and clears stale sync, `zone.gain` applied to mono mod tap, hoisted bounds checks in `read()`/mix loop. Bench: 16 voices × 3 stereo sampler oscs with 50 % loop crossfade + sub + noise = 4.9 % on reference container (on this VM: 305.97 → 300.21 µs, −3.4 % raw / ~1.06× wt unison 1).
  - Open: a failed load isn't retried for the same path on state restore, no band-limiting far above the root, AIFF/FLAC (symphonia), DAW test (user), M4L `buffer~`/`live.drop` (L1).
- [x] M3: granular engine (sample + wavetable source)
  - Done (Linux container): 160 workspace tests (incl. 8 granular unit/regression tests, 6 `Synth` integration tests, extended `assert_no_alloc` with pool exhaustion & cloud snapshots, 2 new factory presets `11_granular_cloud.schachtel` & `12_granular_swarm.schachtel`), clippy/fmt clean, editor checked in headless Chrome across all 4 themes (`bone`, `obsidian`, `dark`, `vellum`, zero vertical/horizontal overflow at `1100 × 700`). `GrainWindows` (`schachtel-dsp`: precomputed 1024-sample Hann / Tukey / Gauss LUTs with exact 0 endpoints and exact `energy()`); `GranularEngine` (`schachtel-engines`: preallocated 128-grain pool per osc slot shared across all 16 voices, Quality caps Eco 32 / Normal 96 / High 128, `OscKind::Granular` as 3rd option in `osc*_type` per voice at note-on; 10 per-osc params `osc*_gr_{src,win,pos,spray,size,density,scan,pitch_spread,pan_spread,reverse}`; `Source` Sample reads shared `Arc<SampleMap>` with key/vel zones, `osc*_root`, ping-pong boundaries and click-free 2 ms swap fade; `Source` Wavetable reads band-limited mipmaps from `Arc<Wavetable>` with frame morph from `pos + spray` and random start phase; sample-accurate scheduler, `Scan` freeze/wrap, `Spray` pos + timing jitter, `Pitch Spr`, `Pan Spr`, `Reverse`, smoothed cap-aware equal-power overlap normalization, continuous Osc pitch + MPE Pitch tracking on running grains, MPE Slide → granular Pos, AM-only carrier & audio-rate FM modulator on both block and interleaved paths). Editor (`ui/editor/`): Granular block with `Source` + `Window` segmented bar, conditional shared sample box + **Zones** button when `Source = Sample`, compact live **Grain Cloud** SVG (`pos × pan × window_amp` dots + spray band + cursor + `active / cap` readout at ≤ 30 Hz via lock-free atomics in `VizTap`, 0 CPU when closed), 2×4 compact knobs. dsp-reviewer findings fixed: decay-tail self-stealing (`win_pos >= 0.7`, cross-voice quota still immediate, never cannibalizes newborn grains or starves 16-voice Eco clouds), preallocated heap `GranularSnapshot` rolling back cross-voice `declick` residuals without ~29 KB stack copy in `render_block`, cap/polyphony-aware `target_norm`, equal-power mono/wavetable pan + unity `mono` FM tap parity, deferred notes during 2 ms sample swap fire immediately on swap completion, `u128` per-voice grain bitmask + `active_count` O(1) idle viz fast path + hoisted `root_hz`/LUT/`rev`/`MORPH`, `Release`/`Acquire` ordering on `VizTap::cloud_len`. Bench (criterion, 48 kHz, 128-sample blocks): `16v × 1 granular osc (Sample, 96 grains)` = 294.8 µs/block (−9.2 % post-opt, ~1.00× `wt unison 1`, ≈ 3.5 % ref CPU); `16v × 1 granular osc (Wavetable, 96 grains)` = 376.6 µs/block (~1.28× `wt unison 1`, ≈ 4.4 % ref CPU), both well within the 12 % budget.
  - Open: DAW listening test (user, Windows/Mac), M4L `buffer~`/`live.drop` (L1).
- [x] M4: spectral engine (STFT resynth, freeze, stretch, shift, tilt, 24 dB/oct cuts, diffuse stereo phase, live 64-band spectrum)
  - Done (Linux container): 180 workspace tests (incl. 3 STFT null/COLA/band tests in `schachtel-dsp` with < −90 dB roundtrip error across 2×/4×/8× overlap, 7 `SpectralEngine` unit/regression tests in `schachtel-engines`, 8 `Synth` integration tests in `tests/spectral.rs`, extended `assert_no_alloc`, 2 new factory presets `13_spectral_freeze.schachtel` & `14_spectral_glass.schachtel` with ≥ 1 dB headroom, `plugin_params_are_up_to_date` & `markup_ids_match_the_registry`), clippy/fmt clean, release CLAP bundle built, editor verified in headless Chrome across all 4 themes (`bone`, `obsidian`, `dark`, `vellum`, zero scroll/overflow at `1100 × 700`). `StftPlan` / `StftStream` (`schachtel-dsp`: `FFT_SIZE = 2048`, `realfft`, COLA-exact `sqrt-Hann` windows for Eco 2× / Normal 4× / High 8× overlap, `SPECTRAL_LATENCY = 2048`, `spectrum_to_bands` 64-band log readout); `SpectralEngine` (`schachtel-engines`: `OscKind::Spectral` as 4th option in `osc*_type` per voice at note-on; 10 per-osc params `osc*_sp_{src,freeze,pos,speed,blur,shift,tilt,lo_cut,hi_cut,phase}`; shared `Arc<SampleMap>` + key/vel zones + `osc*_root` or band-limited `Arc<Wavetable>`; peak-locked Identity Phase Locking phase vocoder with 3-bin parabolic log-magnitude peak interpolation; Freeze skipping analysis FFT; hop-/SR-invariant Blur with zero-trig Cartesian fast path; Bin Shift ±500 Hz; Tilt ±12 dB/oct; 4th-order Butterworth 24 dB/oct Lo/Hi Cut; Phase 0 % vocoder lock ↔ 100 % decorrelated stereo; click-free 2 ms sample swap; continuous MPE Pitch + Slide → Pos; AM-only carrier & audio-rate FM modulator on both block and interleaved paths; CLAP `set_latency_samples` host hook wired in `schachtel-plugin`, reporting `0` for random-access oscillators so all slots stay time-aligned and reserving `SPECTRAL_LATENCY` for streaming STFT in M4d). Editor (`ui/editor/`): Spectral block with Source segmented + Freeze toggle pill, conditional shared sample box + **Zones** button, live 64-band log Spectrum SVG (`VizTap` lock-free atomics at ≤ 30 Hz, 0 CPU when closed), 2×4 compact knobs. dsp-reviewer findings fixed (all 11): 2× oversampling forward-in-time linear interp (no half-rate zig-zag), continuous Sample `Pos` + MPE Slide scrub + exact actual-displacement `eff_ana_hop` + parabolic peak freq estimation (no 23.4 Hz bin-grid pitch quantization at `Speed = 0 %`), explicit `deferred` flag for click-free fast-path sample swaps & clean `read_pos` reset, 0-PDC alignment for random-access oscillators, click-free `ola_r` priming & smooth diffuse-stereo pan compensation (no +3 dB jump), true 24 dB/oct Butterworth cuts, hop-/SR-invariant Blur pole, per-voice latched `StftOverlap` & clean unfreeze `prev_ana` resync, branchless minimax `fast_atan2`/`fast_sin_cos` + Cartesian Blur fast path + editor-gated cached `viz_mag` peak-decay aggregation + muted-slot suppression + incremental ping-pong boundary stepping + staggered chord hops, IPL first-peak skirt & bin-shift clamp. Bench (criterion, 48 kHz, 128-sample blocks, full polar + Blur + Bin Shift + Tilt + Diffuse Stereo Phase): `8v × 1 spectral osc (Wavetable, Normal 4×)` = 441.1 µs/block (~1.57× `wt unison 1`, ≈ 5.2 % ref CPU, well within 15 % budget); `16v × 1 spectral osc (Wavetable, Normal 4×)` = 873.1 µs/block (−11.6 % post-opt, ≈ 10.3 % ref CPU); `16v × 1 spectral osc (Sample stereo, Normal 4×)` = 1197.4 µs/block (−6.2 % post-opt, ≈ 14.1 % ref CPU).
  - Open: DAW listening test (user, Windows/Mac), streaming cross-osc vocode/morph latency (`SPECTRAL_LATENCY`) in M4d.
- [x] M1c: MPE (raw MIDI parser, zones, RPN 0/6, per-note Pitch/Slide/Pressure/Strike/Lift, non-MPE fallback, default routings)
  - Done (Linux container): 83 tests (all "4e" cases on raw MIDI bytes, plus zone size 0, null RPN, cents, pressure reset, steal freeze), clippy/fmt clean. Pitch ramps per sample across each control block; mipmap switches crossfade with hysteresis; frame-pair crossfade when the position leaves its pair inside a block (fast sweeps / slide no longer stall-then-jump). Budgets (container CPU): 3.8 % (unison 1), 3.7 % (same with 15 MPE channels moving), 8.3 % (unison 4), 8.7 % (unison 16), idle ~0 %. dsp-reviewer findings fixed: channels outside every zone (RPN 6 size 0 / small zones) were mono with ±48 bend; hysteresis could hold a far too dark mipmap after a multi-octave fall; slide stall-then-jump clicks; pressure/poly aftertouch carried into the next note; a stolen voice followed the next note's initial bend; two notes on one member channel during a steal fade; release velocity 64 not neutral; CC 121 kept sustain/poly. No more per-sample cost without bend (constant-pitch kernel).
  - Open: DAW test with an MPE clip / controller (user); bend ramp is cut short when the next MIDI event splits the control block (minor zipper on dense controller streams — revisit with FM in M1b); CC 120/123 act on all voices, not per member channel; lift is not kept for a note released while it waits for a steal fade; CLAP note expressions → P4; Live 12 tuning test → L1.
- [x] M1b: FM / PM / AM matrix (3×3 + sub/noise as modulators), self-feedback, hard sync, 2× oversampling for FM voices, Quality setting
  - Done (Linux container): 15 routes (`fm_<src>_<dst>`, diagonal = feedback `fm_oscN_oscN`, index 10 per route, π for feedback), `oscN_fm_mode` PM/FM/AM, `osc2_sync`/`osc3_sync`. Downward routes (3→2→1, sub/noise) render block-wise; upward routes, feedback (one-sample delay, 5 kHz one-pole) and sync switch the voice to a per-sample stepper that renders bit-for-bit what the block kernel renders (≤ 2e-4). Band limit from route amounts × modulator fundamentals (no flutter); phase-offset continuity on every mode/route change; AM = product of (1 − d + d·mod); hard sync = Osc 1's virtual fundamental, sub-sample reset + 2-point PolyBLEP (synced sine at E6: −38 dB aliasing vs −23 dB naive). Oversampling: 8-section polyphase halfband IIR decimator (−99 dB stopband, flat to 20 kHz); Eco never, Normal when a carrier's Carson bandwidth > 0.33 fs, High whenever PM/FM is active; sticky per note, entry crossfaded (PM index 5 on E7: −56 dB → −88 dB). 104 tests incl. Bessel sidebands (PM, FM, upward route), ring mod, feedback bounded, click-free switching. Budgets (container CPU): PM matrix (unison 4, 2 routes) 11 % (< 18 %), per-sample path 15–16 %, hard sync 15 %, High (2× on all 16 voices) 33 %.
  - Open: a single feedback/upward route makes the whole voice per-sample (15.7 % vs 8.8 % block) — render only the involved oscs per sample (performance pass); sync without FM could split block renders at wrap instants instead of stepping; sync master ignores Osc 1's unison/FM; Osc 1 mode switch into/out of AM can tick; no DC blocker (FM at ratios like 1:2 produces DC — preset "Growl FM" avoids it); sub osc as carrier not yet (5 more routes, with M5); 2× stays on until note end (could switch back down with the same crossfade when FM goes quiet); at 2× the oscs lag sub/noise by ~1.8 samples (top-octave comb when a sub saw layers Osc 1 — delay sub/noise by 2 if heard); at 44.1 kHz the 2× passband ends at 18.5 kHz and harmonics between 0.5 and 0.58·sr fold back weakly attenuated.
- [x] M4c: Stretch engine (PaulStretch core, worker thread, freeze, per-note pitch, spectral chain stages)
  - Done (Linux container): clean-room PaulStretch DSP core (`crates/schachtel-dsp/src/paulstretch.rs`: Paul window `w[n] = (1 - (2n/(W-1)-1)^2)^1.25`, exact RMS normalization `1/(W·√2·mean(w²))`, `W = 2^12..2^18`, 50% OLA, per-note spectral pitch resampling, spectral chain stages Harmonics / Octave Mix −1 & +1 / Spread / Tonal↔Noise with `f64` prefix sums / 24 dB/oct Butterworth Lo & Hi Cut / Spectral Compressor, deterministic per-voice `XorShift32` stereo phases); `StretchEngine` (`crates/schachtel-engines/src/stretch.rs`: `OscKind::Stretch` as 5th option in `osc*_type`, 13 per-osc params `osc*_st_{src,win,freeze,stretch,pos,harm,oct_sub,oct_hi,spread,tonal,lo_cut,hi_cut,comp}`, `Unit::Stretch`, per-slot lightweight worker thread + lock-free `rtrb` 32-sample stereo chunk rings with 0 FFT plans allocated until a Stretch note plays, shared 16-entry LRU analysis cache across voices, synchronous offline mode `Synth::set_offline(true)` for deterministic `schachtel-render` & tests); live Studio Grid Stretch display + 2×3 front controls + MORE deck verified across all 4 themes; factory preset `18_paulstretch_cathedral.schachtel`; `tests/stretch.rs` + `stretch_process_allocates_nothing` in `tests/no_alloc.rs`. All 12 `dsp-reviewer` findings fixed (preallocated rings/sleeping worker for zero audio-thread alloc/spawn on `osc*_type` switch, per-voice sub-block chunk cursor for click-free mid-block MIDI splits, `set_rate_scale(0.5)` 2× OS linear interp + 2-slot non-destructive rollback stash, lock-free atomic `freq_hz`/`pos` reserving `cmd_tx` for lifecycle only, offline stale-chunk drain before render on retrigger/steal, live `pos`/MPE Slide modulation, normalized `0..1` `read_pos` + latched `source` + loop cache invalidation, `can_accept_source()` ring guard, raw pre-fade underrun sample, hop-0 `prev_half` priming for immediate onset, `f64` prefix sums, and evicted cache `Vec` reuse).
- [x] M4d: spectral modulation (wavetable spectral warps with cached tables, cross-osc vocode/morph/gate, spectral motion, mod-matrix targets)
  - Done (Linux container): 215 workspace tests (incl. `wavetable::tests::spectral_warps_produce_valid_band_limited_tables`, `tests/spectral_mod.rs` covering Vocode identical-carrier match, Morph 0/1 endpoints, Spectral Gate, Spectral Motion, continuous Warp Cache crossfade, and ModMatrix routing to Warp/Spectral/Stretch, plus `spectral_mod_process_allocates_nothing` in `tests/no_alloc.rs`), clippy/fmt clean. `SpectralWarpMode` (`Tilt`, `Odd/Even`, `Stretch`, `Shift`, `PhaseRand`, `SpecMorph`) + `WarpPlanner` (`crates/schachtel-dsp/src/wavetable.rs`) storing normalized base harmonic spectra per frame; `WtWarpCache` (`crates/schachtel-engines/src/wt_warp.rs`: 128-step quantized cache + sleeping background IFFT worker + lock-free `rtrb` request/response/retire rings with zero audio-thread alloc/drop/blocking + synchronous offline mode + continuous two-table crossfade in `WavetableEngine`); Cross-osc Spectral Modulation (`Vocode` O(N) log-band envelope vocoder, phase-coherent `Morph`, `Gate`) & 16-control-point log-interpolated `Spectral Motion` LFO field in `SpectralEngine` with topological cross-osc routing in `Synth`; 21 new registry params (`osc{1..3}_{wt_warp,wt_warp_amt,sp_mod_src,sp_mod_mode,sp_mod_amt,sp_motion,sp_motion_rate}`) + 60 new live-wired `ModTarget`s covering all Wavetable Warp, Spectral, and Stretch parameters at frame rate; Studio Grid MORE deck UI controls + regenerated `params_gen.rs` & `mock-params.js`; new factory preset `19_spectral_vocoder.schachtel`.
- [ ] Ongoing: performance budgets + benches (every milestone reports numbers)
- [x] M5a: modulation system — 4 LFOs (chaos, S&H, smooth-rnd, modes, sync), 3 envs (Env 4–6 added in M5g), 64-slot matrix with aux + remap curves, 8 macros, transport/tempo sync
  - Done (Linux container): `Lfo` (`crates/schachtel-dsp/src/lfo.rs`: 7 shapes `Sine`/`Tri`/`Saw`/`Square`/`S&H`/`SmoothRandom`/`Chaos` bounded deterministic Lorenz attractor, 3 modes `Free`/`Retrig`/`Env` one-shot hold, 15 musical tempo-sync divisions 1/32..8 bars with 64-bar zero-drift beat-clock lock, delay, rise, output smoothing; `Copy`, zero allocation); `ModMatrix` (`crates/schachtel-core/src/mod_matrix.rs`: 64 preallocated slots, 24 sources `Env1..3`/`Lfo1..4`/`Macro1..8`/`Velocity`/`Keytrack`/`Random`/`ModWheel`/`PitchBend`/`Aftertouch`/`Slide`/`Lift`, 41 live-wired continuous targets, Aux source scaling, 5 remap curves `Linear`/`Exp`/`Log`/`SCurve`/`Step`, bipolar/unipolar, mute, usage bitmasks for zero-cost bypass when empty or unreferenced); 52 new automatable params (`macro_1..8`, `env{2,3}_{attack,decay,sustain,release}`, `lfo{1..4}_{shape,mode,sync,rate,div,phase,delay,rise,smooth}`), `PatchBlobs::mod_routes` JSON persistence & lock-free `VizTap::routes_gen` audio-thread sync; live Studio Grid Modulation Bay (`MACROS 1–8`, `ENV 1–3`, `LFO 1–4`, scrollable 64-slot `MATRIX` with `+`/delete & draggable bipolar amount bars) verified in headless Chrome across all 4 themes (`1100 × 700`, zero overflow); new factory preset `17_modulated_wobble.schachtel`; `tests/modulation.rs` + extended `tests/no_alloc.rs`. All 12 `dsp-reviewer` findings fixed (block-offset `beat_position` + stopped-transport fallback, removed unwired targets, t=0 `prev_mod` seeding on first block, ramped `SlotBlock::offset_semis: [f32; 2]`, pre-gate level/mix modulation for 0-level opening & click-free switch-off, shifted-phase `SmoothRandom` wrap continuity, `Env`-mode Chaos freeze & `rem_euclid`, `NoteOnResult::Retrigger` for Env 2/3 & LFOs, FM `for_voice` re-filter, global-source `Lfo{1..4}Rate` on Free LFOs, NaN/Inf transport guards, per-voice steal-frozen `PitchBend`).
- [x] M5b: 2 filters (types, serial/parallel, per-source routing)
  - Done (Linux container): `StereoFilter` (`crates/schachtel-dsp/src/filter.rs`: 12 zero-delay-feedback TPT models — `LadderLp`, `SvfLp12/24`, `SvfHp12/24`, `SvfBp12`, `SvfNotch`, `SvfPeak`, `CombPos/Neg` with heap-allocated 4096-sample Hermite delay and SR-invariant HF damping, `Formant` A→E→I→O→U, `Phaser` 6-stage allpass; per-sample `g`/res/drive/mix ramping; +6 dB internal saturation headroom; block-end denormal flushing; extreme 20 Hz↔20 kHz @ 99.5 % res + 24 dB drive stability tests across all 12 models); 22 new params (`flt{1,2}_{on,type,cutoff,res,drive,env,keytrk,mix}`, `flt_routing`, `osc{1,2,3}_flt`, `sub_flt`, `noise_flt`); zero-cost bypass when both filters are off; Serial (`F1 → F2`) & Parallel (`F1 + F2`) topologies; per-source `F1`/`F2`/`Both`/`Direct` routing across normal, FM/PM/AM, hard-sync, and 2× oversampled paths; 5 ms click-free `flt_on` fade + smoothed `env`/`keytrk` ramps; 2 new factory presets (`15_acid_ladder.schachtel`, `16_vowel_formant.schachtel` with ≥ 1 dB headroom); live Studio Grid `FLT 1` & `FLT 2` modules with real-time SVG magnitude curves, Serial/Parallel toggle, 2×3 knobs, and per-source `.flt-sel` dropdowns verified in headless Chrome across all 4 themes (`1100 × 700`, zero overflow). All 9 `dsp-reviewer` findings fixed (Ladder ZDF `(1-gp)` sigma, Comb Hermite increasing-delay indices & SR-invariant damping, split-osc routing under FM/sync/2× OS, smooth SVF12 saturation crossfade, Parallel+`Both` dry-bleed guard, click-free `flt_on` & dry-bypass state reset, smoothed `env`/`keytrk`, denormal flushing, `SvfCoefs` & slice hoisting).
- [x] M5c: warp modes, unison 16 + stack, mono/legato/glide
  - Done (Linux container): 223 workspace tests (incl. `phase_warp` unit tests, `tests/voicing_warp.rs` covering warp-amount-0 bit-identity, MIDI 96 boundedness across all 9 warp modes, 16-voice unison Power stack + Exp curve + Blend + Phase lock, Mono/Legato note-stack & no-retrigger, and Time/Rate portamento glide, plus `voicing_warp_process_allocates_nothing` in `tests/no_alloc.rs`), clippy/fmt clean. `phase_warp` (`crates/schachtel-dsp/src/phase_warp.rs`: 2 serial phase-domain warp slots per wavetable osc with `Sync`/`Bend+`/`Bend-`/`Bend+/-`/`Mirror`/`PWM`/`Quantize`/`Flip`/`Remap` 17-point LUT + effective-frequency mipmap scaling, zero-cost fast-path bypass when inactive); `UnisonSettings` (`crates/schachtel-engines/src/wavetable.rs`: up to 16 unison lanes with `Linear`/`Exp` detune curve, `Off`/`Octave`/`Fifth`/`Oct+/-`/`Power` pitch stack, RMS-normalized center-vs-sides `blend`, and `rand_phase` 0..100 %); `VoiceMode` (`crates/schachtel-engines/src/voice.rs`: `Poly`/`Mono`/`Legato`, `voice_limit` 1..=16, fixed-size 32-entry last-note-priority mono note stack with zero allocation); Portamento/Glide (`crates/schachtel-core/src/synth.rs`: `glide_time` 0..2 s, `Always`/`Legato` mode, `Time`/`Rate` type); 29 new params + 6 `ModTarget`s (`Osc{1..3}Warp{1,2}Amt`), regenerated `params_gen.rs` & `mock-params.js`, Wavetable MORE deck + Global Voicing & Glide UI in `ui/editor/body.html`, new factory preset `20_supersaw_glide.schachtel`.
- [x] M5d: FX rack (10 reorderable slots, splitter, convolve)
  - Done (Linux container): 230 workspace tests (incl. `fx::tests::convolve_with_unit_impulse_is_identity_after_latency` < −90 dB, `fx::tests::fx_rack_bypass_is_bit_identical_and_reorder_is_click_free`, `tests/fx_rack.rs` covering all 12 FX modules, click-free mid-note reorder, `Synth` Convolve unit-impulse identity, reverb tail ring-out after voice release, Splitter parallel lanes, ModMatrix FX targets & `PatchBlobs::fx_order` JSON roundtrip, plus `fx_rack_process_allocates_nothing` in `tests/no_alloc.rs`), clippy/fmt clean. `FxRack` (`crates/schachtel-dsp/src/fx/`: 12 preallocated modules in 10 reorderable slots with click-free 4 ms reorder crossfade & zero-cost idle bypass) — `Distortion` (6 modes with 1st-order ADAA), `MultibandComp` (3-band LR4 crossover upward + downward OTT), `Eq4` (4-band RBJ parametric stereo EQ), `Chorus`, `Flanger`, `Phaser`, `Delay` (Stereo/Ping-Pong/Tape, tempo-synced), `Reverb` (8-channel Hadamard FDN with input diffusion & pre-delay), `Convolve` (uniform-partitioned 256-sample FFT stereo convolution up to 4 s IR, 4 built-in studio IRs + custom `PreparedIr`), `FreqShifter` (Hilbert quadrature allpass), `Utility` (gain, width, LR2 mono-bass), and `Splitter` (Low/High LR4, L/R, M/S parallel lanes); 73 new params + 22 `ModTarget`s (`Fx*`), `PatchBlobs::fx_order`, dedicated `FX` page in `ui/editor/body.html`, regenerated `params_gen.rs` & `mock-params.js`, new factory preset `21_dub_chord_rack.schachtel`.
- [x] M5e: arpeggiator + step sequencer (+ mod lanes)
  - Done (Linux container): `ArpEngine` (`crates/schachtel-engines/src/arp.rs`: preallocated, zero-allocation arpeggiator + 32-step sequencer before voice allocation preserving MPE per-note channels; 6 modes `Up`/`Down`/`UpDown`/`AsPlayed`/`Random`/`Chord`, tempo-synced rates, 1–4 octaves, sample-accurate gate & swing timing, latch, retrigger, 32 steps with on/velocity/transpose/gate/tie/probability + 2 modulation lanes); 10 new params (`arp_{on,mode,rate,octaves,gate,swing,latch,retrig}`, `seq_{on,len}`), 2 new `ModSource`s (`SeqMod1`, `SeqMod2`), `PatchBlobs::seq_steps` JSON serialization, `Arp & Sequencer` panel in `ui/editor/body.html`, regenerated `params_gen.rs` & `mock-params.js`, factory preset `22_arp_acid_seq.schachtel`, unit & integration tests (`arp::tests`, `tests/arp.rs`, `arp_seq_process_allocates_nothing` in `tests/no_alloc.rs`).
- [x] M5g: blueprint gaps — per-osc keytrack on/off, start phase (wavetable engine only) and key range (`osc*_keytrack/phase/key_lo/key_hi`); filter `flt_split` (L → F1, R → F2; separate switch, `flt_routing` unchanged; each filter runs only its heard channel) and per-filter stereo spread (`flt*_spread`); Env 4–6 (`env{4,5,6}_*`, Vital import maps them); CC A–D sources (`cc{1..4}_num`, 8 ms smoothing, MPE member channels ignored, RP-015 reset); filter outputs as FM/PM/AM modulators (`fm_flt{1,2}_osc{1..3}`, fixed 32-sample delay, faded with the filter on/off).
  - Done (Linux container): 278 workspace tests (`osc_basics`, `filters` split/spread, `env_cc_sources`, `filter_fm`, single-channel filter bit-identity, `no_alloc`), editor e2e passes (MORE deck scrolls inside its column), 3 new bench rows (split + spread, filter → osc PM, env 4–6 + CC routed). DSP + two-axis code review findings fixed.
  - Open: filter FM is one control block late (true 1-sample needs a per-sample filter path); Serum 2 Env 4 mod-source ID unknown (needs a diff preset); decisions pending: split sums both filter buses (per-source F1/F2 choice is lost in split), start phase on non-wavetable engines, pitch bend on keytrack-off oscs; split on/off switches hard; filter modulators don't trigger 2× oversampling; mod wheel is still unsmoothed; DAW test (user).
- [ ] M5f: import-driven gap features from docs/formats/GAPS.md (so far: noise sample mode, 2 FX buses with sends, Hyper/Dimension FX, per-point LFO modulation, pitch quantizer, note/velocity curves, 12 arp/MIDI clip slots) — ordered by gap-stats.json
- [ ] UI track (see docs/UI_UX.md §7), can start in parallel after M1: U0 spike (jweb + bridge + v8ui) → U1 design → U2 strip → U3 editor shell → U4 engine editors → U5 modulation UX → U6 FM/spectral/MPE screens → U7 presets & polish
  - U0 plugin spike done (wry in a baseview child window; macOS + Windows CI builds green). The M4L jweb/v8ui spike moves to the L-track.
  - P3 first editor built on the user's design system (Dark + Vellum; docs/UI_UX.md §10a/§10c): `ui/editor/` (design-system `tokens.css`/`bundle.css`/`bundle.js` copied unchanged, embedded OFL fonts, `body.html` + `editor.css`/`editor.js`, browser mock `dev.html`), inlined into the plugin by `crates/schachtel-plugin/src/page.rs`. Pages Oscillators / FM / Global + amp-env bar; every registry parameter has a control (test), typed values parsed by the registry, voices + CPU readouts (measured only while open). Plain HTML/JS instead of Svelte/Vite for now (design-system controls are dependency-free). Checks: `cargo test -p schachtel-plugin`, `node ui/editor/e2e.mjs` (Playwright, mock host). Preset box: Init + built-in factory presets + user presets from `Documents/schachtel/Presets` (‹ ›, grouped list, save with name / replace, Ctrl+S), loaded as one host gesture per changed parameter, `*` while modified; theme + preset key saved in the plugin state field `editor`. A/B compare (slots kept while the instance lives). Settings → Size 75–150 % (host resize + webview zoom, saved with the project). Open: DAW test (user), drag-resizing the window edge, delete/rename user presets.
- [x] Import track (I1 + I2 + I3 + I5 done; I4 Phase Plant open):
  - Done (Linux container): `schachtel-import` crate (pure Rust, zero unsafe, zero audio-thread touch) with **I1** WAV wavetable reader (8/16/24/32-bit int & float, Serum-style `clm ` chunk frame size detection, periodic cubic-Hermite resampling to 2048 samples/frame, up to 256 frames), **I2** clean-room Vital `.vital` JSON importer (`docs/formats/vital.md`), **I3** clean-room Serum 2 `.SerumPreset` container importer (`XferJson` + JSON header + pure-Rust RFC 1321 MD5 + `zstd` + pure-Rust bounded RFC 8949 CBOR decoder `cbor.rs`, Osc 0..2 + embedded float32 wavetables, Sub/Noise, VoiceFilter, Env, LFO incl. Lorenz/Rossler→Chaos, Macros, ModSlot 0..63 with Aux, FXRack0 with custom `fx_order`, Global/MPE), and **I5** batch CLI (`schachtel-import`), `schachtel-render --patch` auto-import for `.vital`/`.SerumPreset`, and plugin drag-and-drop (`import_bridge.rs` + `editor.rs`) with live Import Report modal in `ui/editor/`.
- [ ] Innovation track (docs/INNOVATIONS.md): NOW items folded into milestones — Live 12 tuning test via ±48 MPE bend (M1c), ADAA on all waveshapers (M5c/M5d), `schachtel-render` offline CLI (with M1), loudness-normalized presets (M6/I5). NEXT: audio→wavetable, sound matching (CMA-ES), smart randomize from preset library, velvet-noise/FDN reverb + shimmer, HPSS in Stretch, formant-preserving pitch, find-similar presets, print arp to clip. EXPLORE: neural timbre engine (BRAVE/RAVE via ONNX), IIR-ADAA oscillator, MTS-ESP, Push 3 standalone.
- [ ] M6: factory presets (6 genre banks built & verified — **Hyperpop** `23–26`, **UKG / House** `27–30`, **Electroclash** `31–34`, **Funk** `35–38`, **IDM / Acid** `39–42`, **Botanica** `43–46`; 46 factory presets total, all passing `factory_presets_load_and_render_cleanly` with ≥ 1 dB headroom & zero DC offset), frozen release build
- [ ] Later: Push 3 parameter banks, wavetable import from audio

# References
- @README.md
- @PROMPT.md (kickoff + milestone prompts)
- @docs/CODING_GUIDELINES.md (general coding behavior: think first, simplicity, surgical changes, goal-driven; from multica-ai/andrej-karpathy-skills)
- median: https://github.com/Cycling74/median
- Paulstretch algorithm (public domain reference): https://github.com/paulnasca/paulstretch_python
- PaulXStretch (GPL-3.0 — features only, don't copy code): https://sourceforge.net/projects/paulxstretch/
- Max for Live production guidelines: https://github.com/Ableton/maxdevtools/tree/main/m4l-production-guidelines

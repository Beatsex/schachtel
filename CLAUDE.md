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
assets/wavetables/    # factory tables (2048-sample frames)
assets/presets/       # factory presets (.schachtel); a render test checks every file
docs/UI_UX.md         # UI/UX plan — source of truth for everything UI
docs/formats/         # our own notes on third-party file formats (no copied code) + GAPS.md
docs/STATUS.md        # milestone log (what was built, numbers, fixed findings)
scripts/              # wrap_clap.sh / .ps1 (VST3/AU); later build_mac.sh / build_win.ps1 for the external
tests/golden/         # golden render files
device/               # (L-track, not created yet) schachtel.amxd + .maxpat, externals/, ui/ strip visuals
```
# Hosts & formats (one core, three front ends)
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
  | Editor | device strip + `jweb` editor window | same web editor in a webview (e.g. `wry` / nih-plug webview integration) | same web editor in the app window |
- **Real-time rules and Performance budgets apply identically** in all front ends; benches run on the core, so numbers are host-independent.
- **The sampler/granular/stretch "source" is a trait** in core: M4L implements it over a locked `buffer~`, plugin/standalone over an owned `Arc<[f32]>` handed over through `rtrb` (see Stack).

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
- **Mapping** per format lives in `crates/schachtel-import/src/<format>.rs`: source parameter → schachtel parameter + conversion (units, curves, ranges, enum maps). Every conversion has a unit test.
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
- Test: `cargo test --workspace` — keep it a debug build: `assert_no_alloc` is off in release, so the allocation tests prove nothing there. DSP only: `cargo test -p schachtel-dsp -p schachtel-engines`
- Lint: `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check`
- Licenses: `cargo deny check licenses bans` (config `deny.toml`; install once with `cargo install --locked cargo-deny`). Fails on a license not compatible with GPL-3.0-or-later or on nih-plug's GPL `vst3-sys`
- Bench: `cargo bench -p schachtel-core --bench budgets [-- "<row filter>"]` (budget rows; prints a CPU-% summary table at the end). Container speed drifts between sessions and restarts, so before/after numbers come from alternating base/HEAD runs in one session, never from numbers recorded earlier.
- Regenerate plugin params and the user reference `docs/PARAMETERS.md` after changing the registry: `cargo run -p gen-params` (a test fails if either generated file is stale)
- Regenerate the third-party notices after any dependency change: `cargo run -p gen-notices` writes `installer/{windows,macos,linux}/THIRD_PARTY_NOTICES.txt` (a test fails if any is stale; see `docs/LICENSES.md`)
- Release: pushing a `v*` tag runs the `release` job in `ci.yml`, which attaches the Windows installer, the macOS beta zip and the unofficial Linux zip (`scripts/package_linux.sh`, notices in `installer/linux/`) to a draft GitHub Release
- macOS beta zip (macOS only; after `scripts/wrap_clap.sh` and the release builds): `scripts/package_macos.sh [--skip-build]` → `target/dist/schachtel-<version>-macos-beta.zip` (ad-hoc signed, with `installer/macos/install.command`)
- Compatibility freeze: `crates/schachtel-plugin/tests/freeze.rs` compares every parameter's ID, range/step/skew, options and default plus the CLAP/VST3/AU ids against `tests/freeze.snapshot`. Re-bless only for an allowed change (new parameter, or anything before the v0.2.0 tag): `SCHACHTEL_BLESS_FREEZE=1 cargo test -p schachtel-plugin --test freeze`
- Render a patch offline: `cargo run -p schachtel-render --release -- --patch p.schachtel --notes notes.json --out out.wav` (re-bless golden files: `SCHACHTEL_BLESS=1 cargo test -p schachtel-render`)
- Build external (L-track, scripts not written yet): `scripts/build_mac.sh` → `device/externals/schachtel~.mxo`, `scripts/build_win.ps1` → `.mxe64`; take bundle/packaging steps (Info.plist, export symbols) from median's README.
- Plugin (any OS; Linux container OK for CLAP): `cargo xtask bundle schachtel-plugin --release` → `target/bundled/schachtel.clap`; validate with `clap-validator validate target/bundled/schachtel.clap`
- VST3 / AU: `scripts/wrap_clap.sh [--install]` (Linux/macOS) or `scripts\wrap_clap.ps1 [-Install]` (Windows, VS 2022 Build Tools) → `target/bundled/schachtel.{clap,vst3,component}`; the VST3/AU load the `.clap` at runtime, so install both
- Standalone: `cargo run -p schachtel-plugin --release --bin schachtel-standalone`
- Web editor: preview `python3 -m http.server -d ui/editor` → http://localhost:8000/dev.html; checks `node ui/editor/e2e.mjs` (Playwright, mock host), `cargo test -p schachtel-plugin` (every registry param has a control) and `npx -y -p typescript@5 tsc -p ui/editor` (types: `// @ts-check` + JSDoc in `editor.js`/`mock.js`, globals in `ui/editor/globals.d.ts`; no build step)

# UI / UX
Full plan: @docs/UI_UX.md. Non-negotiables:
- Surfaces: the 169 px **device strip** (M4L only; native `live.*` + `v8ui` visuals) and the **Editor** — one web UI (`ui/`) used in M4L (`jweb` window), in the plugin (webview) and in the standalone app. The editor talks to its host only through `ui/src/protocol.ts` with one bridge adapter per front end (Max, plugin, mock).
- In M4L every parameter is a `live.*` object = single source of truth (automation, undo, Push, presets); the editor changes parameters only through them; incoming values use `set` (no feedback loops); non-numeric state lives in `pattr` blobs. In the plugin the host parameters are the source of truth (begin/perform/end-edit gestures for automation recording and undo).
- UI never touches the audio thread. Viz data: decimated (≤ 256 points), ≤ 30 Hz, via `defer_low`, only for visible displays. Closed editor = 0 CPU.
- Follow Live's theme; tokens shared between strip and editor; WCAG AA contrast; reduce-motion setting; keyboard-navigable editor.
- Every `live.*` object gets an Info View annotation and a Push short name.

# Max / Max for Live architecture
L-track only: the `schachtel~` external, device parameters, samples via `buffer~`, MIDI input and freezing are specified in `docs/LIVE_EDITION.md`. Read it before any L-track or `schachtel-max` work.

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
- **Project license (decided Dec 2026, wayfinder ticket #18): GPL-3.0-or-later, no dual-licensing; contributions under DCO; presets/wavetables CC0, docs CC-BY-4.0.** GPL would now allow porting GPL code, but the user chose to keep this clean-room rule (and the Vital rule under "Preset import") until they lift it.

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

**CI minutes are scarce** (free plan; budget notes at the top of `.github/workflows/ci.yml`). Run fmt, clippy, the workspace tests, `node ui/editor/e2e.mjs` and (after editor JS changes) the `tsc` check locally before pushing; push in batches. Feature-branch pushes and draft PRs run no CI, so a PR stays draft while work continues — the user marks it ready when merging. Windows, macOS and benchmark runs are started by the user only (`workflow_dispatch` or `v*` tag).

# Status & open items
**Order: plugin first.** M0 → M1 → P1 → M1c/M1b → P2/P3 → M2–M5 → I-track → P4/P5 → L-track (Live edition) → M6.
What each milestone built, its test/bench numbers and fixed review findings: `docs/STATUS.md`. Read it before reopening a milestone's code; append to it when one closes.

Done (all Linux-container verified; DAW listening test by the user still open for each): M0 core + CLAP skeleton · M1 wavetable · M1c MPE · M1b FM/PM/AM · M2 sampler · M3 granular · M4 spectral · M4c stretch · M4d spectral modulation · M5a modulation · M5b filters · M5c warp/unison/voicing · M5d FX rack · M5e arp/seq · M5g blueprint gaps · Import I1/I2/I3/I5.

**1.0 release:** wayfinder map issue #14; which open items are must-fix / nice-to-have / after 1.0 is decided in ticket #20.

Open, by milestone:
- **M1:** FTZ/DAZ only inside nih-plug's wrapper; one mipmap per octave; macOS/Windows bundles.
- **M1c:** CC 120/123 act on all voices, not per member channel; CLAP note expressions → P4; Live 12 tuning → L1.
- **M1b:** one feedback/upward route makes the whole voice per-sample (render only the involved oscs); sync could split block renders instead of stepping; sync master ignores Osc 1's unison/FM; no DC blocker; sub osc as carrier; 2× OS stays on until note end; at 2× oscs lag sub/noise ~1.8 samples; at 44.1 kHz the 2× passband ends at 18.5 kHz.
- **M2:** AIFF/FLAC (symphonia); M4L `buffer~` (L1).
- **M4:** streaming cross-osc vocode/morph latency (`SPECTRAL_LATENCY`).
- **M5g:** filter FM one control block late; Serum 2 Env 4 source ID unknown (needs a diff preset); split on/off switches hard; filter modulators don't trigger 2× OS; mod wheel unsmoothed. Decided (wayfinder ticket #19): split keeps summing both filter buses, start phase stays wavetable-only (editor hides the knob elsewhere — not done yet; also mark per-source F1/F2 inactive in split), pitch bend still moves keytrack-off oscs.
- **P-track:** P1 VST3/AU builds via `wrapper/` + `scripts/wrap_clap.*` (Linux pluginval 5 passes; vendor "beatsexuell", AU `aumu Scht Btsx`, licenses in `docs/LICENSES.md`); open: single-file VST3 with embedded CLAP (P5), user test in Live/Cubase/Logic. Then P2 standalone polish → P4 host extras (CLAP note expressions/poly-mod, Scala/MTS-ESP, latency) → P5 signing + host matrix.
- **UI track** (docs/UI_UX.md §7): U0 plugin spike and P3 editor done — plain HTML/JS in `ui/editor/` (design-system files copied unchanged), inlined by `crates/schachtel-plugin/src/page.rs`; open: DAW test, drag-resizing the window edge. U1–U7 and the M4L jweb/v8ui spike (L-track) remain.
- **I4:** Phase Plant import.
- **M5f:** 2 FX buses with sends done (open: Serum 2 bus import, bus FX as matrix targets, a 2× voice started without sends feeds the buses only from its next note). Remaining gap features from `docs/formats/GAPS.md` (noise sample mode, Hyper/Dimension FX, per-point LFO modulation, pitch quantizer, note/velocity curves, 12 arp/MIDI clip slots), ordered by gap-stats.json.
- **M6:** 46 factory presets in 6 genre banks pass `factory_presets_load_and_render_cleanly`; open: frozen release build.
- **L-track** (after M5): L0 `schachtel~` external + generated `.maxpat` → L1 Live integration → L2 strip + jweb editor + frozen device.
- **Innovation track** (`docs/INNOVATIONS.md`): NEXT audio→wavetable, sound matching (CMA-ES), smart randomize, velvet-noise/FDN reverb + shimmer, HPSS in Stretch, formant-preserving pitch, find-similar presets, print arp to clip. EXPLORE neural timbre (RAVE/ONNX), IIR-ADAA oscillator, MTS-ESP, Push 3 standalone.
- **Ongoing:** performance budgets (every milestone reports numbers). Later: Push 3 parameter banks.

# References
- @README.md
- @PROMPT.md (kickoff + milestone prompts)
- @docs/CODING_GUIDELINES.md (general coding behavior: think first, simplicity, surgical changes, goal-driven; from multica-ai/andrej-karpathy-skills)
- median: https://github.com/Cycling74/median
- Paulstretch algorithm (public domain reference): https://github.com/paulnasca/paulstretch_python
- PaulXStretch (GPL-3.0 — features only, don't copy code): https://sourceforge.net/projects/paulxstretch/
- Max for Live production guidelines: https://github.com/Ableton/maxdevtools/tree/main/m4l-production-guidelines

## Agent skills

### Issue tracker

GitHub Issues on `beatsex/schachtel`, reached with `gh api`. See `docs/agents/issue-tracker.md`.

### Triage labels

Default five-role vocabulary (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `CONTEXT.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.

# Kickoff prompt for Claude Code

**The plugin (CLAP/VST3/AU + standalone) is the main product; the Max for Live device is the "Live edition", built later on the same core (L-track).**
M0/M1 run fine in a Linux cloud session (CLAP + `clap-validator` build there); VST3/AU bundles for macOS and DAW tests happen on your Mac/PC. Start in **plan mode** (Shift+Tab twice) and approve the plan before any code is written.

---

```
Read CLAUDE.md first; it is the source of truth for stack, layout, hosts & formats, real-time rules, performance rules and the definition of done.

Goal: build "schachtel", a polyphonic, MPE-capable software synthesizer in Rust. Main product: a CLAP plugin (VST3 and AU produced from it with clap-wrapper later) plus a standalone app, all thin front ends over schachtel-core. A Max for Live edition comes later on the same core. Each voice: 3 oscs + sub osc + noise, cross-modulated by FM/PM/AM and spectral modulation; each osc runs one of five engines: wavetable, granular, spectral, stretch (PaulStretch-style), sampler. CPU must be as low as possible — follow the "Performance" section from the first line of code. Work milestone by milestone ("Status & open items" in CLAUDE.md). Do only M0 and M1 in this session, then stop and report.

Before planning, read nih-plug's README and its synth examples so the plugin structure, parameters, MIDI/note events and standalone setup follow how nih-plug actually works. Do NOT enable nih-plug's VST3 export unless you verify its VST3 bindings are no longer GPL — say what you found.

## M0 – Core + CLAP plugin skeleton
- Cargo workspace: schachtel-dsp, schachtel-engines, schachtel-core, schachtel-plugin, schachtel-render, xtask (nih-plug bundler), tools/gen-params. Release profile from "Performance" (lto fat, codegen-units 1, debug symbols, panic unwind).
- schachtel-core: Synth API (prepare / note & MIDI events with sample offsets / param changes / process), the parameter registry (stable IDs, names, ranges, units, defaults, smoothing, short names), the Patch type + .schachtel JSON, a clock/transport trait. Raw MIDI parsed in Rust with the channel kept on every event (MPE later without restructuring).
- 16 voices, ADSR, oldest-note stealing with 2 ms fade, early-out when idle. Voice structure from "Voice architecture": 3 osc slots as `enum OscEngine` (table sine for now) + sub + noise → mixer. 32-sample control-rate plumbing. Engine trait (with `pm: Option<&[f32]>`) + voice allocator in schachtel-engines.
- schachtel-plugin (nih-plug): CLAP + standalone targets; parameters generated from the registry; MIDI in; host transport → core clock; state = serialized Patch; master gain param.
- schachtel-render: render a Patch + note list to WAV offline (used by the golden tests).
- criterion bench harness with the budget rows from "Performance".
- GitHub Actions CI on Linux: fmt --check, clippy -D warnings, tests, build the CLAP, run clap-validator.

## M1 – Wavetable oscs + sub + noise
- Wavetable engine in all 3 osc slots, each with its own table, loaded from WAV on a background thread (file dialog/drag-and-drop arrives with the editor; for now a param-free "load table" API + tests), swapped in with arc-swap; slots loading the same file share one Arc. Built-in tables generated in code (sine → saw → square morph).
- Band-limited mipmaps per octave via realfft at load time; guard samples per frame. Cubic Hermite (Normal/High) or linear (Eco), f64 phase. Unison in SIMD lanes (`wide`).
- Per-osc params: level, pan, octave, semi, fine, position, unison, detune, width. Sub: sine/tri/square/saw (PolyBLEP), -1/-2 oct, level, pan. Noise: white/pink/brown, tone tilt, stereo, level, pan. Global: ADSR, gain, Quality.
- All parameters registered in schachtel-core with stable IDs (`osc1_pos`, `osc2_level`, `sub_shape`, `noise_color`, `quality`, …); nih-plug's generic editor is fine until the web editor (P3).

## Constraints
- Every rule under "Real-time rules": no allocation, locks, file I/O or logging in process(). Prove it with an assert_no_alloc render test.
- Every rule under "Performance": no per-sample dispatch, no transcendental math per sample, skip silent work.
- schachtel-dsp, schachtel-engines and schachtel-core must not depend on nih-plug or median.
- No silent placeholder paths: the engine menu only offers engines that work.

## Tests
- Offline render (via schachtel-render): C3–C6 chord, 1 s; no NaN/Inf, peak < 0 dBFS; golden file with tolerance.
- Aliasing: saw at MIDI 108, 48 kHz; aliased energy ≥ 60 dB below the fundamental.
- Voice stealing: 20 notes into 16 voices; no click at the steal point.
- Morph: position 0 vs 1 differ; position sweep continuous between blocks.
- Osc independence; sub exactly -1/-2 oct; pink/brown slopes ≈ -3/-6 dB/oct, no DC buildup.
- Plugin: clap-validator passes; state save/load round-trips the Patch; the same Patch renders bit-identically through the plugin's process loop and schachtel-render.
- Benches: real numbers for the wavetable budget rows (unison 1 < 5 %, unison 4 < 12 %) and idle ≈ 0 %. If a target is missed, profile, say where the time goes and fix it before moving on.

## Process
1. Explore the repo and nih-plug.
2. Plan: files, crates, dependency versions (check licenses), build order. Wait for my approval.
3. Code M0 → build + test + clippy + clap-validator + bench → commit.
4. Code M1 → same → dsp-reviewer subagent on the diff → fix → commit.
5. Bundle the CLAP and the standalone; give me the exact steps to load it in Bitwig/Reaper (CLAP) on my machine.
6. Update "Status & open items" in CLAUDE.md.

Report at the end: what works, real test/bench/validator output, what you skipped and why, and what I should listen and look for in the DAW.
```

---

## Follow-up prompts (one per session)

Every follow-up ends with: **plan first → code → test → bench (before/after numbers) → review the diff → commit → build + clap-validator.** From M2 on, each new engine is selectable in **every** osc slot (`osc1_type` … `osc3_type`); switching swaps a preallocated instance with a short crossfade, never allocating on the audio thread.

**Plugin-first reading of the prompts below:** "live.* params" means registry parameters (host parameters in the plugin). Max-specific steps — `buffer~`/`live.drop`, `defer_low`, Max docs checks, `plugsync~`, M4L latency — belong to the **L-track** (Live edition); in the plugin the equivalents are: file dialog / drag-and-drop onto the editor + core sample loader, editor viz frames, host transport, host latency reporting.

**M1c – MPE**
```
Read CLAUDE.md, section "MPE". Implement:
- Find out from the Max docs how an M4L instrument is made MPE-enabled so Live passes per-note channels through, set it in the device, and tell me what you changed. Don't assume — cite the doc.
- Rust MIDI parser (schachtel-engines::midi, no median deps): Lower/Upper zones, RPN 6 MPE configuration, RPN 0 bend range per channel (member default ±48, master ±2), 14-bit bend, CC74, channel pressure, poly aftertouch, note-off velocity, CC 120/123.
- Voice ↔ channel mapping; per-channel expression state stored before note-on and applied at note-on; one note per member channel (steal on reuse); bend keeps tracking during release.
- Per-voice mod sources Pitch / Slide / Pressure / Strike / Lift, smoothed at control rate (one-pole for 7-bit, linear ramp for bend). Master-channel values combined with per-note values.
- Non-MPE fallback (`MPE` off): global bend, CC1, channel + poly aftertouch feed the same sources.
- Default routings until the M5 mod matrix exists: Pitch → pitch, Slide → Osc 1–3 wavetable position, Pressure → amp + FM amount, Strike → amp, Lift → release.
- live.* params: `MPE`, `MPE Zone`, `Bend Range`, `Master Bend Range`, `Slide Amt`, `Pressure Amt`, `Pressure Curve`, …; small per-voice expression display via defer_low.
Tests: every case in "4e. MPE tests" in CLAUDE.md, using byte-level MIDI fixtures. Bench: MPE active on 16 voices adds < 0.5 % vs. MPE off. In Live: an MPE clip with per-note bends/slide/pressure, and a hardware MPE controller if I have one (ask me).
```

**M1b – FM / PM / AM + sync**
```
Read CLAUDE.md, sections "FM / PM / AM" and "Performance". Implement:
- 3×3 modulation matrix: any osc, the sub osc and noise can modulate Osc 1/2/3. Per route: amount (0–1 → index 0–~10). Per carrier: mode PM (default) / FM (linear through-zero) / AM (incl. ring at depth 1).
- Self-feedback per osc with one-sample delay and a one-pole lowpass in the feedback path.
- Hard sync Osc 2/3 → Osc 1 with band-limited reset.
- Fixed order 3 → 2 → 1; upward routes and feedback use the previous sample. Per-sample interleaved path only when a route is non-zero; otherwise the per-block fast path stays untouched.
- Carriers: wavetable + sub. Non-wavetable modulators (granular/spectral/stretch/sampler/noise) feed their audio output as modulator; non-phase carriers accept only AM. Disable invalid UI controls.
- Anti-aliasing: mipmap level from instantaneous frequency; 2× polyphase halfband oversampling only on voices whose index exceeds the threshold, per Quality setting.
- live.* params: `FM 2>1`, `FM 3>1`, … `Osc1 FB`, `Osc1 FM Mode`, `Osc2 Sync`, … — put the matrix in its own device section.
Tests: amount 0 bit-identical to no-FM; sine→sine PM sideband levels match Bessel functions within tolerance; feedback 1.0 bounded; aliasing below threshold with oversampling. Bench: budget row "PM matrix active (2 routes)" < 18 %.
```

**M2 – Sampler**
```
Read CLAUDE.md. Implement M2, the sampler engine. Add live.drop → buffer~ ---schachtel_src to the device; schachtel~ references that buffer by name via median's buffer API, locks it for each perform block and handles buffer-modified notifications. Features: key/velocity zones, root note, start/end, forward + ping-pong loops with equal-power crossfade, Hermite interpolation, per-zone tune/gain, live.* params. Tests (DSP crate, Vec as source): loop seam has no discontinuity, root-note pitch within 1 cent. In Live: two device instances must not share the buffer.
```

**M3 – Granular**
```
Read CLAUDE.md. Implement M3, the granular engine: preallocated pool of 128 grains, sample-accurate scheduler, params position, spray, size (5–500 ms), density (1–200/s), pitch, pitch-spread, pan-spread, window (Hann/Tukey/Gauss LUTs). Source: buffer~ sample or current wavetable frame. Grain loop in SIMD where possible; grains with zero gain are skipped. Active grain count → message outlet via defer_low at ~30 Hz. Tests: pool exhaustion never allocates or panics, density 0 → silence, roughly constant level across density.
```

**M4 – Spectral**
```
Read CLAUDE.md. Implement M4, the spectral engine: realfft STFT (512–8192, default 2048/hop 512, Hann, correct OLA normalization), phase vocoder with identity phase locking. Features: time-stretch on the buffer~ source, pitch-shift, freeze, blur, bin shift, tilt/filter. Share analysis across voices reading the same source/position; FFT size changes prepared off the audio thread. Check the Max docs for M4L device latency reporting in my Max version and implement it, or document the latency. Tests: identity null < -90 dB, freeze stable, +12 st moves the peak one octave. Bench: 8 voices × FFT 2048 < 15 %.
```

**M4c – Stretch engine (PaulXStretch-style)**
```
Read CLAUDE.md, especially "Stretch" and "Licensing (PaulXStretch)". Clean-room only: work from the algorithm description and the public-domain paulstretch_python; do not open, copy or translate PaulXStretch's GPL source.

1. Core: window W (2^12–2^18, default 2^16), Hann, FFT → magnitudes → random phases → IFFT → window → overlap-add, hop W/2. Params: Stretch (1–10000×, log), Window, Position, Freeze, Loop start/end, Root note.
2. Per-note pitch by resampling the magnitude array before phase randomization.
3. Worker thread (spawned in new, joined in free) renders frames ahead into per-voice rtrb buffers; cached shared analysis per read position; audio thread only reads + overlap-adds. Underrun → fade to silence and count it; never block. Switching a slot to Stretch allocates on the worker thread.
4. Spectral chain, one stage per commit: Spread, Octave mix, Pitch shift, Frequency shift, Harmonics, Tonal↔Noise, Filter, Spectral compressor, Onset sensitivity.
5. live.* params (`Osc1 Stretch`, `Osc1 Freeze`, `Osc1 Window`, …) and an underrun counter in the device.

Tests: average spectrum matches source; +12 st = one octave; Freeze level stable; 16 voices at W = 2^16: zero underruns, audio thread < 3 %, worker < 20 %; assert_no_alloc on the audio path. In Live: 60 s held chord, Freeze on/off, automated Position — no clicks or dropouts. Plan must cover worker-thread lifecycle inside a median external.
```

**M4d – Spectral modulation**
```
Read CLAUDE.md, section "Spectral modulation". Everything at control rate (per frame / 32–64 samples), never per sample per bin.
1. Wavetable spectral warps: tilt/spectral filter, odd↔even, harmonic stretch, harmonic shift, phase randomize, spectral frame morph. Tables rebuilt from harmonics by IFFT on the worker thread, cached by quantized value (128 steps), audio thread crossfades the two nearest cached tables. Global settings share one table across voices.
2. Cross-osc spectral modulation in the Spectral engine: choose a modulator osc; modes Vocode (carrier phase × modulator magnitude, band smoothing), Morph (magnitude interpolation), Gate (modulator gates carrier bins).
3. Spectral motion: per-bin random/LFO magnitude fields from a few control points interpolated across bins; bin-shift and tilt LFOs.
4. Expose every spectral and stretch parameter as a mod-matrix target, applied once per STFT frame.
Tests: vocode with identical carrier/modulator ≈ carrier; morph 0/1 = endpoints; warp cache crossfade continuous; sweeping a warp param never blocks the audio thread (worker underrun falls back to the last table). Bench: warps on 16 voices add < 1 % (cached path).
```

**Performance pass (run after each big milestone and before release)**
```
Read CLAUDE.md, section "Performance". Run every criterion bench and profile the worst rows (flamegraph on Linux / Instruments on macOS). For each budget row: current number, target, top 3 hotspots. Fix hotspots in order of gain per effort: skipped work, control-rate instead of audio-rate, removing per-sample branches/dispatch/bounds checks, SIMD, cheaper math, cache layout. One optimization per commit with before/after numbers; revert any that don't measurably help or that change the sound (render tests must still pass bit-identical or within stated tolerance). Finally: Live's CPU meter with 4 instances, 16 voices each — report the number.
```

## UI / UX track (docs/UI_UX.md)

**U0 – Spike (do this before any real UI work)**
```
Read CLAUDE.md and docs/UI_UX.md. The plugin is the main product, so spike the plugin editor first (the M4L jweb/v8ui spike moves to the L-track):
1. Embed a minimal ui/ page in the CLAP plugin + standalone via a webview (compare wry vs. a maintained nih-plug webview integration: maintenance, license, macOS/Windows/Linux support, HiDPI, keyboard focus in hosts).
2. Round trip: a slider in the page → host parameter (begin/perform/end gesture) → audible change → value back to the page. Measure latency. Check automation recording, host undo and project save/reload in Bitwig and Reaper (CLAP), later Logic/Live (AU/VST3).
3. A viz stream from the core (decimated spectrum, 128 points, 30 Hz, only while the window is open) into a canvas.
4. Measure CPU of the editor: closed, open idle, open with 30 fps viz.
Report the numbers and a recommendation in docs/UI_UX.md §10. Don't build production UI yet. Ask me to decide, then record the decisions.
```

**U1 – Design**
```
Read docs/UI_UX.md. Produce the design system and wireframes: tokens JSON (generated for both v8ui and the web UI), a clickable HTML wireframe of the strip at 169 px and every editor tab, built in ui/ against the mock bridge. Validate contrast (WCAG AA) and the mod/osc palette for color-vision deficiencies with a script. Screenshot every screen at 100 % and 200 % with Playwright and show me. No real DSP wiring yet. Wait for my approval before U2.
```

**U2 – U7** — one session each, scope and exit criteria from docs/UI_UX.md §7. Every UI session: read docs/UI_UX.md → plan → build against the mock bridge first → wire to the real device → Playwright + Live checks from §8 → measure the UI budget from §6 → commit.

## Plugin & standalone track (CLAUDE.md "Hosts & formats")

**P0** — merged into the kickoff's M0 (core + CLAP + standalone + clap-validator CI). In M0, also pick nih-plug standalone vs. clap-wrapper standalone and justify.

**P1 should follow M1 early**, so VST3/AU users (Logic, Cubase, FL, Live) can test from the first sounds on.

**P1 – VST3 + AU via clap-wrapper**
```
Read CLAUDE.md "Targets & platforms". scripts/wrap_clap.sh: build VST3 and AUv2 from the CLAP with free-audio/clap-wrapper (CMake), check the licenses of every SDK it pulls (VST3 SDK MIT since 3.8, AudioUnitSDK Apache 2.0) and record them in docs/LICENSES.md. Run pluginval (strictness 5+) on VST3/AU and auval on macOS. Give me the exact install paths per OS.
```

**P2 – Standalone app**
```
Standalone for macOS/Windows/Linux: audio device + buffer size + sample rate selection, MIDI input device(s) incl. MPE, internal tempo/transport for the arp and synced LFOs, preset browser, settings persisted per user. Same core, same editor.
```

**P3 – Editor in plugin/standalone**
```
Read docs/UI_UX.md "Surfaces". Embed the ui/ web editor in a webview (evaluate wry vs. a maintained nih-plug webview integration; say which and why). Add a plugin bridge adapter to ui/src/protocol.ts (param gestures begin/perform/end, state, viz frames); keep the Max and mock adapters working. Resizable window with stored size; HiDPI; keyboard focus works in hosts (test Bitwig, Reaper, Logic, Live). Viz data rules from CLAUDE.md "UI / UX" apply unchanged.
```

**P4 – Host extras**
```
CLAP polyphonic note expressions and polyphonic modulation mapped to the core's per-voice sources; Scala .scl/.kbm loading and an MTS-ESP client (check its license first) for tuning outside Live; host latency reporting for the spectral engine. Tests for each mapping.
```

**P5 – Release builds**
```
Codesign + notarize all macOS artifacts (external, .clap, .vst3, .component, app), optional Windows signing, installers (pkg / zip), secrets only from the environment. Run the host matrix from CLAUDE.md "6c" with me and record results in docs/HOSTS.md.
```

## Live edition track (L-track: Max for Live device on the same core — after the plugin has M1–M5)

Run these on your Mac/PC with Max/Live installed (the Max external can't be built in a Linux container).

**L0 – schachtel~ external + minimal device**
```
Read CLAUDE.md "Max / Max for Live architecture" and "Hosts & formats". Read median's README and examples first (MSP object, dsp64/perform, attributes, packaging); don't invent median APIs. Build schachtel-max as a thin adapter over schachtel-core: 0 signal inlets, 2 signal outlets, raw MIDI (`midi <status> <d1> <d2>`), params from the registry as attributes/messages, events via rtrb into perform. scripts/build_mac.sh (aarch64 apple-m1 + x86_64 v2, lipo, .mxo into device/externals/) and build_win.ps1 (.mxe64). tools/gen-params generates the live.* objects into device/schachtel.maxpat (midiin → schachtel~ → plugout~ 1 2). Tell me exactly how to save it as device/schachtel.amxd from Live. Test: the same .schachtel preset renders identically through schachtel-render and the external (record in Live, compare).
```

**L1 – Live integration**
```
Make the device MPE-enabled (find the setting in the Max docs and cite it), plugsync~/transport → core clock, live.drop → buffer~ ---schachtel_src as a core sample source, M4L latency reporting (verify in Max docs), pattr blob holding the .schachtel Patch so Live .adv presets work, Push banks (live.banks), Info View annotations. Test Live 12 tuning systems via ±48 MPE bend.
```

**L2 – Device strip + jweb editor**
```
Read docs/UI_UX.md. The 169 px strip (live.* + v8ui visuals) and the shared ui/ editor in a jweb window via the Max bridge adapter (bridge.js ⇄ ui/src/protocol.ts). Freeze the release device.
```

## Sound-design depth (CLAUDE.md "Sound-design feature set")

**M5a – Modulation system**
```
Read CLAUDE.md, sections "Sound-design feature set" (Modulation sources, Mod matrix) and "Performance". Implement:
- Transport: find out from the Max docs what plugsync~ / transport output in M4L, feed Live's tempo + beat position into schachtel~ (signal inlet for beat position or per-block messages; say which and why). One shared clock for everything synced.
- 4 LFOs: drawable multi-point shapes (points + per-segment curve, stored as pattr blob), presets Sine/Tri/Saw/Square/S&H/Smooth random/Chaos (Lorenz + Rössler at control rate, seeded), modes Free/Trigger/Envelope, Hz or synced rate (straight/dotted/triplet), phase, delay, rise, smooth, uni/bipolar, per-voice/global. Shapes rendered to a 256-point table on the main thread and swapped in; the audio thread only reads the table.
- 4 envelopes (Env 1 = amp): DAHDSR, curve per segment, velocity amount, optional AD loop.
- Voice sources: velocity, keytrack, note random, mod wheel, bend, aftertouch, MPE dims, 8 macros.
- 64-slot matrix: source, target, amount, aux source, remap curve (256-point table), uni/bipolar, mute, scope. Only active routes evaluated, at the 32-sample control rate. Route amounts are targets.
- live.* params for LFO/env knobs and macros; matrix routes + shapes as pattr blobs (CLAUDE.md "UI / UX").
Tests: every case in "4f" in CLAUDE.md. Bench: the "4 LFOs + 4 envs … 16 active routes" row (< 1 % on top).
```

**M5b – Filters**
```
Read CLAUDE.md "Filters". Two filters (TPT/ZDF SVF, nonlinear ladder, comb ±, formant/vowel morph, allpass-phaser, notch) with drive + keytrack, serial/parallel routing, per-source routing (F1/F2/both/direct). Coefficients at control rate with ramping. Tests: stability under audio-rate full-range cutoff modulation, self-oscillation pitch tracks keytrack within 5 cents, routing sums correctly. Bench before/after.
```

**M5c – Warp, unison, voicing**
```
Read CLAUDE.md "Oscillator extras". Two warp slots per wavetable osc (Sync, Bend ±, Mirror, PWM, Quantize, Flip, Remap with drawable curve) inside the phase→table lookup, mipmap from effective frequency. Unison to 16 in SIMD lanes with detune curve, blend, width, octave/fifth stack, random phase. Poly/mono/legato, glide (always/legato, time vs. rate). Tests: warp amount 0 = bit-identical to no warp; aliasing test per warp at MIDI 96; glide reaches target pitch within its time. Bench: "unison 16" row.
```

**M5d – FX rack**
```
Read CLAUDE.md "FX rack". 10 reorderable slots (preallocated modules, reorder swaps pointers with a short crossfade), modules: distortion modes, 3-band multiband compressor (upward + downward), 4-band EQ, chorus, flanger, phaser, delay (stereo/ping-pong/tape, synced), algorithmic reverb, Convolve (IR from buffer~, uniform-partitioned FFT convolution; IR prepared on the worker thread, ≤ 4 s), frequency shifter (Hilbert), utility; plus a Splitter slot (low/high, L/R, M/S lanes). All params modulatable. Tests: "4g" in CLAUDE.md. Benches: FX rack row and Convolve row.
```

**M5e – Arp & step sequencer**
```
Read CLAUDE.md "Arpeggiator & step sequencer". Arp before voice allocation: Up/Down/Up-Down/As played/Random/Chord, synced rate, octaves 1–4, gate, swing, latch, retrigger. Sequencer 1–32 steps (on, velocity, transpose, gate, tie, probability) + 2 mod lanes as matrix sources. Both on the shared transport clock; MPE notes keep their per-note expression through the arp. Tests: "4g" in CLAUDE.md (note order per mode, sample-accurate timing, swing). In Live: arp locked to the grid over 64 bars at 3 tempos.
```

## Preset import track (CLAUDE.md "Preset import")

**I0 – Format spike (research only, no product code)**
```
Read CLAUDE.md "Preset import", especially the legal rules. For Vital (.vital), Serum 1 (.fxp), Serum 2 preset files and Phase Plant (.phaseplant), find out — from public documentation and the bytes of files only, never by decompiling the plugins:
1. Container: text/JSON, VST chunk, compression (zlib/zstd/…), encryption or signatures. If encrypted/signed: stop for that format and report.
2. Versioning and how wavetables/samples are embedded.
3. Whether parameters can be identified by black-box diffing: ask me to save pairs of presets that differ in one setting (I'll put them in tests/fixtures/private/, git-ignored) and diff them.
4. Rough mapping fidelity to schachtel's architecture.
Write docs/formats/<format>.md in your own words (no copied code; Vital is GPL — read its source only for field names/units). End with a table: format · feasible yes/no/partial · effort · fidelity · legal concerns. Ask me to decide which formats to build.
```

**I1 – Wavetable import**
```
Read CLAUDE.md "Preset import". In schachtel-import: WAV wavetable reader (8/16/24/32-bit int and float, any sample rate), frame size from a `clm ` chunk when present (Serum-style), else 2048 or a user choice; resample frames to 2048; up to 256 frames. Wire `wavetable <osc> <path>` to it. Tests: synthetic WAVs with and without `clm`, odd frame sizes, truncated files → error not panic. Fuzz the reader.
```

**I2 – Vital presets** (and I3 Serum / I4 Phase Plant only if I0 says feasible and I approve)
```
Read CLAUDE.md "Preset import" and docs/formats/vital.md. Implement the Vital importer: parse JSON, decode embedded wavetables to WAV in the Imported folder, map oscillators (wavetable position/unison/detune/warp-like modes → our warps), filters (types → nearest, cutoff/res units), envelopes, LFOs (shapes as points → our drawable LFO), mod matrix (sources/targets/amounts/curves), macros, FX — via maps/vital.toml with unit-tested conversions. Produce the ImportReport. Apply the patch through live.* params as one batch. Tests per "4h"; then ask me to A/B 10 of my own Vital presets against the imports and note the differences in docs/formats/vital.md.
```

**I3 – Serum 2 presets** (format already verified — docs/formats/serum2.md)
```
Read CLAUDE.md "Preset import" and docs/formats/serum2.md. In schachtel-import (crates `zstd`, `ciborium`, `serde_json`, `md5`): parse the XferJson container (magic, u64 JSON length, header, u32 size, u32 kind, zstd → CBOR), verify the MD5 hash (warn on mismatch). Then:
1. Ask me to save in Serum 2: an init preset, and one preset per mod source routed to one fixed destination (Env 1–4, LFO 1–10, Macro 1–8, velocity, note, aftertouch, mod wheel, MPE dims) plus a few presets changing one unit-bearing param each (attack 10 ms vs 1 s, cutoff 100 Hz vs 10 kHz, table pos first/last frame). They go in tests/fixtures/private/ (git-ignored). Diff them to build the defaults table, the source-ID table and unit conversions; document in docs/formats/serum2.md.
2. maps/serum2.toml: oscillators (WT path via a "Serum tables folder" setting, table pos, warp menu → our warps, unison/stack/detune), sub, noise (sample → our noise + report), voice filter types, envs, LFOs (curveData points/curves → our drawable LFO; Lorenz/Rossler → our chaos), macros, mod slots (named destinations), FX rack types → our modules, MPE settings.
3. ImportReport for everything else (LFO 5–10, clips, unsupported FX).
Tests per "4h" with synthetic containers built in the test (no Serum files in the repo); fuzz the container parser. Then A/B 10 of my presets.
```

**M5f – Gap features (repeat whenever GAPS.md has PLANNED rows)**
```
Read CLAUDE.md "Superset goal" and docs/formats/GAPS.md. Take the PLANNED rows in the order of gap-stats.json (if none yet: noise sample mode, 2 FX buses with sends, Hyper/Dimension FX, per-point LFO modulation, pitch quantizer, note/velocity curves, clip slots). For each: plan → implement under the Real-time and Performance rules (unused = zero CPU, bench before/after) → extend the importer maps so it now maps instead of drops → test that re-importing a fixture maps it → set the row to HAVE. One feature per commit.
```

**I5 – Import UI**
```
Read docs/UI_UX.md §3.7. BROWSE tab: "Import…" button + drop zone (files and folders, batch), per-file progress, ImportReport view (mapped / approximated / dropped, filterable), "Save as schachtel preset", and an "Imported" category with the source format as a tag. Nothing blocks the UI; parsing runs off the main thread.
```

## Innovation track (docs/INNOVATIONS.md)

**N1 – schachtel-render + loudness (do early, after M1)**
```
Read CLAUDE.md and docs/INNOVATIONS.md items 3 and 4. Add crate schachtel-render (bin): loads a patch (JSON, same Patch type as schachtel-import), renders a note list offline with the real engine crates, deterministic (fixed seeds), faster than real time; writes WAV. Add integrated-loudness measurement (EBU R128 via the `ebur128` crate) and a `--normalize` report. Use it for the golden render tests. Tests: same patch twice → bit-identical output; loudness of a -20 dBFS sine matches the expected LUFS within 0.1 LU.
```

**N2 – Sound matching spike**
```
Read docs/INNOVATIONS.md item 6. Spike only: CMA-ES (implement or use a crate — check license) over a 20–30 parameter subset (one wavetable osc position/detune, filter cutoff/res/env amount, amp ADSR), loss = multi-resolution STFT distance between target one-shot and schachtel-render output. Run on a worker thread. Report: match quality on 5 targets rendered by schachtel itself (should recover them) and 5 real recordings, time per match, and whether it's worth a milestone.
```

**M6** — factory presets (30+, each demonstrating one feature: engines, FM, spectral, stretch, MPE, LFO/arp grooves) and a frozen release `.amxd`. Same pattern, scope from CLAUDE.md.

# Kickoff prompt for Claude Code

Paste this into Claude Code in this repo **on your Mac/PC** (with Max/Live installed) — the external can't be built in a Linux cloud container. Start in **plan mode** (Shift+Tab twice) and approve the plan before any code is written.

---

```
Read CLAUDE.md first; it is the source of truth for stack, layout, Max for Live architecture, real-time rules and the definition of done.

Goal: build "schachtel", a polyphonic Max for Live instrument for Ableton Live. DSP in Rust inside a Max external "schachtel~" built with median (github.com/Cycling74/median). Each voice: 3 oscs + sub osc + noise; each osc runs one of five engines: wavetable, granular, spectral, stretch (PaulStretch-style), sampler. Work milestone by milestone (M0 → M6 in CLAUDE.md). Do only M0 and M1 in this session, then stop and report.

Before planning, read median's README and examples (an MSP/signal object example in particular) so the external structure, dsp64/perform setup, attributes and packaging follow how median actually works. Don't invent median APIs; if something isn't supported, say so and propose a workaround.

## M0 – Skeleton
- Cargo workspace with the crates from CLAUDE.md (schachtel-dsp, schachtel-engines, schachtel-max).
- schachtel~ external: 0 signal inlets, 2 signal outlets, messages `note <pitch> <vel>`, `allnotesoff`, attribute `gain` (dB, smoothed). 16 voices, ADSR per voice, oldest-note stealing with 2 ms fade. Note messages go through an rtrb queue into perform.
- Voice structure from "Voice architecture" in CLAUDE.md: 3 osc slots (each a preallocated Engine, a plain sine for now) + sub osc + noise → mixer (level, pan, on/off per source; sources that are off are skipped).
- Define the Engine trait from CLAUDE.md and the voice allocator in schachtel-engines.
- scripts/build_mac.sh: build aarch64 + x86_64, lipo into a universal binary, package as schachtel~.mxo into device/externals/. scripts/build_win.ps1 for .mxe64.
- device/schachtel.maxpat: midiin → midiparse → (route/prepend note) → schachtel~ → plugout~ 1 2, plus a live.dial "Gain" bound to the gain attribute. Tell me exactly how to save it as device/schachtel.amxd from Live (Max Instrument → open in Max → paste/replace → save).
- GitHub Actions CI: fmt --check, clippy -D warnings, test for the DSP crates on Linux.

## M1 – Wavetable oscs + sub + noise
- Wavetable engine in all 3 osc slots, each with its **own** table: `wavetable <osc 1-3> <path>` loads a WAV (2048-sample frames, up to 256) on a background thread and swaps it in with arc-swap. Slots loading the same file share one Arc. Built-in tables generated in code (sine → saw → square morph) so it works without files.
- Band-limited mipmaps per octave via realfft at load time. Cubic Hermite interpolation, f64 phase.
- Per-osc attributes: level, pan, octave, semi, fine, position (0–1), unison (1–8), detune, stereo width. Use an indexed form (e.g. `osc <n> <param> <value>` or attributes osc1_pos, osc2_pos, …) — pick what median supports cleanly and say why.
- Sub osc: sine/triangle/square/saw (square/saw band-limited with PolyBLEP), -1/-2 octave from Osc 1's pitch, level, pan.
- Noise: white (xorshift, no allocation), pink (Paul Kellet filter), brown (leaky integrator), tone tilt, stereo decorrelated option, level, pan.
- Global: ADSR, gain. Everything smoothed in Rust.
- Add a live.* object for every parameter to the patch with stable Long Names (`Osc1 Pos`, `Osc2 Level`, `Sub Shape`, `Noise Color`, …), ranges, units and "Automated and Stored". Lay the device out in sections: Osc 1 | Osc 2 | Osc 3 | Sub + Noise | Amp.

## Constraints
- Every rule under "Real-time rules" in CLAUDE.md: no allocation, locks, file I/O or post() in perform. Prove it with an assert_no_alloc render test.
- schachtel-dsp and schachtel-engines must not depend on median.
- No silent placeholder paths: the engine menu only offers engines that work.

## Tests
- Offline render: C3–C6 chord, 1 s; no NaN/Inf, peak < 0 dBFS.
- Aliasing: saw at MIDI 108, 48 kHz; aliased energy ≥ 60 dB below the fundamental.
- Voice stealing: 20 notes into 16 voices; no discontinuity above threshold (no click).
- Morph: position 0 vs 1 differ; position sweep is continuous between blocks.
- Osc independence: different tables in osc 1/2/3 produce different spectra; muting one removes only its contribution.
- Sub: pitch is exactly 1 or 2 octaves below Osc 1 (FFT peak).
- Noise: pink/brown spectra slope ≈ -3 / -6 dB per octave (±1 dB); output bounded, no DC buildup in brown.
- CPU bench: 16 voices × 3 wavetable oscs, unison 4, + sub + noise at 48 kHz/128 — report the real number against the < 25 % target.

## Process
1. Explore the repo and median.
2. Plan: files, crates, dependency versions, build order. Wait for my approval.
3. Code M0 → build + test + clippy → commit.
4. Code M1 → build + test + clippy → run the dsp-reviewer subagent on the diff → fix → commit.
5. Run the build script and give me the exact steps to load the device in Live.
6. Update "Status & open items" in CLAUDE.md.

Report at the end: what works, real test output, what you skipped and why, and what I should listen and look for in Live (Max Console errors, CPU meter, automation, saving/reloading the set).
```

---

## Follow-up prompts (one per session)

**M2 – Sampler**
```
Read CLAUDE.md. Implement M2, the sampler engine. Add live.drop → buffer~ ---schachtel_src to the device; schachtel~ references that buffer by name via median's buffer API, locks it for each perform block and handles buffer-modified notifications. Features: key/velocity zones, root note, start/end, forward + ping-pong loops with equal-power crossfade, cubic Hermite interpolation, per-zone tune/gain, live.* params for each. Tests (DSP crate, with a Vec as source): loop seam has no discontinuity, root-note pitch equals source pitch within 1 cent. In Live: two device instances must not share the buffer. Plan first, then code, test, dsp-reviewer, commit, build.
```

**M3 – Granular**
```
Read CLAUDE.md. Implement M3, the granular engine: preallocated pool of 128 grains, sample-accurate scheduler, params position, spray, size (5–500 ms), density (1–200/s), pitch, pitch-spread, pan-spread, window (Hann/Tukey/Gauss LUTs). Source: the buffer~ sample or the current wavetable frame (live.tab). Send the active grain count to the message outlet via defer_low at ~30 Hz for a UI display. Tests: pool exhaustion never allocates or panics, density 0 → silence, roughly constant level across density. Plan first, then code, test, dsp-reviewer, commit, build.
```

**M4 – Spectral**
```
Read CLAUDE.md. Implement M4, the spectral engine: STFT (FFT 512–8192, default 2048/hop 512, Hann, correct OLA normalization), phase vocoder with identity phase locking. Features: time-stretch on the buffer~ source, pitch-shift, freeze, blur, bin shift, spectral tilt/filter. FFT size changes are prepared off the audio thread and swapped in. Check the Max docs for how an M4L device reports latency to Live in my Max version and implement it, or document the latency if it isn't possible. Tests: identity null < -90 dB, freeze holds a stable spectrum, +12 st moves the FFT peak by one octave. Plan first, then code, test, dsp-reviewer, commit, build.
```

For M2–M4: the new engine becomes selectable in **every** osc slot (`Osc1 Type` … `Osc3 Type` live.menu). Switching type swaps a preallocated engine instance — no allocation on the audio thread — with a short crossfade to avoid clicks.

**M4c – Stretch engine (PaulXStretch-style)**
```
Read CLAUDE.md, especially "Stretch" under DSP conventions and the "Licensing (PaulXStretch)" section. Clean-room only: work from the algorithm description and the public-domain paulstretch_python; do not open, copy or translate PaulXStretch's GPL source.

Implement the Stretch engine as a selectable type in every osc slot, reading the buffer~ source:
1. Core: window W (2^12–2^18, default 2^16), Hann window, FFT → magnitudes → random phases → IFFT → window → overlap-add, hop W/2. Params: Stretch (1–10000×, log), Window size, Position, Freeze, Loop start/end, Root note.
2. Per-note pitch by resampling the magnitude array before phase randomization.
3. Worker thread (spawned in new, joined in free) renders frames ahead into per-voice rtrb buffers; shared, cached analysis per read position; audio thread only reads + overlap-adds. Underrun → fade to silence and count it; never block the audio thread. Switching a slot to Stretch allocates on the worker thread and swaps in.
4. Then the spectral chain, one stage per commit: Spread, Octave mix, Pitch shift, Frequency shift, Harmonics, Tonal↔Noise, Filter, Spectral compressor, Onset sensitivity.
5. live.* params for each (Long Names like `Osc1 Stretch`, `Osc1 Freeze`, `Osc1 Window`), plus a message-outlet underrun counter shown in the device (defer_low).

Tests: average spectrum of a stretched chord matches the source within tolerance; +12 semitones moves the peak by one octave; Freeze holds level stable; release-build bench with 16 voices at W = 2^16 has zero underruns and report worker CPU; assert_no_alloc on the audio-thread path. In Live: hold a chord for 60 s with Freeze on/off and automate Position — no clicks, no dropouts.

Plan first (including how the worker thread is created and shut down inside a median external), then code, test, dsp-reviewer, commit, build.
```

**M4b – Sync & FM**
```
Read CLAUDE.md. Implement M4b: hard sync of Osc 2 and Osc 3 to Osc 1 (band-limited reset, PolyBLEP-style correction) and phase modulation Osc 2 → Osc 1 (amount 0–1), wavetable engine only; the controls are disabled in the UI when the slot isn't wavetable. Tests: sync at high ratio stays below the aliasing threshold, FM amount 0 equals no FM bit-for-bit. Plan first, then code, test, dsp-reviewer, commit, build.
```

**M5 / M6** — mod matrix + FX, then the device UI (jsui/live.scope~ displays), Live device presets and a frozen release `.amxd`: same pattern, scope from CLAUDE.md.

# Kickoff prompt for Claude Code

Paste this into Claude Code in this repo. Start it in **plan mode** (Shift+Tab twice) so you approve the plan before any code is written; switch to accept-edits once the plan looks right.

---

```
Read CLAUDE.md first; it is the source of truth for stack, layout, real-time rules and the definition of done.

Goal: build "schachtel", a polyphonic Rust synthesizer (CLAP + VST3 + standalone, nih-plug) with four engines: wavetable, granular, spectral and sampler. Work milestone by milestone (M0 → M6 in CLAUDE.md). Do only M0 and M1 in this session, then stop and report.

## M0 – Skeleton
- Cargo workspace with the crates listed in CLAUDE.md (schachtel-dsp, schachtel-engines, schachtel-plugin, schachtel-gui, xtask).
- nih-plug plugin exporting CLAP + VST3 + standalone. 16-voice polyphony, MIDI note on/off, velocity, one sine voice per note with an ADSR so the full path from MIDI to audio works.
- Parameters: master gain (dB, smoothed), engine select (enum: Wavetable/Granular/Spectral/Sampler; only Wavetable active for now), ADSR.
- Define the `Engine` trait from CLAUDE.md and a voice allocator with oldest-note stealing and a 2 ms fade-out.
- GitHub Actions CI: fmt --check, clippy -D warnings, test on Linux.

## M1 – Wavetable engine
- Load a wavetable (WAV, 2048-sample frames, up to 256 frames) on a background thread; hand it to the audio thread via arc-swap. Ship one built-in table generated in code (sine → saw → square morph) so it works without files.
- Build band-limited mipmaps per octave via realfft at load time.
- Params: position (frame morph, 0–1), detune/unison (1–8 voices, spread, stereo width), fine tune, octave. All smoothed.
- Cubic Hermite interpolation, f64 phase accumulator.

## Constraints
- Follow every rule under "Real-time rules" in CLAUDE.md. No allocation, locks, I/O or logging in process(). Prove it with a test build using nih-plug's `assert_process_allocs`.
- DSP crates must not depend on nih-plug.
- No placeholder or TODO code paths that silently output silence; if something isn't implemented, the engine select must not offer it as working.

## Tests to write
- Offline render: play C3–C6 chord for 1 s through the wavetable engine; assert no NaN/Inf and peak < 0 dBFS.
- Aliasing: saw table at MIDI note 108 at 48 kHz; FFT the output and assert aliased energy is at least 60 dB below the fundamental.
- Voice stealing: play 20 notes with 16 voices; assert no discontinuity larger than a threshold at the steal point (no click).
- Morph: position 0 vs 1 renders differ; position sweep is continuous (no step > threshold between blocks).

## Process
1. Explore: check what exists in the repo.
2. Plan: list files, crates, dependencies (with versions) and the order you'll build them. Wait for my approval.
3. Code M0, run build + tests + clippy, commit.
4. Code M1, run build + tests + clippy, run the dsp-reviewer subagent on the diff, fix what it finds, commit.
5. Run `cargo xtask bundle schachtel-plugin --release` and tell me the bundle paths so I can test in my DAW.
6. Update "Status & open items" in CLAUDE.md.

Report at the end: what works, test results (real output), what you skipped and why, and what I should listen for in the DAW.
```

---

## Follow-up prompts (one per session)

**M2 – Sampler**
```
Read CLAUDE.md. Implement M2, the sampler engine: key/velocity zones, root note, start/end, forward + ping-pong loops with an equal-power loop crossfade, cubic Hermite interpolation, per-zone tune/gain. Samples load via symphonia on a background thread and swap in via arc-swap; the old buffer is dropped off the audio thread. Tests: loop seam has no discontinuity, pitch at root note equals source pitch (FFT peak within 1 cent), loading during playback doesn't allocate on the audio thread. Plan first, then code, test, dsp-reviewer, commit, bundle.
```

**M3 – Granular**
```
Read CLAUDE.md. Implement M3, the granular engine: preallocated grain pool (128), sample-accurate scheduler, params position, spray, size (5–500 ms), density (1–200 grains/s), pitch, pitch-spread, pan-spread, window shape from LUTs (Hann/Tukey/Gauss). Source: the loaded sample or the current wavetable frame. Tests: pool exhaustion never allocates or panics, density 0 → silence, output level roughly constant across density (normalize by overlap). Plan first, then code, test, dsp-reviewer, commit, bundle.
```

**M4 – Spectral**
```
Read CLAUDE.md. Implement M4, the spectral engine: STFT (FFT 512–8192, default 2048/hop 512, Hann, correct OLA normalization), phase vocoder with identity phase locking. Features: time-stretch on the sample source, pitch-shift, spectral freeze, blur (magnitude smoothing across frames), bin shift, spectral tilt/filter. Report latency to the host and update it when FFT size changes. Tests: identity null test < -90 dB, freeze holds a stable spectrum, pitch-shift by +12 st moves the FFT peak by one octave. Plan first, then code, test, dsp-reviewer, commit, bundle.
```

**M5 / M6** — mod matrix + FX, then the egui editor and presets: same pattern, scope from CLAUDE.md.

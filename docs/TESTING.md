# Testing & definition of done

The numbered items are the definition of done for audio and plugin work. Commands: `docs/COMMANDS.md`.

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
- Before committing audio code, review the diff against the real-time and performance rules in `CLAUDE.md`.

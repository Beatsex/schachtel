# Vital `.vital` Format Notes (Clean-Room Specification)

> Written in our own words for interoperability only (no copied code).

## Container
- Plain UTF-8 **JSON** text file (`.vital`). No encryption, no compression, no signatures.
- Top-level metadata fields: `preset_name`, `author`, `comments`, `preset_style`, `synth_version`.
- Core sections inside `settings` (JSON object):
  - Numeric parameter map (`String -> f64`) for oscillators 1–3, sampler, filters 1–2, envelopes 1–6, LFOs 1–8, macros 1–4, voicing/portamento, and FX rack.
  - `modulations`: array of modulation route objects (`source`, `destination`, `line_mapping`), paired with `modulation_{1..64}_{amount,bipolar,bypass,power}` in `settings`.
  - `wavetables`: array of 3 wavetable objects, each containing `name` and `groups[] -> components[] -> keyframes[] -> wave_data` (base64-encoded little-endian 16-bit signed PCM, 2048 samples per frame).

## Units & Conversions
- **Filter cutoff (`filter_{1,2}_cutoff`)**: stored in MIDI note numbers (`8.0..136.0`). Converted to Hz via `440 * 2^((midi - 69) / 12)`.
- **Envelope times (`env_{1..3}_{attack,decay,release}`)**: stored as a 4th-root normalized curve `0..1` mapping to `seconds = x^4 * 4.0` (with attack/decay/release clamped to schachtel's `0.001..10.0 s`).
- **Oscillator frame (`osc_{1..3}_wave_frame`)**: `0..256` linear → `0.0..1.0`.
- **Oscillator detune (`osc_{1..3}_unison_detune`)**: `0..10` semitone-range parameter → mapped to schachtel's `0..100` cents (`(detune / 10.0)^2 * 100.0`).
- **Portamento (`portamento_time`)**: negative values mean off (`<= -10.0`); positive range `-10..4` maps exponentially to seconds (`0..2.0 s`).

## Fidelity Summary
| Format | Feasible | Effort | Fidelity | Legal concerns |
|---|---|---|---|---|
| Wavetable `.wav` (`clm` / plain) | Yes | Low | Exact | None |
| Vital `.vital` (JSON) | Yes | Medium | High (3 WT oscs, 2 filters, envs, LFOs, macros, matrix, FX) | Clean-room format translation only; no Vital code copied |

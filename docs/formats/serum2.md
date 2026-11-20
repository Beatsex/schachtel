# Serum 2 preset format (`.SerumPreset`) — our notes

Derived from the bytes of one user-supplied preset file (black-box analysis, no decompiling).
Version seen: `productVersion` 2.0.22, `version` 8.0. Verify against more files before relying on details.
**No third-party preset files go into this repo** — use `tests/fixtures/private/` (git-ignored).

## Container
| Offset | Size | Content |
|---|---|---|
| 0 | 8 | ASCII magic `XferJson` |
| 8 | 1 | `0x00` |
| 9 | 8 | u64 little-endian: length *J* of the JSON header |
| 17 | *J* | UTF-8 JSON header (metadata, below) |
| 17+*J* | 4 | u32 LE: uncompressed payload size |
| 21+*J* | 4 | u32 LE: `2` in the sample (meaning unknown — likely payload/compression kind; check more files) |
| 25+*J* | rest | **zstd** frame (magic `28 B5 2F FD`) → **CBOR** map |

- JSON header keys: `fileType` ("SerumPreset"), `hash`, `presetAuthor`, `presetDescription`, `presetName`, `product` ("Serum2"), `productVersion`, `tags` (list), `url`, `vendor`, `version`.
- `hash` = **MD5 of the compressed zstd bytes** (integrity checksum, not a signature/DRM). Verify it on import; mismatch → warning, still import.
- Not encrypted. Reading needs only zstd + CBOR (Rust: `zstd`, `ciborium`).

## Payload (CBOR map, ~175 top-level keys)
Sections are named modules, numbered by instance. A module whose `plainParams` is the string `"default"` (or a key missing from `plainParams`) means **all/that parameter at Serum's default** → the importer needs a **defaults table**, learned from an init preset the user saves (black-box).

| Keys | What it holds |
|---|---|
| `Oscillator0..2` | Main oscs. `plainParams`: `kParamVolume`, `kParamOctave`, `kParamDetune`, `kParamUnison`, `kParamUnisonRange`, `kParamUnisonStack` (e.g. `kOctave1`), `kParamEnable`, … Sub-objects per engine: `WTOsc<n>`, `SampleOsc<n>`, `MultiSampleOsc<n>`, `GranularOsc<n>`, `SpectralOsc<n>` (only the active one non-default). |
| `WTOsc<n>` | `relativePathToWT` (e.g. `Analog/Basic Mg.wav`), `numFrames` (total samples), `numChannels`, `sampleRate`, `flex` (curve: `xVals`/`yVals`/`curveVals`/`numPoints`), `plainParams`: `kParamTablePos`, `kParamWarp`, `kParamWarpMenu` (e.g. `kPWM`, `kQuantize`, `kDLM`). |
| `Oscillator3` → `NoiseOsc3` | Noise **sample** by path (`relativePathToNoiseSample`), `detuneFactor`. |
| `Oscillator4` → `SubOsc4` | Sub osc: `kParamOctave`, `kParamVolume`, `kParamEnable`. |
| `VoiceFilter0` | `kParamType` (e.g. `N12`), `kParamFreq` (0–1 normalized?), `kParamReso`, `kParamEnable`. |
| `Env0..3` | `kParamAttack`/`Decay`/`Release` (look like seconds), `kParamSustain` (0–1), `kParamCurve1..3`. |
| `LFO0..9` | 10 LFOs. `curveData` (`xVals`, `yVals`, `curveVals`, `numPoints`, `loopbackPointNum`), `pathData`, `plainParams`: `kParamMode` (`Free`/`Envelope`/…), `kParamRate`, `kParamBeatSync`, `kParamDotted`, `kParamTriplets`, `kParamRate10x`, `kParamType` (`Lorenz`, `Rossler` = chaos). `LFOPointModBus*` = per-point modulation. |
| `Macro0..7` | `name`, `kParamValue` (0–100). |
| `ModSlot0..63` | 64 routes. `source`: `[id, ?]` (**numeric source IDs — need a table**), `destModuleTypeString` (`FXReverb`, `Env`, `VoiceFilter`, …), `destModuleID`, `destModuleParamName` (`kParamWet`, `kParamFreq`, …), `plainParams`: `kParamAmount` (0–100), optional `kParamOut`. Destinations are by **name** → easy to map. |
| `FXRack0..2` | Up to 3 racks; `FX` list of `{type: int, FX<Name>: {plainParams…}, kUIParamMixOrGain…}` — seen: `FXHyperD` (9), `FXDistortion` (0), `FXChorus` (3), `FXComp` (5), plus `FXReverb`, `FXDelay`, `FXFilter` via mod slots. |
| `Global0` | `kParamMasterVolume`, `kParamPortamentoTime`, `kParamLimitSameNotePolyphony`, `kParamS1Compatibility`. |
| `Arp*`, `ArpClip0..11`, `MidiClip*`, `ClipPlayer*` | Arpeggiator and clip sequencer. |
| `mpeEnabled`, `mpePitchBendRange`, `mpeConfig`, `scalars` (`note`/`velo` curves) | MPE + velocity/key scaling. |
| `SerumGUI`, `RoutingSlot*`, `PitchQuantizer*`, `RetriggerState*`, `VoicePanel*` | UI state, routing, misc. |

## Important consequences
1. **Wavetables are not embedded** — they're referenced by a path relative to the user's **Serum 2 wavetable folder** (factory or user tables). The importer needs a user setting "Serum tables folder" and loads the WAV from there (our I1 WAV reader). Missing file → default table + report entry. Never bundle these tables.
2. **Defaults table** needed (from a user-saved init preset) because defaults are omitted.
3. **Units** of `plainParams` look like Serum's display units (e.g. table position as frame index, macro/mod amounts 0–100, times in seconds?) — confirm each with differential presets.
4. **Mod source IDs** (`source[0]`) need a table: user saves presets routing each source (Env 1–4, LFO 1–10, macros 1–8, velocity, note, …) to one fixed destination; diff → ID table. In the sample, 25–28 drove FX wets/env release (likely macros 1–4) — unconfirmed.
5. Serum 2 has **10 LFOs, 4 envelopes, 8 macros, 64 mod slots** — schachtel has 4 LFOs (so LFO 5–10 drop or fold), 4 envs, 8 macros, 64 slots.

## Open questions for more samples
- Meaning of the second u32 (`2`).
- Serum 1 presets loaded in Serum 2 (`kParamS1Compatibility`) — same container?
- Sample/granular/spectral/multisample osc sections, and whether user-imported samples are ever embedded.
- All `kParamWarpMenu` values, filter `kParamType` codes, FX `type` integers.

## Probe (how this was found)
Read u64 JSON length at offset 9 → parse header → skip two u32 → zstd-decompress → CBOR-decode → print the key tree. Re-implement in Rust in `schachtel-import`; keep the probe out of the repo's test fixtures.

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
| `SerumGUI`, `RoutingSlot*`, `RetriggerState*`, `VoicePanel*` | UI state, routing, misc. |
| `PitchQuantizer0` | `plainParams` (all default in the one preset seen, so whether it is switched on is not visible), `scale`: 12 integers for the semitones from the root, `scaleName` (e.g. `Major`). In the Major preset the value `2` sits on the five notes outside the scale (1, 3, 6, 8, 10) and `0` on the others; the meaning of `1` is unseen. Global module, not per osc. |

## Confirmed on 13 files (Serum 2.0.22, one sound designer's bank)
- **Container:** identical on all 13. Second u32 is always `2`. MD5 `hash` matched on all 13. The u32 size always equals the decompressed length → use both as integrity checks.
- **Embedded wavetables:** user tables are **embedded** as `WTOsc<n>.embeddedWTData` = CBOR array of **float32 samples**, frames of **2048** (seen: 2048 = 1 frame, 10240 = 5, 524288 = 256), plus `tableDisplayName`, `interpolateAfterLoad`, and the original `relativePathToWT` (e.g. `User/...`). Presets with embedded tables carry the tag `Embedded-Data` and are 2–6 MB decompressed. **Factory tables** (`S2 Tables/…`, `Analog/…`, `Spectral/…`) are referenced by path only.
- **Samples:** `SampleOsc<n>.samplePathRelative` (e.g. `Factory/Plucked/Harp Higher.flac`) → by path only; **FLAC** appears → the sample loader must read FLAC (symphonia does). Sample params seen: `kParamStart`, `kParamEnd`, `kParamLoopStart`, `kParamLoopEnd`, `kParamLoopCrossfade`, `kParamLoopMode` (`kTailed`), `kParamLinkLoopLength`, `kParamPosition`, `baseNote`.
- **Engines used:** `WTOsc` (24 slots), `SampleOsc` (2), `SpectralOsc` (2), selected via `kParamType` (`kOsc_Sample`, `kOsc_Spectral`; wavetable is the default).
- **Mod source IDs** (`source[0]`), read from presets saved with one matrix row per source:
  | ID | Source |
  |---|---|
  | 1 | Mod Wheel |
  | 2–5 | Env 1–4 |
  | 6–15 | LFO 1–10 (ID = 5 + n) |
  | 16, 17 | Velocity, Note# |
  | 18, 19 | Aftertouch, Poly Aftertouch |
  | 20 | Noise OSC (not imported) |
  | 21, 22, 59 | NoteOn Rand 1, Rand 2, Rand (discrete) |
  | 23, 24 | NoteOn Alt 1, 2 (not imported) |
  | 25–32 | Macro 1–8 (inferred from macro names, not from the test preset) |
  | 33 | Pitch Bend |
  | 34–36 | MPE X (not imported), Y, Z |
  | 37, 38 | Release Velocity, Fixed (38 not imported) |
  | 49–54 | OSC A–C, Sub, Filter 1–2 as sources (not imported) |
  | 55–58 | Active Voices, Voice Mod 1–2, Voice Index (not imported) |
  `source[1]` is usually 0; one route had `[9, 25]` → likely the **aux source** (Macro 1 scaling LFO 4).
- **Warp menu values seen** (`kParamWarpMenu`, second slot `kParamWarpMenu2`): `kSync`, `kBendPos`, `kBendNeg`, `kBendPosNeg`, `kPWM`, `kQuantize`, `kRemap_2`, `kFM_SUB`, `kRM_SUB`, `kAM_NOISE`, `kPD_OSC`, `kDistHardClip`, `kDistDiode2`, `kDistTube`, `kSmear`, `kAddharmonics`, `kASYMPos`, `kDLM`, `kSpectralShift` (spectral osc).
- **Filter types seen** (`VoiceFilter`/`FXFilter` `kParamType`): `N12`, `H12`, `B24`, `MgL6`, `MgL12` (ladder-style), `CombN`.
- **FX `type` integers:** 0 Distortion, 1 Flanger, 2 Phaser, 3 Chorus, 4 Delay, 5 Comp, 6 Reverb, 7 EQ, 8 Filter, 9 HyperD, 11 Convolve (`FXConv`: `kParamDecay`, `kParamTone`, `kParamWet`, `relativePathToIR` e.g. `Factory/Cab/…flac`, `sampleRate`, `numFrames`; not imported), 12 Utility (`FXUtils`: `kParamLFMono`, `kParamLFXover`), 13 two-way splitter (`FXSplit`: `kParamFreq`, `kParamModuleCount1/2`), 14 three-way splitter (`FXSplit3`: `kParamFreq`, `kParamFreq2`, `kParamModuleCount1–3`; the modules follow in the same list; imported as the Splitter: counts = modules per band rack, those modules follow in the same list and get lane A/B/C, APPROX).
- **FX entry layout (user-saved presets, Dec 2026):** `{type, FX<Name>: {plainParams: {…}}, kUIParamMixOrGain?}` (`kUIParamMixOrGain` is 0.0 on 47 of 47 modules whatever their `kParamWet` (percent) is: a display switch, not the mix) the parameters sit under `FX<Name>.plainParams`, not on the entry. Only values that differ from the default are stored, so an absent key means the default. `kParamEnable: 0.0` inside `FX<Name>.plainParams` marks a switched-off module. A rack is `{FX: [...], displayName, plainParams: "default"}`; `FXRack1/2` can hold a full list.
- **Mapped since the 1005-preset gap list:** mod destinations `Oscillator` 3/4 (noise/sub volume, pan), `Oscillator` fine (Serum 200 ct span, APPROX), `Env` 0-3 attack/decay/release, `LFO` rate, `FXConv` wet; warps `kFM_NOISE`, `kAM_SUB`, `kRM_NOISE`; multiband `kParamGain0..2` and makeup; EQ bands `kParamFreq/Gain/Type/Reso1-2` (type numbers and Reso-to-Q APPROX); `FXConv` on/mix (not its impulse response).
- **From value statistics of 1010 presets:** `NoiseOsc3.detuneFactor` 0.475822 is the default (1004 presets). `FXReverb.kParamDelay` = predelay in ms (0-250). Type 10 = `FXBode` (frequency shifter; Shift as percent of `kParamRange`, APPROX), 12 = `FXUtils` (width %, balance, HPF/LPF Hz, mono bass, polarity), 15 = `FXSplitMS` (not imported). `FXDelay.kParamTimeL/R` = seconds, used when `kParamBeatSync` is 0 (absent = synced). `FXDistortion.kParamPrePost` 1 = Pre (2 = Post, assumed); `kParamFreq` 0..1, exponential 8 Hz..22.05 kHz (one point measured: 0.6083 = 1000 Hz). `FXDelay.kParamOffsetL/R` multiply each side; `kParamFreq` = band-pass Hz. Delay `BW`: unit unknown.
- **FXComp:** `kParamMultiband: 1.0` = Multiband; **absent = Single**. Seen: `kParamAttack`, `kParamRelease` (ms), `kParamRatio` (plain, e.g. 3.0), `kParamMakeup` (dB), `kParamThresh` (0.47–0.64: 0 % = 0 dB … 100 % = −120 dB per the manual; curve between not given, imported as `-120·x^3.32`, which puts 50 % at about −12 dB, APPROX), `kParamRatioBelow`, `kParamGain0/2`, `kParamRatio0`, `kParamXoverLow/Hi`, `kParamThreshUD2`, `kParamCompensatedWetDry`, `kParamLevelOut` (0–1, unit unknown). How **Limit** is stored is still unseen.
- **Bus sends:** `RoutingSlot<n>.plainParams.kParamFXBus1Level` (percent, seen: 68.42); Bus 2 is assumed to be `kParamFXBus2Level`. Slot order follows the `Oscillator<n>` keys: 0 Osc A, 1 Osc B, 2 Osc C, 3 Noise, 4 Sub (slots 5/6 presumably Filter 1/2, unseen). Bus level and output keys unseen (no preset had a non-default one). Distortion `kParamMode`: `kSoftClip`, `kHardClip`, `kDiode1`, `kDownsample`, `kZeroSquare`. Reverb `kParamType`: `kHall`.
- **Other enums:** `kParamDetuneMode` `kDetuneRandom` (maps to `oscN_uni_mode` Random; other names unseen, Curve), `kParamPhaseMemory` `kPerVoice`, `kParamRoutingDest` `kRoutingDestFilter` / `kRoutingDestMaster`, `kParamShape` `kRoundRect`, `kParamUnisonStack` `kOctave1`.
- **Mod destinations seen** (named, easy to map): osc volume/detune/fine/coarse pitch/scan rate, WT table pos/warp/initial phase, spectral osc warp 1/2, noise color, voice filter freq/wet, env attack/sustain/release, LFO rate, LFO point values (`LFOPointModBus`), FX wet/drive/freq/feedback/threshold/makeup/EQ bands/width, global voice amp and master tuning.

## Important consequences
1. **Embedded tables import directly** (float arrays → our 2048-frame tables, saved as WAV in the Imported folder). **Factory tables and samples are referenced by path** relative to the user's Serum 2 folders → the importer needs a "Serum folder" setting and loads WAV/FLAC from there. Missing file → default table + report entry. Never bundle Serum's factory content.
2. **Defaults table** needed (from a user-saved init preset) because defaults are omitted.
3. **Units** of `plainParams` look like Serum's display units (e.g. table position as frame index, macro/mod amounts 0–100, times in seconds?) — confirm each with differential presets.
4. **Mod source IDs** (`source[0]`) need a table: user saves presets routing each source (Env 1–4, LFO 1–10, macros 1–8, velocity, note, …) to one fixed destination; diff → ID table. In the sample, 25–28 drove FX wets/env release (likely macros 1–4) — unconfirmed.
5. Serum 2 has **10 LFOs, 4 envelopes, 8 macros, 64 mod slots** — schachtel has 4 LFOs (so LFO 5–10 drop or fold), 4 envs, 8 macros, 64 slots.

## Open questions for more samples
- Meaning of the second u32 (always `2` so far).
- Mod source IDs 0, 5, 16–24 and the role of `source[1]`.
- Exact behaviour of `kDLM`, `kSmear`, `kASYMPos`, `kZeroSquare` (listen + differential presets).
- Serum 1 presets loaded in Serum 2 (`kParamS1Compatibility`) — same container?
- Sample/granular/spectral/multisample osc sections, and whether user-imported samples are ever embedded.
- All `kParamWarpMenu` values, filter `kParamType` codes, FX `type` integers.

## Probe (how this was found)
Read u64 JSON length at offset 9 → parse header → skip two u32 → zstd-decompress → CBOR-decode → print the key tree. Re-implement in Rust in `schachtel-import`; keep the probe out of the repo's test fixtures.

## Granular, sample and noise sections (seen in a user-saved preset, #93)

- `Oscillator<n>.GranularOsc<n>`: `plainParams` holds only non-default values (a default section is the text `"default"`): `kParamDensity` (+ `kParamDensityMode: kDensityBPM`), `kParamGrainLength` (+ `kParamLengthMode: kLengthBPM`), `kParamRandomPan` (percent), `kParamRandomPitch`, `kParamWindowSkew` (percent, bipolar). Also `baseNote`, `gain`, `edgeFadeMs`, `numChannels`, `numFrames`, `sampleRate`, `samplePath` and `embedded_audio` (`data`: one float array per channel, `sampleRate`, `table_name`).
- `Oscillator<n>.plainParams`: `kParamSlicingEnabled` (`Auto`), `kParamAutoSliceThreshold`, `kParamLoopMode` (`kTailed`), `kParamScanRate`; `Oscillator<n>.sliceMarkers`: positions 0..1.
- `Oscillator3.NoiseOsc3`: `relativePathToNoiseSample` (e.g. `Organics/AC hum1.wav`), `detuneFactor`, `numFrames`, `sampleRate`.
- Mod destinations (`destModuleTypeString: GranularOsc`): `kParamRandomDir`, `kParamRandomOffset`, `kParamRandomPan`, `kParamRandomGrainLength`, `kParamRandomGain`, `kParamRandomPitch`, `kParamDensity`.
- `Oscillator<n>.SampleOsc<n>` (sample osc, seen in a second user-saved preset): `embedded_audio` as above (mono: one array), `numChannels`, `numFrames`, `sampleRate`, `samplePath`; the osc's `plainParams` held `kParamLoopMode: kTailed`, `kParamScanRate` (200.0, unit unknown), `kParamUnison`, `kParamDetune`. Loop start and end were not stored (defaults). How Tailed sounds is not in the bytes.

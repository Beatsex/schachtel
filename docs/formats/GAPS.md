# Feature gaps vs. importable synths

Every feature found in an importable format (Serum 2, Serum 1, Vital, Phase Plant) is in exactly one state:
**HAVE** (exists in schachtel) · **PLANNED** (gap, has a milestone) · **APPROX** (mapped to the nearest schachtel feature on purpose) · **OUT** (deliberately out of scope, with a reason — only the user decides OUT).

The importer's "dropped" and "approximated" report entries link to a row here. Batch imports also write
`gap-stats.json` (how many imported presets use each missing feature) — that count sets the priority of PLANNED rows.

Status of each row is taken from real files (see `docs/formats/<format>.md`); rows marked *(unverified)* still need a sample file.

## From Serum 2 (`docs/formats/serum2.md`, 13 samples)
Additional rows from the 13-file analysis:
| Feature in source | schachtel | Milestone / note |
|---|---|---|
| **Warp modes beyond ours:** phase distortion from another osc or from noise (`kPD_OSC`, `kPD_OSC2`, `kPD_NOISE`; used in all owner presets seen with a missing warp, so first in the follow-up), `kDistAsym` (distortion warp, exact curve unseen), `kSmear`, `kAddharmonics`, `kDLM` | **PLANNED:** follow-up ticket to #92 (new parameters, the Warp Ext list cannot grow). **HAVE:** `kFM_SUB`, `kRM_SUB`, `kAM_NOISE`, `kDistHardClip`, `kDistDiode2`, `kDistTube`, `kDistSinFold`, `kASYMPos` import as `oscN_warpM_ext` | #92 |
| Spectral osc warps (`kSpectralShift`, warp 1/2), spectral unison, spectral mod targets | **HAVE (#94):** two warp slots per osc (`osc*_sp_warp1/2_mode` Off/Shift/Stretch/Smear/Comb + amount), spectral unison (`osc*_sp_uni_on/span/w1/w2`), mod targets for both warp amounts and the spectral filter cut/mix. Import: `SpectralOsc` embedded audio, root note and `kParamTransients` are mapped (audio written as WAV into the export folder). **Open, no key names guessed:** oscillator-level `kParamScanRate`, `kParamLoopMode/Start/End/Crossfade`, `kParamStart`, `kParamRandomStart` (scale unknown, reported Dropped), `SpectralOsc.flex`, and any Serum warp/cut/mix/unison keys inside `SpectralOsc` (none seen in the samples); `kSpectralShift` has no mapping yet | M4 / Wave 4 |
| Filter types `MgL6` / `MgL12` (ladder-style 6/12 dB), `CombN`, `H12`, `B24`, `N12` | HAVE (ladder, comb, SVF types; 6/12/18/24 dB via `flt*_slope`, Dec 2026) | M5b |
| Serum 2 filter types beyond ours: MG Ladder (clean), **Acid Ladder** (diode), EQ filters (Low/Band/High EQ 6/12), Multi/dual SVF | **HAVE (Wave 1C):** 23 extended filter models (`flt*_ext_type`: `Morph LBH/LPH/LNH/BPN`, `WSP`, `DJ Filter`, `Diffuser`, `MG Clean`, `EMS Ladder`, `MG Dirty`, `Dual Comb`, `Ring Mod`, `Sampled`, `Sampled -`, `French LP`, `German LP`, `Add Bass`, `Band Reject`, `Dist Comb`, `Scream`, `Flanger +/-`, `Allpass`), Clean headroom mode, Filter output level trim, per-source `F1↔F2` blend, and `Filter Env Untie` alongside Moog/Acid/Shelving/Dual SVF. | M5b / Wave 1C |
| **Filter as an FX module** (`FXFilter`, type 8) | **HAVE:** "Filter" FX module (#63, every voice-filter type, cutoff/res/drive/keytrack/mix; importer maps type, cutoff, resonance, drive, mix; slopes other than native → APPROX) | M5d |
| Distortion modes `kDownsample`, `kZeroSquare` (+ Diode 2, Lin Fold, Asym, Rectify, Overdrive, pre/post filter, DC bias) | **HAVE** (#64): `fx_dist_shape` adds the shapes, `fx_dist_flt*` the morph filter, `fx_dist_bias` the bias; Downsample → Crush APPROX. Filter/bias import keys still unknown | M5d |
| Osc `kParamScanRate` (sample/table scan speed, modulatable) | **HAVE:** `oscN_scan` (table passes per second) and the `Osc N Scan` target; the mod destination `kParamScanRate` imports as that target. The plain parameter's range is unseen, so its base value is not imported yet | #92 |
| Unison `kDetuneRandom`, phase memory per voice, initial phase as mod target | **HAVE:** detune distribution modes (`oscN_uni_mode`; `kDetuneRandom` imports as Random), per-lane drift (`oscN_uni_drift`), phase memory (`oscN_phase_mem`; `kPerVoice` imports as on, approximated because ours is shared by all voices of the osc), initial-phase target (`Osc N Init Phase`). **OPEN:** the initial-phase destination's file name has not been seen, so it is not imported | #92 |
| Sampler: loop crossfade, reverse loop, tailed loop mode, linked loop length, FLAC files | HAVE (crossfade, Reverse via `osc*_loop_ext`, linked loop-start modulation via `osc*_loop_link`, sample end `osc*_end`, FLAC 16/24-bit via symphonia, tested) / Relative Loop and Exit Loop on Release (ours, from the switch names) / tailed loop mode (second half looped, APPROX) | M2 / Wave 3 |
| Embedded user wavetables (up to 256 × 2048 float) | HAVE (decode → WAV in Imported folder) | I3 |
| Per-osc output routing filter/master (`kParamRoutingDest`) | HAVE (F1 / F2 / both / direct) | M5b |
| Global mod targets: voice amp, master tuning | HAVE (as matrix targets) | M5a |

Rows from the first sample:
| Feature in source | schachtel | Milestone / note |
|---|---|---|
| 10 LFOs incl. Lorenz/Rössler chaos | **HAVE (Wave 1A):** 10 LFOs (`lfo1`–`lfo10`, `Lfo9`/`Lfo10` importer mapping), Rössler 2D chaos (`ext_shape`), 2D XY Path LFO (`Lfo{1..10}Y` sources), Phase Dir (`Forward`/`Reverse`/`PingPong`), `Mono` & `Anchor`. Details: `serum-lfos-fx.md` | M5a / Wave 1A |
| 4 envelopes | **HAVE (Wave 1B):** 6 full DAHDSR slots (Delay, Hold, Attack/Decay/Release curves, Tempo Sync, per-Env Legato) | M5a / Wave 1B |
| 8 macros, 64 mod slots | HAVE | M5a |
| Wavetable osc: table pos, warp menu (PWM, Quantize, …), unison + stack | HAVE (warp list grows to cover every Serum/Vital warp name found) | M5c |
| Warp modes we don't have yet (e.g. `kDLM` — meaning unknown) | PLANNED once identified | M5c |
| Sample / multisample / granular / spectral osc | HAVE (sampler with zones, granular, spectral) | M2–M4 |
| **Noise osc plays a sample** (e.g. `AC hum1.wav`), with detune; Geiger color | **HAVE:** `noise_smp` sample mode (stereo, loop or one shot, `noise_smp_pitch`/`_fine`, keytrack `noise_smp_kt`, `noise_smp_start`/`_rand`, `NoisePitch` mod target; file in `blobs.noise_sample`). `relativePathToNoiseSample` imports as the sample name (noise Smp on; the file is relative to Serum's folders, so drop it on the Noise sample box) and our noise sample is embedded in the preset. **OPEN:** `detuneFactor` (0.4758 in a preset with an untouched pitch; unit unknown, needs a diff preset), Geiger color | Wave 3 |
| Sub osc (shape incl. rounded rect/pulse, octave -4..+4, coarse, phase + contiguous, level, pan) | HAVE (importer maps octave/level/on; shape, coarse, phase need diff presets) | M1 / sub-osc parity |
| Voice filter types (e.g. `N12`) | HAVE / APPROX per type; every type code found gets a row | M5b |
| **3 FX racks** (main + 2) | **HAVE:** 2 FX buses (`bus{1,2}_*`), each a full 10-slot rack with its own order, sends from Osc 1–3 / Sub / Noise (pre-filter) and a return level. Importer (#95): `FXRack1/2` FX lists, order and per-FX parameters map onto the buses; the Osc sends come from `RoutingSlot<n>.kParamFXBus<b>Level` (Bus 1 seen, Bus 2 assumed). Open: bus return level and output routing, filter and bias keys. Splitters (types 13/14) import as Low/High and Low/Mid/High; M/S and L/R splitter types are unseen | M5f |
| FX `HyperD` (hyper/dimension widener) | **PLANNED:** "Hyper/Dimension" module | M5f |
| Other FX types (distortion, chorus, comp, reverb, delay, filter, …) | HAVE / APPROX per type | M5d |
| FX `FXComp` Single mode + Limit | **HAVE:** "Compressor" module (`fx_comp_*`, Compress / Limit, true-peak limiter with 1.5 ms lookahead reported as latency, #62). Importer (#95): `kParamMultiband` 1.0 = OTT multiband, **absent = Single** (Serum stores only non-defaults) maps to Compressor with attack/release (ms), ratio and makeup. Open: how Limit is stored (the importer guesses a ratio of "Limit" or ≥100), the exact `kParamThresh` curve (imported as -120·x^3.32, APPROX) | M5f |
| **Per-point LFO modulation** (`LFOPointModBus`) | **PLANNED:** mod-matrix targets on LFO shape points | M5f |
| **Pitch quantizer** | **HAVE:** `oscN_pq_scale` / `oscN_pq_amt` snap pitch modulation to one of 11 scales. **OPEN (import):** Serum 2 keeps one global `PitchQuantizer0` (`scale` = 12 per-semitone values, `scaleName`); whether it is active and which oscs use it is not visible in the preset seen, so it is not imported yet. Needs a preset with the quantizer switched on and a per-osc choice, and our custom-scale mask | #92 |
| Global note / velocity response curves (`scalars`) | **HAVE (Wave 1B):** drawable global Keytrack/Note and Velocity curves (`vel_curve`, `note_curve`), plus independent Mod Matrix Rise/Fall slew & Aux Curves | M5f / Wave 1B |
| Arp + **12 arp clips / MIDI clips** (clip player) | **PLANNED:** clip slots (12) for arp patterns and sequences, switchable by note/automation | M5f |
| MPE (enabled, bend range) | HAVE | M1c |
| Portamento, same-note polyphony limit | HAVE / PLANNED (same-note limit) | M5c |

## From Vital *(unverified — needs a `.vital` sample)*
Expected rows to check: 8 LFOs, 6 envelopes, random LFOs, per-osc spectral morph types, wavetable warp types, sample osc, filter models, FX list, macro count, text-to-wavetable / resynthesis (wavetables arrive as data, so the editor features themselves are not needed for import).

## From Phase Plant *(unverified — needs a `.phaseplant` sample)*
Modular: unlimited generators, modulators and lanes. Expected policy: generators beyond 3 oscs → APPROX (merge or drop with report); modulators beyond schachtel's slot counts → dropped with report; snapins → map to FX modules where one exists, else PLANNED rows by usage count.

## OUT (deliberately not supported)
_None yet — only the user moves rows here._

## Spectral oscillator vs. Serum 2 user guide (#94 cross-check, own notes)
Checked against the public Serum 2 user guide chapter "Using Spectral Synthesis" (no text or images copied).
| Serum 2 control | schachtel | Note |
|---|---|---|
| Scan range ±200/400/800 %, Reverse, Key Track, Lock to tempo, Sample length to BPM | HAVE (`sp_scan_range/rev/kt/mode/div`) | ranges as in the guide |
| Phase Lock, Transients | HAVE (`sp_phase`, `sp_transients`) | |
| Spectral filter Cut / Mix, curve editor, wavetable as filter | PARTIAL: Cut/Mix, mode and sharpness exist (`sp_flt_*`); no free-draw mask editor, no wavetable-as-filter | open |
| Freq Lo / Hi with Smooth and Post Warp | PARTIAL: `sp_lo_cut`, `sp_hi_cut`; Smooth/Post-Warp options open | open |
| Warp slot 1/2 using the general warp-mode list | PARTIAL: our slots offer Shift, Stretch, Smear, Comb; the other Serum warp modes are not spectral-capable | by design |
| Unison modes Linear/Super/Exp/Inv/Random, Detune, Blend, Width, Range, Span, Warp 1/2 spread | HAVE (shared `osc*_uni_*` + `sp_uni_span/w1/w2`) | Stack preset not applied to spectral lanes |
| Unison START (random start offset) | OPEN | Span covers the fixed offset |
| Manual mode with X|Y dot, Y-axis targets (Level, Warp 1/2, Cut, Mix, Lo, Hi) | OPEN as XY pad; all targets exist as mod-matrix targets except Freq Lo/Hi | open |
| Loop modes, loop start/end, crossfade, slicing | HAVE (`sp_loop`); crossfade/slicing handled by the sample map | check |

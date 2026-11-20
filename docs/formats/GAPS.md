# Feature gaps vs. importable synths

Every feature found in an importable format (Serum 2, Serum 1, Vital, Phase Plant) is in exactly one state:
**HAVE** (exists in schachtel) · **PLANNED** (gap, has a milestone) · **APPROX** (mapped to the nearest schachtel feature on purpose) · **OUT** (deliberately out of scope, with a reason — only the user decides OUT).

The importer's "dropped" and "approximated" report entries link to a row here. Batch imports also write
`gap-stats.json` (how many imported presets use each missing feature) — that count sets the priority of PLANNED rows.

Status of each row is taken from real files (see `docs/formats/<format>.md`); rows marked *(unverified)* still need a sample file.

## From Serum 2 (`docs/formats/serum2.md`, 1 sample so far)
| Feature in source | schachtel | Milestone / note |
|---|---|---|
| 10 LFOs incl. Lorenz/Rössler chaos | **HAVE after change:** 10 LFO slots (UI shows 4, "+" adds more) | M5a |
| 4 envelopes | HAVE (6 slots) | M5a |
| 8 macros, 64 mod slots | HAVE | M5a |
| Wavetable osc: table pos, warp menu (PWM, Quantize, …), unison + stack | HAVE (warp list grows to cover every Serum/Vital warp name found) | M5c |
| Warp modes we don't have yet (e.g. `kDLM` — meaning unknown) | PLANNED once identified | M5c |
| Sample / multisample / granular / spectral osc | HAVE (sampler with zones, granular, spectral) | M2–M4 |
| **Noise osc plays a sample** (e.g. `AC hum1.wav`), with detune | **PLANNED:** noise source gets a "sample" mode (looped WAV, pitch/detune, keytrack on/off) next to white/pink/brown | M5f |
| Sub osc (octave, level) | HAVE | M1 |
| Voice filter types (e.g. `N12`) | HAVE / APPROX per type; every type code found gets a row | M5b |
| **3 FX racks** (main + 2) | **PLANNED:** 2 extra FX buses with per-osc sends, in addition to the main rack and its splitter | M5f |
| FX `HyperD` (hyper/dimension widener) | **PLANNED:** "Hyper/Dimension" module | M5f |
| Other FX types (distortion, chorus, comp, reverb, delay, filter, …) | HAVE / APPROX per type | M5d |
| **Per-point LFO modulation** (`LFOPointModBus`) | **PLANNED:** mod-matrix targets on LFO shape points | M5f |
| **Pitch quantizer** | **PLANNED:** scale/key quantize of pitch modulation (per osc) | M5f |
| Global note / velocity response curves (`scalars`) | **PLANNED:** drawable keytrack + velocity curves | M5f |
| Arp + **12 arp clips / MIDI clips** (clip player) | **PLANNED:** clip slots (12) for arp patterns and sequences, switchable by note/automation | M5f |
| MPE (enabled, bend range) | HAVE | M1c |
| Portamento, same-note polyphony limit | HAVE / PLANNED (same-note limit) | M5c |

## From Vital *(unverified — needs a `.vital` sample)*
Expected rows to check: 8 LFOs, 6 envelopes, random LFOs, per-osc spectral morph types, wavetable warp types, sample osc, filter models, FX list, macro count, text-to-wavetable / resynthesis (wavetables arrive as data, so the editor features themselves are not needed for import).

## From Phase Plant *(unverified — needs a `.phaseplant` sample)*
Modular: unlimited generators, modulators and lanes. Expected policy: generators beyond 3 oscs → APPROX (merge or drop with report); modulators beyond schachtel's slot counts → dropped with report; snapins → map to FX modules where one exists, else PLANNED rows by usage count.

## OUT (deliberately not supported)
_None yet — only the user moves rows here._

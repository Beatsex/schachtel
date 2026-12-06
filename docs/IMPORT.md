# Preset import (Vital, Serum, Phase Plant)

The legal rules below are summarized in CLAUDE.md and are non-negotiable.

Users can open presets from other synths and get the closest schachtel patch plus a report of what was mapped, approximated or dropped. Import is a **translation**, never a promise of identical sound: architectures differ.

## Crate & flow
- New crate **`crates/schachtel-import`** (pure Rust, no Max deps, builds/tests on Linux). `fn import(bytes, file_name) -> Result<(Patch, ImportReport), ImportError>`.
- Runs **off the audio thread** (worker thread or main thread via `defer_low`), triggered by `import <path>` on `schachtel~` or a file dropped on the editor/`live.drop`.
- Plugin: the editor drop goes through `crates/schachtel-plugin/src/import_bridge.rs` and applies the `Patch` as host parameter changes, so automation and undo stay consistent.
- Live edition: the resulting `Patch` is applied **through the `live.*` parameters** (the external outputs `param <long name> <value>` lists; the device sets them) plus `pattr` blobs for non-numeric state, so automation, undo and Live presets stay consistent. Apply as one batch.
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

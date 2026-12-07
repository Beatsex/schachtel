# Project
**schachtel** is a polyphonic, MPE-playable software synthesizer written in Rust. Each of its 16 voices has **3 oscillators + 1 sub osc + 1 noise**, cross-modulated by **FM / PM / AM** and **spectral modulation**. Every oscillator runs one of five engines: **wavetable**, **granular**, **spectral** (FFT resynthesis), **stretch** (PaulStretch-style extreme time-stretch) or **sampler**. CPU is kept as low as possible.

One shared core (`schachtel-core`), three front ends, built in this order:
1. **Plugin (main product):** CLAP (nih-plug), VST3 + AUv2 (clap-wrapper), for every DAW.
2. **Standalone app** (macOS, Windows, Linux), same build as the plugin.
3. **Live edition (later, L-track):** Max for Live device on the same core. Max-specific mechanisms (`live.*`, `buffer~`, `defer_low`, `plugsync~`, `perform64`) only apply there; see `docs/LIVE_EDITION.md`.

Same sound, same presets (`.schachtel` JSON), same editor UI everywhere. Version 0.2.0 is the public beta; 1.0 plan: spec issue #29, wayfinder map #14, scope ticket #20.

# Where to read more
Read the doc that matches the task before working on it.

| Topic | File |
|---|---|
| Stack, targets, repo layout, host differences, voice architecture, FM/PM/AM, spectral modulation, DSP conventions per engine | `docs/ARCHITECTURE.md` |
| Target feature set (LFOs, envelopes, mod matrix, warps, unison, filters, FX rack, arp/seq) | `docs/SOUND_DESIGN.md` |
| MPE parser, zones, per-note dimensions | `docs/MPE.md` |
| CPU budgets and performance rules in full | `docs/PERFORMANCE.md` |
| Preset import (Vital, Serum 2, Phase Plant): flow, formats, legal rules, gaps | `docs/IMPORT.md`, `docs/formats/` (incl. `GAPS.md`) |
| Definition of done and the required tests per area | `docs/TESTING.md` |
| All commands (packaging, release, notices, freeze, editor checks) | `docs/COMMANDS.md` |
| Open items per milestone + milestone log with numbers | `docs/STATUS.md` |
| UI/UX plan, editor design language | `docs/UI_UX.md`, `DESIGN.md` |
| Generated parameter reference | `docs/PARAMETERS.md` |
| Live edition (M4L) spec | `docs/LIVE_EDITION.md` |
| Versioning, compatibility freeze, DCO | `docs/VERSIONING.md`, `CONTRIBUTING.md` |
| Third-party licenses | `docs/LICENSES.md` |
| Build from source, troubleshooting | `BUILDING.md`, `docs/TROUBLESHOOTING.md` |
| Innovation backlog | `docs/INNOVATIONS.md` |
| Milestone prompts (history + templates) | `PROMPT.md` |
| General coding behavior | @docs/CODING_GUIDELINES.md |

# Hard rules
## Architecture
- **`schachtel-core` owns everything audible and every parameter.** Front ends (`schachtel-plugin`, later `schachtel-max`) are thin adapters that translate host events into core calls. A feature implemented in a front end instead of the core is a bug.
- `schachtel-dsp`, `schachtel-engines`, `schachtel-core` contain **no** Max or plugin-framework types; they build and test on Linux.
- **One parameter registry** (`schachtel-core::params`); `cargo run -p gen-params` regenerates the plugin params and `docs/PARAMETERS.md` after any registry change.
- **Compatibility freeze (from v0.2.0):** parameter ID, range/step/skew, option order and default never change; choice lists never grow (add a new parameter instead). Display/short names, unit text and smoothing may change. Every preset format version reads all older ones. `crates/schachtel-plugin/tests/freeze.rs` guards this; re-bless only for a new parameter (`CONTRIBUTING.md`).
- Engines are an `enum OscEngine`, never `Box<dyn Engine>`; switching an engine never allocates on the audio thread.
- Never enable nih-plug's own VST3 export (GPL `vst3-sys`); VST3/AU come from clap-wrapper. `cargo deny check licenses bans` enforces it.

## Real-time (non-negotiable)
Inside the audio process callback and everything it calls:
- **No allocation** (`Vec::push` past capacity, `Box::new`, `String`, `format!`, `collect`), **no locks**, **no file I/O**, **no logging**, **no panics**.
- Allocate in prepare/initialize, sized for max block, voices, grains and FFT size; re-prepare there on sample-rate or block-size changes.
- Worker → audio thread handoff only through `rtrb`; the replaced `Arc` travels back so the audio thread never frees memory (no `arc-swap`).
- Flush denormals (FTZ/DAZ); output never contains NaN/Inf (`debug_assert!` at the engine boundary).
- Prove it: allocation tests run through `assert_no_alloc` in a **debug** build.
- UI never touches the audio thread; viz data ≤ 256 points, ≤ 30 Hz, only while the editor is open (closed editor = 0 CPU).

## Performance
CPU is a feature. Every change to audio code keeps or improves the bench numbers; report before/after, measured by alternating base/HEAD runs in one session. Do no work you don't hear (idle voices, silent sources, unused FM/oversampling/routes cost nothing); modulation at the 32-sample control rate; no per-sample dispatch, `powf`/`sin`/`exp` or `Option` checks in sample loops. Budgets and rules in full: `docs/PERFORMANCE.md`.

## Legal (clean-room)
- **Project license:** GPL-3.0-or-later, no dual-licensing, contributions under DCO; presets/wavetables CC0, docs CC-BY-4.0 (decided Dec 2026, ticket #18).
- **PaulXStretch (GPL) and Vital (GPL):** never copy or translate their code. Stretch is built from the public-domain paulstretch_python and our own algorithm notes; Vital source may be read only for file-format field names and units. GPL would allow porting, but the user keeps this rule until they lift it.
- **Preset import:** interoperability only. No decompiling or disassembling Serum, Phase Plant or Vital; no circumventing encryption, signatures or DRM (stop and report instead). Allowed: public docs, file bytes, black-box diffing of presets the user saves.
- **No third-party presets, wavetables or samples** in the repo, tests or factory content. Private fixtures go in git-ignored `tests/fixtures/private/`.
- **Exception: factory impulse responses** (decided Dec 2026) under CC0, CC BY 4.0 or CC BY-SA 4.0 only, never NC/ND or unclear terms. Each file's source, author, licence and our changes are listed in `docs/LICENSES.md`, and its attribution ships with the installers. Our processed versions of BY-SA files stay BY-SA and are marked as changed.
- Sound-design features may be inspired by other synths; names, UI, code and assets are our own.

## Code style
- `cargo fmt` defaults; clippy clean with `-D warnings`.
- Public DSP items get a one-line doc comment with units and ranges. Gain linear internally, dB only in the UI; Hz and seconds in the API.
- No `unsafe` outside FFI glue (`schachtel-plugin/src/editor.rs`, later `schachtel-max`); every `unsafe` block has a `// SAFETY:` comment.

# Everyday commands
- Test: `cargo test --workspace` (debug build). DSP only: `cargo test -p schachtel-dsp -p schachtel-engines`
- Lint: `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check`
- Bench: `cargo bench -p schachtel-core --bench budgets [-- "<row filter>"]`
- CLAP: `cargo xtask bundle schachtel-plugin --release`, then `clap-validator validate target/bundled/schachtel.clap`
- Editor: `node ui/editor/e2e.mjs`; after editor JS changes also `npx -y -p typescript@5 tsc -p ui/editor`
- Everything else (render, freeze re-bless, notices, licenses, VST3/AU, packaging, release): `docs/COMMANDS.md`

# Workflow
- **Explore → Plan → Code → Commit.** One engine or feature per commit series. Done means the checks in `docs/TESTING.md` pass, and the user's DAW test is the final check (Windows: Ableton Live + FL Studio).
- **Before committing audio code**, run the `dsp-reviewer` subagent on the diff and fix its findings.
- **Commits:** imperative mood (`Add granular grain scheduler`), English, body explains why, `Refs #N` / `Closes #N` for tickets, signed off (`git commit -s`, DCO).
- **Branches and PRs:** work and push only on the branch the user named for the current work; several sessions may push there, so `git fetch` + rebase before each push. No PRs unless the user asks; existing PRs stay draft until the user marks them ready.
- **CI minutes are scarce** (free plan; notes at the top of `.github/workflows/ci.yml`). Run fmt, clippy, workspace tests, the editor e2e and (after editor JS changes) `tsc` locally before pushing; push in batches. Never start Windows, macOS or benchmark CI runs; the user starts them (`workflow_dispatch` or `v*` tag).
- **Tickets:** GitHub issues stay current so others can continue: comment progress, close what is done (see "Agent skills").
- When a milestone closes, record it in `docs/STATUS.md`; keep `CHANGELOG.md` current for user-facing changes.

## Language
- Talk to the user (Victor) in **German**.
- Code, comments, docs, commit messages, issues and PRs in **English**.

## Model choice
Opus advises, Sonnet codes, Haiku searches. `.claude/settings.json` sets the session model to `opusplan` (Opus in plan mode, Sonnet otherwise); the subagents in `.claude/agents/` pin their own model:
- **`advisor`** (Opus): plans a ticket, decides trade-offs, reviews non-audio diffs. Read-only.
- **`dsp-reviewer`** (Opus): reviews audio diffs before each commit. Read-only.
- **`coder`** (Sonnet): implements a plan or a review fix when the session runs on Opus. No commits.
- **`searcher`** (Haiku): lookups in code, docs and issues. Read-only.

Per ticket: `advisor` plans, the session (or `coder`) writes the code, `dsp-reviewer` or `advisor` reviews, the fixes go in, then the session runs the checks, measures and commits.

# Status
Plugin first: M0 → M1 → P1 → M1c/M1b → P2/P3 → M2–M5 → I-track → P4/P5 → L-track → M6. M0–M5e, M5g and import I1/I2/I3/I5 are done (container-verified; the user's DAW test is still open for each). Open items per milestone and the full milestone log: `docs/STATUS.md`.

# References
- median: https://github.com/Cycling74/median
- Paulstretch algorithm (public domain reference): https://github.com/paulnasca/paulstretch_python
- PaulXStretch (GPL-3.0 — features only, don't copy code): https://sourceforge.net/projects/paulxstretch/
- Max for Live production guidelines: https://github.com/Ableton/maxdevtools/tree/main/m4l-production-guidelines

## Agent skills

### Issue tracker

GitHub Issues on `beatsex/schachtel`, reached with `gh api`. See `docs/agents/issue-tracker.md`.

### Triage labels

Default five-role vocabulary (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `CONTEXT.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.

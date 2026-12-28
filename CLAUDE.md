# Project
**schachtel**: polyphonic MPE synth in Rust. 16 voices × (3 osc + sub + noise), FM/PM/AM and spectral modulation; each osc runs wavetable, granular, spectral, stretch or sampler. Shared core `schachtel-core`; front ends: plugin (CLAP via nih-plug, VST3/AUv2 via clap-wrapper) and standalone now, Max for Live edition later (`docs/LIVE_EDITION.md`). Same sound, presets (`.schachtel` JSON) and editor everywhere. v0.2.0 is the public beta.

# Goal
**Ship schachtel 1.0:** a free GPL synth anyone can download from GitHub Releases, load as CLAP/VST3/AU or standalone, and play in real projects without surprises. Done when (spec #29, triage #20):
1. Every 1.0 must-fix item (`docs/STATUS.md`, #20) is closed.
2. v0.2.0 projects, automation and presets sound the same (freeze test green).
3. `docs/TESTING.md` checks pass; benches stay within `docs/PERFORMANCE.md` budgets.
4. Victor's Windows DAW test passes (Ableton Live + FL Studio): no clicks, no CPU spikes, all parameters automate, state reloads.

Not in 1.0: Live edition (L-track), innovation backlog. Work that moves none of the four points waits.

# Docs (read the one matching the task)
`docs/ARCHITECTURE.md` (layout, voices, modulation, DSP per engine) · `SOUND_DESIGN.md` (feature set) · `MPE.md` · `PERFORMANCE.md` · `IMPORT.md` + `formats/` · `TESTING.md` (definition of done) · `COMMANDS.md` · `STATUS.md` (open items, milestone log) · `UI_UX.md` + `/DESIGN.md` · `PARAMETERS.md` (generated) · `VERSIONING.md` + `/CONTRIBUTING.md` · `LICENSES.md` · `/BUILDING.md`, `TROUBLESHOOTING.md` · `INNOVATIONS.md` · `/PROMPT.md` (milestone prompts) · `CODING_GUIDELINES.md` (think first, minimal and surgical changes, verifiable goals) · issues/labels/domain: `docs/agents/`.

# Hard rules
## Architecture
- `schachtel-core` owns everything audible and every parameter; front ends only translate host events. A feature in a front end is a bug.
- `schachtel-dsp`, `-engines`, `-core`: no Max or plugin-framework types; build and test on Linux.
- One parameter registry (`schachtel-core::params`); after changes run `cargo run -p gen-params`.
- **Freeze (since v0.2.0):** parameter ID, range/step/skew, option order and default never change; choice lists never grow (add a parameter). Names, unit text, smoothing may change. Every preset version reads all older ones. Guarded by `crates/schachtel-plugin/tests/freeze.rs`; re-bless only for a new parameter.
- Engines are `enum OscEngine`, never `Box<dyn Engine>`; switching never allocates on the audio thread.
- Never enable nih-plug's VST3 export (GPL `vst3-sys`); `cargo deny check licenses bans` enforces it.

## Real-time (audio callback and everything it calls)
- No allocation, locks, file I/O, logging or panics. Allocate in prepare, sized for max block/voices/grains/FFT; re-prepare on rate or block-size change.
- Worker → audio only via `rtrb`; replaced `Arc`s travel back (audio thread never frees; no `arc-swap`).
- FTZ/DAZ; no NaN/Inf out (`debug_assert!` at engine boundary). Prove with `assert_no_alloc` in a debug build.
- UI never touches the audio thread; viz ≤ 256 points, ≤ 30 Hz, only while the editor is open.

## Performance
Every audio change keeps or improves bench numbers; report before/after from alternating base/HEAD runs. Unheard work costs nothing; modulation at 32-sample control rate; no per-sample dispatch, `powf`/`sin`/`exp` or `Option` checks in sample loops.

## Legal (clean-room)
- GPL-3.0-or-later, DCO; presets/wavetables CC0, docs CC-BY-4.0.
- Never copy or translate PaulXStretch or Vital code (Vital source only for file-format field names/units). Stretch comes from public-domain paulstretch_python and our own notes.
- Import is interoperability only: no decompiling, no circumventing encryption/DRM (stop and report). Allowed: public docs, file bytes, diffing presets the user saves.
- No third-party presets, wavetables or samples in the repo; private fixtures in git-ignored `tests/fixtures/private/`.
- Exception: factory impulse responses under CC0, CC BY 4.0 or CC BY-SA 4.0 only (never NC/ND); source, author, licence and changes listed in `docs/LICENSES.md`, attribution ships with installers; processed BY-SA files stay BY-SA.

## Code style
`cargo fmt`; clippy `-D warnings`. Public DSP items: one-line doc with units and ranges. Gain linear internally, dB only in UI; Hz and seconds in the API. `unsafe` only in FFI glue (`schachtel-plugin/src/editor.rs`), each with `// SAFETY:`.

# Commands
- Test: `cargo test --workspace` (DSP only: `-p schachtel-dsp -p schachtel-engines`)
- Lint: `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`
- Bench: `cargo bench -p schachtel-core --bench budgets [-- "<row>"]`
- CLAP: `cargo xtask bundle schachtel-plugin --release`, then `clap-validator validate target/bundled/schachtel.clap`
- Editor: `node ui/editor/e2e.mjs`; after JS changes `npx -y -p typescript@5 tsc -p ui/editor`
- Everything else: `docs/COMMANDS.md`

# Workflow
- Explore → Plan → Code → Commit, one feature per commit series.
- Before calling a change done, run the `verify` skill (`.claude/skills/verify/SKILL.md`). Before committing audio code, review the diff against the rules above.
- Commits: imperative, English, body says why, `Refs #N`/`Closes #N`, `git commit -s`.
- Push only to the branch the user named; `git fetch` + rebase first. No PRs unless asked; PRs stay draft.
- CI minutes are scarce: run fmt, clippy, tests, editor e2e (and `tsc`) locally; push in batches. Never start Windows, macOS or bench CI runs.
- **Contributors:** only Beatsex appears as author, committer and sign-off. No `Co-Authored-By: Claude`, no `Claude-Session` trailer in commits, no "Generated with Claude Code" line in PR bodies (keep the "Requested by" line).
- Keep issues current (`gh api`, `docs/agents/issue-tracker.md`); record closed milestones in `docs/STATUS.md`, user-facing changes in `CHANGELOG.md`.
- **Save tokens:** short answers, no recaps; read only the files and line ranges you need.
- Talk to Victor in **German**; code, docs, commits and issues in **English**.

# Status
M0–M5e, M5g and import I1/I2/I3/I5 done (container-verified; DAW test open). Details: `docs/STATUS.md`.

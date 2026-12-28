---
name: verify
description: Run schachtel and try to break the change before reporting it done. Use after any change to audio, parameters, presets, import, the plugin or the editor.
---

# Verify a change

Passing tests are not enough: run the product and attack what you changed. Run everything locally, never in CI.

## 1. Gates
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace --no-fail-fast
Debug build only: `assert_no_alloc` is off in release.

## 2. Run the part you changed
| Changed | Run it | Try to break it |
|---|---|---|
| DSP, engines, core | `cargo run -p schachtel-render --release -- --patch p.schachtel --notes notes.json --out $TMPDIR/out.wav --float` | a patch that turns the change on at extreme values; more than 16 notes; retrigger while releasing; `--sr 192000 --block 1`; then check the WAV for NaN, peaks and clicks |
| Presets, parameters | `cargo test -p schachtel-plugin --test freeze`, `cargo run -p gen-params`, `git diff --exit-code` | load a preset saved before the change |
| Import | render with `--patch <file.vital or .SerumPreset>` | truncated and random bytes: an error, never a panic |
| Plugin | `cargo xtask bundle schachtel-plugin --release && clap-validator validate target/bundled/schachtel.clap` | state save and reload |
| Editor | `node ui/editor/e2e.mjs`, `npx -y -p typescript@5 tsc -p ui/editor` | screenshot the changed control at default size, dark and light |

Performance-relevant: before/after benches, see `docs/COMMANDS.md`.

## 3. Report
What you ran, what you tried to break, what you saw, and what only a DAW test can show (`docs/TESTING.md` item 7).
If a tool is missing, say the step was skipped.

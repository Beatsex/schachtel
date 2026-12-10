# Contributing to schachtel

Thanks for helping! This page says what is accepted and how to get a pull request merged.
Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## What is accepted

- **Until 1.0:** bug fixes and documentation only. The beta is about making what exists solid.
- **After 1.0:** features too, but open an issue first and wait until the idea is agreed. A
  feature PR without an agreed issue will likely be closed, however good it is.
- Questions and ideas go to [Discussions](https://github.com/Beatsex/schachtel/discussions); bugs to
  the [issue forms](https://github.com/Beatsex/schachtel/issues/new/choose).

## Rules every change follows

- **Sign off every commit (DCO).** By signing off you certify the
  [Developer Certificate of Origin](https://developercertificate.org/): you wrote the change or may
  submit it under the project license (GPL-3.0-or-later). Use `git commit -s`, which adds
  `Signed-off-by: Your Name <you@example.com>`. Unsigned commits can't be merged.
- **Clean-room.** Don't copy or translate code from Vital, Surge or PaulXStretch, and don't
  decompile or disassemble any plugin. Feature ideas are fine; the code must be your own. Details:
  "Legal (clean-room)" in [CLAUDE.md](CLAUDE.md) and [docs/IMPORT.md](docs/IMPORT.md).
- **No third-party content.** No presets, wavetables or samples made by others (including those
  bundled with other synths) in the repo, tests or factory content. Test fixtures are synthetic
  files generated in the test. The one exception is factory impulse responses under CC0, CC BY 4.0
  or CC BY-SA 4.0, each listed with source and licence in [docs/LICENSES.md](docs/LICENSES.md).
- **Real-time safety.** Nothing in the audio path allocates, locks, does file I/O, logs or panics.
  See "Real-time" in [CLAUDE.md](CLAUDE.md).

## Compatibility freeze

From v0.2.0 on, saved projects, automation and presets must keep working in every 1.x release.
For every parameter these never change:

- its ID,
- its range (min, max, step, skew),
- the order of its options (choice lists never grow: add a new parameter instead),
- its default value.

Display names, short names, unit text and smoothing may change. The plugin IDs (CLAP id, VST3 class
id, AU code) never change. Presets: every version reads all older ones; a format change adds a
migration.

`crates/schachtel-plugin/tests/freeze.rs` fails on any change to these. Adding a new parameter is
allowed: re-bless with `SCHACHTEL_BLESS_FREEZE=1 cargo test -p schachtel-plugin --test freeze` and
commit the updated snapshot, so the change is visible in review. Never re-bless to make any other
change pass.

## Before you open a pull request

CI minutes are limited, so run the checks locally first:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node ui/editor/e2e.mjs                    # editor checks (needs Node + Playwright)
npx -y -p typescript@5 tsc -p ui/editor   # only after editor JS changes
```

Keep `cargo test` a debug build: the allocation checks only work there. Audio changes also need
before/after numbers from `cargo bench -p schachtel-core --bench budgets`. If you changed a
dependency, regenerate the installer notices with `cargo run -p gen-notices` and run
`cargo deny check licenses bans` (install it with `cargo install --locked cargo-deny`).

Build instructions are in [BUILDING.md](BUILDING.md). Keep a pull request to one fix or topic.

## Versioning

See [docs/VERSIONING.md](docs/VERSIONING.md).

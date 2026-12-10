## What and why

<!-- One fix or topic per PR. Link the issue: "Fixes #123". Until 1.0, only bug fixes and docs are accepted; features need an agreed issue. -->

## Checklist

- [ ] Every commit is signed off (`git commit -s`, DCO)
- [ ] No code from Vital, Surge or PaulXStretch, and no third-party presets, wavetables or samples (factory IRs only as allowed in `docs/LICENSES.md`)
- [ ] `cargo fmt --all --check` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace` passes (debug build)
- [ ] `node ui/editor/e2e.mjs` passes (plus `npx -y -p typescript@5 tsc -p ui/editor` after editor JS changes)
- [ ] No frozen parameter field or plugin ID changed; the freeze snapshot was re-blessed only for a new parameter
- [ ] Audio changes: before/after bench numbers below, no allocation in the audio path
- [ ] Dependency changes: `cargo deny check licenses bans` passes, and `cargo run -p gen-notices` was run with the notices committed

## How it was tested

<!-- Tests added, and anything checked by hand (DAW, OS, format). -->

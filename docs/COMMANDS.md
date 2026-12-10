# Commands

All commands for testing, building, packaging and releasing. CLAUDE.md lists the everyday ones.

- Test: `cargo test --workspace` — keep it a debug build: `assert_no_alloc` is off in release, so the allocation tests prove nothing there. DSP only: `cargo test -p schachtel-dsp -p schachtel-engines`
- Lint: `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check`
- Licenses: `cargo deny check licenses bans` (config `deny.toml`; install once with `cargo install --locked cargo-deny`). Fails on a license not compatible with GPL-3.0-or-later or on nih-plug's GPL `vst3-sys`
- Bench: `cargo bench -p schachtel-core --bench budgets [-- "<row filter>"]` (budget rows; prints a CPU-% summary table at the end). Container speed drifts between sessions and restarts, so before/after numbers come from alternating base/HEAD runs in one session, never from numbers recorded earlier.
- Regenerate plugin params and the user reference `docs/PARAMETERS.md` after changing the registry: `cargo run -p gen-params` (a test fails if either generated file is stale)
- Regenerate the third-party notices after any dependency change: `cargo run -p gen-notices` writes `installer/{windows,macos,linux}/THIRD_PARTY_NOTICES.txt` (a test fails if any is stale; see `docs/LICENSES.md`)
- Release: pushing a `v*` tag runs the `release` job in `ci.yml`, which attaches the Windows installer, the macOS beta zip and the unofficial Linux zip (`scripts/package_linux.sh`, notices in `installer/linux/`) to a draft GitHub Release
- macOS beta zip (macOS only; after `scripts/wrap_clap.sh` and the release builds): `scripts/package_macos.sh [--skip-build]` → `target/dist/schachtel-<version>-macos-beta.zip` (ad-hoc signed, with `installer/macos/install.command`)
- macOS installer (macOS only; after `scripts/package_macos.sh`): `scripts/package_macos_pkg.sh` → `target/dist/schachtel-<version>-macos-beta.pkg` (system-wide install to `/Library/Audio/Plug-Ins` and `/Applications`, not notarized; built by the macOS CI job, uploaded as artifact `schachtel-macos-pkg`, not attached to the release yet)
- Compatibility freeze: `crates/schachtel-plugin/tests/freeze.rs` compares every parameter's ID, range/step/skew, options and default plus the CLAP/VST3/AU ids against `tests/freeze.snapshot`. Re-bless only for an allowed change (new parameter, or anything before the v0.2.0 tag): `SCHACHTEL_BLESS_FREEZE=1 cargo test -p schachtel-plugin --test freeze`
- Render a patch offline: `cargo run -p schachtel-render --release -- --patch p.schachtel --notes notes.json --out out.wav` (re-bless golden files: `SCHACHTEL_BLESS=1 cargo test -p schachtel-render`)
- Build external (L-track, scripts not written yet): `scripts/build_mac.sh` → `device/externals/schachtel~.mxo`, `scripts/build_win.ps1` → `.mxe64`; take bundle/packaging steps (Info.plist, export symbols) from median's README.
- Plugin (any OS; Linux container OK for CLAP): `cargo xtask bundle schachtel-plugin --release` → `target/bundled/schachtel.clap`; validate with `clap-validator validate target/bundled/schachtel.clap`
- VST3 / AU: `scripts/wrap_clap.sh [--install]` (Linux/macOS) or `scripts\wrap_clap.ps1 [-Install]` (Windows, VS 2022 Build Tools) → `target/bundled/schachtel.{clap,vst3,component}`; the VST3/AU load the `.clap` at runtime, so install both
- Standalone: `cargo run -p schachtel-plugin --release --bin schachtel-standalone`
- Web editor: preview `python3 -m http.server -d ui/editor` → http://localhost:8000/dev.html; checks `node ui/editor/e2e.mjs` (Playwright, mock host), `cargo test -p schachtel-plugin` (every registry param has a control) and `npx -y -p typescript@5 tsc -p ui/editor` (types: `// @ts-check` + JSDoc in `editor.js`/`mock.js`, globals in `ui/editor/globals.d.ts`; no build step)

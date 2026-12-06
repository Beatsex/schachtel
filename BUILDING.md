# Building schachtel

This page is for people who build schachtel from source or work on it. If you only want to use it,
see the [README](README.md). Contributions: [CONTRIBUTING.md](CONTRIBUTING.md).

## Build from source

Needs Rust stable (https://rustup.rs). Windows: Visual Studio Build Tools ("Desktop development with C++").
Linux: `libasound2-dev libjack-jackd2-dev libx11-xcb-dev libxcursor-dev libgl-dev libxcb-icccm4-dev libxcb-dri2-0-dev`.

```bash
cargo xtask bundle schachtel-plugin --release
```

-> `target/bundled/schachtel.clap`. Copy it to the CLAP folder and rescan in your DAW (Bitwig, Reaper,
FL Studio 2024+, Studio One 6.5+):

| OS | CLAP folder |
|---|---|
| Windows | `C:\Program Files\Common Files\CLAP\` |
| macOS | `~/Library/Audio/Plug-Ins/CLAP/` |
| Linux | `~/.clap/` |

## VST3 / AU (Ableton Live, Cubase, Logic ...)

Built from the CLAP with clap-wrapper. Needs CMake >= 3.21 and a C++ compiler (Windows: Visual Studio 2022
Build Tools). The VST3/AU load `schachtel.clap` at runtime, so **install both**.

Windows (PowerShell **as administrator**, in the repo):

```bash
powershell -ExecutionPolicy Bypass -File scripts\wrap_clap.ps1 -Install
```

macOS / Linux:

```bash
scripts/wrap_clap.sh --install
```

Ready-built Windows/macOS files come from the Windows/macOS CI jobs, which run for `v*` tags or when
started by hand: GitHub -> Actions -> CI -> Run workflow (pick the branch and toggle Windows / macOS /
Benchmarks), then download the run's Artifacts (kept 7 days). Push CI only runs on `main` (and fast
checks on non-draft PRs); docs-only changes and feature-branch pushes use zero CI minutes.

## Editor preview

The plugin window shows the web editor (macOS + Windows; on Linux the host's generic parameter view is
used). Preview it in a browser with the mock host:

```bash
python3 -m http.server -d ui/editor
```

then open http://localhost:8000/dev.html. Checks: `node ui/editor/e2e.mjs` (Playwright). The editor
checklist is in `docs/UI_UX.md` section 10c.

## Standalone

No editor window yet; pick devices with flags (see `--help`):

```bash
cargo run -p schachtel-plugin --release --bin schachtel-standalone -- --help
```

## Develop

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo bench -p schachtel-core --bench budgets
```

Keep `cargo test` a debug build: the allocation checks only work there. More commands (formatting,
license check, parameter generation, freeze test) are in [CLAUDE.md](CLAUDE.md) under "Commands".

## Offline render

```bash
cargo run -p schachtel-render --release -- --out chord.wav
cargo run -p schachtel-render --release -- --patch assets/presets/02_fm_glass_bell.schachtel --out bell.wav
```

## Packaging

Version numbers: [docs/VERSIONING.md](docs/VERSIONING.md). Third-party licenses: [docs/LICENSES.md](docs/LICENSES.md).

- **Windows installer** (Inno Setup, script `installer/windows/schachtel.iss`): from a Developer
  PowerShell for VS 2022, run `powershell -ExecutionPolicy Bypass -File scripts\build_windows_installer.ps1`
  (add `-SkipBuild` to reuse existing builds). Output name: `schachtel-setup-<version>-x86_64.exe`.
- **macOS beta zip** (macOS only; ad-hoc signed, not notarized): `scripts/package_macos.sh`
  (`--skip-build` reuses `target/bundled` and `target/release`). Output:
  `target/dist/schachtel-<version>-macos-beta.zip`, containing `install.command` and `README-BETA.txt`.
- **Linux CLAP zip** (unofficial, no editor): `scripts/package_linux.sh`. Output:
  `schachtel-<version>-linux-x86_64-unofficial-no-editor.zip`.
- **Third-party notices:** after any dependency change run `cargo run -p gen-notices` and commit the
  regenerated notices; a test fails when they are stale.

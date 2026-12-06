# schachtel

Polyphonic, MPE-ready software synthesizer in Rust: 3 oscillators + sub + noise per voice, 16 voices.
Main product: a **CLAP plugin** (VST3/AU via clap-wrapper later) and a **standalone app**, both thin
front ends over `schachtel-core`. A Max for Live edition follows on the same core.

Status: M0 + M1 (wavetable oscillators, sub, noise, ADSR, CLAP + standalone), P1 (VST3/AU via clap-wrapper), M1c (MPE), M1b (FM / PM / AM matrix, feedback, hard sync, FM oversampling), M2 (sampler engine with key/velocity zones, loops and editor zone list in every osc slot — drop WAVs or a folder on the editor), M3 (granular engine with Sample & Wavetable sources, 128-grain pool, Hann/Tukey/Gauss windows, live Grain Cloud display and factory presets), M4 (spectral STFT phase-vocoder engine with Sample & Wavetable sources, Freeze, Blur, Bin Shift, Tilt, 24 dB/oct Lo/Hi Cut, diffuse stereo Phase, live 64-band spectrum display and factory presets). See `CLAUDE.md`.

## Download

**Windows (x64):** [schachtel 0.1.0 – Windows test build](https://github.com/Beatsex/schachtel/releases/tag/v0.1.0)
→ download `schachtel-setup-0.1.0-x86_64.exe` under "Assets" and run it. It installs the VST3, the
CLAP, the standalone app and the preset importer (all releases: [Releases](https://github.com/Beatsex/schachtel/releases)).
The installer is not signed yet: when SmartScreen warns, click "More info" → "Run anyway".

macOS and Linux: build from source (below) for now.

## Build

Needs Rust stable (https://rustup.rs). Windows: Visual Studio Build Tools ("Desktop development with C++").
Linux: `libasound2-dev libjack-jackd2-dev libx11-xcb-dev libxcursor-dev libgl-dev libxcb-icccm4-dev libxcb-dri2-0-dev`.

```bash
cargo xtask bundle schachtel-plugin --release
```

→ `target/bundled/schachtel.clap`. Copy it to the CLAP folder and rescan in your DAW (Bitwig, Reaper,
FL Studio 2024+, Studio One 6.5+):

| OS | CLAP folder |
|---|---|
| Windows | `C:\Program Files\Common Files\CLAP\` |
| macOS | `~/Library/Audio/Plug-Ins/CLAP/` |
| Linux | `~/.clap/` |

### VST3 / AU (Ableton Live, Cubase, Logic …)

Built from the CLAP with clap-wrapper. Needs CMake ≥ 3.21 and a C++ compiler (Windows: Visual Studio 2022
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
started by hand: GitHub → Actions → CI → Run workflow (pick the branch and toggle Windows / macOS /
Benchmarks), then download the run's Artifacts (kept 7 days). Push CI only runs on `main` (and fast
checks on non-draft PRs); docs-only changes and feature-branch pushes use zero CI minutes.

**Ableton Live:** Settings → Plug-Ins → "Use VST3 Plug-In System Folders" on → Rescan. Then Browser →
Plug-Ins → beatsexuell → schachtel, drag onto a MIDI track.

**Editor (macOS + Windows):** the plugin window shows the schachtel editor — oscillators, sub, noise,
the FM matrix, global/MPE settings and the amp envelope, in the Bone, Obsidian, Dark or Vellum theme (Settings, top
right). Double-click a value to type one. Please run the checklist in `docs/UI_UX.md` §10c and report
what works. On Linux the host's generic parameter view is used. Preview the editor in a browser:
`python3 -m http.server -d ui/editor` → http://localhost:8000/dev.html.

Standalone (no editor window yet; pick devices with flags, see `--help`):

```bash
cargo run -p schachtel-plugin --release --bin schachtel-standalone -- --help
```

## Parameters

Every parameter with its ID, range, default and description: [docs/PARAMETERS.md](docs/PARAMETERS.md).

## Presets

Factory presets live in `assets/presets/*.schachtel` (JSON, same format in every front end). In the
plugin (macOS/Windows editor) pick them in the header's preset box; offline you can render them:

```bash
cargo run -p schachtel-render --release -- --patch assets/presets/02_fm_glass_bell.schachtel --out bell.wav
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

```bash
cargo run -p schachtel-render --release -- --out chord.wav
```

## License

Copyright (c) 2026 beatsexuell and contributors.

- **Code:** [GPL-3.0-or-later](LICENSE). schachtel is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. It is distributed WITHOUT ANY WARRANTY.
- **Factory presets** (`assets/presets/`), including any wavetable data embedded in them: [CC0 1.0](assets/presets/LICENSE), no rights reserved. The code that generates the built-in wavetables is part of the program (GPL).
- **Documentation** (`docs/`): [CC BY 4.0](docs/LICENSE.md).
- **Third-party components** and their licenses: [docs/LICENSES.md](docs/LICENSES.md).
- **Contributions** are accepted under the project license with a [DCO](https://developercertificate.org/) sign-off (`git commit -s`); see [CONTRIBUTING.md](CONTRIBUTING.md), the [Code of Conduct](CODE_OF_CONDUCT.md) and the [versioning policy](docs/VERSIONING.md).

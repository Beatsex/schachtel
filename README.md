# schachtel

Polyphonic, MPE-ready software synthesizer in Rust: 3 oscillators + sub + noise per voice, 16 voices.
Main product: a **CLAP plugin** (VST3/AU via clap-wrapper later) and a **standalone app**, both thin
front ends over `schachtel-core`. A Max for Live edition follows on the same core.

Status: M0 + M1 (wavetable oscillators, sub, noise, ADSR, CLAP + standalone). See `CLAUDE.md`.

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

Standalone (no editor window yet; pick devices with flags, see `--help`):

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

```bash
cargo run -p schachtel-render --release -- --out chord.wav
```

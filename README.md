<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/banner-obsidian.svg">
  <img src="assets/readme/banner-bone.svg" width="100%" alt="schachtel: a polyphonic MPE synthesizer. 16 voices, each with 3 oscillators, a sub and noise; 5 engines; FM, PM and AM; version 0.2.1 beta.">
</picture>

<br>

**A polyphonic, MPE-native synthesizer. Five engines per oscillator, cross-modulation between all
of them, and a CPU budget it keeps.**

[![CI](https://img.shields.io/github/actions/workflow/status/Beatsex/schachtel/ci.yml?branch=main&style=flat-square&label=CI&labelColor=171614&color=e8e4dc)](https://github.com/Beatsex/schachtel/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-e8e4dc?style=flat-square&labelColor=171614)](LICENSE)
[![Status](https://img.shields.io/badge/status-0.2.1%20public%20beta-e8e4dc?style=flat-square&labelColor=171614)](#project-status)
[![Formats](https://img.shields.io/badge/formats-CLAP%20%C2%B7%20VST3%20%C2%B7%20AU%20%C2%B7%20standalone-e8e4dc?style=flat-square&labelColor=171614)](#download-and-install)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-e8e4dc?style=flat-square&labelColor=171614)](#download-and-install)
[![Rust](https://img.shields.io/badge/core-Rust-e8e4dc?style=flat-square&labelColor=171614)](#build-from-source)

[DOWNLOAD](#download-and-install) · [QUICK START](#quick-start) · [FEATURES](#features) ·
[BUILD](#build-from-source) · [DOCS](#documentation) · [REPORT A BUG](#reporting-problems)

</div>

---

schachtel is a software synthesizer for your DAW. Each of its 16 voices has **three oscillators, a
sub oscillator and noise**. Every oscillator runs one of five engines (**wavetable, granular,
spectral, stretch or sampler**), and the oscillators modulate each other through **FM, PM and AM**.
It is fully **MPE**-playable, imports **Vital** and **Serum 2** presets, and ships as a **CLAP,
VST3 and Audio Unit** plugin plus a **standalone app**, all built from one Rust core. Sound, presets
and editor are the same in every format.

> [!NOTE]
> **Public beta, 0.2.1.** Since 0.2.0, parameter IDs, ranges and defaults are frozen, so
> your projects and presets keep working in every later 1.x release. Expect rough edges, and please
> [report them](#reporting-problems).

<p align="center">
  <img src="assets/readme/editor-slate.png" width="100%" alt="The schachtel editor in the default Slate theme: header with preset box and readouts, the source panels (Sub/Noise, Osc 1–3, Filter 1/2) with live displays, and the modulation bay with macros, envelopes, LFOs and the matrix.">
</p>

## FEATURES

One accent per sound source, one red for modulation, everything else kept calm: the editor reads
like the front panel of a hardware instrument, and every region shows what it is doing right now.

| SECTION | WHAT IT DOES |
|---|---|
| **ENGINES** | Five per oscillator, switchable at any time. **Wavetable:** frame morph, two warp slots, spectral warps, unison up to `16` voices with stack. **Sampler:** key and velocity zones, loops. **Granular:** up to `256` grains, `13` grain windows, scan loops, grain unison. **Spectral:** STFT resynthesis with freeze, shift, tilt, transients and a spectral filter. **Stretch:** extreme PaulStretch-style time-stretch with freeze. |
| **CROSS-MOD** | FM, PM and AM between all oscillators, self-feedback and hard sync, with `2×` oversampling only on the voices that need it. |
| **SUB + NOISE** | Sub oscillator with six waveforms, `±4 oct`, its own pitch source and phase modes; a noise source per voice. |
| **FILTERS** | Two filters (ladder, Moog, acid, SVF, comb, formant, phaser, shelf, bell, dual and more, plus `23` extended models such as morphing LP/BP/HP, DJ, EMS ladder, scream and dual comb) in serial, parallel or split routing, with drive, slope, keytrack, stereo spread, morph, output level and a clean headroom mode. Sources sent to both filters set their own F1/F2 blend, and **Untie** lets filter tails ring past the amp release. |
| **ANALOG** | The Acid filter follows the TB-303 diode ladder and the Moog filter a saturating transistor ladder. Six analog-named wavetables are rebuilt from the waveforms of the instruments they are named after, and a global **Drift** control adds the slow pitch and position wander of real oscillators (zero cost at 0). |
| **MODULATION** | `10` LFOs (drawable shapes, Lorenz and Rössler chaos, 2D path, sample-and-hold, tempo sync, reverse and ping-pong, per-voice or mono), `6` DAHDSR envelopes with curves, tempo sync and legato, `8` macros and a `64`-route matrix with aux sources, drawable curves and rise/fall slew. Drag an Env or LFO tab onto a knob to add a route; a red ring on the knob shows the depth, and Alt+drag changes it. |
| **MPE** | Per-note pitch, slide, pressure, strike and lift as sources for any target, Lower/Upper zones, and a full fallback for ordinary keyboards ([docs/MPE.md](docs/MPE.md)). |
| **FX** | A `10`-slot reorderable rack (distortion, multiband and single-band dynamics, EQ, filter, chorus, flanger, phaser, delay, reverb with six models, convolution, frequency shifter, Hyper/Dimension, utility, three-band splitter), second instances of most effects, and six **signature effects**: Disperser (phase dispersion), Resonator (tuned, key-tracked waveguide), Transient Shaper, Shaper Table (oversampled waveshaper banks), Tape Stop and Filter Table (morphing spectral filter banks). Two FX buses, each with its own rack, add sends and flexible output routing. |
| **SEQUENCING** | Arpeggiator and a `32`-step sequencer with two modulation lanes. |
| **WAVETABLE EDITOR** | Draw waves and harmonics, run formulas across frames, morph, sort and export. Edited tables travel inside the preset. Drop a WAV, AIFF, FLAC, MP3 or Ogg file onto an oscillator to turn it into a wavetable or a sample. |
| **PRESETS** | `47` factory presets as plain-JSON `.schachtel` files that load identically in every host; import from Vital `.vital` and Serum 2 `.SerumPreset`. |
| **EDITOR** | Six themes: **Slate** (the default) and **Canopy** (layered, sentence case), **Bone** and **Obsidian** (ruled, square, motionless) and **Dark** and **Vellum** (glass). Size `75–150 %`. Double-click any value to type it. |

### SIX THEMES

<p align="center">
  <img src="assets/readme/themes.png" width="100%" alt="The same patch in the six editor themes: Bone, Obsidian and Dark on top; Vellum, Slate and Canopy below.">
</p>

<p align="center"><sub>BONE · OBSIDIAN · DARK &nbsp;/&nbsp; VELLUM · SLATE · CANOPY. Settings → Theme; the theme is saved with the project, not in presets.</sub></p>

### SIGNAL FLOW

Per note, five sources run through the mixer, two filters and the amp envelope. The sum of all 16
voices goes through the FX rack, with two FX buses fed by sends beside it, then master gain and the
safety limiter.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/signal-flow-obsidian.svg">
  <img src="assets/readme/signal-flow-bone.svg" width="100%" alt="Signal flow. MIDI/MPE and the arpeggiator/sequencer feed 16 voices. Per voice: Osc 1–3, Sub and Noise go to a mixer (level, pan, route to Filter 1, Filter 2, both or direct); a source routed to both filters sets its own F1/F2 blend; Filter 1 and 2 run serial, parallel or split into the amp (Env 1), or with Filter Env Untie Env 1 acts before the filters so their tails ring on; a direct path skips the filters. The sum of 16 voices goes to the FX rack (10 slots, 32 modules); sends feed Bus 1 and Bus 2, each with its own rack, which return to the output or the main FX. Then master gain, the limiter at −0.3 dBFS and output L/R. An optional Direct Out bypasses the FX rack.">
</picture>

### FM / PM / AM PER VOICE

| SOURCE | → OSC 1 | → OSC 2 | → OSC 3 |
|---|:---:|:---:|:---:|
| Osc 1 | **`FB`** | `+1` | `+1` |
| Osc 2 | `direct` | **`FB`** | `+1` |
| Osc 3 | `direct` | `direct` | **`FB`** |
| Sub | `direct` | `direct` | `direct` |
| Noise | `direct` | `direct` | `direct` |
| Filter 1 | `+32` | `+32` | `+32` |
| Filter 2 | `+32` | `+32` | `+32` |

- **`direct`:** within the same sample, in the order Osc 3 → 2 → 1, on the block path.
- **`+1`:** one sample later; switches that voice to the per-sample path.
- **`FB`:** self-feedback through a `5 kHz` low-pass.
- **`+32`:** the filter output, one control block later.

Each carrier picks PM, FM or AM. Osc 2 and 3 can hard-sync to Osc 1. An oscillator that receives FM
runs through a `5 Hz` DC blocker. The spectral engine can also take an oscillator, the sub or noise
as its spectral modulator (vocode, morph, gate).

### MODULATION

| SOURCES (`55`) | → | MOD MATRIX | → | TARGETS |
|---|:---:|---|:---:|---|
| **Envelopes** Env 1–6 (Env 1 is the amp envelope)<br>**LFOs** LFO 1–10 and their Y outputs (2D path, Rössler): free, retrig, env, tempo sync<br>**Macros** Macro 1–8<br>**Per note** velocity, keytrack (both through drawable response curves), random, random 2, discrete random, alternate 1/2, voice index, lift<br>**Global** active voices, fixed<br>**MIDI / MPE** mod wheel, CC A–D, pitch bend, aftertouch, slide<br>**Step sequencer** mod lanes 1 and 2 | → | `64` routes; only active routes cost CPU. Per route: amount, aux source with its own curve, curve (5 presets or drawn), rise/fall slew, uni/bipolar, mute. Control rate `32` samples. | → | Osc level, pitch, position, warps<br>FM amounts<br>Granular, spectral, stretch<br>Filter 1 and 2<br>Amp, envelope times, LFO rate<br>FX rack parameters |

> [!NOTE]
> The **FX rack** hears only global sources: LFOs, macros, mod wheel, CC and sequencer lanes. The
> **FX buses** are not modulatable.

### BUILT FOR LOW CPU

CPU is treated as a feature. Every change to the audio code is measured against fixed budgets
(release build, `48 kHz`, `128`-sample block, one core; [docs/PERFORMANCE.md](docs/PERFORMANCE.md)):

| PATCH | BUDGET |
|---|---:|
| 16 voices × 3 wavetable oscillators, sub + noise | `< 5 %` |
| same, unison 4 | `< 12 %` |
| 8 voices × 1 spectral oscillator, FFT 2048 | `< 15 %` |
| 16 voices × 1 stretch oscillator (audio thread) | `< 3 %` |
| FX rack: distortion, multiband, chorus, delay, reverb | `< 6 %` |

- **No work you don't hear.** Idle voices, silent sources, unused FM routes, oversampling and FX
  slots cost nothing. With no notes playing, the synth does almost no work.
- **Real-time safe.** No allocation, locks, file I/O or logging on the audio thread, proven by tests
  that run under an allocation guard. Table loading, FFT rebuilds and stretch analysis run on a
  worker thread.
- **Modulation at control rate** (`32` samples), static engine dispatch, SIMD unison, `realfft`
  everywhere.
- **Safe output.** A limiter at `−0.3 dBFS` that also removes any NaN/Inf samples.

## DOWNLOAD AND INSTALL

All downloads are on the [Releases page](https://github.com/Beatsex/schachtel/releases). Open the
newest release and look under **Assets**.

| PLATFORM | FILE | CONTAINS |
|---|---|---|
| Windows (x64) | `schachtel-setup-<version>-x86_64.exe` | VST3, CLAP, standalone app, preset importer |
| macOS (beta zip) | `schachtel-<version>-macos-beta.zip` | CLAP, VST3, Audio Unit, standalone app |
| Linux (unofficial) | `schachtel-<version>-linux-x86_64-unofficial-no-editor.zip` | CLAP, without the editor |

The installers are not signed yet, so Windows and macOS warn you once. The steps below get past that.

<details open>
<summary><b>WINDOWS</b></summary>

1. Download `schachtel-setup-<version>-x86_64.exe` and run it. You can untick parts you don't need.
2. If SmartScreen says "Windows protected your PC", click **More info**, then **Run anyway**.
3. Restart your DAW and rescan plug-ins.

</details>

<details>
<summary><b>MACOS</b></summary>

1. Download `schachtel-<version>-macos-beta.zip` and unzip it.
2. Double-click `install.command`. If macOS refuses, right-click it, choose **Open**, then **Open**
   again. It copies the CLAP, VST3, Audio Unit and standalone app into your user folders (no password
   needed).
3. Restart your DAW and rescan plug-ins.

Manual fallback: copy the items to `~/Library/Audio/Plug-Ins/CLAP`, `.../VST3` and `.../Components`
(Audio Unit), then clear the quarantine flag on each one you copied, for example:

```bash
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/schachtel.clap
```

</details>

<details>
<summary><b>LINUX (UNOFFICIAL)</b></summary>

Unzip the file and copy `schachtel.clap` to `~/.clap/`. This build has no editor window (your host
shows its generic parameter view) and is untested on most distributions. Use a host with CLAP
support, such as Bitwig or Reaper.

</details>

> [!IMPORTANT]
> The VST3 and the Audio Unit load `schachtel.clap` at runtime, so the CLAP must stay installed next
> to them. The installers take care of this.

**Ableton Live:** Settings → Plug-Ins → turn on "Use VST3 Plug-In System Folders" → Rescan. Then go
to Browser → Plug-Ins → beatsexuell → schachtel and drag it onto a MIDI track.

Plugin not showing up? See [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

## QUICK START

1. Add schachtel to a MIDI or instrument track in your DAW.
2. Open the plugin window (macOS and Windows) and pick a sound in the **preset box** in the header.
   The arrows step through the list.
3. Play. **Double-click** any value to type an exact number.
4. Have an MPE controller? Turn on MPE and every finger gets its own pitch, slide and pressure.

Every parameter with its range and default is listed in [docs/PARAMETERS.md](docs/PARAMETERS.md).

## PRESETS AND IMPORT

Factory presets live in [`assets/presets/`](assets/presets) as `.schachtel` files: plain JSON, the
same format in every host and in the standalone app. They are built in, so you reach them from the
header's preset box.

The preset importer reads Vital `.vital` and Serum 2 `.SerumPreset` files and turns them into
schachtel presets, with a report of what was mapped, approximated or dropped. The importer gets you
close to the original, not an identical copy. It works from the files you saved yourself, for
interoperability only ([docs/IMPORT.md](docs/IMPORT.md)).

## BUILD FROM SOURCE

You need Rust stable ([rustup.rs](https://rustup.rs)). On Linux, install the packages listed in
[BUILDING.md](BUILDING.md) first.

```bash
git clone https://github.com/Beatsex/schachtel.git
```

```bash
cd schachtel
```

```bash
cargo xtask bundle schachtel-plugin --release
```

This writes `target/bundled/schachtel.clap`. VST3 and Audio Unit builds (via
[clap-wrapper](https://github.com/free-audio/clap-wrapper)), the standalone app and packaging are
covered in [BUILDING.md](BUILDING.md) and [docs/COMMANDS.md](docs/COMMANDS.md).

### REPOSITORY LAYOUT

| PATH | WHAT IT IS |
|---|---|
| `crates/schachtel-dsp` | DSP building blocks: oscillators, filters, FFT, FX (no plugin types) |
| `crates/schachtel-engines` | The five oscillator engines, voices, MIDI/MPE, arpeggiator |
| `crates/schachtel-core` | The synth: owns everything audible and every parameter, presets, file loading |
| `crates/schachtel-plugin` | Thin CLAP/standalone adapter and the editor bridge (nih-plug) |
| `crates/schachtel-import` | Vital and Serum 2 preset import |
| `crates/schachtel-render` | Offline rendering for tests and listening checks |
| `ui/editor` | The editor (HTML/CSS/JS in a webview); its design language is [DESIGN.md](DESIGN.md) |
| `assets/` | Factory presets, impulse responses, README artwork |
| `wrapper/` | VST3/AU build through clap-wrapper |

## DOCUMENTATION

| TOPIC | READ |
|---|---|
| How it is built: voice architecture, FM/PM/AM, engines | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| Sound-design feature set | [docs/SOUND_DESIGN.md](docs/SOUND_DESIGN.md) |
| MPE | [docs/MPE.md](docs/MPE.md) |
| Every parameter | [docs/PARAMETERS.md](docs/PARAMETERS.md) |
| CPU budgets and rules | [docs/PERFORMANCE.md](docs/PERFORMANCE.md) |
| Preset import | [docs/IMPORT.md](docs/IMPORT.md) |
| Editor design language: themes, colour roles, type | [DESIGN.md](DESIGN.md) |
| Building, troubleshooting | [BUILDING.md](BUILDING.md), [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) |
| What's new | [CHANGELOG.md](CHANGELOG.md) |
| Compatibility promise | [docs/VERSIONING.md](docs/VERSIONING.md) |

## PROJECT STATUS

schachtel 0.2.1 is the current public beta (the freeze holds since 0.2.0). The 1.0 plan is tracked in the
[1.0 spec (#29)](https://github.com/Beatsex/schachtel/issues/29) and the
[roadmap (#14)](https://github.com/Beatsex/schachtel/issues/14). Open work per milestone is listed in
[docs/STATUS.md](docs/STATUS.md). A Max for Live edition on the same core is planned after 1.0
([docs/LIVE_EDITION.md](docs/LIVE_EDITION.md)).

## REPORTING PROBLEMS

- **Bug or crash:** open an [issue form](https://github.com/Beatsex/schachtel/issues/new/choose).
  Include your OS, DAW, plugin format and schachtel version.
- **Questions and ideas:** [Discussions](https://github.com/Beatsex/schachtel/discussions).
- **What to attach and where crash logs are:** [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

To hear about new versions, choose **Watch → Custom → Releases** on the repository page.

## CONTRIBUTING

Contributions are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first. In short: sign off
every commit (`git commit -s`, [DCO](https://developercertificate.org/)), keep the audio thread
real-time safe, bring before/after benchmark numbers for audio changes, and add no third-party
presets, wavetables or samples. Editor changes follow [DESIGN.md](DESIGN.md). See also the
[Code of Conduct](CODE_OF_CONDUCT.md).

## LICENSE

Copyright (c) 2026 beatsexuell and contributors.

- **Code:** [GPL-3.0-or-later](LICENSE). schachtel is free software: you can redistribute it and/or
  modify it under the terms of the GNU General Public License as published by the Free Software
  Foundation, either version 3 of the License, or (at your option) any later version. It is
  distributed WITHOUT ANY WARRANTY.
- **Factory presets** (`assets/presets/`), including any wavetable data embedded in them:
  [CC0 1.0](assets/presets/LICENSE), no rights reserved. The code that generates the built-in
  wavetables is part of the program (GPL).
- **Factory impulse responses** (`assets/impulse-responses/`): each file under its own licence
  (CC0 or CC BY-SA 4.0), with authors and sources in
  [`ATTRIBUTION.md`](assets/impulse-responses/ATTRIBUTION.md) and
  [docs/LICENSES.md](docs/LICENSES.md).
- **Documentation** (`docs/`): [CC BY 4.0](docs/LICENSE.md).
- **Fonts** in the editor and the README artwork: Geist, Geist Mono and Instrument Serif under the
  [SIL Open Font License 1.1](ui/editor/fonts/).
- **Third-party components** and their licenses: [docs/LICENSES.md](docs/LICENSES.md).
- **Contributions** are accepted under the project license with a DCO sign-off; see
  [CONTRIBUTING.md](CONTRIBUTING.md) and the [versioning policy](docs/VERSIONING.md).

<br>

<p align="center"><sub>SCHACHTEL · PRECISE, CALM, INSTRUMENT-GRADE</sub></p>

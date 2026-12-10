<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/banner-obsidian.svg">
  <img src="assets/readme/banner-bone.svg" width="100%" alt="schachtel: a polyphonic MPE synthesizer. 16 voices, each with 3 oscillators, a sub and noise; 5 engines; FM, PM and AM; version 0.2.1 beta.">
</picture>

<br>

**A polyphonic, MPE-native software synthesizer with five engines per oscillator, cross-modulation
between all of them, and a fixed CPU budget.**

[![CI](https://img.shields.io/github/actions/workflow/status/Beatsex/schachtel/ci.yml?branch=main&style=flat-square&label=CI&labelColor=171614&color=e8e4dc)](https://github.com/Beatsex/schachtel/actions/workflows/ci.yml)
[![Release](https://img.shields.io/badge/release-0.2.1%20beta-e8e4dc?style=flat-square&labelColor=171614)](https://github.com/Beatsex/schachtel/releases)
[![License](https://img.shields.io/badge/license-GPL--3.0--or--later-e8e4dc?style=flat-square&labelColor=171614)](LICENSE)
[![Formats](https://img.shields.io/badge/formats-CLAP%20%C2%B7%20VST3%20%C2%B7%20AU%20%C2%B7%20standalone-e8e4dc?style=flat-square&labelColor=171614)](#installation)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-e8e4dc?style=flat-square&labelColor=171614)](#system-requirements)

[Download](https://github.com/Beatsex/schachtel/releases) ·
[Installation](#installation) ·
[Features](#features) ·
[Documentation](#documentation) ·
[Build from source](#building-from-source) ·
[Report a bug](#support)

</div>

---

schachtel is a free and open-source software synthesizer for Windows, macOS and Linux. Each of its
16 voices combines **three oscillators, a sub oscillator and a noise source**. Every oscillator runs
one of five engines (**wavetable, sampler, granular, spectral or stretch**), and the oscillators
modulate one another through **FM, PM and AM**. schachtel is fully **MPE**-capable, imports
**Vital** and **Serum 2** presets, and ships as a **CLAP, VST3 and Audio Unit** plugin and a
**standalone application**. All formats are built from a single Rust core, so sound, presets and
editor are identical everywhere.

> [!NOTE]
> **schachtel is in public beta (0.2.1).** Parameter IDs, ranges and defaults have been frozen
> since 0.2.0: projects, automation and presets you create now will keep working in every 1.x
> release. Please [report](#support) anything that does not behave as expected.

<p align="center">
  <img src="assets/readme/editor-slate.png" width="100%" alt="The schachtel editor in the default Slate theme: header with preset box and readouts, the source panels (Sub/Noise, Osc 1–3, Filter 1/2) with live displays, and the modulation bay with macros, envelopes, LFOs and the matrix.">
</p>

## Contents

- [Highlights](#highlights)
- [Features](#features)
- [Architecture](#architecture)
- [Performance](#performance)
- [System requirements](#system-requirements)
- [Installation](#installation)
- [Getting started](#getting-started)
- [Presets and import](#presets-and-import)
- [Compatibility](#compatibility)
- [Building from source](#building-from-source)
- [Documentation](#documentation)
- [Roadmap](#roadmap)
- [Support](#support)
- [Contributing](#contributing)
- [License](#license)

## Highlights

- **Five engines in every oscillator:** wavetable, sampler, granular, spectral resynthesis and
  extreme time-stretch, switchable at any time without interrupting playback.
- **Deep cross-modulation:** FM, PM and AM between all oscillators, with oversampling applied only
  to the voices that need it.
- **Expressive by design:** per-note pitch, slide, pressure, strike and lift from any MPE
  controller, with a complete fallback for standard keyboards.
- **A professional effects system:** a 10-slot rack with 32 modules, including six signature
  effects, plus two independent FX buses.
- **Predictable CPU:** every change to the audio code is measured against published budgets.
- **Free software:** GPL-3.0-or-later, with CC0 factory presets.

## Features

| Area | Capabilities |
|---|---|
| **Engines** | **Wavetable:** frame morphing, two warp slots, spectral warps, up to 16 unison voices with stacking. **Sampler:** key and velocity zones, loops. **Granular:** up to 256 grains, 13 grain windows, scan loops, grain unison. **Spectral:** STFT resynthesis with freeze, shift, tilt, transient preservation and a spectral filter. **Stretch:** extreme PaulStretch-style time-stretching with freeze. |
| **Cross-modulation** | FM, PM and AM between all oscillators, self-feedback and hard sync, with 2× oversampling only on the voices that use it. |
| **Sub and noise** | Sub oscillator with six waveforms, ±4 octaves, its own pitch source and phase modes; one noise source per voice. |
| **Filters** | Two filters with classic models (ladder, Moog, acid, SVF, comb, formant, phaser, shelf, bell, dual) and 23 extended models (morphing LP/BP/HP, DJ, EMS ladder, scream, dual comb and more). Serial, parallel or split routing; drive, slope, key tracking, stereo spread, morph, output trim and a clean headroom mode. Per-source F1/F2 blend, and **Untie** lets filter tails ring past the amp release. |
| **Analog modelling** | The Acid filter follows the TB-303 diode ladder and the Moog filter a saturating transistor ladder. Six analog-named wavetables are rebuilt from the instruments they are named after. A global **Drift** control adds the slow pitch and position wander of real oscillators at zero cost when off. |
| **Modulation** | 10 LFOs (drawable shapes, Lorenz and Rössler chaos, 2D path, sample-and-hold, tempo sync, reverse and ping-pong, per-voice or mono), 6 DAHDSR envelopes with curves, tempo sync and legato, 8 macros and a 64-route matrix with aux sources, drawable curves and rise/fall slew. Drag an envelope or LFO onto any knob to create a route; the knob's modulation ring shows the depth. |
| **MPE** | Per-note pitch, slide, pressure, strike and lift as sources for any target, Lower and Upper zones, and a full fallback for standard keyboards ([docs/MPE.md](docs/MPE.md)). |
| **Effects** | A reorderable 10-slot rack: distortion, multiband and single-band dynamics, EQ, filter, chorus, flanger, phaser, delay, reverb (six models), convolution, frequency shifter, Hyper/Dimension, utility and a three-band splitter, with second instances of most modules. Six signature effects: **Disperser**, **Resonator**, **Transient Shaper**, **Shaper Table**, **Tape Stop** and **Filter Table**. Two FX buses with their own racks, sends and flexible output routing. |
| **Sequencing** | Arpeggiator and a 32-step sequencer with two modulation lanes. |
| **Wavetable editor** | Draw waveforms and harmonics, apply formulas across frames, morph, sort and export. Edited tables are stored inside the preset. Drop a WAV, AIFF, FLAC, MP3 or Ogg file onto an oscillator to turn it into a wavetable or a sample. |
| **Presets** | 47 factory presets as plain-JSON `.schachtel` files that load identically in every host; import from Vital `.vital` and Serum 2 `.SerumPreset`. |
| **Editor** | Six themes, scalable from 75 to 150 %. Double-click any value to enter it numerically. |

### Editor themes

<p align="center">
  <img src="assets/readme/themes.png" width="100%" alt="The same patch in the six editor themes: Bone, Obsidian and Dark on top; Vellum, Slate and Canopy below.">
</p>

<p align="center"><sub>Top: Bone, Obsidian, Dark. Bottom: Vellum, Slate (default), Canopy. Choose a theme under Settings → Theme; it is saved with the project, not with presets.</sub></p>

## Architecture

### Signal flow

For each note, five sources pass through the mixer, two filters and the amp envelope. The sum of
all 16 voices feeds the FX rack and, through sends, two FX buses; the result passes master gain
and a safety limiter.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/signal-flow-obsidian.svg">
  <img src="assets/readme/signal-flow-bone.svg" width="100%" alt="Signal flow. MIDI/MPE and the arpeggiator/sequencer feed 16 voices. Per voice: Osc 1–3, Sub and Noise go to a mixer (level, pan, route to Filter 1, Filter 2, both or direct); a source routed to both filters sets its own F1/F2 blend; Filter 1 and 2 run serial, parallel or split into the amp (Env 1), or with Filter Env Untie Env 1 acts before the filters so their tails ring on; a direct path skips the filters. The sum of 16 voices goes to the FX rack (10 slots, 32 modules); sends feed Bus 1 and Bus 2, each with its own rack, which return to the output or the main FX. Then master gain, the limiter at −0.3 dBFS and output L/R. An optional Direct Out bypasses the FX rack.">
</picture>

### FM, PM and AM per voice

| Source | → Osc 1 | → Osc 2 | → Osc 3 |
|---|:---:|:---:|:---:|
| Osc 1 | **FB** | +1 | +1 |
| Osc 2 | direct | **FB** | +1 |
| Osc 3 | direct | direct | **FB** |
| Sub | direct | direct | direct |
| Noise | direct | direct | direct |
| Filter 1 | +32 | +32 | +32 |
| Filter 2 | +32 | +32 | +32 |

- **direct:** within the same sample, in the order Osc 3 → 2 → 1, on the block path.
- **+1:** one sample later; switches that voice to the per-sample path.
- **FB:** self-feedback through a 5 kHz low-pass filter.
- **+32:** the filter output, one control block later.

Each carrier selects PM, FM or AM. Osc 2 and 3 can hard-sync to Osc 1. An oscillator that
receives FM passes through a 5 Hz DC blocker. The spectral engine can also use an oscillator, the
sub or the noise source as its spectral modulator (vocode, morph, gate).

### Modulation

| Sources (55) | | Matrix | | Targets |
|---|:---:|---|:---:|---|
| **Envelopes** Env 1–6 (Env 1 is the amp envelope)<br>**LFOs** LFO 1–10 and their Y outputs (2D path, Rössler): free, retrig, env, tempo sync<br>**Macros** Macro 1–8<br>**Per note** velocity, keytrack (both through drawable response curves), random, random 2, discrete random, alternate 1/2, voice index, lift<br>**Global** active voices, fixed<br>**MIDI / MPE** mod wheel, CC A–D, pitch bend, aftertouch, slide<br>**Step sequencer** mod lanes 1 and 2 | → | `64` routes; only active routes cost CPU. Per route: amount, aux source with its own curve, curve (5 presets or drawn), rise/fall slew, uni/bipolar, mute. Control rate `32` samples. | → | Osc level, pitch, position, warps<br>FM amounts<br>Granular, spectral, stretch<br>Filter 1 and 2<br>Amp, envelope times, LFO rate<br>FX rack parameters |

Only active routes consume CPU. Each route has an amount, an aux source with its own curve, a
response curve (five presets or drawn), rise/fall slew, uni- or bipolar mode and mute. Modulation
runs at a control rate of 32 samples.

> [!NOTE]
> The **FX rack** responds only to global sources: LFOs, macros, mod wheel, MIDI CC and
> sequencer lanes. The **FX buses** are not modulatable.

## Performance

CPU usage is treated as a feature. Every change to the audio code is measured against fixed
budgets (release build, 48 kHz, 128-sample block, one core; see
[docs/PERFORMANCE.md](docs/PERFORMANCE.md)):

| Patch | Budget |
|---|---:|
| 16 voices × 3 wavetable oscillators, sub and noise | < 5 % |
| Same, unison 4 | < 12 % |
| 8 voices × 1 spectral oscillator, FFT 2048 | < 15 % |
| 16 voices × 1 stretch oscillator (audio thread) | < 3 % |
| FX rack: distortion, multiband, chorus, delay, reverb | < 6 % |

- **No work you don't hear.** Idle voices, silent sources, unused FM routes, oversampling and
  empty FX slots cost nothing. With no notes playing, the synth is nearly idle.
- **Real-time safe.** No allocation, locks, file I/O or logging on the audio thread, verified by
  tests that run under an allocation guard. Table loading, FFT rebuilds and stretch analysis run
  on a worker thread.
- **Efficient by construction.** Control-rate modulation, static engine dispatch, SIMD unison and
  `realfft` throughout.
- **Safe output.** A limiter at −0.3 dBFS that also removes any NaN or infinite samples.

## System requirements

| Platform | Requirements | Formats |
|---|---|---|
| Windows | Windows 10 or 11, 64-bit (x64) | VST3, CLAP, standalone |
| macOS | macOS 11 Big Sur or later | VST3, CLAP, Audio Unit, standalone |
| Linux | x86_64; unofficial build without editor | CLAP |

A host with CLAP, VST3 or Audio Unit support is required for the plugin versions. MPE
controllers are supported but not required.

## Installation

Download the latest version from the
[Releases page](https://github.com/Beatsex/schachtel/releases) (see **Assets** under the newest
release).

| Platform | File | Contents |
|---|---|---|
| Windows (x64) | `schachtel-setup-<version>-x86_64.exe` | VST3, CLAP, standalone app, preset importer |
| macOS (beta) | `schachtel-<version>-macos-beta.zip` | CLAP, VST3, Audio Unit, standalone app |
| Linux (unofficial) | `schachtel-<version>-linux-x86_64-unofficial-no-editor.zip` | CLAP without the editor |

The installers are not yet code-signed, so Windows and macOS display a one-time warning. The
steps below explain how to proceed.

<details open>
<summary><b>Windows</b></summary>

1. Run `schachtel-setup-<version>-x86_64.exe`. Components you don't need can be deselected.
2. If SmartScreen shows "Windows protected your PC", select **More info**, then **Run anyway**.
3. Restart your DAW and rescan plugins.

To upgrade, run the new installer over the existing installation.

</details>

<details>
<summary><b>macOS</b></summary>

1. Unzip `schachtel-<version>-macos-beta.zip`.
2. Double-click `install.command`. If macOS refuses to open it, right-click it, choose **Open**,
   then **Open** again. The script copies the CLAP, VST3, Audio Unit and standalone app into your
   user folders; no administrator password is needed.
3. Restart your DAW and rescan plugins.

To install manually, copy the items to `~/Library/Audio/Plug-Ins/CLAP`, `~/Library/Audio/Plug-Ins/VST3`
and `~/Library/Audio/Plug-Ins/Components`, then clear the quarantine flag on each, for example:

```bash
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/schachtel.clap
```

</details>

<details>
<summary><b>Linux (unofficial)</b></summary>

Unzip the archive and copy `schachtel.clap` to `~/.clap/`. This build has no editor window (the
host shows its generic parameter view) and is untested on most distributions. Use a host with
CLAP support, such as Bitwig Studio or Reaper.

</details>

> [!IMPORTANT]
> The VST3 and Audio Unit versions load `schachtel.clap` at runtime, so the CLAP must remain
> installed alongside them. The installers handle this automatically.

**Ableton Live:** open Settings → Plug-Ins, enable **Use VST3 Plug-In System Folders** and select
**Rescan**. schachtel then appears under Browser → Plug-Ins → beatsexuell.

If the plugin does not appear, see [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

## Getting started

1. Insert schachtel on a MIDI or instrument track in your DAW.
2. Open the plugin window (macOS and Windows) and choose a sound from the **preset box** in the
   header; the arrows step through the list.
3. Play. **Double-click** any value to type an exact number.
4. With an MPE controller, enable MPE to give every finger its own pitch, slide and pressure.

Every parameter, with its range and default, is listed in [docs/PARAMETERS.md](docs/PARAMETERS.md).

## Presets and import

Factory presets are stored in [`assets/presets/`](assets/presets) as `.schachtel` files: plain
JSON, identical in every host and in the standalone app. They are built into the plugin and
available from the preset box.

The preset importer converts Vital `.vital` and Serum 2 `.SerumPreset` files into schachtel
presets and reports what was mapped, approximated or omitted. Imported presets closely approximate
the original rather than reproducing it exactly. The importer works on files you have saved
yourself and exists for interoperability only ([docs/IMPORT.md](docs/IMPORT.md)).

## Compatibility

schachtel follows a written [versioning policy](docs/VERSIONING.md). Since 0.2.0, parameter IDs,
ranges, option lists and defaults are frozen, and every version reads presets from all earlier
versions. An automated test guards this promise on every build. Fixes that change the sound of an
existing preset are marked **(sound)** in the [changelog](CHANGELOG.md) and the release notes.

## Building from source

Requirements: Rust stable ([rustup.rs](https://rustup.rs)). On Linux, first install the system
packages listed in [BUILDING.md](BUILDING.md).

```bash
git clone https://github.com/Beatsex/schachtel.git
```

```bash
cd schachtel
```

```bash
cargo xtask bundle schachtel-plugin --release
```

This produces `target/bundled/schachtel.clap`. VST3 and Audio Unit builds (via
[clap-wrapper](https://github.com/free-audio/clap-wrapper)), the standalone app and the installers
are covered in [BUILDING.md](BUILDING.md) and [docs/COMMANDS.md](docs/COMMANDS.md).

### Repository layout

| Path | Contents |
|---|---|
| `crates/schachtel-dsp` | DSP building blocks: oscillators, filters, FFT, effects (no plugin types) |
| `crates/schachtel-engines` | The five oscillator engines, voices, MIDI/MPE, arpeggiator |
| `crates/schachtel-core` | The synthesizer: everything audible, every parameter, presets, file loading |
| `crates/schachtel-plugin` | Thin CLAP and standalone adapter and the editor bridge (nih-plug) |
| `crates/schachtel-import` | Vital and Serum 2 preset import |
| `crates/schachtel-render` | Offline rendering for tests and listening checks |
| `ui/editor` | The editor (HTML/CSS/JS in a webview); design language in [DESIGN.md](DESIGN.md) |
| `assets/` | Factory presets, impulse responses, README artwork |
| `installer/` | Windows, macOS and Linux packaging and license notices |
| `wrapper/` | VST3 and Audio Unit build via clap-wrapper |

## Documentation

| Topic | Document |
|---|---|
| Architecture: voices, FM/PM/AM, engines | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| Sound-design feature set | [docs/SOUND_DESIGN.md](docs/SOUND_DESIGN.md) |
| MPE | [docs/MPE.md](docs/MPE.md) |
| Parameter reference | [docs/PARAMETERS.md](docs/PARAMETERS.md) |
| CPU budgets and real-time rules | [docs/PERFORMANCE.md](docs/PERFORMANCE.md) |
| Preset import | [docs/IMPORT.md](docs/IMPORT.md) |
| Editor design language | [DESIGN.md](DESIGN.md) |
| Building and troubleshooting | [BUILDING.md](BUILDING.md), [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) |
| Release history | [CHANGELOG.md](CHANGELOG.md), [release notes](docs/release-notes/) |
| Versioning and compatibility | [docs/VERSIONING.md](docs/VERSIONING.md) |

## Roadmap

schachtel 0.2.1 is the current public beta. Version 1.0 is defined in the
[1.0 specification (#29)](https://github.com/Beatsex/schachtel/issues/29) and tracked in the
[roadmap (#14)](https://github.com/Beatsex/schachtel/issues/14); open work per milestone is listed
in [docs/STATUS.md](docs/STATUS.md). A Max for Live edition built on the same core is planned after
1.0 ([docs/LIVE_EDITION.md](docs/LIVE_EDITION.md)).

## Support

- **Bugs and crashes:** open an [issue](https://github.com/Beatsex/schachtel/issues/new/choose)
  and include your operating system, DAW, plugin format and schachtel version.
- **Questions and ideas:** use [Discussions](https://github.com/Beatsex/schachtel/discussions).
- **Diagnostics and crash logs:** see [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

To be notified of new versions, select **Watch → Custom → Releases** on the repository page.

## Contributing

Contributions are welcome; please read [CONTRIBUTING.md](CONTRIBUTING.md) first. In summary: sign
off every commit (`git commit -s`, [DCO](https://developercertificate.org/)), keep the audio thread
real-time safe, include before/after benchmark results for audio changes, and do not add
third-party presets, wavetables or samples. Editor changes follow [DESIGN.md](DESIGN.md). All
participants are expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

Copyright © 2026 beatsexuell and contributors.

- **Source code:** [GPL-3.0-or-later](LICENSE). schachtel is free software: you can redistribute it
  and/or modify it under the terms of the GNU General Public License as published by the Free
  Software Foundation, either version 3 of the License, or (at your option) any later version. It
  is distributed WITHOUT ANY WARRANTY.
- **Factory presets** (`assets/presets/`), including embedded wavetable data:
  [CC0 1.0](assets/presets/LICENSE). The code that generates the built-in wavetables is part of the
  program (GPL).
- **Factory impulse responses** (`assets/impulse-responses/`): each file under its own license
  (CC0 or CC BY-SA 4.0); authors and sources in
  [ATTRIBUTION.md](assets/impulse-responses/ATTRIBUTION.md) and [docs/LICENSES.md](docs/LICENSES.md).
- **Documentation** (`docs/`): [CC BY 4.0](docs/LICENSE.md).
- **Fonts** used in the editor and README artwork: Geist, Geist Mono and Instrument Serif under the
  [SIL Open Font License 1.1](ui/editor/fonts/).
- **Third-party components:** see [docs/LICENSES.md](docs/LICENSES.md).

# schachtel

schachtel is a free polyphonic synthesizer for your DAW. Each of its 16 voices has three oscillators, a
sub oscillator and noise. Every oscillator can run a wavetable, granular, spectral, stretch or sampler
engine, and they can modulate each other with FM, PM and AM. It plays with MPE and imports Vital and
Serum 2 presets. It comes as a CLAP, VST3 and Audio Unit plugin and as a standalone app.

schachtel is in public beta: expect rough edges, and please report them (see "Reporting problems").

## What is inside

- **Oscillators:** wavetable (unison up to 16, warps, spectral warps), sampler, granular, spectral
  and stretch engines. Drop audio files (WAV, AIFF, FLAC, MP3, Ogg) on an oscillator to use them as
  samples or wavetables, or draw and edit a table in the built-in wavetable editor (live audition,
  3D view, drag to reorder frames); tables are saved inside the preset.
- **Filters:** two per voice, in serial, parallel or split routing. Types include ladder, Moog,
  Acid (modelled after the TB-303 diode ladder), SVF, comb, formant, phaser, shelf, bell and dual,
  with drive, slope and keytrack.
- **Effects:** a 10-slot rack plus two send buses. 15 modules, including distortion, multiband
  compressor, compressor and limiter, EQ, filter, chorus, flanger, phaser, delay, reverb,
  convolution, frequency shifter, Hyper/Dimension, utility and splitter. Most modules can be used
  twice. Convolve supports mono, stereo and true-stereo impulse responses; factory rooms and plates
  (six HybridReverb2 rooms, four Dragonfly plate and tank renders) come with the convolution
  update (#70).
- **Analog character:** the six analog-named wavetables (Analog Mini, Juno Saw, Oberheim Tri-Saw,
  MS Sync, Hoover Detune, Acid Reese) are rebuilt from the waveforms of the instruments they are
  named after, and the global **Drift** control adds the slow pitch and position wander of real
  oscillators (zero cost at 0).
- **Modulation:** 8 LFOs (drawable shapes), 6 envelopes, 8 macros, a 64-slot mod matrix and full
  MPE.
- **Play:** arpeggiator and 32-step sequencer, mono, legato and glide, a built-in output limiter.
- **Import:** Vital and Serum 2 presets and wavetables.

## Download and install

All downloads are on the [Releases page](https://github.com/Beatsex/schachtel/releases). Open the
newest release and look under "Assets". The installers are not signed yet, so Windows and macOS warn
you once; the steps below get past that.

### Windows (x64)

1. Download `schachtel-setup-<version>-x86_64.exe` and run it. It installs the VST3, the CLAP, the
   standalone app and the preset importer; you can untick parts.
2. If SmartScreen says "Windows protected your PC", click **More info**, then **Run anyway**.
3. Restart your DAW and rescan plug-ins.

### macOS (beta zip)

1. Download `schachtel-<version>-macos-beta.zip` and unzip it.
2. Double-click `install.command`. If macOS refuses, right-click it, choose **Open**, then **Open**
   again. It copies CLAP, VST3, Audio Unit and the standalone app into your user folders (no
   password needed).
3. Restart your DAW and rescan plug-ins.

Manual fallback: copy the items to `~/Library/Audio/Plug-Ins/CLAP`, `.../VST3` and `.../Components`
(Audio Unit), then clear the quarantine flag, for example:

```bash
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/schachtel.clap
```

Do the same for the other items you copied. More in [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

### Linux (unofficial)

Download `schachtel-<version>-linux-x86_64-unofficial-no-editor.zip`, unzip it and copy
`schachtel.clap` to `~/.clap/`. This build has no editor window (your host shows its generic
parameter view) and is untested on most distributions. Use a host with CLAP support, such as Bitwig
or Reaper.

### Notes for VST3 and Audio Unit

The VST3 and the Audio Unit load `schachtel.clap` at runtime, so the CLAP must stay installed next to
them. The installers do this for you.

**Ableton Live:** Settings → Plug-Ins → turn on "Use VST3 Plug-In System Folders" → Rescan. Then
Browser → Plug-Ins → beatsexuell → schachtel, and drag it onto a MIDI track.

Plugin not showing up? See [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md). Want to build it
yourself? See [BUILDING.md](BUILDING.md).

## Quick start

1. Add schachtel to a MIDI or instrument track in your DAW.
2. Open the plugin window (macOS and Windows) and pick a sound in the **preset box** in the header
   (arrows step through the list).
3. Play. **Double-click** any value to type an exact number.

The editor comes in the Bone, Obsidian, Dark and Vellum themes (Settings, top right). Every parameter
with its range and default is listed in [docs/PARAMETERS.md](docs/PARAMETERS.md).

## Presets

Factory presets live in `assets/presets/*.schachtel` (plain JSON, the same format in every host and in
the standalone app). They are built in: use the header's preset box. The preset importer reads Vital
`.vital` and Serum 2 `.SerumPreset` files and turns them into schachtel presets plus a report of what
was mapped, approximated or dropped. The importer is an approximation, not an identical copy of the
sound.

## More documentation

[CHANGELOG.md](CHANGELOG.md) · [docs/PARAMETERS.md](docs/PARAMETERS.md) ·
[docs/IMPORT.md](docs/IMPORT.md) · [docs/COMMANDS.md](docs/COMMANDS.md) (developer commands) ·
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)

## Reporting problems

- Bug or crash: open an [issue form](https://github.com/Beatsex/schachtel/issues/new/choose). Say
  which OS, DAW and plugin format you use, and the schachtel version.
- Questions and ideas: [Discussions](https://github.com/Beatsex/schachtel/discussions).
- What to attach, and where crash logs are: [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md).

## Stay up to date

To get notified about new versions, open the repository on GitHub and choose **Watch → Custom →
Releases**.

## License

Copyright (c) 2026 beatsexuell and contributors.

- **Code:** [GPL-3.0-or-later](LICENSE). schachtel is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. It is distributed WITHOUT ANY WARRANTY.
- **Factory presets** (`assets/presets/`), including any wavetable data embedded in them: [CC0 1.0](assets/presets/LICENSE), no rights reserved. The code that generates the built-in wavetables is part of the program (GPL).
- **Documentation** (`docs/`): [CC BY 4.0](docs/LICENSE.md).
- **Third-party components** and their licenses: [docs/LICENSES.md](docs/LICENSES.md).
- **Contributions** are accepted under the project license with a [DCO](https://developercertificate.org/) sign-off (`git commit -s`); see [CONTRIBUTING.md](CONTRIBUTING.md), the [Code of Conduct](CODE_OF_CONDUCT.md) and the [versioning policy](docs/VERSIONING.md).

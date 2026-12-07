# Changelog

All notable changes to schachtel are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the
[versioning policy](docs/VERSIONING.md). Fixes that change the sound of an existing preset are
marked **(sound)**.

## [Unreleased]

### Added

- Sub oscillator: Rounded Rect and 25 % Pulse waveforms, octave range -4..+4, continuous Coarse
  (±24 semitones, also a mod-matrix target "Sub Pitch"), pitch source Osc 1 or the played note,
  start phase, and phase modes Retrigger / Contiguous / Random. Existing presets sound the same.
- Drop audio on a wavetable oscillator to load it as a wavetable. Drop zones on the display pick
  how it is cut into frames: Auto, Pitch avg, Pitch follow (tracks vibrato and bends), Zero snap,
  Single cycles (one frame per file), FFT 512 / 2048 (spectral import), or load it as a sample and
  switch the oscillator to Sampler, Granular or Spectral.
- Samples and wavetables load from AIFF, FLAC, MP3 and Ogg Vorbis as well as WAV.
- Granular oscillator: seven more grain windows (Welch, Blackman-Harris, Sinc, Triangle, Trapezoid,
  Exp Dec, Exp Dec Rev) with window amount and skew, random length, level, window amount and skew
  per grain, Reverse Grains, density modes Free / Sync / Grains, length modes Free / Sync / Percent,
  Jump Start, Max Grains, scan range up to ±800 %, scan reverse, key tracking, tempo lock and
  bar-synced scan, a scan loop region (Forward / Ping-Pong) with Loop Grains and crossfade, and grain
  unison with start offset, span and spawn patterns. The pool grows to 256 grains for unison at High
  quality. All new controls are on the Granular engine's More page.
- Spectral oscillator: scan range up to ±400 %, scan reverse, key tracking, tempo lock and
  bar-synced scan; a loop region over the sample (Forward with crossfade, or Ping-Pong) using the
  oscillator's Loop In / Out / Fade; Transients, which keeps attacks sharp under Blur; and a
  spectral filter (Low Pass, High Pass, Band Pass, Notch, Comb, Formant, or Wavetable, which uses
  the harmonics of the current wavetable frame as the filter curve) with cutoff, sharpness and mix.
  All new controls are on the Spectral engine's More page.
- Wavetable editor (first part): EDIT next to the wavetable menu opens the osc's frames. Draw on the
  wave (pencil or line), set harmonics 1-128 by dragging, add, remove and reorder frames, frame
  operations (normalize, invert, reverse, basic shapes, smooth, zero phases), morph the first to the
  last frame into N frames (crossfade or spectral), undo. APPLY embeds the table in the preset, so it
  travels with it; older versions play the default table instead (and drop the embedded frames if
  they save the preset again). An embedded table adds up to about 2.8 MB per oscillator to the
  preset and to the DAW project.
- "WT" button on a loaded sample: cuts the oscillator's sample into a wavetable and switches the
  oscillator from Sampler, Granular or Spectral to Wavetable (multi-zone maps use the first zone).

### Changed

- **(sound)** The oscillator's Unison, Detune, Width, Stack, Curve and Blend now also apply to the
  Granular engine (one grain per unison voice). Presets that left Unison above 1 on a granular
  oscillator get thicker; set Unison to 1 for the old sound.

### Fixed

- **(sound)** Wavetable files whose single cycles are longer than 2048 samples are now resampled
  in the frequency domain, so high harmonics no longer fold back as aliasing.

## [0.2.0] - unreleased

First public beta. From this version on, parameter IDs, ranges, options and defaults are frozen
(see [docs/VERSIONING.md](docs/VERSIONING.md)), so projects and presets made with 0.2.0 keep
working in later versions.

### Added

- Polyphonic synthesizer with 16 voices; each voice has three oscillators, a sub oscillator and
  noise.
- Five oscillator engines, selectable per oscillator: wavetable (frame morph, unison up to 16 with
  stack, two warp slots, spectral warps), sampler (key/velocity zones, loops), granular, spectral
  (STFT resynthesis with freeze, shift and tilt) and stretch (extreme time-stretch with freeze and a
  spectral chain).
- FM / PM / AM between the oscillators, self-feedback, hard sync, and 2x oversampling for FM
  voices; Eco / Normal / High quality setting.
- Two filters (ladder, Moog, acid, SVF, comb, formant, phaser, shelf, bell, dual and more) in serial,
  parallel or split routing, with drive, slope, keytrack and stereo spread.
- Modulation: 8 LFOs (drawable shapes, chaos, sample-and-hold, tempo sync), 6 envelopes, 8 macros,
  a 64-slot mod matrix with aux sources and drawable curves, and full MPE (pitch, slide, pressure,
  strike, lift) with a non-MPE fallback.
- FX rack with 10 reorderable slots (distortion, multiband compressor, compressor/limiter, EQ,
  filter, chorus, flanger, phaser, delay, reverb, convolution, frequency shifter, Hyper/Dimension,
  utility, splitter) and two FX buses with sends.
- Arpeggiator and 32-step sequencer with two modulation lanes.
- Preset import for Vital (`.vital`) and Serum 2 (`.SerumPreset`) presets and WAV wavetables, with
  a report of what was mapped, approximated or dropped.
- Editor window on macOS and Windows with four themes (Bone, Obsidian, Dark, Vellum).
- 46 factory presets in six genre banks.
- Output safety limiter at -0.3 dBFS that also removes NaN/Inf samples.
- Formats: CLAP, VST3 and Audio Unit plugins and a standalone app. Windows installer, macOS beta
  zip with an install script, and an unofficial Linux CLAP zip without editor.

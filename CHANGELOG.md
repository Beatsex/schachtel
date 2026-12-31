# Changelog

All notable changes to schachtel are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the
[versioning policy](docs/VERSIONING.md). Fixes that change the sound of an existing preset are
marked **(sound)**.

## [Unreleased]

### Changed

- Serum 2 import: the Mod Wheel was read as Env 1 and Env 2–4 were shifted by one. Fixed; Velocity, Note, Aftertouch, Random, Pitch Bend, MPE Y/Z and Release Velocity now import as mod sources, plus free delay times and the distortion filter.
- **(sound)** Serum 2 import takes over more settings: modulation of noise, sub, fine tune,
  envelope times and LFO rates, the multiband compressor band gains, the EQ bands, the Convolve
  module, the frequency shifter, the utility module, the reverb predelay and the FM-from-noise
  warps. Re-import a preset to get them.
- **(sound)** Serum 2 import: `FXRack1/2` now fill the two FX buses (FX list, order, per-FX settings)
  and the Osc sends come from `RoutingSlot<n>.kParamFXBus<b>Level`. An `FXComp` without
  `kParamMultiband` is a single-band compressor (Serum stores only non-defaults), so presets that
  were imported with an OTT multiband in its place now get the Compressor. FX parameters are read
  from their real place (`FX<Name>.plainParams`), so switched-off modules arrive switched off.
  Splitter L/H and L/M/H entries import with their crossovers, and the modules that follow are put
  on lanes A/B/C by their per-band counts. Compressor threshold uses the manual's 0 %…100 % =
  0…−120 dB scale (curve estimated). Parameters we cannot map yet are listed in the import report (#95).
- Serum 2 import no longer hangs on presets that decompress to more than the pipe buffer (64 KB).
- Reverb models: all eight delay lines now move with their own slow LFO and Hermite-interpolated
  reads (smoother tail, no ticks), depth follows Size and glides when Spin changes. Classic at
  Spin 50 % is unchanged. Costs about 4 % more CPU in the reverb Swirl bench row.
- **(sound)** Wavetable oscillators keep their highs: three band-limited levels per octave instead
  of one, so the top harmonic always sits above about 19 kHz at 48 kHz (before: 12 to 24 kHz
  depending on pitch, 14 kHz at A1). The sound below 10 kHz is unchanged. Tables use about 1.8×
  the memory (about 10.5 MB instead of 5.8 MB for a 64-frame table); the Granular wavetable
  source uses a few percent more CPU.
- LFO Smooth shows its time in ms (0 to 121 ms) instead of percent.
- Wavetable phase warps use less CPU (about a quarter less on the HP Glitter Supersaw preset).
  The sound is unchanged.

### Added

- **Arp and sequence clips (Serum 2 parity, Wave 6):** 12 clips per patch. Clip 1 is the existing
  Arp and Sequencer; clips 2 to 12 each store their own mode, rate, octaves, gate, swing, latch,
  retrigger, length and 32 steps in the preset. Switch with the new `clip_active` automation
  parameter or with key-switch notes (`clip_key_switch`, from `clip_key_base`, default C1; they do
  not sound). `clip_quant` makes a switch land at once, on the next step or on the next bar; a new
  clip starts at its first step. Presets without clips play as before.
- **Note clips:** every clip slot can instead hold a note list in beats (`note_clips` in the
  preset): each note has a start, a length and the held key it plays (0 = the lowest held key, the
  next keys follow, past the last key it wraps up an octave). The loop length is 1 to 64 beats; the
  clip restarts when a chord starts and follows the host tempo. A small grid in the Clips card adds
  and removes notes (16th steps, 1 to 8 beats); Copy, Paste and Clear take the notes along.
  A note clip can also run in Chord mode (every note plays all held keys; notes that start together
  make one chord) and carry strum areas: a chord that starts inside an area is spread over the held
  keys, up (lowest first) or down (highest first), 1/32 beat apart. Both are stored in the preset.
  In the Clips card a Chord button and a Strum lane under the note grid set them: click a step to
  cycle off, strum up, strum down. Importing a Serum 2 preset fills the slots from `ArpClip0` to
  `ArpClip11` including the Strum lane; steps below the first key are not imported and show up in
  the import report.
- Spectral oscillator: two warp slots per oscillator (Off, Shift, Stretch, Smear, Comb, each with an
  amount), spectral unison (Spectral Unison switch, Span, Warp 1/2 spread; up to 8 lanes, 4 in
  Eco quality) and 12 new mod targets (both warp amounts, spectral filter cut and mix). Unison is
  off by default, so existing presets sound the same. New controls are on the Spectral More page.
- Serum 2 import reads the audio, root note and transients of Spectral oscillators. Oscillator-level
  scan and loop settings are still reported as dropped.

- **Convolve:** user impulse responses can be converted to minimum phase (`ϕ Min`, real cepstrum off the audio thread, stored in the preset alongside SIZE); Pre-Delay can now sync to host tempo (`Sync` + division, main rack and both buses, clamped to 250 ms).
- Per-point LFO modulation: new targets LFO 1 to 10 POINT move one breakpoint of a custom LFO
  curve (the route's point number picks it). Global sources only (macros, mod wheel, bend, CC,
  voices). Costs nothing without such routes. Old presets are unaffected.
- Interface preferences in the settings popover: Env zoom (1×, 2×, 4×), LFO cycles (1, 2, 4, 8),
  graph grid (off, 4, 8, 16), optional mouse wheel on knobs, "double-click types" anywhere on a
  knob, and tooltips on or off. Stored per user, no effect on sound or presets.
- Preset browser: presets can carry several tags (typed in the Save dialog, shown and filtered in
  Browse; tag filters combine), a star marks favorites (new Favorites bank, key F on a row), and
  Audition plays a short C4 note, optionally on every preset you select.
- Drag a modulation source onto a knob to create a route: besides the Env and LFO tabs this now
  works for macros, MIDI CC A to D, velocity, note, random, mod wheel, bend, pressure, slide, lift
  and the sequencer sources (open "Sources" under the Matrix).
- Microtuning: drop a Scala `.scl` scale (and an optional `.kbm` keyboard map) on the editor to
  tune every note; the files are saved inside the preset. New A4 Reference parameter (400 to
  480 Hz) on the Global tab. 12-TET at 440 Hz sounds exactly as before. MTS-ESP is not included.
- **Unison Mode** (per oscillator, wavetable): besides Curve (Linear or Exp) the unison voices can
  follow Super (tight center, far outer voices), Inverse (outer voices bunched near the full detune)
  or Random (a new random detune for every voice of every note). **Unison Drift** lets every unison
  voice wander slowly and independently by up to about 8 cents; 0 % (the default) costs nothing and
  existing presets sound the same. A Serum 2 preset with Random detune imports as Random.
- **Quality Ultra** (Voice page, "Ultra (export)"): renders the oscillators (warps, sync, FM) and the filters at 2× or 4× the sample rate to remove the aliasing High still leaves. High CPU, meant for exports. Off (default) sounds exactly as before. A note keeps the setting it started with.
- Envelopes can be edited in the graph (Env 1–6): drag the points for delay, attack, hold, decay,
  sustain and release, and the filled midpoints to bend a segment. Shift = fine, double-click =
  default.

### Fixed

- **Reverb:** non-Classic models keep the attack on bar 1 / after reset instead of fading out for
  8 ms; automating Size on non-Classic models glides smoothly instead of stepping (Classic stays
  bit-exact); raising Mix back from 0 no longer replays the old frozen tail.
- Changing the editor size no longer crashes the host on Windows.
- **Editor:** switched-off toggles have an edge and brighter text, so they no longer look
  disabled; the output level bar has a neutral colour instead of Filter 1's; envelope title,
  envelope values and the Noise tab no longer collide; the smallest buttons (add and delete
  route, wavetable arrows) take a 24 px click.
- **Editor, keyboard:** route amount and output bars work from the keyboard (arrows, Shift =
  coarse, Page Up/Down, Home/End, Delete resets). Dialogs take the focus, close with Escape and
  give the focus back. A locked matrix no longer resets a bar on double-click.
- **Editor, readability:** no text below 11 px; effect and mixer arrows take a 24 px click;
  the selected effect row has enough contrast; pages have headings for screen readers.
- **Editor:** parameter changes from the host are drawn faster.

## [0.2.1] - unreleased

### Fixed

- Windows: playing with the computer keyboard (Ableton's computer MIDI keyboard, host shortcuts) keeps working after clicking in the plugin window. Text fields still take the keyboard.

### Added

- **Audio-rate LFOs:** new `lfo1_hi` … `lfo10_hi` switch per LFO runs its free rate 25x faster (0.5 to 1000 Hz). While a high-rate LFO is routed, the whole synth modulates at a 4-sample (2 above 250 Hz) control rate instead of 32 samples, so every target gets growl and audio-rate FM/AM/cutoff sidebands. Off by default; unrouted or switched off it costs nothing and sounds bit-identical. Ignored with tempo sync. Costs about 8x control-rate CPU while in use (`docs/PERFORMANCE.md`).
- **Signature FX Suite (Main, Bus 1 & Bus 2):**
  - **Disperser:** 32-stage `f64` ZDF TPT-SVF phase dispersion cascade with fractional stage crossfading, Pinch resonance, and stereo frequency spread.
  - **Resonator:** Tuned fractional-delay stereo waveguide resonator with MIDI keytracking, `Even`/`Odd` harmonic polarity, Comb-to-All-Pass `Tone` morphing, and 1-pole loop damping.
  - **Transient Shaper:** Differential fast/slow RMS envelope detector driving attack boost/cut, post-transient recovery pump, sustain shaping, and an optional C¹ rational soft clipper above `-0.9 dBFS`.
  - **Shaper Table:** 2× polyphase oversampled 1st-order ADAA waveshaper (`f64`) across 8 built-in multi-frame 2048-point transfer banks, `Clamp`/`Wrap` edge modes, drive, bias, and DC blocking.
  - **Tape Stop:** Deceleration and spin-up tape resampler using a 4.5 s stereo ring buffer, 16-tap Hann-windowed sinc interpolation, adjustable curve, and live catch-up crossfade.
  - **Filter Table:** Zero-latency 64-tap direct FIR + 7-partition 128-FFT overlap-add spectral filter across 8 built-in 2D log-frequency response banks with real-cepstrum `Minimum` and internal-aligned `Linear` phase modes.
- **Serum 2 Parity Wave 2 — extended phase warps** (`osc*_warp{1,2}_ext`, overrides the
  slot's legacy warp mode; amount and its mod target as before):
  - Self-contained modes: PD (Self), Asym +/−/±, Hard/Soft Clip, Diode, Tube, Sine/Linear Fold,
    Rectify, Zero-Square, Downsample, and key-tracked per-lane Low/High Pass.
  - Modulator-driven modes: FM (phase modulation) from Sub, Noise or Osc 1–3; TZ FM (linear
    through-zero) from Osc 1–3; AM (unipolar) and RM from Sub, Noise or Osc 1–3. They follow the
    FM matrix's index, oversampling and DC blocking, and stack with its routes.
- **Serum 2 Parity Wave 2 — oscillator section (#92):**
  - **Pitch Quantizer** (`oscN_pq_scale`, `oscN_pq_amt`): snaps the pitch modulation to 11 scales rooted on the played note. Off costs nothing.
  - **Scan Rate** (`oscN_scan`, target `Osc N Scan`): the wavetable position runs on from its set value and bounces at both ends.
  - **Phase Memory** (`oscN_phase_mem`) and the **Init Phase** mod target: a note starts where the last one stopped, or shifted by a modulator once at note-on.
  - Serum 2 import maps the warp menus `kFM_SUB`, `kRM_SUB`, `kAM_NOISE`, distortion and asymmetric warps, phase memory and the scan-rate destination.
- **Serum 2 Parity Wave 1, LFOs, DAHDSR Envelopes, Mod Matrix & Extended Filters:**
  - **LFOs 1–10 (Wave 1A):** Expanded LFO count to 10 (`lfo9`/`lfo10` + `Lfo9Rate`/`Lfo10Rate` targets + `L1`–`L10` bay tabs and Serum 2 importer mapping), added 2D Rössler chaos attractor and interactive 2D XY Path trajectory mode (with `Lfo{1..10}Y` secondary modulation sources), `Forward` / `Reverse` / `Ping-Pong` phase direction, `Mono` voice-shared mode, and `Anchor` DAW clock phase locking. Existing patches remain bit-identical.
  - **DAHDSR Envelopes & Mod Matrix (Wave 1B):** Added pre-attack `Delay`, peak `Hold`, Attack/Decay/Release curvature, Tempo Sync (`env*_sync`), and per-envelope `Legato` across Env 1–6; per-route independent `Rise` / `Fall` slew (`0–2000 ms`), auxiliary source `Aux Curve`, `Lock Matrix` UI toggle, global drawable `Velocity` and `Note` response curves, plus `Env{1..6}{Attack,Decay,Release}` targets and `Active Voices`, `Alt 1/2`, `Random 2`, `Discrete Random`, `Voice Index`, and `Fixed` sources.
  - **Extended Filters & Routing (Wave 1C):** Added 23 extended filter models (`Morph LBH/LPH/LNH/BPN`, `WSP`, `DJ Filter`, `Diffuser`, `MG Clean`, `EMS Ladder`, `MG Dirty`, `Dual Comb`, `Ring Mod`, `Sampled`, `Sampled -`, `French LP`, `German LP`, `Add Bass`, `Band Reject`, `Dist Comb`, `Scream`, `Flanger +/-`, `Allpass`) across Filter 1/2 and FX Filter (Main, Bus 1, Bus 2, and 2nd instances), `Clean` headroom mode, Filter output trim (`±24 dB`), `Flt{1,2}Morph`/`Level` & `Osc{1..3}FltBlend` mod targets, per-source `F1 ↔ F2 Blend` in `Both` routing mode, and `Flt Env Untie` so filter tails can ring past Env 1 release.
- **Serum 2 Parity Wave 3, sampler loops (3A-1, #93):** `Reverse` loop mode (plays to the loop
  end, then loops backwards; the loop-start seam crossfades into the audio after the loop end),
  chosen in the new `Loop Ext` menu on the sampler More page (`Classic` keeps the Loop menu;
  `Tailed` loops the second half, see below). New sample `End` marker, `Link`
  (loop-start modulation moves the loop end along and dragging Loop In moves Loop Out) and
  `Osc{1..3}LoopStart` mod-matrix targets (±the sample length). Existing presets render the same.
- **Serum 2 Parity Wave 3, noise plays a sample (3C, #93):** the Noise panel's `Smp` button
  switches the noise source from its color to a dropped audio file (stereo kept, Tone still
  applies): loop or one shot, Pitch (±48 st), Fine, keytrack (off = recorded pitch for every
  note), Start and a per-note random start (Rand). New `Noise Pitch` mod-matrix target (±24 st).
  The file is saved with the preset like osc samples.
- **Serum 2 Parity Wave 3, granular mod targets (3D, #93):** 12 new mod-matrix targets per osc
  for the granular engine: Density (±3 octaves), Size (±2 octaves), Spray, Reverse, Pitch Spread
  (±12 st), Pan Spread, Window Amount, Window Skew, and Length / Level / Window Amount / Window
  Skew randomness. Each voice gets its own values; they apply to the grains it starts next.
- **Serum 2 Parity Wave 3 — granular Manual mode and X/Y pad (3E-1, #93):** `Manual` on the
  granular More page stops the scan, so grains come only from Pos (automation, modulation or the
  pad). Dragging the granular display sets Pos (X) and, if chosen in the `Pad Y` menu, one more
  granular parameter (Y); the Y choice is saved with the preset.
- **Granular Slices** (`osc*_gr_slices`, 0 or 1 = off, up to 128): the source is cut into equal
  slices and the grain position snaps to the start of its slice, so Pos (or a modulation) steps
  through the slices.
- **Sampler Tailed loop mode** (Loop Ext = Tailed): the sample plays on and loops its second half
  (up to the End marker); the Loop Start / End knobs are ignored. This follows the public manual's
  description; the details it leaves open (seam crossfade, direction) are our choice.
- **Sampler Relative Loop and Exit Loop on Release** (`osc*_loop_rel`, `osc*_loop_exit`): Relative
  counts the loop points from the Start point to the sample end, so moving Start moves the loop;
  Exit lets a released note play on to the sample end instead of looping.
- The noise sample is saved inside the preset (stereo, up to 10 s and 3 MB as 16-bit), so the
  preset plays without the file. Longer files stay path-only.
- Serum 2 import: a granular oscillator's embedded audio (kept in the preset as 16-bit), root note,
  slice markers (as equal slices), pan spread, window skew and pitch spread; the granular mod-matrix
  destinations (Random Dir / Offset / Pan / Grain Length / Gain / Pitch, Density, Grain Length,
  Window Skew); the noise oscillator's sample name; `kTailed` imports as the Tailed loop mode.
  Density and grain length (BPM units), and the noise detune are listed in the report as not imported.

### Fixed

- Importing a large Serum 2 preset (embedded audio) no longer hangs: the zstd input is fed from a
  separate thread.
- Mod rings on the knobs: a knob that a mod-matrix route feeds shows a red arc as long as the
  route amount. Alt+drag on the knob (Shift = fine) or Alt+arrow keys change that amount without
  touching the knob's value.
- Editor theme **Slate** (Settings → Theme): layered blue-grey surfaces, sentence-case sans
  labels with mono kept for values, heavier knob arcs and filled displays.
- Editor theme **Canopy** (Settings → Theme): Slate's layout in forest greens with sky blue, sun
  gold and leaf green accents and a soft warm glow from below.
- Drag an Env or LFO tab onto any knob that can be modulated to add a route from that source
  (amount 50 %). While dragging, the knobs that can take it are marked.
- Filter 1 / Filter 2 "Stg" knob (Ladder LP types): saturates every ladder stage, not just the
  input, for a rounder, more analog resonance. At 0 % (the default) nothing changes and it costs
  nothing; fully on it costs about 1.7x the plain Ladder row.
- Analog Drift (Global page, Voicing & Glide, also a mod-matrix target): each oscillator's pitch
  wanders slowly (up to about 8 cents, plus 3 cents fixed per note) and the wavetable position
  moves a little, like an analog oscillator that isn't perfectly stable. Every voice and
  oscillator drifts on its own; unison lanes drift together. At 0 % (the default) nothing changes
  and it costs nothing.
- Sub oscillator: Rounded Rect and 25 % Pulse waveforms, octave range -4..+4, continuous Coarse
  (±24 semitones, also a mod-matrix target "Sub Pitch"), pitch source Osc 1 or the played note,
  start phase, and phase modes Retrigger / Contiguous / Random. Existing presets sound the same.
- FX buses: sends from the Filter 1 / Filter 2 outputs, and an output choice per bus (Out after the
  main rack as before, into the Main FX rack, or into the other bus).
- Direct Out (Mix page, OUT strip): sources routed to Direct skip the FX rack as well as the
  filters.
- Reverb: model types Plate, Hall, Vintage, Swirl and Cavern next to Classic, plus Spin (tail
  modulation), Diffusion, Low Cut, High Cut and Width. Switching the type fades the wet signal out
  and back in (the old tail is cleared). Classic at its defaults sounds exactly as before. Serum 2
  reverb types are imported.
- Utility: polarity invert for L and R, high-pass and low-pass (12 dB/oct, off at the end stops)
  and a balance pan. Toggles ramp over one block, so they don't click.
- EQ: Q per band, and the outer bands switch between shelf, peak and pass (high-pass on the low
  band, low-pass on the high band). A type change crossfades over 10 ms. Existing presets sound
  the same.
- Delay: separate left/right time scale (Offset L/R) with Link, a band-pass inside the loop, and
  a new mode "Tap > Delay" (a single tap at the left time feeding a repeating delay at the right
  time). Switches fade over 10 ms. Existing presets sound the same.
- Frequency shifter: Balance (from the shift as set to its mirror, both sidebands in between),
  Opposite direction for the right channel, a delay (free or synced, up to 1 s) with Blur inside
  the feedback loop for shifting echoes, and Retrig per note. Existing presets sound the same.
- Convolve: Pre-Delay (up to 250 ms), Attack (fade-in of the IR), Decay (fade-out, 100 % = none),
  Damp (highs die away faster along the IR) and IR Gain. Shape changes crossfade and the
  pre-delay glides, so changes don't click. Existing presets sound the same.
- Convolve: drop your own impulse response (WAV, FLAC or AIFF; mono, stereo or four-channel
  true stereo) onto a Convolve panel, in the main rack or either bus. A size menu (25 to 400 %)
  stretches the IR like a tape. The preset carries a copy of the IR (16-bit, up to 6 MB), so it
  plays on another computer without the file.
  Without an IR the built-in ones play as before.
- FX racks: a second instance of Distortion, Multiband, EQ, Chorus, Flanger, Phaser, Delay,
  Reverb, Frequency Shifter, Utility and Filter, in the main rack and both buses (for example two
  delays in series). Each has its own parameters (`fx_dly2_time`, `bus1_rev2_size`, …) and goes
  into the rack order as `delay2`, `reverb2`, …. Modulation-matrix targets stay on the first
  instance. Serum 2 presets with a repeated FX type import it into the second instance. An FX
  order that lists a module twice is now rejected.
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
- Wavetable editor: EDIT next to the wavetable menu opens the osc's frames. Draw on the wave with
  X/Y grid snap (pencil, line, sine, half/quarter sine, ramp up/down, smooth, noise, nudge) or
  toggle a 3D stacked view with frame scrubbing, draw harmonic levels and phases 1-128 (All / Odd /
  Even filter + harmonic ops: clear HF/LF, remove fundamental, saw/square, randomize, progressive
  fade, octave shift), select frame ranges with Shift+Click (drag thumbnails to reorder, drop an
  audio file onto a thumbnail to replace that single frame, copy/paste, delete, reduce/double, sort
  by centroid/peak/fundamental/RMS/reverse/shuffle), evaluate formulas across frames (`x`, `z`, `y`,
  `q`, `N` with presets), apply single/range/all ops (normalize, remove DC, invert, reverse,
  fade/x-fade edges, smooth, FFT low-pass, sample redux, remove fundamental, zero phases, basic
  shapes, PWM table), morph (crossfade, spectral, spectral zero-phase), LIVE auto-apply audition,
  undo, and export to 16-bit PCM or 32-bit float WAV with a `clm ` chunk in
  `Documents/schachtel/Wavetables`. APPLY embeds the table in the preset, so it travels with it;
  older versions play the default table instead (and drop the embedded frames if they save the
  preset again). An embedded table adds up to about 2.8 MB per oscillator to the preset and to the
  DAW project.
- "WT" button on a loaded sample: cuts the oscillator's sample into a wavetable and switches the
  oscillator from Sampler, Granular or Spectral to Wavetable (multi-zone maps use the first zone).

### Changed

- Slate is the default editor theme for new instances; projects that chose another theme keep it.
- The wavetable display draws the frames across the full width of the box.
- Editor: Filter 1 and Filter 2 share one rack column and switch with a tab bar; the filter
  routing (Serial / Parallel, Split) sits under the tabs. The oscillators get the freed width.
- Editor: FX modules show their pickers (lane, mode, shape …) as labelled rows on the left and
  their knobs in an even grid on the right; the Global page is a fixed grid of five cards.
- Editor: labels are written in sentence case (Bone, Obsidian, Dark and Vellum still show them in
  capitals); wavetable names keep their own spelling.
- **(sound)** The built-in wavetables Analog Mini, Juno Saw, Oberheim Tri-Saw, MS Sync, Hoover
  Detune and Acid Reese are rebuilt from the waveforms of the instruments they are named after
  (Minimoog, Juno DCO, SEM, MS-20, Alpha Juno PWM saw, TB-303 plus a Reese saw pair). Patches
  that use them sound different, and positions point to different shapes.
- **(sound)** Filter type Acid is rebuilt after the TB-303's diode ladder: the stages saturate on
  loud input, the bass holds when resonance goes up, and the resonance peak stays on the cutoff up
  to 15 kHz. Resonant settings keep their level; at resonance 0 the filter is about 5 dB quieter.
- **(sound)** The oscillator's Unison, Detune, Width, Stack, Curve and Blend now also apply to the
  Granular engine (one grain per unison voice). Presets that left Unison above 1 on a granular
  oscillator get thicker; set Unison to 1 for the old sound.

### Changed

- Delay: the delay lines are read with 4-point Hermite interpolation instead of linear, so
  repeats keep their highs (a 10 kHz tone lost about 2 dB per repeat before) and time changes
  sound cleaner. Ping-Pong, Tape and free-time delays in existing projects sound brighter.
- **(sound)** FM / PM / AM: an oscillator that receives FM goes through a 5 Hz DC blocker, so
  ratios like 1:2 in FM mode no longer leave an offset that pushes filters, distortion and the
  limiter off-center. It keeps running for 0.5 s after the last route ends and then fades out
  over 20 ms. Patches without FM routes are unchanged; FM patches lose their DC offset (and a
  little level below ~20 Hz).

### Fixed

- Editor: at the default window size the filter's Morph, Level and Slope controls, the envelope
  curve knobs, the LFO 10 tab and the LFO topology/direction pickers are no longer cut off.
- **(sound)** Wavetable files whose single cycles are longer than 2048 samples are now resampled
  in the frequency domain, so high harmonics no longer fold back as aliasing.
- **(sound)** Phase warps (Sync, Bend, Mirror, PWM, Quantize, Flip, Remap) now also apply when the
  oscillator renders sample by sample: Quality High, high notes at Normal, and at any quality with
  hard sync, oscillator feedback or upward FM/PM routes. Before, they were skipped there. Presets
  that use warps sound different in those cases (7 factory presets use warps: Supersaw Glide,
  Glitter Supersaw, Sugar Formant Pluck, Electroclash Rage Lead, Crushed Hyper Arp, Snappy Clav
  Keys, Sunlit Chime Arp).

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

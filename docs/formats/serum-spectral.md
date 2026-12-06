# Serum 2 Spectral oscillator — our notes

What Serum 2's **Spectral** oscillator mode does, which controls and modes it has, how presets store it, and how it
compares with schachtel's Spectral (and Stretch) engine. Written in our own words for interoperability (preset import,
`docs/formats/GAPS.md`). Companion to `serum-wavetables.md` (wavetable import, FFT import modes, spectral morph — not
repeated here), `serum-filters.md` and `serum-lfos-fx.md`. **No third-party presets, samples, wavetables or binaries
were downloaded or added for this note**, and no plug-in binary was inspected. Only short item names are quoted.

**Sources, in order of weight**
- **[S2M]** *Serum 2 User Guide*, plug-in v2.0.18, manual v1.0.3, 27 Apr 2025 — official PDF linked from
  https://xferrecords.com/manual/serum-2. Page numbers are the printed page numbers (page footer). The Spectral chapter
  is "Using Spectral Synthesis", p.104–122; it points to the Sample chapter (p.71–80) and the wavetable warp list
  (p.49–56) for shared features.
- **[S2N]** *What's New in Serum 2*, manual v1.0.0, 17 Mar 2025 — official PDF,
  https://static.xferrecords.com/Serum%202%20What's%20New.pdf (page numbers = the "What's New in Serum 2 *n*" footer).
- **[S1M]** *Serum* manual v1.0.1 (third-party-hosted copy, see `serum-filters.md`). Used only to check that Serum 1
  (1.0.1) has **no** Spectral oscillator: its only FFT features are the wavetable editor's FFT area, spectral morph and
  FFT import [S1M p.46, p.57].
- **[S2F]** `docs/formats/serum2.md` (13 user-saved Serum 2.0.22 presets, black-box; 2 of them use a Spectral osc) and
  `crates/schachtel-import/src/serum2.rs` (what the importer does today).
- **[CODE]** schachtel, read Dec 2026: `crates/schachtel-engines/src/spectral.rs`, `crates/schachtel-engines/src/stretch.rs`,
  `crates/schachtel-dsp/src/stft.rs`, `crates/schachtel-core/src/params.rs`, `crates/schachtel-core/src/synth.rs`,
  `crates/schachtel-core/src/mod_matrix.rs`, `docs/STATUS.md` (M4, M4c, M4d), `docs/formats/GAPS.md`.
  `docs/COMPARE_SERUM2.md` has no Spectral-specific rows.
- Where a line relies on general knowledge rather than the manuals it says **(secondary)**; anything the sources leave
  open is **UNVERIFIED**.

Effort in the gap table: **S** = hours to a day, reusing existing code · **M** = new DSP block or editor piece, days ·
**L** = new subsystem, a week or more. Registry changes follow CLAUDE.md: IDs and choice lists are frozen from the
public beta v0.2.0 on (ticket #21), so new behaviour comes as **new parameters**; v0.1.0 is current, so ranges and
option lists can still be fixed now if decided before the freeze.

## 1. What it is

- One of five oscillator modes for OSC A/B/C (Wavetable, Multisample, Sample, Granular, Spectral), picked from the
  oscillator header menu [S2M p.104; S2N p.5–6]. New in Serum 2; Serum 1 (1.0.1) has nothing like it [S1M].
- Model: analysis/resynthesis of a **loaded sample's** spectrum, "with independent control over time and pitch"
  [S2N p.6; S2M p.104]. The manual describes it in general terms only (break the sound into partials, then shift, add,
  remove or filter them) and warns it "can be CPU intensive" [S2M p.104].
- **FFT size, hop/overlap, window and latency are not documented** anywhere in [S2M] or [S2N]; there is no user FFT-size
  control in the chapter. The only hints at the algorithm are the **Phase Lock** and **Transients** options (§2.3), which
  point to a phase vocoder with phase locking and transient handling **(secondary reading, UNVERIFIED)**. The global
  Quality menu (Draft 1× / High 2× / Ultra 4× oversampling) [S2M p.319] does not say whether it changes the Spectral osc.
- Source material: a sample from the menu (factory "tonal and non-tonal" sets), **Load Sample** from disk, or a **Serum
  wavetable loaded as a sample**; a sample already chosen in Sample or Granular mode carries over [S2M p.105]. Spectral
  can also convert its sample into a wavetable (**Switch to Wavetable**, same import options as the wavetable editor —
  see `serum-wavetables.md`) [S2M p.122].
- Pitch: with the oscillator's pitch tracking off, Spectral (like Sample/Granular/Multisample) plays C3 = MIDI 60; a
  separate **Pitch Bend Tracking** toggle (Sample, Granular, Spectral only) decides whether bend still moves it
  [S2M p.35–36]. The OCT/SEM tuning modes (semitones, harmonics, ratio, MTS-ESP step) are oscillator-wide [S2M p.30].

## 2. Controls and modes

### 2.1 Display [S2M p.105–110]
| Element | What it does |
|---|---|
| Spectrogram | Spectral picture of the loaded sample; drag up/down to zoom; fully zoomed out when both start and end markers are visible [p.106] |
| Start / End markers | Sample playback start and end, dragged on the display [p.106] |
| **Hi / Lo frequency markers** | Two markers right of the spectrogram set a high and low frequency limit (a band-pass on the spectrum). Right-click menu: **Smooth** (4th-order Butterworth edges instead of hard edges) and **Post Warp** (apply the Hi/Lo limits after the spectral warps). Both markers are mod targets (drag a source onto them) [p.107] |
| Waveform display | Optional time-domain view under the spectrogram (context menu toggle) [p.108] |
| Loop markers + LS / LE fields | Blue loop start/end markers; loop end before loop start reverses the loop direction; loop points stay inside start/end [p.110] |
| Crossfade handle | Loop crossfade amount, drawn as a curve [p.110] |
| **X\|Y dot** | Optional red dot (context menu). X = playback position in Manual mode; **Y axis menu**: None, Level, Warp, Warp 2, Spec Flt Cutoff, Spec Flt Wet/Dry, Freq Lo, Freq Hi, then a choice of how Y is modulated (menu items not described) [p.109, p.114–115] |

### 2.2 Sample operations, slicing, loop menu (shared with Sample mode)
- Context menu operations "also available" in Spectral: marker animation, zoom to start/end, snap (off / zero / beats /
  loop), **Fade Edges** 1–128 ms, **Normalize**, **Reverse**, **Trim** (all non-destructive, undoable), Reload Sample
  [S2M p.71–73, p.108].
- **Slicing** Off / Auto (threshold line) / Manual (drag, add, remove slices); slice options Play Slice to End, Play
  Single Slice (a "single slice" mod destination picks the slice), Root Note C-1…C8, Send to Selected Clip, Auto-Sync to
  Clip. "Identical in Sample, Granular, and Spectral" [S2M p.74–76].
- **Loop menu**: One-shot, Fwd Loop, Rev Loop, Fwd/Rwd Loop, Tailed, plus switches Relative Loop, Link Loop Length,
  Exit Loop on Release [S2M p.77–78], and for Spectral additionally **Manual** mode: the playhead stops scanning, SCAN
  becomes the X position of the X|Y dot, position is set only by automation/modulation; no slicing in Manual
  [S2M p.109]. [S2N p.8] adds "forward-reverse looping tails for real time stretching", also in Spectral.

### 2.3 Knobs [S2M p.116–121]
| Control | Meaning |
|---|---|
| **SCAN** | Playback speed and direction through the sample (time, independent of pitch). The Granular chapter states negative = backwards, 0 = playhead stopped [p.99]; for Spectral this is implied, **UNVERIFIED**. Scan menu: **Range** ±200 % (default) / ±400 % / ±800 %; **Reverse** (automatable, modulatable); **Key Track** (scan rate follows note pitch); **Lock Scan Rate (to Tempo)**; **Sample Length to BPM** (SCAN becomes **RATE** in beats/bars, so loops keep host tempo while the key changes pitch) [p.116–117] |
| Phase Lock (scan menu) | Adjusts FFT phases to reduce phase change between FFT blocks — less smear, for tonal material [p.117] |
| Transients (scan menu) | Preserves transients that FFT processing would smear — for drums/loops [p.117] |
| **CUT** | Cutoff of the **spectral filter** [p.117] |
| **FILTER** (display) | The spectral filter's shape: (a) **Curve Filter** — a drawable mask in a dialog (double-click add/remove point, drag curve handles, Alt for grid snap / all curves, box select, GRID field) [p.118–119]; (b) **filter presets** from a menu in that dialog, savable, "Default" resets [p.120]; (c) a **wavetable as the filter curve** via right-click (not editable; thumbnail shown) [p.120–121]. How CUT and the mask combine (shift of the mask along frequency? scale?) is **UNVERIFIED** |
| **MIX** | Wet/dry of the spectral filter [p.121] |
| **WARP** (×2) | Warp mode menu + depth knob, `< >` arrows. The chapter refers to the wavetable warp list [p.121 → p.49–56] (Sync, Bend, PWM, Asym, Flip, Mirror, Remap 1–4, Quantize, Odd/Even, LPF/HPF, 16 distortion shapes, FM/PD/AM/RM from other sources, Swap Warps). Presets, however, show a **spectral-only item `kSpectralShift`** in a Spectral osc [S2F], so the Spectral warp menu is **not** the wavetable list; its real contents are **UNVERIFIED** (needs a screenshot). Two slots exist: unison has WARP 1 / WARP 2 spread and the X|Y Y-axis offers Warp and Warp 2 [p.113, p.115] |
| **UNISON** + settings | Voice count; MODE Linear / Super / Exp / Inv / Random; STACK; DETUNE; BLEND (default 75 %); WIDTH; RANGE; **SPAN** (fixed start-position offset per unison voice); **START** (random start offset per voice); **WARP 1 / WARP 2** spread of warp amount across voices [p.111–113] |
| PAN, LEVEL | Stereo placement, output level [p.121] |

### 2.4 Mod targets
Any control can take a mod source by drag-and-drop (general Serum rule). The chapter names explicitly: Hi and Lo
frequency markers [S2M p.107], the X|Y dot (position and the chosen Y parameter) [p.109, p.114], Reverse [p.116], and via
the Y axis also Level, Warp 1/2, spectral filter cutoff and wet/dry, Freq Lo/Hi [p.115]. Presets show destinations
"spectral osc warp 1/2" and osc scan rate [S2F]. Every knob in §2.3 is presumably a destination; the exact
`destModuleParamName` strings are **UNVERIFIED**.

## 3. How presets store it [S2F]

- The osc's `Oscillator<n>.plainParams.kParamType` = `kOsc_Spectral` selects the mode; generic osc keys (volume, octave,
  semi, fine, pan, unison, detune, routing) stay on `Oscillator<n>`.
- Engine data sits in a sub-object **`SpectralOsc<n>`** (only the active engine is non-default). In the 13-file set the
  only Spectral key identified so far is a warp menu value `kSpectralShift`; mod slots address "spectral osc warp 1/2".
- By analogy with `SampleOsc<n>` (`samplePathRelative`, `kParamStart`, `kParamEnd`, `kParamLoopStart`, `kParamLoopEnd`,
  `kParamLoopCrossfade`, `kParamLoopMode` e.g. `kTailed`, `kParamLinkLoopLength`, `kParamPosition`, `baseNote`) the
  Spectral sub-object probably holds a sample **path** (not embedded — factory samples were by path, FLAC appears) plus
  scan, cut, mix, hi/lo, warp and loop keys, and the filter curve / chosen wavetable. All of that is **UNVERIFIED**:
  `serum2.md` lists no `SpectralOsc` key tree.

## 4. schachtel today [CODE]

**Spectral engine** (`OscKind::Spectral`, 4th entry of `osc*_type`; `spectral.rs`, `stft.rs`):
- STFT phase vocoder, fixed `FFT_SIZE = 2048`, `realfft`, sqrt-Hann analysis + synthesis windows, overlap by Quality:
  Eco 2× / Normal 4× / High 8×. Peak-locked identity phase locking with parabolic peak interpolation (sub-cent pitch).
- Time vs. pitch: `osc*_sp_speed` −200…+200 % (0 = position stands still, 100 % = original speed; negative = reverse)
  and `osc*_sp_pos` 0–1 (read position; MPE Slide adds to it); pitch = osc oct/semi/fine + note + MPE Pitch relative to
  `osc*_root`. Pitch ratio clamped to 1/16…16.
- Source `osc*_sp_src`: **Sample** (the slot's `SampleMap`, key/velocity zones, root) or **Wavetable** (default! band-
  limited table resampled at note pitch, frame morph from Pos + Speed). The sample read position **ping-pongs at the
  sample edges**; the engine does not use `osc*_start`, `osc*_loop*` or `osc*_xfade` (those are Sampler-only).
- Processing: `Freeze` (latch magnitudes, skip analysis), `Blur` (temporal magnitude smoothing), `Bin Shift` ±500 Hz
  (linear, inharmonic), `Tilt` ±12 dB/oct around 1 kHz, `Lo Cut` / `Hi Cut` (always 4th-order Butterworth, 24 dB/oct),
  `Phase` (0 = vocoder lock … 100 % = random diffuse stereo phase). M4d adds cross-osc **Vocode / Morph / Gate**
  (`osc*_sp_mod_{src,mode,amt}`) and per-bin **Spectral Motion** (`osc*_sp_motion`, `_rate`).
- Mod-matrix targets per osc: Pos, Speed, Blur, Shift, Tilt, Lo Cut, Hi Cut, Phase, Mod Amt, Motion (`mod_matrix.rs`).
- **Ignored by the Spectral engine**: `osc*_unison`, `osc*_detune`, `osc*_width` (only a test sets `unison: 1`), the
  phase-warp slots `osc*_warp{1,2}_*` and the harmonic warp `osc*_wt_warp` (both wavetable-only).
- Latency: random-access read (analysis frames are centred on the read position), so the plugin reports 0 samples
  (`Synth::latency_samples`); `SPECTRAL_LATENCY = 2048` is reserved for streaming STFT use.
- Display: live 64-band log spectrum (≤ 30 Hz, only while the editor is open), no spectrogram of the source, no markers.
- Keytrack off = fixed at MIDI 60 plus offsets (`osc*_keytrack`), same note as Serum's "C3"; bend always applies.

**Stretch engine** (`OscKind::Stretch`, `stretch.rs`): PaulStretch-style, window 2^12–2^18 (default 2^16), random phases,
50 % OLA on a worker thread; Stretch 1–10 000×, Pos, Freeze, per-note pitch by magnitude resampling; chain: Harmonics,
Octave −1 / +1, Spread, Tonal ↔ Noise, Lo / Hi Cut, Spectral Compressor. **Serum 2 has no counterpart**: the nearest Serum
sound is Spectral with SCAN near 0 and Phase Lock off. The importer should never target Stretch.

**Importer today** [S2F, `serum2.rs`]: `kOsc_Spectral` → `osc*_type` = Spectral (index 3, correct), reported Mapped; the
generic osc keys are mapped too (unison/detune land in params the Spectral engine ignores). **`SpectralOsc<n>` is not read
at all** (no sample path, scan, cut, hi/lo, warp, loop), there is no Spectral row in the mod-destination table, and
`kSpectralShift` would be Dropped by `serum2_warp_mode` even if read. Because `osc*_sp_src` defaults to Wavetable, an
imported Spectral osc resynthesizes the slot's default wavetable instead of the Serum sample — the sound is unrelated,
yet the report says Mapped.

## 5. Gap table: Serum 2 Spectral → schachtel

| Serum feature | schachtel (checked in code) | Suggested approach | Effort |
|---|---|---|---|
| Spectral osc in every slot | HAVE (`osc*_type` = Spectral) | — | — |
| Load sample / factory samples / sample carried over from Sample mode | HAVE (Sample source, shared `SampleMap`; drag-drop) | Importer: resolve `SpectralOsc` sample path via the Serum folder setting like wavetables; set `osc*_sp_src` = Sample | S |
| Serum wavetable loaded **as a sample** | APPROX (our Wavetable source reads frames at note pitch with Pos morph; not the file as audio) | Load the WAV through the sample loader when the importer sees a table path on a Spectral osc | S |
| Independent time / pitch, SCAN speed + direction | HAVE (`sp_speed` ±200 %, `sp_pos`) | Map SCAN % 1:1 once the unit is confirmed | — |
| Scan Range ±400 / ±800 % | MISSING (range fixed ±200 %) | Widen `osc*_sp_speed` to ±800 % before v0.2.0, or add `osc*_sp_speed_range` | S |
| Scan Reverse switch (modulatable) | APPROX (negative Speed) | Importer: negate Speed; a switch param only if the editor wants it | S |
| Scan Key Track | MISSING | New bool `osc*_sp_scan_kt`: scale speed by note ratio at control rate | S |
| Lock Scan Rate to Tempo / Sample Length to BPM (RATE in beats) | MISSING | Read host tempo from the core clock; speed = sample length / (beats × 60 / bpm) | M |
| Phase Lock toggle | APPROX (identity phase locking always on; `Phase` knob adds randomness) | Off → plain vocoder phases would need a branch; probably map off → `Phase` small > 0, report Approximated | S |
| **Transients** preservation | MISSING | Onset detection (spectral flux) per hop → reset synthesis phases to analysis phases / shorten blur at onsets; reuse later for "HPSS in Stretch" (INNOVATIONS) | M |
| Hi / Lo frequency limits | HAVE (`sp_lo_cut` / `sp_hi_cut`, modulatable) | — | — |
| Hi/Lo **Smooth** off (hard edges) | APPROX (always 4th-order Butterworth = Serum "Smooth on") | Bool `osc*_sp_cut_hard`: brickwall bin mask | S |
| Hi/Lo **Post Warp** | MISSING (no spectral warps on this engine) | Order flag once warps exist | S |
| **Spectral filter**: CUT + drawable mask + presets + MIX | MISSING (only Tilt and Lo/Hi) | 256-point curve blob over log frequency (reuse LFO/remap curve editor + table), CUT shifts it along frequency (meaning UNVERIFIED), `osc*_sp_flt_mix`; gains baked into the existing per-bin EQ curve at control rate, so no extra per-bin cost | M |
| Wavetable as spectral filter | MISSING | Mask = magnitude spectrum of a table frame (harmonics already stored for M4d warps) | S after the mask |
| **Warp 1 / Warp 2** on Spectral (menu contents UNVERIFIED; `kSpectralShift` seen) | APPROX for spectral shift (`sp_shift`, Hz; Serum unit UNVERIFIED), others MISSING | Identify the menu; map spectral items onto Shift / Tilt / Blur / Motion; time-domain items (distortion) as a post-resynthesis shaper; FM/PD/RM items → report Dropped | M |
| Start / End points | MISSING on Spectral (Sampler has `osc*_start`) | Use `osc*_start` + a new end param in the Spectral read position | S |
| Loop modes One-shot / Fwd / Rev / Fwd-Rwd, loop points, crossfade | MISSING on Spectral (always ping-pong over the whole sample) | Reuse the Sampler's `osc*_loop`, `_loop_start`, `_loop_end`, `_xfade` for the read position (crossfade ≈ blend two analysis frames) | M |
| Tailed, Relative Loop, Link Loop Length, Exit Loop on Release | MISSING (GAPS: tailed + link PLANNED for M2) | Implement once for Sampler, share with Spectral and Granular | M |
| Manual mode (X\|Y position) | APPROX (Speed 0 + modulated Pos) | Importer maps Manual → Speed 0; X\|Y pad is editor-only | S |
| X\|Y Y-axis assignment | MISSING (UI) | Editor pad sending two params; no DSP | S |
| **Unison** (count, Linear/Super/Exp/Inv/Random, stack, detune, blend, width, range, SPAN, START, warp spread) | MISSING (engine ignores unison) | Per unison lane: one shared analysis per voice, lane = pitch-ratio offset applied to the synthesis peaks + own phase state + pan; SPAN/START = per-lane read offset. Costs one IFFT per lane → cap lanes by Quality | L |
| Sample operations (Fade Edges, Normalize, Reverse, Trim, snap) | MISSING (no such params; loader only) | Non-destructive ops on the loaded `SampleData` on the worker; store in Patch blobs | M |
| Slicing (auto/manual, slice to end, single slice, root, send to clip) | MISSING (all engines) | Onset slicer on the worker + slice table in the Patch; clip part waits for clip slots (M5f) | L |
| Switch to Wavetable | MISSING in-engine (`audio_to_wt.rs` exists, not wired) | Editor action calling `audio_to_wt` → load into the slot | S |
| Pitch tracking off → MIDI 60 | HAVE (`osc*_keytrack`) | — | — |
| Pitch Bend Tracking toggle | APPROX (bend always applies) | Bool per osc if import needs it | S |
| Spectrogram display with markers | MISSING (64-band live spectrum only) | Offline spectrogram of the source on the worker, drawn once; markers for pos/loop/cuts | M |
| User FFT size / latency | UNVERIFIED in Serum; ours fixed 2048, overlap by Quality, 0 reported latency | Nothing until Serum's behaviour is known | — |
| (ours only) Freeze, Blur, Tilt, Phase diffuse, Vocode/Morph/Gate, Motion, Stretch engine | extra | Not import targets; Serum warps may map onto some of them | — |

**Priority** (judgement; no `gap-stats.json` yet): (1) importer reads `SpectralOsc` sample path + sets Sample source and
reports the rest — today the result is unrelated sound; (2) start/end + loop modes on Spectral; (3) spectral filter mask +
CUT + MIX; (4) identify and map the Spectral warp menu; (5) scan key track / range / tempo lock; (6) transients;
(7) unison (largest CPU and code cost).

## 6. Importer notes (not changed here)
- Read `SpectralOsc<n>`; until its keys are known, push one Dropped report entry per key so `gap-stats.json` counts them.
- Report `kOsc_Spectral` as **Approximated**, not Mapped, while sample path, filter and warps are not mapped.
- Set `osc*_sp_src` = Sample when a sample path is present; never leave the Wavetable default silently.
- Add Spectral mod destinations (`destModuleTypeString` for the Spectral sub-module, warp 1/2, scan rate, hi/lo, cut, mix).
- Report unison/detune on a Spectral osc as Dropped (the engine ignores them).
- `GAPS.md` row "Spectral osc warps … HAVE" overstates it: the importer drops `kSpectralShift` and never reads the sub-object.

## 7. Open questions — need the user's Serum 2 screenshots or diff presets
1. **Screenshot of the Spectral warp menu** (both slots): is it the wavetable list, a spectral list, or both? Which items
   besides `kSpectralShift`, and what does the knob do for each (unit/range of the shift)?
2. **Key tree of `SpectralOsc<n>`**: one init Spectral preset with a user sample, then one diff preset each for SCAN,
   Range, Reverse, Key Track, Lock to Tempo, Sample Length to BPM, Phase Lock, Transients, CUT, MIX, Hi, Lo, Smooth, Post
   Warp, start/end, each loop mode, Manual, X|Y on + Y target.
3. **Spectral filter storage**: how the drawn mask is saved (points like `curveData`?), how a filter preset and a chosen
   wavetable are referenced (path?), and what CUT does to the mask (screenshot of the mask at two CUT values).
4. **Default SCAN value** and whether SCAN 0 freezes the spectrum or just the position (listening check).
5. Does Serum report **latency** for a Spectral osc, and is there any FFT-size or quality option (Global quality menu:
   does Draft/High/Ultra change it)?
6. Is a user sample ever **embedded** in a Spectral preset (tag `Embedded-Data`), or always referenced by path?
7. Unison keys for Spectral (MODE, SPAN, START, warp spread) — same names as on the wavetable osc?
8. Mod-destination strings for Spectral controls (`destModuleTypeString`, `destModuleParamName`), e.g. one route each to
   SCAN, CUT, Hi, Lo, Warp 1.
9. Slicing state: where slices and the slice root are stored, and the "single slice" destination name.

# Serum / Serum 2 LFOs, modulation sources and effects — our notes

What Serum (Serum 1) and Serum 2 offer in LFOs, LFO-like modulation sources and the FX section, and how that compares
with schachtel. Written in our own words for interoperability (preset import, `docs/formats/GAPS.md`). Companion to
`serum-filters.md` and `serum-wavetables.md`. **No third-party presets, wavetables, impulse responses or binaries were
downloaded or added for this note**, and no plug-in binary was inspected. Only short item names are quoted.

**Sources, in order of weight**
- **[S2M]** *Serum 2 User Guide*, plug-in v2.0.18, manual v1.0.3, 27 Apr 2025 — official PDF linked from
  https://xferrecords.com/manual/serum-2. Page numbers are the printed page numbers (page footer; they equal the PDF
  page numbers in this file).
- **[S2N]** *What's New in Serum 2*, manual v1.0.0, 17 Mar 2025 — official PDF,
  https://static.xferrecords.com/Serum%202%20What's%20New.pdf (page numbers = the "What's New in Serum 2 *n*" footer).
  A one-line-per-feature overview; where it and [S2M] differ, [S2M] wins unless said otherwise.
- **[S1M]** *Serum* manual, plug-in **v1.0.1**, 21 Oct 2014, **third-party-hosted copy**:
  https://s3.amazonaws.com/decembercymatics/Serum_Manual.pdf. Printed footer page numbers; the manual's own table of
  contents is one page off (same caveat as in `serum-filters.md`). This is the *launch* manual: "not in S1 (1.0.1)" does
  **not** prove Serum 2 introduced a feature, since Serum 1 had many updates up to 1.3x.
- **[S2F]** `docs/formats/serum2.md` and `crates/schachtel-import/src/serum2.rs` — what 13 user-saved Serum 2 presets
  showed (black-box) and what the importer does today.
- **[CODE]** schachtel, read Dec 2026: `crates/schachtel-dsp/src/lfo.rs`, `crates/schachtel-dsp/src/fx/*.rs`,
  `crates/schachtel-core/src/params.rs`, `crates/schachtel-core/src/mod_matrix.rs`, `crates/schachtel-core/src/patch.rs`,
  `crates/schachtel-core/src/synth.rs`, `ui/editor/editor.js`, `docs/formats/GAPS.md`, `docs/COMPARE_SERUM2.md`.
- Where a line relies on general knowledge rather than the manuals it says **(secondary)**; anything the sources leave
  open is **UNVERIFIED**.

Effort in the gap tables: **S** = hours to a day, reusing existing code · **M** = new DSP block or editor piece, days ·
**L** = new subsystem or circuit model, a week or more. Registry changes follow CLAUDE.md: IDs and choice lists are
frozen from the public beta v0.2.0 on (ticket #21), so new behaviour comes as **new parameters**; v0.1.0 is current,
so ranges and option lists can still be fixed now if decided before the freeze.

## 1. LFOs

### 1.1 Count, voice scope, visibility

| | Serum 1 (1.0.1) | Serum 2 |
|---|---|---|
| LFOs | 4, each with its own controls; only the **grid size is shared** by all [S1M p.35] | **10**; LFO 1–6 visible in a new patch, 7–10 appear once LFO 6 is assigned [S2M p.188; S2N p.14] |
| Poly / mono | not documented for the LFOs (S1 has a Mono switch only for the global Chaos 1/2 sources) [S1M p.41] | **MONO** switch per LFO; default polyphonic (one LFO per voice) [S2M p.191] |
| Extra chaos sources | **Chaos 1 / Chaos 2** on the Global page: two global chaos modulators, matrix-only sources, with BPM-sync and Mono switches. Chaos 1 is "more periodic, bipolar", Chaos 2 "restarts" chaotically [S1M p.31, p.40–41] | No Global-page Chaos sources in [S2M]; chaos moved into the LFO **TYPE** menu (below) [S2M p.191; S2N p.14]. Whether S1 presets' Chaos 1/2 routes map onto an LFO in S1 Compatibility Mode is **UNVERIFIED** |

### 1.2 Shape editor

- **Graph editing (both versions):** double-click adds/removes a point; Shift-click draws steps at the grid size
  (step-sequencer use); Alt/Option-drag snaps a point to the grid; Alt/Option-drag on a curve handle moves all curve
  handles; background drag multi-selects; Cmd/Ctrl-drag gives "relative" multi-point movement (closer points move
  more); context menu sets the segment shape used by Shift-click, deletes selected points, sets start/loopback point
  [S1M p.35–36; S2M p.190, p.351]. Each segment between points has a draggable curve handle [S2M p.190].
- **New in S2 (vs. S1 1.0.1):** drawing **tools** — Point, Flat, Ramp Up, Ramp Down, each working on the current grid
  [S2M p.189]; a large separate **LFO Editor** window [S2M p.193]; **independent X and Y grid** sizes [S2M p.192;
  S2N p.14]; **shape presets** menu with user save (S1 already had a load/save menu [S1M p.36]) [S2M p.191];
  **copy a wavetable frame to an LFO** ("Wavetable A/B/C to LFO") and **drag an LFO shape onto a wavetable** [S2M
  p.197–198].
- Preset file storage (from [S2F]): `LFO0..9.curveData` with `xVals`, `yVals`, `curveVals`, `numPoints`,
  `loopbackPointNum`, plus `pathData`.

### 1.3 Type, mode, direction

| Control | Serum 1 (1.0.1) [S1M p.36–37] | Serum 2 [S2M p.191] |
|---|---|---|
| Type | (graph only) | **Normal**, **Path**, **Chaos: Lorenz**, **Chaos: Rossler**, **S&H**. The manual gives only the names; what "Path" does and how S2's S&H type differs from a stepped graph are **UNVERIFIED** (`pathData` in presets suggests Path draws a 2-D path, **UNVERIFIED**) |
| Mode | **Trig** (restart on note), **Env** (one pass, then stop), **Off** (free-running, ignores notes) | **FREE**, **RETRIG**, **ENVELOPE** — same three behaviours, renamed. Preset values seen: `Free`, `Envelope` [S2F] |
| Loopback (Env mode) | a point can be the loopback marker: after one pass the LFO loops from that point to the right edge while the note is held | same, via point menu "Set Loopback Point Here" or Shift-Cmd/Ctrl-click |
| Direction | — | **Forward / Reverse / Ping Pong** (new) [S2M p.191; S2N p.14] |

### 1.4 Rate and sync

| Control | Serum 1 (1.0.1) [S1M p.36–37] | Serum 2 [S2M p.192–193] |
|---|---|---|
| BPM / Hz | BPM switch: beat units, else Hz | BPM/HZ switch |
| Triplet / dotted | DOT and TRIP switches next to the rate | TRIP / DOT, same |
| Anchor | **Anchor** (BPM mode only): playback position locked to song position, so changing rate may jump phase | renamed **HOST**; now also acts in **Hz** mode: on retrigger the phase is computed from the host sample position, so a Free LFO replays identically every time the song plays; off = truly free-running across playbacks |
| Fast rates | — | right-click RATE → **10x** in Hz mode; [S2N p.14] says "rates up to 1000 Hz" |
| Swing | — | right-click RATE (BPM mode) → **Swing**, using the keyboard pane's global SWING [S2M p.192; S2N p.14] |
| Phase | — (not in [S1M]) | **PHASE** start knob, right-click "Snap to Grid"; [S2N p.14] says it can be set **and modulated** |
| Global scaling | — | Global → Voice Control: one **LFO scaling** for all LFOs (percentage or rate), and one for all envelopes [S2M p.318] |

Rate ranges (min/max Hz, sync division list) are not stated in [S2M]; preset keys seen: `kParamRate` (string for synced
values, number for Hz), `kParamBeatSync`, `kParamDotted`, `kParamTriplets`, `kParamRate10x` [S2F]. **UNVERIFIED**.

### 1.5 Rise, delay, smooth

Same in both versions [S1M p.37; S2M p.192–193]:
- **DELAY**: time before the rise starts; output is fixed meanwhile.
- **RISE**: during rise the output starts as a **flat line at the value of the left-most graph point** and blends into
  the drawn shape. (This is not a fade from zero.)
- **SMOOTH**: smooths the output (no need to draw ramps).
Ranges **UNVERIFIED**.

### 1.6 Per-point modulation (Serum 2 only)

LFO points (one or several selected) can be modulated in **X** (time) and/or **Y** (level) through **LFO buses**: one bus
carries one source to many points without duplicate routes. Assigned by the point's context menu (Modulate X / Modulate
Y → bus → source) or by dropping a source on the X/Y button that appears over a point; the graph shows a shaded min–max
bar [S2M p.198–200]. Presets store this as `LFOPointModBus*` [S2F]. Number of buses and their amount/polarity
controls are **UNVERIFIED**.

### 1.7 LFO parameters as modulation targets

- Any control with a + drop target is a destination; LFO rate is one (seen in presets as an LFO-rate destination) [S2F;
  S2M p.187, p.194]. [S2N p.14] says phase can be modulated. Whether TYPE/MODE/shape or rise/delay/smooth are
  targets is **UNVERIFIED** (needs a screenshot of the matrix destination menu, LFO section).
- Point X/Y through buses (§1.6) is Serum 2's form of shape modulation.

### 1.8 Other Serum 2 sources that behave like LFOs or random generators

From the matrix source list [S2M p.209–211] (S2 has 64 slots and "49 different modulation sources"; S1 had 16 slots and
32 sources [S1M p.29]):

| Source | Meaning | In S1 (1.0.1)? |
|---|---|---|
| Note-On Rand 1 / 2 | two independent random values per note-on, same value to every destination | yes [S1M p.31] |
| **Note-On Rand (Discrete)** | a different random value per destination at each note-on | no |
| **Note-On Alt 1 / 2** | toggles 0/1 on each note-on (Alt 2 = inverse) | no |
| **Active Voices** | active voices ÷ Poly setting | no |
| **Voice Index**, **Voice Mod 1 / 2** | per-voice step values from Global → Voice Control: a 1–8 step sequence that advances per voice, plus per-voice **random** Pan / Detune / Cutoff / Env offsets [S2M p.210, p.316–318] | no |
| Oscillators (incl. Sub, Noise) and **Filters** as sources | audio output used as modulation (S1 had Noise Osc only) [S2M p.208, p.210; S1M p.31] | Noise only |
| Expression / MPE X / Y / Z, Poly Aftertouch, Release Velocity, Mod Wheel, Aftertouch, Pitch Bend, Fixed | — | AT, bend, Fixed: yes |
| **VELO** and **NOTE** graphs | drawable response curves for velocity and note, used as sources; optional portamento ("Legato") on the curve value [S2M p.201–205] | no |
| **Macros as destinations** | a macro can be modulated, which gives a second aux path [S2M p.206; S2N p.14] | no (S1 had 4 macros, not as targets **(secondary)**) |

Matrix row features relevant to LFO use [S2M p.211–212; S1M p.32]: source **curve** with an editable remap curve and
**RISE / FALL slew limiter** (new), amount (bipolar), **POL** uni/bi, **aux source** with **INV** and its own curve (new),
**OUTPUT** scale (new), bypass, remove, drag-reorder, sort, Lock Matrix, "Create Vibrato" (next free LFO → main tuning
via mod wheel) [S2M p.214].

### 1.9 Gap table — LFOs and LFO-like sources

schachtel today [CODE]: **8 LFOs** (`lfo1..8_*`, `NUM_LFOS = 8`), each with shape (Sine, Tri, Saw, Square, S&H, Rnd =
smooth random, Chaos = Lorenz, Custom = drawn MSEG), mode Free / Retrig / Env, sync on/off, rate 0.02–40 Hz, 15 sync
divisions (1/32 … 8 bars, some T/D), phase, delay 0–4 s, rise 0–4 s, smooth. Custom curves: up to 64 points with a
power-law curve per segment, baked to a 256-point table (`LfoCurveLut`), stored in `blobs.lfo_curves[8]`. Free mode uses
one global LFO; Retrig/Env run per voice (`synth.rs`). Matrix targets: LFO 1–8 rate only.
Note: `GAPS.md` says "10 LFO slots — HAVE after change"; the code has **8** (the importer drops Serum LFO 9–10).

| Serum feature | schachtel | Suggested approach | Effort |
|---|---|---|---|
| 10 LFOs | **MISSING** (8) | add `lfo9_*`, `lfo10_*` + sources/targets; `blobs.lfo_curves` to 10 (serde default keeps old files) | S–M |
| Drawn shape, per-segment curve | HAVE | curve law vs Serum's handle is **UNVERIFIED** — compare one diff preset | — |
| Normal shapes (sine/tri/saw/square) as presets | HAVE (as built-in shapes; Serum uses graph presets) | importer already reads the graph as Custom | — |
| Chaos: Lorenz | HAVE | — | — |
| **Chaos: Rossler** | APPROX (importer maps to our Lorenz) | add Rössler integrator next to Lorenz; new param `lfoN_chaos` (Lorenz/Rössler) rather than growing the shape list | S |
| S&H type | APPROX (our S&H = new random value per cycle; Serum's S&H semantics **UNVERIFIED**) | check with a diff preset | S |
| Path type | **MISSING** (meaning **UNVERIFIED**) | wait for a screenshot / diff preset of `pathData` | ? |
| Modes Free / Retrig / Envelope | HAVE | — | — |
| **Loopback point** (Env mode) | **MISSING** (Env holds the last value) | store loopback index in `blobs`; in Env mode wrap phase to the loopback x while the note is held, run to the end on release | S |
| **Direction** Fwd / Rev / Ping-Pong | **MISSING** | new param `lfoN_dir`; map phase before the shape lookup (cost: none when Forward) | S |
| **Mono / poly per LFO** | APPROX (scope follows mode: Free = global, Retrig/Env = per voice) | new `lfoN_mono`: Mono+Retrig = one shared LFO restarted on every note (paraphonic), Poly+Free = per-voice free-running | S |
| Sync, triplet/dotted | APPROX (15 divisions, not every T/D variant, e.g. no 1/2T, 1/32T, 1 bar D) | either extend `LFO_DIV_OPTIONS` before the v0.2.0 freeze or add `lfoN_trip` / `lfoN_dot` multipliers | S |
| Host anchor in BPM mode | HAVE (Free + sync locks phase to host beats) | — | — |
| **Host anchor in Hz mode** | **MISSING** | when on, derive phase from host sample position on retrigger | S |
| **10x / audio-rate (≤ 1000 Hz)** | **DONE** (`lfoN_hi`, x25 = 1000 Hz, fine control rate) | (was: extend range now (pre-freeze) or add `lfoN_x10`; control-rate LFO aliases above ~750 Hz at 32-sample blocks — Serum-style audio-rate LFOs would need per-sample evaluation, so cap or document) | S (range) / M (true audio rate) |
| **Swing** on synced LFOs | **MISSING** | global swing (exists for the arp: `arp_swing`) applied to the phase warp of odd beats | S |
| Phase start | HAVE | — | — |
| **Phase as matrix target** | **MISSING** (only rate is a target) | add `LfoNPhase` targets (control-rate offset) | S |
| Phase snap to grid | MISSING (editor) | editor only | S |
| Delay | HAVE | ranges not compared | — |
| Rise | APPROX (ours fades the gain from 0; Serum blends from the first point's value) | start the blend at the shape's value at phase 0 | S |
| Smooth | HAVE | ranges not compared | — |
| **Per-point X/Y modulation (LFO buses)** | **MISSING** (GAPS: PLANNED M5f) | per voice: evaluate segments directly at control rate when any point is modulated, instead of the baked LUT; buses as a small route list in `blobs` | M |
| Drawing tools (flat / ramps / steps), X/Y grid + snap | **MISSING** in the editor (`editor.js`: double-click add/remove, 4 fixed presets, no grid snap) | editor work only; grid values stored in `blobs` for re-editing | M |
| User shape presets (save/load) | MISSING | editor + small file format | S |
| Wavetable frame ↔ LFO copy | MISSING | frame → 256-point LUT directly (needs a LUT-based Custom shape, not only ≤ 64 points) | S–M |
| Global LFO / envelope time scaling | MISSING (COMPARE_SERUM2: GAP) | one global multiplier applied to rates/times at control rate | S |
| Note-On Rand 1/2 | APPROX (one `Random` source) | add a second random source | S |
| Note-On Rand (Discrete), Note-On Alt 1/2, Active Voices | **MISSING** | cheap note-on sources; Discrete needs a per-route random draw | S |
| Voice Index / Voice Mod 1/2 / per-voice random pan, detune, cutoff, env | **MISSING** (COMPARE_SERUM2: GAP) | per-voice step table advanced at note-on; random offsets at note-on | M |
| Oscillators / filters as matrix sources | APPROX (they are FM/AM modulators in the FM matrix, not control-rate matrix sources) | add a control-rate follower per source (block peak or mean) | S–M |
| VELO / NOTE drawable curves | **MISSING** (GAPS: PLANNED M5f) | route curves exist (`ModCurve::Custom`); a global per-source curve would reuse them | S |
| Macro as destination | **MISSING** | add 8 macro targets (evaluate macro routes first) | S |
| Matrix: source curve, aux, aux invert, output | HAVE | — | — |
| Matrix: **aux curve**, **rise/fall slew** | MISSING (COMPARE_SERUM2 notes the aux curve) | slew = one-pole per route at control rate | S |

## 2. Effects

### 2.1 Rack structure

| | Serum 1 (1.0.1) | Serum 2 |
|---|---|---|
| Modules | **10 fixed modules, one of each**; enable switch shows/hides the module; drag the name tiles to reorder [S1M p.22] | **13 FX types + 3 splitter types**, any order, **several instances of the same type** allowed [S2M p.152; S2N p.11] |
| Racks | one, after the oscillators + filter | **three: MAIN, BUS 1, BUS 2** [S2M p.153]; rack presets, per-module presets, Cut/Copy/Paste/Clear/Lock/Load/Save of a whole bus [S2M p.154–160] |
| Per module | Mix (every module except EQ), bypass [S1M p.22] | **MIX** and **LEVEL** (dB) on nearly every module, bypass (Alt-click = whole bus), duplicate, remove [S2M p.157, p.160–182] |
| Polyphony | FX run on the summed output, not per voice; per-voice modulators retrigger on each new note [S1M p.22] | same note [S2M p.159] |
| FX rate sync range | chorus/flanger/phaser 0–20 Hz or synced up to 1/32 [S1M p.25–26] | synced range stated as 8 bars … 1/32 [S2M p.162, p.172, p.174] |

**Mixer routing (S2)** [S2M p.144–151]: each source (Sub, Osc A/B/C, Noise) routes to Filter (one knob blends F1↔F2),
Main, Direct (bypasses filters **and FX**) or None, and has **BUS 1 / BUS 2 send knobs**. Each filter routes to the
other filter, Main, Direct or None, also with Bus 1/2 sends. Each **bus** routes to **Main, Direct or the other bus**
and has a level and an FX-bypass button; Main and Direct have levels, and Main has an FX bypass. Main/Direct routing of a
source shows an **ENV 1** button: off = ENV 1 does not scale that source and the voice ends after the longest release
of any envelope ("free-running" sources) [S2M p.146, p.149]. Defaults: Osc A → Filter 1, others → Main; filters and
buses → Main [S2M p.145, p.148, p.150].

Preset encoding seen [S2F]: `FXRack0..2`, each an `FX` list of `{type: int, FX<Name>: {plainParams}, kUIParamMixOrGain}`;
type integers seen **0 Distortion, 1 Flanger, 2 Phaser, 3 Chorus, 4 Delay, 5 Comp, 6 Reverb, 7 EQ, 8 Filter, 9 HyperD**.
Integers for Bode, Convolve, Utility and the three splitters, and how a splitter stores its sub-racks, are **UNVERIFIED**.

### 2.2 Modules

New in Serum 2 relative to S1 (1.0.1) is marked **+** ([S2N p.12–13] lists Bode, Convolve, Utility, the splitters,
three new reverb types, Delay HQ, Distortion Overdrive + DC bias).

| Module | Controls and modes (our summary) | Source |
|---|---|---|
| **+ Bode** | frequency shifter: MONO INPUT; SHIFT (as % of RANGE, right-click Retrig per note); RANGE; DIR (up / down / centre = channels shift in opposite directions); WIDTH (both up and down channels or one); DELAY with BPM/Hz; FEED (delay fed back into the shifter → pitched delays); BALANCE (delay input mix of down- vs up-shifted); BLUR (chorus / wow-flutter); MIX, LEVEL | [S2M p.161] |
| Chorus | 4 voices (2 L + 2 R taps); RATE (0–20 Hz or synced 8 bars…1/32), BPM, DELAY 1, DELAY 2 (ms, one per stereo pair), DEPTH, FEEDBACK, **LPF/HPF** post filter (S2 adds the HPF toggle; S1 had LPF only), MIX, LEVEL | [S2M p.162; S1M p.25–26] |
| Compressor | MODE **Single / Multiband** (S1: a Multiband switch with **non-adjustable** bands; S2: bands adjustable and modulatable); THRESH (0 … −120 dB), RATIO (max = **Limit**: a true-peak limiter with attack 0–10 ms and make-up 0–36 dB; right-click "Limiter Latency Comp" reports latency to the host), ATTACK, RELEASE, GAIN (~30 dB, limiter 36 dB); Multiband only: X-LOW, X-HIGH (crossovers), BELOW (ratio below threshold = upward), L / M / H band gains; MIX, LEVEL | [S2M p.162–164; S1M p.27] |
| **+ Convolve** | IMPULSE menu (factory IRs; drag-and-drop or "Load IR" for user files, optional **Embed in Preset**); SIZE (stretch/shrink IR); TONE; **ϕ MIN** (minimum-phase conversion); PRE-DLY with BPM/ms; ATTACK (fade-in of the IR); DECAY (shorten); DAMP (shorten highs); IR GAIN; MIX, LEVEL | [S2M p.164–165] |
| Delay | MODE **Normal** (independent L/R), **Ping-Pong**, **Tap->Delay** (mono, in series: one tap without feedback, then a normal delay); **High Quality** option (+ "new, now default" [S2N p.12]); L and R base time + scalar offset each (offset snaps at 1.333 "Trip" / 1.5 "Dot"); BPM/MS; LINK (R follows L); FEEDBACK; FREQ + Q of a band-pass in the delay (max "Q" = widest); MIX, LEVEL; graphic drag of FREQ/Q | [S2M p.165–167; S1M p.26–27] |
| Distortion | MODE menu ("13 types", Tube default) incl. **Downsample** (DRIVE = rate reduction) and two drawable dual waveshapers **X-Shaper** (symmetric) and **X-Shaper (Asym)** (DRIVE morphs between graphs A and B); filter **Off / Pre / Post** with TYPE morph LP → BP → HP, FREQ (right-click keytrack), Q; DRIVE; MIX, LEVEL. **+** Overdrive mode and DC bias control per [S2N p.12] (not described in [S2M]). Full mode list: not printed in either manual; the preset values seen are `kSoftClip`, `kHardClip`, `kDiode1`, `kDownsample`, `kZeroSquare` [S2F]; the wavetable warp "Distortion" group lists Tube, Soft Clip, Hard Clip, Diode 1/2, Linear Fold, Sine Fold, Zero-Square, Asym, Rectify, Sine Shaper, Stomp Box, Tape Sat. [S2M p.52–53] — whether the FX menu holds the same items is **UNVERIFIED**. From general knowledge the S1 FX list is Tube, Soft Clip, Hard Clip, Diode 1, Diode 2, Lin. Fold, Sin. Fold, Zero-Square, Downsample, Asym, Rectify, X-Shaper, X-Shaper (Asym) **(secondary)** | [S2M p.167–169; S1M p.24] |
| Equalizer | **2 bands**: left = low shelf / peak / high-pass, right = high shelf / peak / low-pass (3-state switch each); FREQ, Q, GAIN per band (gain ignored in pass modes); LEVEL (S1: no Mix on EQ) | [S2M p.169–170; S1M p.23] |
| Filter | the voice-filter type list as a post-sum effect (default MG Low 6); CUTOFF (right-click keytrack), RES, DRIVE (Clean Mode), VAR, PAN, MIX, LEVEL; display modes. Details in `serum-filters.md` §3 | [S2M p.170–172] |
| Flanger | RATE (0–20 Hz / synced), BPM, DEPTH, FEEDBACK, PHASE (stereo LFO offset, 50 % = 180°), MIX, LEVEL | [S2M p.172–173; S1M p.25] |
| Hyper / Dimension | Hyper: micro-delay chorus, RATE, **UNISON** (1–7 voices; 0 = Hyper off), DETUNE, RETRIG (reset voices on note-on), MIX. Dimension: 4 delay lines summed out of phase with slow AM, SIZE, MIX. Shared LEVEL | [S2M p.173–174; S1M p.27–28] |
| Phaser | RATE / BPM, **POLES** (number of stages), DEPTH, **DEPTH 2** (offset between stages), FREQ, FEEDBACK, PHASE (stereo), MIX, LEVEL (S1: no poles / depth 2) | [S2M p.174–175; S1M p.25] |
| Reverb | TYPE: **Plate** (default; LO CUT, HI CUT, SIZE, PRE-DLY, DAMP, WIDTH — the S1 reverb [S1M p.23]), **Hall** (LO/HI CUT, SIZE, PRE-DLY, DECAY, SPIN RATE, SPIN DEPTH), **+ Vintage** (LO/HI CUT, SIZE, PRE-DLY, ER SIZE, DECAY, DAMP, DIFF A, DIFF B, CHORUS rate/depth), **+ Nitrous** (LO/HI CUT, SIZE, PRE-DLY, FEEDBACK, DIFFUSION, MODE Space / Marble / Rectangle / Hexagon / Box, CHORUS rate/depth), **+ Basin** (LO/HI CUT, SIZE, PRE-DLY, FEEDBACK, CHORUS rate/depth); MIX, LEVEL. Plate/Hall are based on a modified TAL reverb. Hall is absent from S1 (1.0.1) but not listed as new in [S2N p.12], so it probably arrived in a later S1.x **(inference)**; preset value `kHall` seen [S2F] | [S2M p.175–177; S2N p.12] |
| **+ Splitter L/H** | low / high band, each band its own sub-rack (with bypass); SPLIT FREQ; LEVEL | [S2M p.177–178] |
| **+ Splitter L/M/H** | three bands and sub-racks; two SPLIT FREQ controls; LEVEL | [S2M p.179–180] |
| **+ Splitter M/S** | mid and side sub-racks; LEVEL | [S2M p.180–181] |
| **+ Utility** | POLARITY INV (L and R separately), LPF, HPF, MONO BASS + FREQ, WIDTH, PAN, MIX, LEVEL | [S2M p.182] |

Other FX-related facts: most FX parameters are modulation targets [S2M p.159]; Global → "Silence note + FX tails when host
transport stops" [S2M p.315]; Quality Draft 1× / High 2× / Ultra 4× oversampling, optional Ultra for offline render
[S2M p.315, p.319] — which parts it oversamples (FX included or not) is **UNVERIFIED**.

### 2.3 Gap table — effects

schachtel today [CODE]: a **10-slot reorderable rack holding 13 preallocated module types, one instance each**
(`FxModuleId`: Distortion, Multiband Comp, EQ, Chorus, Flanger, Phaser, Delay, Reverb, Convolve, Freq Shifter, Utility,
Splitter, Hyper/Dim), all off by default, per-module on + mix. **Two FX buses** (`bus{1,2}_*`), each a full copy of the
rack with its own order, fed by pre-filter sends from Osc 1–3 / Sub / Noise, returned after the main rack. 22 FX
matrix targets, main rack only.

| Serum feature | schachtel | Suggested approach | Effort |
|---|---|---|---|
| 3 racks (main + 2 buses) | HAVE | importer (#95): `FXRack1/2` FX lists map to the buses; send/level/filter/bias key names still need diff presets | S |
| Source → bus sends | HAVE (osc/sub/noise, pre-filter) | — | — |
| **Filter → bus sends** | **HAVE** (#68: `bus{1,2}_send_flt{1,2}`, post filter, follow the filter's on/off fade) | import keys | S |
| **Bus → other bus / Direct**, main/direct levels | **HAVE** (#68: `bus{1,2}_out` = Out (after the main rack, the old behaviour) / Main FX (into the main rack) / Other Bus; both buses at each other → bus 1 returns to Out; route switches dip click-free). Main/Direct levels: APPROX (master gain only) | import keys | S–M |
| **Direct out (bypass filters + FX)** | **HAVE** (#68/#86: global `direct_out` makes every source routed to Direct skip the FX rack too; off = old behaviour) | per-source choice if import needs it | S |
| ENV 1 off on Main/Direct ("free-running" source) | MISSING | per-source flag; voice ends after longest active envelope | S–M |
| **Several instances of one FX type** | **APPROX** (#71: a second instance of 11 types per rack, `<module>2` in the order; Splitter, Hyper/Dim, Compressor, Convolve single; instance 2 is no matrix target). Importer: a repeated type maps to `<module>2`; a 3rd (or a 2nd of a single type) is reported as Dropped | main rack only (buses follow `FXRack1/2`); mod routes to instance 2 | — |
| Per-module LEVEL (dB) | MISSING (mix only) | one gain param per module (×3 racks) | S |
| Rack / module presets, bus lock, copy/paste bus | MISSING (UI) | editor work | M |
| FX params as matrix targets | APPROX (22 main-rack targets; bus FX none — open in docs/STATUS.md M5f) | extend `ModTarget` per module as import demands | S each |
| **Bode** | HAVE (#70: Hilbert shifter with Hz, fine, feedback, Balance up↔down, Opposite right channel, synced feedback delay with Blur, Retrig) | importer: Bode type integer/keys unknown; RANGE and WIDTH not modelled | — |
| Chorus | **HAVE** (#66: `<rack>_chr_delay2` second pair, `_chr_lpf` / `_chr_hpf` 12 dB/oct post filters on the wet signal, BPM sync). Importer: preset keys for DELAY 2 / LPF / HPF not identified yet (needs a diff preset) | import keys | S |
| **Compressor (single-band) + Limit** | **HAVE** (#62: "Compressor" module, Compress / Limit; importer still maps every `FXComp` to the OTT multiband until the Single/Limit keys are known) | single-band RMS/peak compressor + true-peak limiter with reported latency | M |
| Compressor multiband (X-LOW/X-HIGH, BELOW, thresh/ratio/att/rel, L/M/H) | APPROX (fixed OTT crossovers 88 Hz / 2.5 kHz; amount, time, up/down, band gains, in/out) | expose crossovers + threshold/ratio as new params; OTT stays the default voicing | M |
| Convolve | HAVE (4 built-in IRs, tone, mix; #70: PRE-DLY ≤ 250 ms (ms only), ATTACK, DECAY, DAMP as per-partition IR weights, IR GAIN; user IR per rack by drag and drop (`convolve_ir` blob, path, mono / stereo / 4-ch), SIZE 25–400 % at load) | ϕ MIN (cepstral min-phase off-thread); PRE-DLY BPM sync; importer: Convolve type integer/keys unknown | S |
| Delay | HAVE (#70: time / division with L/R offset scalars + LINK, feedback, damp, band-pass freq + Q in the loop, Stereo / Ping-Pong / Tape / Tap > Delay; importer maps the mode) | HQ = interpolation choice; import of L/R offsets, LINK and BP freq/Q (keys unknown; Serum's FREQ maps to Damp today) | S |
| Distortion modes | **HAVE** (#64: `fx_dist_mode` 6 classic + `fx_dist_shape` Diode 2, Lin Fold, Zero-Square, Asym, Rectify, Overdrive; Sin Fold = Fold; Downsample ≈ Crush, Asym/Overdrive APPROX until A/B) | Serum's exact curves need an A/B | S |
| Distortion X-Shaper (+ Asym) | **MISSING** | two drawn transfer curves (reuse route-curve points) baked to LUTs, DRIVE crossfades; ADAA not possible on arbitrary LUT → oversample | M–L |
| Distortion pre/post filter (LP↔BP↔HP morph, Q, keytrack), DC bias | **HAVE** (#64: `fx_dist_flt` Off/Pre/Post, morph, freq, Q, keytrack; `fx_dist_bias`). Importer: filter/bias keys not identified yet (diff preset) | import keys | S |
| Equalizer | HAVE (#70: 4 bands with Q each; outer bands shelf / peak / pass; Serum's 2 bands map to our outer bands) | Q / type preset keys **UNVERIFIED** (guessed `kParamLowQ`, `kParamLowType`, …) | — |
| **Filter FX** | **HAVE** (#63: `StereoFilter` in a rack module, keytrack from the last note; importer maps type 8) | slope choice, mod-matrix targets | S |
| Flanger | **HAVE** (#66: `<rack>_flg_stereo`, 0..180° as 0..100 %, default 90° = the old quadrature; BPM sync). Importer: PHASE key not identified yet | import key | S |
| Hyper / Dimension | HAVE (Retrig MISSING) | Retrig flag resets voice phases on note-on | S |
| Phaser | **HAVE** (#66: `<rack>_phs_poles` 2..12 stages, default 8; `_phs_depth2` stage spread, 100 % = 4 octaves fanned over the stages, 0 = old voicing; `_phs_stereo` 0..180°, default 90°; BPM sync). Importer: POLES / DEPTH 2 / PHASE keys not identified yet | import keys | S |
| Reverb | HAVE (#69: 8-channel FDN with models Classic/Plate/Hall/Vintage/Swirl/Cavern, spin, diffusion, low/high cut, width; `kParamType` mapped, Nitrous→Swirl, Basin→Cavern) | Nitrous sub-modes (Space/Marble/…) not modelled; cut/width preset keys **UNVERIFIED** | — |
| Splitter L/H, M/S | **HAVE** (#67: per-band bypass `<rack>_split_byp_a/b/c`; each module picks its lane with `<rack>_<module>_lane` = Main/A/B/C; also L/R which Serum lacks). Importer: splitter keys not identified yet, so imports drop it | import keys; sub-rack import = assign following slots to lanes | S |
| **Splitter L/M/H** | **HAVE** (#67: mode `Low/Mid/High`, second LR4 crossover `<rack>_split_freq2`, lane C gain `<rack>_split_c`; sum is allpass-flat). Importer: keys not identified yet | import keys | M |
| More than one splitter per rack, nested | MISSING | follows the multi-instance decision | L |
| Utility | HAVE (#70: gain, width, mono bass, polarity L/R, HPF, LPF, balance pan) | importer: Serum 2 Utility type integer and keys unknown | — |
| FX rate sync (chorus / flanger / phaser) | **HAVE** (#66: `<rack>_chr/flg/phs_sync` + `_div`, same 15 divisions as the delay, free-running at the tempo-derived rate). Importer: the preset keys of the FX BPM/Hz switch and division are not identified yet (needs a diff preset), so imports stay on Hz | import keys | S |

## 3. Filters addendum (only what `serum-filters.md` does not already say)

- A filter shows dimmed until at least one source is routed into it [S2M p.148].
- **Pan direction:** turning PAN left raises the left channel's cutoff and lowers the right's; right does the opposite
  [S2M p.143, p.171].
- **ENV 1 button** on a filter routed to Main/Direct: when off, ENV 1 no longer scales the filter output and the voice
  lasts until the longest release of any envelope [S2M p.149].
- The **Filter FX** runs on the summed signal, so an envelope on its cutoff retriggers on each new note — the manual
  suggests this for paraphonic vintage behaviour [S2M p.159, p.170].
- Global → Voice Control can **randomise cutoff per voice** (percentage), alongside pan, detune and envelope offsets
  [S2M p.318].
- Global **Disable Smoothing** turns off parameter smoothing for sample-accurate automation (also for mouse edits)
  [S2M p.320]; Quality (Draft/High/Ultra) is global [S2M p.319].
- Lock Parameter: any control (or module) can be locked against preset changes [S2M p.201].

| Serum feature | schachtel | Suggested approach | Effort |
|---|---|---|---|
| Per-voice random cutoff | APPROX (a `Random` → cutoff route does it) | importer: create that route from the Voice Control setting | S |
| ENV 1 off for a filter channel | MISSING | as the source flag in §2.3 | S–M |
| Pan direction | HAVE (`flt{1,2}_spread` ±½ oct); sign convention vs Serum **UNVERIFIED** | check sign in the importer | S |
| Disable smoothing | MISSING | global flag bypassing param smoothers | S |
| Parameter lock on preset load | MISSING (UI) | editor/host-side | S |

## 4. Importer notes (not changed here)

From reading `crates/schachtel-import/src/serum2.rs` against this note:
- `Rossler` is reported **Mapped** to our Lorenz chaos — should be Approximated until Rössler exists.
- Distortion modes map via `serum2_dist_mode` (mode + shape); unknown strings → Tube, Approximated.
- Delay `Tap->Delay` (string not seen yet) would fall to Stereo silently; report it.
- Duplicate FX instances overwrite each other without a report entry.
- `FXComp` maps to the Compressor unless `kParamMultiband` is 1.0 (#95); absent means Single. Every unmapped FX parameter key is listed in the import report.
- `FXRack1/2` map to the buses (#95); rack-level keys are reported as dropped. Types > 9 are dropped with a report entry.
- LFO MONO, direction, loopback, swing, 10x, host anchor are not read (keys not identified yet).

## 5. Open / unverified — needs the user's Serum 2 screenshots or diff presets

1. **FX type integers** for Bode, Convolve, Utility, Splitter L/H, L/M/H, M/S, and how splitter sub-racks nest in the CBOR.
2. **Distortion menu**: screenshot of the full mode list (is Overdrive the 14th item?) and where DC bias sits; preset
   strings for every mode.
3. **Reverb**: preset strings for each TYPE and the Nitrous modes.
4. **Delay**: preset strings for the three modes and the HQ flag; how L/R times and offsets are stored.
5. **Compressor**: key for Single vs Multiband, how Limit is encoded.
6. **LFO keys**: MONO, DIRECTION, HOST, swing, 10x, X/Y grid, loopback (`loopbackPointNum` seen), and a diff pair for
   TYPE = Path (`pathData`) and TYPE = S&H. Rate, delay, rise ranges (min/max).
7. **LFO point buses** (`LFOPointModBus*`): how many buses, amount and polarity per bus — one preset with X and one with Y
   point modulation.
8. **Bus routing**: keys for source/filter → bus sends, bus → Main/Direct/other bus, ENV 1 button.
9. **Matrix**: source IDs for Note-On Alt 1/2, Note-On Rand (Discrete), Active Voices, Voice Index, Voice Mod 1/2,
   MPE X/Y/Z, osc/filter sources; whether LFO phase / rise / delay / smooth appear in the destination menu (screenshot).
10. Hyper UNISON = 0 encoding; EQ band-type keys; Utility keys.
11. Whether Serum 1 Chaos 1/2 routes survive in S1 Compatibility Mode (only if a Serum 1 importer is planned).

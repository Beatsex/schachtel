# schachtel vs. Serum 2: what its pages offer that we don't (yet)

Compiled 2026-12-05 from the user's screenshots of Serum 2's OSC, MIX, FX, MATRIX, GLOBAL, preset
browser and wavetable editor pages. **Feature ideas only**: schachtel keeps its own design, names,
layout and look (docs/SOUND_DESIGN.md); nothing here copies Serum's art, assets or
presets. Sound features that preset import needs are tracked in `docs/formats/GAPS.md`; this file
is about the editor and workflow around them.

State: **HAVE** · **NEW** (added with this comparison) · **PLANNED** (milestone) · **GAP** (not
planned yet; the user decides).

## Pages

| Serum 2 page | schachtel | State |
|---|---|---|
| OSC: all sources side by side, modulation panel below | Osc page (rack + modulation bay) | HAVE |
| MIX: one channel per source with routing, pan, fader | **Mix tab**: Osc 1–3, Sub, Noise, Filter 1/2, Out strips (on, filter route / type, pan or drive, fader); filter topology + split above | NEW |
| MATRIX: full-page route list | **Matrix tab**: number, source, curve, amount, polarity, destination, aux source, mute, remove; same routes as the bay | NEW |
| Preset browser | **Browse tab**: search, banks, categories with counts, sortable list, details, Save as…, multi-tag filters, favorites bank, audition (Wave 7) | NEW |
| FX: rack list + module panels | FX tab (reorderable chain, one module shown) | HAVE |
| GLOBAL: UI settings, voice control, quality, tuning | Global tab (output, voicing, arp/seq, MPE, expression) + settings popover (theme, size, graph and knob preferences), voice control (per-note random, env/LFO scaling, smoothing off, silence on stop); no MIDI CC map, no per-voice step sequence, no user-wide MPE default | partly |
| Wavetable editor | — | GAP |

## Gaps by area

### Mix
| Idea | Notes | State |
|---|---|---|
| Two FX buses with per-source sends (bus faders, own FX lists) | FX page tabs Main / Bus 1 / Bus 2 (full racks, own order, send + return knobs); Mix page Bus 1/2 return strips with meters | NEW (M5f) |
| Per-channel level meters | Peak meter beside every Mix fader (Osc 1–3, Sub, Noise, Flt 1/2, Out), lock-free tap, ≤ 30 Hz, only while the Mix tab is open | NEW |
| Direct out (source bypasses filters and FX) | Routing "Direct" bypasses the filters today, not the FX rack | GAP |

### Matrix
| Idea | Notes | State |
|---|---|---|
| Drawable route curve | Curve **DRAW**: up to 16 points with bendable segments, editor below the Matrix list (presets Linear / Inverse / Ease in / Ease out / Steps); the 5 fixed curves stay | NEW |
| Per-point LFO modulation | `LFO 1..10 POINT` targets move one breakpoint of a custom curve; point number per route; global sources only | HAVE (Wave 7) |
| Aux invert, curve & slew | **Inv** + separate **Aux Curve** per route + independent **Rise / Fall** slew (`0–2000 ms`) | HAVE (Wave 1B) |
| Output/scale column (post-curve gain) | **Output** 0–100 % per route, after curve, amount and aux | HAVE |
| Lock Matrix toggle | **Lock Matrix** header button freezes route edits against accidental changes | HAVE (Wave 1B) |
| Route-count badge on each source (macro, LFO, env) | Number on the ENV / LFO tabs and beside the macro and CC labels | HAVE |
| Drag a source onto a knob to create a route | Env/LFO tabs and the source chips under the Matrix (`initModDrag`) | HAVE (Wave 7) |

### Browser
| Idea | Notes | State |
|---|---|---|
| Tags (several per preset) | Category is single-valued today (`meta.category`, added now) | GAP |
| Favourites / rating | Stored per user, not in the preset file | GAP |
| Audition (play a preview note on select) | | GAP |
| Edit author / category / notes when saving; rename and delete user presets | Save box has Category (suggests existing ones), Author (remembered), Notes; Browse details offer Rename and a two-click Delete for user presets only | NEW |
| Macro strip in the browser | | GAP |

### Oscillators and sources
| Idea | Notes | State |
|---|---|---|
| ‹ › step through wavetables and filter types | Wavetables: arrows around the table name in the osc display; filter types: arrows on the Mix page. Warp modes stay dropdown-only (no room in the More page) | NEW |
| Per-source filter assignment shown on the filter (which sources feed F1/F2) | Routing lives on each source today | GAP |
| Drop audio on a wavetable osc with import zones (pitch average / follow / zero snap, FFT, single cycles, switch to sample engine); AIFF/FLAC/MP3/Ogg | Drop zones over the osc display; `TableRef::Import` / `Cycles`; no PNG import, no stereo split (L → A/C, R → B), no embedding in presets yet | NEW |
| Sampler loops: Reverse loop, Link Loop Length, sample End marker, loop start as a mod target | `osc*_loop_ext` (Classic / Reverse / Tailed), `osc*_loop_link`, `osc*_end`, `Osc{1..3}LoopStart`; Tailed plays on and loops the second half of the sample up to the End marker (from the manual's description; whether Serum crossfades or loops forward is open, APPROX; stored as `kParamLoopMode: "kTailed"`); `osc*_loop_rel` (Relative Loop: loop points count from Start, from the switch name only, APPROX) and `osc*_loop_exit` (Exit Loop on Release) | HAVE (Wave 3A-1) |
| Granular: 10 window shapes with amount / skew (+ random), random offset / direction / pitch / length / pan / level, reverse grains, density Free / Sync / Grains, length Free / Sync / Percent, jump start, max grains, scan range / reverse / key track / tempo lock / bars, loop region + loop grains with crossfade, unison with start / span / spawn pattern, 256-grain pool | Granular More page; osc unison now applies to granular; Manual mode and X/Y pad (X = Pos, Y = any granular parameter, Wave 3E-1); Slices (equal slices the position snaps to, `osc*_gr_slices`; Serum places them by markers or auto-detection, import turns the marker count into equal slices, APPROX); mod-matrix targets per osc: position, density, size, spray, reverse, pitch / pan spread, window amount / skew and the four random amounts (Wave 3D) | NEW |
| Spectral: scan range / reverse / key track / tempo lock / bars, loop region Forward (crossfade) / Ping-Pong, transient preservation, spectral filter (LP / HP / BP / Notch / Comb / Formant / Wavetable mask) with cutoff / sharpness / mix | Spectral More page; the Wavetable mask follows the Pos knob (not its modulation); no spectral unison, no spectral mod-matrix targets beyond position yet | NEW |
| Switch to Wavetable from a sample engine | "WT" button on the sample box (Auto import, first zone of a multi-zone map) | NEW |
| Noise plays a sample, with pitch | Noise **Smp** mode: stereo sample, loop / one shot, Pitch, Fine, keytrack, Start, Rand, `NSE PITCH` mod target (Serum import maps the sample name only and the sample is embedded in our preset; detune unit and Geiger color still open, `GAPS.md`) | HAVE (Wave 3C) |
| 3D wavetable view toggle | 2D stacked frames today | GAP |
| Wavetable editor: draw, harmonics view, frame strip, formula, import/export | EDIT button: frame strip with Shift+Click range selection, drag-to-reorder, drop audio on thumbnail to replace single frame, copy/paste, sort (centroid / peak / fundamental / RMS / reverse / shuffle), X/Y grid snap, draw tools (pencil, line, sine, half/quarter sine, ramp, smooth, noise, nudge), 2D/3D view toggle with 3D scrub, harmonics 1–128 magnitude + phase drawing with Odd/Even filter & harmonic ops, single/sel/all frame ops, formula parser with presets, morph (crossfade / spectral / spectral 0φ), LIVE auto-apply audition, undo, embedded tables (`TableRef::Embedded`), WAV 16/32-bit export with `clm ` chunk | NEW |

### Modulation panel
| Idea | Notes | State |
|---|---|---|
| Velocity and note response curves | Drawable global Velocity & Note/Keytrack curves (`Vel Curve` / `Note Curve`) | HAVE (Wave 1B) |
| 10 LFOs (incl. Rössler 2D, Path XY X/Y, Dir, Mono, Anchor) | All 10 LFO tabs (`L1`–`L10`), 2D trajectory editor, Rössler chaos & `Lfo{1..10}Y` sources | HAVE (Wave 1A) |
| 6 DAHDSR envelopes | Delay, Hold, Attack/Decay/Release curves, Tempo Sync & per-Env Legato across Env 1–6 | HAVE (Wave 1B) |
| Extended filters, F1↔F2 blend, Env Untie | 23 extended Serum-2 filter models, Clean mode, Filter Level, per-source `F1↔F2` Blend, `UNTIE` filter tail release | HAVE (Wave 1C) |
| Envelope / LFO view zoom and grid controls | | DONE (Env zoom, LFO cycles, grid in settings) |

### Global and performance
| Idea | Notes | State |
|---|---|---|
| Per-voice random / step values | `Random2`, `DiscreteRandom`, `Alt1`/`Alt2`, `VoiceIndex`, `ActiveVoices`, `Fixed` sources | HAVE (Wave 1B) |
| Envelope and LFO time scaling | Env 1–6 Tempo Sync (`env*_sync`) + `Env{1..6}{Attack,Decay,Release}` mod targets | HAVE (Wave 1B) |
| Tuning: A4 reference, tuning files | `tune_a4` + Scala `.scl`/`.kbm` dropped on the Global tab (`schachtel-core::tuning`, embedded in the preset); MTS-ESP not included (licence check open) | HAVE (Wave 7); MTS-ESP PLANNED |
| UI preferences: mouse-wheel control, double-click = reset or type, tooltips on/off | Double-click types a value today | DONE (wheel, double-click types, tooltips in settings) |
| On-screen keyboard, clip / arp pattern slots | Clip slots (`12` patterns) + Arp importer | PARTIAL (Wave 6): 12 arp / sequence clips with automation and key-switch, arp note clips with grid editor and `ArpClip` import (HAVE); Chord mode and Strum lane in engine, preset, import and editor (HAVE); New-only step modes, wrap and range PLANNED; Serum's MIDI-clip player is not planned |

## Serum 2 Parity Roadmap (Waves 1–7)

1. **Wave 1 — Core Modulation & Filter/DSP Parity (DONE):** 10 LFOs (Rössler 2D + Path XY + Dir + Mono + Anchor + Y outputs), 6 full DAHDSR Envs (Delay/Hold/Curves/Sync/Legato), Mod Matrix (Rise/Fall slew, Aux Curve, Lock Matrix, global Vel/Note curves, new voice/random sources & env time targets), and 23 extended filter models + Clean mode + Level trim + F1↔F2 Blend + Filter Env Untie.
2. **Wave 2 — Oscillator Warp Modes, Scan Rate & Pitch Quantizer (PARTLY DONE, #92):** Done: FM/TZ-FM/AM/RM warps from Sub, Noise and Osc 1–3, distortion and asymmetric warps, modulatable Scan Rate, Detune Random (#77), Phase Memory, initial-phase mod target, per-osc Pitch Quantizer. Open (follow-up ticket): PD from another osc, `Smear`, `Addharmonics`, `kDLM`.
3. **Wave 3 — Sampler, Noise Sample Engine & Granular Expansion (DONE, #93; Tailed is APPROX):** Tailed/linked sample loops & FLAC zones, Sample-based Noise oscillator with detune/keytrack, Granular X/Y pad + Manual/Slicing + full mod-matrix targets.
4. **Wave 4 — Spectral Engine Parity (DONE, #94):** Serum-2 Spectral osc import (embedded audio, root, transients), two warp slots per osc (Shift/Stretch/Smear/Comb), spectral unison (up to 8 lanes, 4 in Eco) and 12 new mod targets. Still open: Serum's oscillator-level scan/loop keys and `kSpectralShift` mapping (see `formats/GAPS.md`).
5. **Wave 5 — FX Rack Parity & Import Coverage (DONE in the importer, #95; key names unverified):** Serum-2 `FXRack1/2` bus send/order/filter/bias key mapping + compressor Single/Multiband import disambiguation.
6. **Wave 6 — 12-Slot Clip & Pattern Sequencer (PARTIAL):** done: clips 1–12 as arp / sequence snapshots (`clip_active`, `clip_quant`, key switch, `blobs.clips`). Also done: note clips (beat-based note lists on held keys) and the `ArpClip0–11` import. Also done: Chord mode and Strum areas (engine, preset, `ArpClip` import of the Strum lane). Open: New-only step modes, wrap and range. The `MidiClip` player is dropped. 12 switchable Arp/Sequence clips with note/automation triggers and Serum 2 clip import.
7. **Wave 7 — Workflow, Tuning & Global Polish (DONE, MTS-ESP deferred):** Scala/MTS-ESP tuning, per-point LFO modulation (`Lfo*Point` targets, global sources), drag-source-to-knob creation, multi-tag/favorites/audition in Preset Browser, zoom/grid view controls & UI preferences.

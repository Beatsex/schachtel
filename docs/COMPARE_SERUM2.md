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
| Preset browser | **Browse tab**: search, banks, categories with counts, sortable list, details, Save as… | NEW |
| FX: rack list + module panels | FX tab (reorderable chain, one module shown) | HAVE |
| GLOBAL: UI settings, voice control, quality, tuning | Global tab (output, voicing, arp/seq, MPE, expression) + settings popover (theme, size) | partly |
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
| Aux invert and aux curve | **Inv** per route (more aux turns the route down); no separate aux curve yet | partly |
| Output/scale column (post-curve gain) | **Output** 0–100 % per route, after curve, amount and aux | NEW |
| Route-count badge on each source (macro, LFO, env) | Number on the ENV / LFO tabs and beside the macro and CC labels | NEW |
| Drag a source onto a knob to create a route | | GAP |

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
| Granular: 10 window shapes with amount / skew (+ random), random offset / direction / pitch / length / pan / level, reverse grains, density Free / Sync / Grains, length Free / Sync / Percent, jump start, max grains, scan range / reverse / key track / tempo lock / bars, loop region + loop grains with crossfade, unison with start / span / spawn pattern, 256-grain pool | Granular More page; osc unison now applies to granular; no X/Y pad, no manual mode, no slicing, no granular mod-matrix targets beyond position yet | NEW |
| Spectral: scan range / reverse / key track / tempo lock / bars, loop region Forward (crossfade) / Ping-Pong, transient preservation, spectral filter (LP / HP / BP / Notch / Comb / Formant / Wavetable mask) with cutoff / sharpness / mix | Spectral More page; the Wavetable mask follows the Pos knob (not its modulation); no spectral unison, no spectral mod-matrix targets beyond position yet | NEW |
| Switch to Wavetable from a sample engine | "WT" button on the sample box (Auto import, first zone of a multi-zone map) | NEW |
| Noise plays a sample, with pitch | `GAPS.md` | PLANNED M5f |
| 3D wavetable view toggle | 2D stacked frames today | GAP |
| Wavetable editor: draw, harmonics view, frame strip, formula, import/export | EDIT button: frame strip with Shift+Click range selection, drag-to-reorder, drop audio on thumbnail to replace single frame, copy/paste, sort (centroid / peak / fundamental / RMS / reverse / shuffle), X/Y grid snap, draw tools (pencil, line, sine, half/quarter sine, ramp, smooth, noise, nudge), 2D/3D view toggle with 3D scrub, harmonics 1–128 magnitude + phase drawing with Odd/Even filter & harmonic ops, single/sel/all frame ops, formula parser with presets, morph (crossfade / spectral / spectral 0φ), LIVE auto-apply audition, undo, embedded tables (`TableRef::Embedded`), WAV 16/32-bit export with `clm ` chunk | NEW |

### Modulation panel
| Idea | Notes | State |
|---|---|---|
| Velocity and note response curves | `GAPS.md` "note / velocity curves" | PLANNED M5f |
| 10 LFOs, 6 envelopes shown as tabs | HAVE (8 LFO tabs shown, 6 envs) | HAVE |
| Envelope / LFO view zoom and grid controls | | GAP |

### Global and performance
| Idea | Notes | State |
|---|---|---|
| Per-voice random / step values (pan, detune, cutoff, env, mod) | A "voice control" source per voice | GAP |
| Envelope and LFO time scaling | | GAP |
| Tuning: A4 reference, tuning files | Scala / MTS-ESP | PLANNED P4 |
| UI preferences: mouse-wheel control, double-click = reset or type, tooltips on/off | Double-click types a value today | GAP |
| On-screen keyboard, clip / arp pattern slots | Clip slots: `GAPS.md` | PLANNED M5f (clips) |

## Suggested order (smallest first)

1. ~~Route-count badges, ‹ › steppers, editable metadata on save, rename/delete user presets~~ (done).
2. ~~Per-channel meters on the Mix tab~~ (done).
3. ~~Matrix: aux invert, output column, drawable curves~~ (done; aux curve still open).
4. ~~FX buses with sends (M5f), Mix-tab bus strips~~ (done; Serum 2 bus import and bus FX as matrix targets still open).
5. Wavetable editor (its own milestone).

# schachtel Design Language

> The editor of schachtel, a polyphonic MPE synthesizer (CLAP/VST3/AU plugin, standalone, later Max for Live). Users are sound designers and producers working inside a DAW, often for hours, often on dim screens.

Extracted on 2026-12-05 from the editor's code (`ui/editor/tokens.css`, `bundle.css`, `editor.css`, `body.html`, `editor.js`) and `docs/UI_UX.md`. The code is the truth; where `docs/UI_UX.md` disagrees, see "Known drift" at the end.

**Sources of truth, in order:** `tokens.css` + `bundle.css` + `bundle.js` come unchanged from the user's "schachtel" design system (a private claude.ai artifact) and are re-copied when it changes; never edit them in this repo. `editor.css` adds the editor's layout and the Bone/Obsidian/Dark/Vellum theme layers on top.

---

## 1. Visual Theme

**Theme statement:** precise, calm, instrument-grade.

**Character:** A dense single-screen instrument panel (1100 × 700 CSS px) where every region shows what it is doing right now: live wavetable, grain cloud, spectrum, filter curve and envelope graphics, with no dead knobs. Colour carries meaning, not decoration: one accent per sound source, one red reserved for modulation, everything else ink on ground. Two material families share one grid: the **ruled** themes (Bone, Obsidian) are square, hairline-ruled, monospaced and motionless like a printed spec sheet; the **glass** themes (Dark, Vellum) use soft 10 px cards, frosted-glass overlays and drifting colour fields behind them.

**References:** Vital-style layout (oscillator rows with large displays, modulation docked at the bottom, route by knob; layout ideas only, no look or assets), studio-equipment front panels, technical drawing / ruled ledger paper (Bone, Vellum), liquid-glass material (Dark, Vellum).

**Themes** (`<html data-theme="…">`, saved with the project, not in presets):

| Theme | Family | Ground | Corners | Type in panels | Motion | Background fields |
|---|---|---|---|---|---|---|
| **Bone** | ruled | warm paper `#e8e4dc` | square (0) | mono | none | hidden |
| **Obsidian** | ruled | matte graphite `#0c0c0f` | square (0) | mono | none | hidden |
| **Dark** | glass | near-black `#0a0a0a` | 10 px cards, pill controls | sans + mono values | 160–200 ms | graphite + concrete blobs |
| **Vellum** | glass | pink `#f2b8c6` under paper `#f2f1ed` | 10 px cards, pill controls | sans + mono values | 160–200 ms | paper blobs |
| **Slate** *(default)* | solid | blue-grey stage `#15181c`, panels `#1f2328`, headers `#272c32` | 6 px plates, 4 px controls | sans, sentence case; mono values only | 160–200 ms | hidden |
| **Canopy** | solid, warm glow | forest-green stage `#0c130f`, panels `#141d17` at 92 %, gold light from below, sky haze above | as Slate | as Slate | 160–200 ms | hidden |

`tokens.css` also defines a **Monolith** theme (warm stone, square ink outlines) that the editor does not offer.

---

## 2. Color Palette

All colour comes from CSS custom properties. Components reference the role token (`--ink-2`, `--osc-1`, `--mod`), never a hex value. Themes swap values; roles never change meaning.

### Neutral roles (ground + ink)

| Token | Dark | Vellum | Bone | Obsidian | Role |
|---|---|---|---|---|---|
| `--ground-000` | `#0a0a0a` | `#f2b8c6` | `#e8e4dc` | `#0c0c0f` | Page / stage background |
| `--ground-100` | `#121211` | `#f2f1ed` | `#f0ede6` | `#131317` | Panels, wells for live visuals, preset box |
| `--ground-200` | `#1b1a18` | `#e6e4de` | `#ddd8ce` | `#1d1d23` | Elevated: knob caps, hover fill, flat segment track |
| `--line` | `#1f1e1c` | `#111111` | `#1c1b19` | `#2d2d35` | Hairlines; in ruled themes and Vellum this rule *is* the structure |
| `--track` | `#2a2825` | ink 15 % | ink 18 % | ink 16 % | Unfilled knob arcs, slider rails, meter bars (decorative; the fill carries the value) |
| `--ink` | `#ebe5d8` | `#111111` | `#171614` | `#f1efe9` | Primary text and values; the only ink allowed on glass |
| `--ink-2` | `#a39c8e` | `#333333` | `#3f3d38` | `#c6c3ba` | Secondary text, meters, icon buttons at rest |
| `--ink-3` | `#8a8478` | `#4a4a4a` | `#5a574f` | `#8c8980` | Tertiary text: knob/slider labels, unselected segments |
| `--ink-disabled` | `#716c64` | `#6e6e6e` | `#8f8b81` | `#5d5b56` | Disabled text; always paired with a dashed outline + strike-through |
| `--accent-ink` | `#0a0a0a` | `#f2f1ed` | `#f7f4ee` | `#0c0c0f` | Text on ink, accent and status fills |

Editor-only layout roles (`editor.css`): `--studio-bg`, `--studio-surface`, `--studio-well`, `--studio-head`, `--studio-rule`, `--studio-grid` (graph grid lines, ink at 5–7 %), `--studio-rad` (0 ruled / 10 px glass), `--studio-gap` (0 ruled / 6 px glass).

### Source accents (one hue per sound source)

Each accent marks everything that belongs to its source: heading, ON pill, knob fills, display trace. Set per panel through `--sg-accent`.

| Token | Dark | Vellum | Bone | Obsidian | Source |
|---|---|---|---|---|---|
| `--osc-1` | `#5a82ff` blue | `#2448c8` | `#2845c6` | `#4e73ff` | Oscillator 1 |
| `--osc-2` | `#c8f031` lime | `#4f6b00` olive | `#4d6b00` | `#8ab414` | Oscillator 2 |
| `--osc-3` | `#2fc39a` teal | `#00775a` | `#006b54` | `#14b08e` | Oscillator 3 |
| `--sub` | `#d9c8ff` lilac | `#6a4bc4` | `#6741c8` | `#8a6be6` | Sub osc (noise uses ink-2) |
| `--flt-1` | `#ff9f43` orange | `#a85200` | `#c84b11` | `#e56527` | Filter 1 |
| `--flt-2` | `#ff6b9a` pink | `#a3124d` | `#a3124d` | `#ff6b9a` | Filter 2 |

### Modulation and status

| Token | Dark | Vellum | Bone | Obsidian | Role |
|---|---|---|---|---|---|
| `--mod` | `#ea4843` | `#b00020` | `#a8182d` | `#f0505f` | **The one red, reserved for modulation:** mod rings, mod bars, playheads, armed state. Alias `--accent-primary`. |
| `--warn` | `#d9a441` | `#7f5500` | `#a86400` | `#e0a83b` | Warning (hot meter, over-budget CPU); always with a ▲ glyph |
| `--clip` | `#ff7a45` | `#b33a00` | `#c84b11` | `#ff7e47` | Error / clipping: the CLIP pill fill; error messages |

### Mod-source families (editor tokens)

| Token | Maps to | Use |
|---|---|---|
| `--src-env` | `--osc-1` | Envelopes: Env panel accent, ENV tab route counts, matrix source bar |
| `--src-lfo` | `--mod` | LFOs: LFO panel accent, LFO tab route counts, matrix source bar |
| `--src-macro` | `--sub` | Macros: macro knobs, macro route counts, matrix source bar |
| `--src-perf` | `--ink-2` | Velocity, note, random, wheel, CC, bend, MPE: neutral |
| `--src-seq` | `--ink-2` | Sequencer lanes: neutral |

A source shows its family as a 3 px bar on the left edge of its select (`.mx-src`); destinations keep their group dot. The design system has no spare hues, so the families reuse theme hues; `--warn` is never one of them.

There is no success or info colour: "on" is said by ink fill or the source accent, never by green.

### Glass (Dark, Vellum)

| Token | Dark | Use |
|---|---|---|
| `--glass-tint` | `rgba(26,25,23,.62)` | Regular glass; the floor at which ink keeps 4.5:1 over any colour beneath |
| `--glass-tint-clear` | `rgba(26,25,23,.12)` | Lens only, never carries text (thumbs while dragged) |
| `--glass-tint-strong` | `rgba(18,18,17,.8)` | Overlays and menus over busy visuals |
| `--glass-rim` / `--glass-rim-low` | warm white .42 / .1 | 135° rim highlight |

Ruled themes turn glass off: `.sg-glass` becomes `--studio-surface` with a 1 px rule, no blur.

---

## 3. Typography

**Families** (embedded as WOFF2 in `fonts.css`, OFL, nothing loaded from the network):
- Sans (interface): **Geist**, then `"Segoe UI", "Helvetica Neue", Arial, sans-serif` (`--font-sans`)
- Mono (values, readouts; all panel text in ruled themes): **Geist Mono**, then `ui-monospace, Consolas, monospace` (`--font-mono`)
- Display (wordmark only): **Instrument Serif** italic, then `Didot, "Times New Roman", serif` (`--font-display`)

**Scale:** ad-hoc, tuned for density (10 → 11 → 12 → 13 → 16 → 20 → 26 px). Labels, sections and titles are uppercase with wide tracking in Bone, Obsidian, Dark and Vellum; Slate and Canopy set them in sentence case with no tracking, 11–12 px sans. Numbers always use tabular numerals.

| Token (`tokens.css`) | Font | Size / LH | Weight | Tracking | Usage |
|---|---|---|---|---|---|
| `--text-wordmark` | display italic | 26 / 32 | 400 | 0 | "schachtel" in the header, lowercase. The only serif. |
| `--text-preset-name` | sans | 20 / 24 | 600 | 0 | Preset name; `*` marks unsaved |
| `--text-title` | sans | 16 / 20 | 600 | .10em | Dialog titles, uppercase |
| `--text-menu` | sans | 13 / 16 | 400 | 0 | Menu items, dialog rows, sentence case |
| `--text-panel-title` | sans | 12 / 16 | 600 | .14em | Panel headings, uppercase, in the panel's accent |
| `--text-body` | sans | 12 / 16 | 400 | 0 | Default text, tooltips, select values |
| `--text-label` | sans | 11 / 14 | 500 | .10em | Knob, slider, segment, button labels; uppercase, ink-3 |
| `--text-section` | sans | 10 / 14 | 500 | .14em | Sub-headings inside a panel; uppercase, ink-3 (known exception to the 11 px floor) |
| `--text-value` | mono | 11 / 14 | 500 | 0 | Readouts under knobs/sliders: number + unit |
| `--text-readout` | mono | 12 / 16 | 500 | 0 | Header meters (VOICES, CPU) |

**Floor:** **11 px is the minimum for interface text** everywhere, the editor included (`bundle.css` allows 10 px for `--text-section` only). Knob labels use `--text-label` (Geist 500, uppercase, .1em, ink-3); Bone and Obsidian set them in Geist Mono.

---

## 4. Components

Controls are built by `bundle.js` (`Schachtel.knob`, `.slider`, `.segmented`) and styled by `bundle.css`. Every control is keyboard operable and every edit is a host gesture (begin / set / end).

### Primitives

| Component | Class | Purpose | Variants | States |
|---|---|---|---|---|
| Knob | `.sg-knob` | Continuous parameter; drop target for an Env or LFO tab dragged onto it (adds a route at 50 %) | 48 px dial / 76 px cell (DS); 2×3 deck, `compact-4`, filter decks in the editor | rest, hover, drag (ns-resize), focus ring, modulated (red `.k-mod` ring), typing |
| Slider | `.sg-slider` | Continuous parameter in a row | solid or glass thumb (32 × 20) | rest, drag (ew-resize), focus, modulated (`.s-mod` bar) |
| Segmented | `.sg-seg` | Choose one of 2–7 options | `is-flat` (ground-200 track), `has-thumb` sliding pill, `has-glass-thumb` | selected (accent fill + accent-ink), hover, focus, dragging |
| Button | `.sg-btn` | Actions and toggles | default, `is-filled`, `is-sm` (28 px), `is-icon` (32 × 32), glass | pressed (`aria-pressed`: ink fill), focus, disabled (dashed outline + strike-through) |
| ON toggle | `.tog`, `.cell-tog` | Source / filter on-off | accent block | on (accent fill), off |
| Dropdown | `.eng-sel`, `.flt-sel`, `.mx-sel` | Engine, filter type, routing, wavetable, matrix source/target | with colour dot (matrix); all use a CSS chevron (`appearance: none`), never the native arrow | open, focus |
| Meter | `.sg-meter`, `.meter` | Level / CPU / voices | bars, readout | normal, hot (warn + ▲), CLIP pill on |
| Fader meter | `.vf-meter` | Peak level beside a Mix fader (−60…+6 dBFS, falls 24 dB/s) | 3 px bar | normal (`--ink-2`), hot ≥ −3 dB (`--warn`), clip ≥ 0 dB (`--clip`) |
| Well | `.sg-well` | Solid ground for live visuals | — | — |
| Glass | `.sg-glass` | Material for panels, buttons, overlays | regular, `is-clear` (lens only), `is-strong` (overlays) | reduced-transparency fallback to ground-100 |

### Components

| Component | Contains | Purpose | Notes |
|---|---|---|---|
| Source panel (`.panel`) | header (accent square, title, engine dropdown, ON), display, deck bar (engine tag, or the table picker for Wavetable; routing dropdown; MORE; FM), knob deck | One sound source (Osc 1–3, Sub/Noise, Filter 1–2) | Accent set once per panel via `--sg-accent` |
| Live display (`.viz-svg`, `.curve`, `.lfo-svg`, `.scope`) | SVG/canvas + corner labels `.viz-tl/tr/bl/br` | Shows what the engine is doing now: wavetable stack, sample + loop, grain cloud, 64-band spectrum, filter response, ADSR, LFO shape | ≤ 30 Hz, decimated, only while visible |
| MORE drawer (`.more-btn`, `.deck-more`) | knobs, segmented | Secondary parameters of a source | Hidden by default |
| FM drawer (`[data-fm]`, `.deck-fm`) | mode segmented (PM/FM/AM), Sync (Osc 2/3), 7 input knobs | What modulates this oscillator: Osc 1–3 (own = FB), Sub, Noise, Flt 1, Flt 2 | Same parameters as the FM tab, which stays the whole-matrix overview |
| Preset box (`.preset`) | ‹, name/menu button, ›, Save | Browse and save presets | `*` after the name when edited |
| A/B compare (`.ab`) | two pressed-state buttons | Two value snapshots | — |
| Page tabs (`.tabs`) | segmented | Osc / Mix / FM / Matrix / FX / Global / Browse pages | 9 px padding so seven tabs fit |
| Channel strip (`.mix-strip`) | header (accent square, name, ON), route or type dropdown, pan or drive knob, vertical fader `.vfader` with value and label | One source, filter, FX bus return or the output on the Mix page | Rows line up across strips; the Out strip keeps empty spacers; bus strips (`.mix-bus`) are 0.72× wide with an "FX ›" button in the route row |
| Route row, full (`.mxp-row`) | number, source, curve (+ ✎ when DRAW), amount bar + %, polarity Bi/Uni, destination with group dot, aux source, Inv (disabled without aux), output bar + %, mute (`--mod` when on), remove | One route on the Matrix page | A muted row dims everything but its mute |
| Route curve editor (`.mxp-ced`) | title (route, source → destination), 5 preset buttons, close ×, SVG with grid + dashed identity line, `--mod` path, square nodes, round bend handles | Drawn curve of one route (x = source, y = output) | Shown only for a DRAW route; double-click adds/removes a point, drag a node or bend a segment |
| Preset browser (`.br`) | search, bank and category lists with counts, sortable list, details panel | Find and load presets | The loaded preset is the selected row (ink fill) |
| Mod matrix row (`.mx-row`) | source/target dropdowns, bipolar amount bar `.mx-bar`, delete | One of 64 routes | `+` adds a row (`.mx-add`) |
| Mixer cell (`.mix-cell`) | label + draggable level bar | Footer levels for OSC 1–3, SUB, NOISE, OUT | double-click resets |
| Macro grid (`.macro-grid`) | 8 knobs M1–M8 | Macros | 4 × 2 |
| FX rack tabs (`.fx-tabs`) | Main / Bus 1 / Bus 2 buttons (`aria-pressed`) + one-line hint | Switch the FX page between the main rack and the two buses | Pressed = `--ink` fill; borders `--ink-3` (3:1 control edge) |
| FX chain row (`.fx-row`) | slot number, drag grip, name (selects), ▲ ▼, ON toggle | One module in the FX rack's signal chain | Rack rows 1–10 solid; spare rows dashed, with ▲ in `--warn` when on but not heard |

### Overlays

| Overlay | Layer | Purpose |
|---|---|---|
| Settings popover (`.settings`) | 20 | Theme + Size (75–150 %) |
| Preset menu (`.preset-menu`) | 20 | Factory / User groups |
| Save box (`.save-box`) | 20 | Name a user preset; errors with ▲ |
| Zones dialog (`.zones-box`) | 25 | Key × velocity map + editable zone table |
| Import box (`.import-box`) | 60 | Preset import progress and report |

### Template

**Studio Grid** (the only screen, 1100 × 700 CSS px; window size changes zoom, not layout):
1. **Header**, 42 px: wordmark · preset box · A/B · page tabs · VOICES / CPU readouts · output scope · settings.
2. **Rack**, 5 columns `118px repeat(3, 1fr) 236px` (Slate: 128 px first column): SUB/NSE · OSC 1 · OSC 2 · OSC 3 · filter column. The filter column (`.flt-stack`) shows Filter 1 or Filter 2 behind a tab bar (`.flt-tab`), with the shared routing (Serial / Parallel, Split) under the tabs.
3. **Modulation bay**, 3 columns `184px 1fr 246px`: MACROS · ENV + LFO · MATRIX.
4. **Footer**, 44 px: latency / sample rate / quality info · mixer cells.

The FM and Global pages replace rows 2–3 with the 5 × 3 FM matrix and the global/MPE settings. The **Mix page** is eight channel strips plus two narrower bus returns before Out; the **Matrix page** is one full-width route table; the **Browse page** is three columns (200 px filters · list · 240 px details). The **FX page** is list + detail: a 264 px chain column (10 rack slots top to bottom = signal order, then the spare modules below a dashed line) and the selected module's panel. Reorder by dragging the grip, ▲ ▼, or Alt + ↑ ↓; moving a spare module above the line swaps it into the rack. Rack tabs above switch to Bus 1 / Bus 2: the same list + detail, with a send/return knob row on top. A module's detail panel is a header, then a 232 px settings column (`.fx-side`: lane and every dropdown or segmented control as a labelled `.ctl-field` row, built by `editor.js` from the control's aria-label) beside a knob grid (`.fx-knobs`, 76 px cells, one ruled row per group). The **Global page** is a 3-column grid of cards (`.gl-card`): Output and MPE, Voicing & Glide and Expression, Arp & Seq spanning both rows; each card is a knob row (`.gl-knobs`) above labelled settings (`.gl-fields`).

---

## 5. Layout

**Grid:** fixed single-screen CSS grid at 1100 × 700 (see the Template above). No scrolling except inside the matrix list and dialogs.

**Base unit:** 4 px (`--space-1`).

**Spacing scale** (`tokens.css`): `space-1` 4 · `space-2` 8 · `space-3` 12 · `space-4` 16 · `space-6` 24 · `space-8` 32 (control height). Gap between editor regions: 6 px in glass themes, 0 in ruled themes (regions share one ruled border instead).

**Radius:** `radius-sm` 12 (wells, preset box) · `radius-md` 16 (panels, popovers) · `radius-lg` 24 (glass) · `radius-pill` 999 (buttons, segments, thumbs, meters). The editor overrides panel corners with `--studio-rad` (10 px glass, 0 ruled); ruled themes force every radius to 0 except knob dials.

**Density:** compact. Primary controls are 28–32 px high; knob decks fill 2 × 3.

---

## 6. Depth

| Token | Value (Dark) | Use |
|---|---|---|
| (none) | flat | Ruled themes: depth is a 1 px `--studio-rule` outline only |
| `--shadow-glass-sm` | inset top highlight + `0 2px 6px rgba(0,0,0,.5)` | Glass buttons, slider and segment thumbs |
| `--shadow-glass` | inset top/bottom highlights + `0 10px 28px rgba(0,0,0,.55)` | Glass panels and overlays |

Vellum replaces drop shadows with a 1.5 px ink outline. Glass blur: clear 3 px · regular 12 px · frosted 28 px.

**Layering (z-index):** background blobs 0 · content 1 · popovers and menus (settings, preset menu, save box) 20 · zones dialog 25 · import box 60. Blobs always paint behind content.

---

## 7. Do's and Don'ts

### Do
- Give each panel its source's accent through `--sg-accent`, and let every control inside inherit it.
- Use `--mod` red only for modulation: mod rings, mod bars, playheads, armed state.
- Say every state twice: disabled = ink-disabled **plus** dashed outline and strike-through; warning = `--warn` **plus** ▲; selected = fill **plus** `aria-pressed`.
- Show values as number + unit in mono with tabular numerals (`-6.0 dB`, `250 ms`, `R20`).
- Put text on glass in `--ink` only (`.sg-glass` remaps ink-2/ink-3 for you); use `is-strong` glass for anything over a busy visual.
- Test every change in all four themes, including the ruled themes' square, motionless, mono variant.
- Keep live displays decimated (≤ 256 points), ≤ 30 Hz, and stopped when hidden.
- Show a switched-off section in grey, not see-through: its accent becomes `--ink-3` and only graphics (displays, dials, faders) fade to 45 %; labels and values stay at full contrast because they stay editable. Muted routes and off footer cells work the same way.
- Keep all text at WCAG AA (4.5 : 1) in every theme, including off sections; check with the contrast audit before committing.

### Don't
- Don't write raw hex in `editor.css` component rules; add or reuse a role token.
- Don't edit `tokens.css`, `bundle.css` or `bundle.js` here; change the design-system artifact and copy them again.
- Don't use red, orange or pink for anything that isn't modulation, clipping or Filter 2.
- Don't add green "success" colour, gradients, glow or decorative animation.
- Don't put text on clear glass, or rely on `--line` / `--track` as a control's only visible edge (both are under 1.5:1).
- Don't set interface text below 11 px (10 px only for `--text-section`).
- Don't animate anything while the synth is idle.
- Don't fade text with `opacity`; use a grey ink token instead.

---

## 8. Responsive

Not responsive by breakpoints. The layout is fixed at 1100 × 700 CSS px; **Size** (75 / 90 / 100 / 125 / 150 %) asks the host to resize the window and zooms the webview so the layout never reflows. Free drag-resizing of the window edge is not implemented. A narrower device strip (169 px tall, Live edition only) is planned in `docs/UI_UX.md` §2.1 and has its own layout.

---

## 9. Agent Prompt Guide

- Reference role tokens (`--ink-2`, `--osc-1`, `--mod`, `--space-3`), never hex values; a new colour need means a new token in the design system, not a literal.
- Red (`--mod`) means modulation and nothing else. One accent per source, set once per panel via `--sg-accent`.
- Every new control must work in all four themes, by keyboard, as a host gesture (begin / set / end), and must have a registry parameter (`markup_ids_match_the_registry`).
- Interface text ≥ 11 px (sections 10 px); labels uppercase with wide tracking; values mono + tabular + unit.
- Oscillator panel buttons MORE / FM keep fixed labels; the pressed fill shows the open view, pressing again returns to MAIN.
- Keep the 1100 × 700 Studio Grid: header 42 · rack 6 cols · mod bay 3 cols · footer 44. New features go into an existing region, a MORE drawer, a page tab or an overlay, never a scrolling page.
- Run `node ui/editor/e2e.mjs` and `cargo test -p schachtel-plugin` after any editor change.

---

## 10. Motion

| Use | Duration | Easing |
|---|---|---|
| Button / segment colour change | 160 ms | default (ease) |
| Segment thumb slide | 200 ms | `cubic-bezier(.2,.8,.2,1)` |
| Live visuals | ≤ 30 fps | — |

Ruled themes (Bone, Obsidian) disable all transitions and animations. `prefers-reduced-motion: reduce` removes control transitions; `prefers-reduced-transparency: reduce` replaces glass with solid `--ground-100`. Nothing animates while idle.

---

## 11. Voice & Tone

- Panel and section names: short names in sentence case in markup (`Osc 1`, `Filter 2`, `Matrix 4/64`, `Env 1 · Amp`); acronyms stay capitals (`LFO`, `MIDI CC`, `FM`, `MPE`). Bone, Obsidian, Dark and Vellum display them uppercase through CSS; Slate and Canopy show them as written.
- Labels: one or two words, title case in markup (`Cutoff`, `Res`, `Keytrk`, `Pitch Spr`); uppercase only by theme CSS, never typed in capitals.
- Values: number + unit, typed the same way they read (`-6 dB`, `250 ms`, `R20`).
- Menus and dialogs: sentence case. Messages state the fact and the fix ("Size not supported by the host"), errors prefixed with ▲.
- Factual names for other products' formats ("Import Vital preset"); no vendor names or logos as decoration.

---

## Known drift (to resolve)

Fixed on 2026-12-05: Filter 2 in Bone/Obsidian, editor text below 11 px, knob label style, Obsidian modulation red, and white text on accent-filled toggles (now `--accent-ink`). Then: Filter Cutoff's value in the 4-column filter decks (narrow cells show kilohertz as `1.80k`), clipped filter-type, matrix and noise-colour dropdowns, clipped knob labels (MPE Bend, Pressure, Spec), the FM drawer caption, undefined tokens (`--bg-*`, `--fg-2`, `--font-serif`, `--studio-card`) and raw colour fallbacks; the Dark/Vellum wordmark now uses `--text-wordmark`. Later the same day: mod-source colours (`--src-*`), filter curves that turn grey with their filter off, `docs/UI_UX.md` §4 rewritten to point here, and layout gaps and paddings snapped to an even 2 px sub-grid of the 4 px scale (6 px = the studio gap). Insets inside small controls (1–5 px text insets, 9–14 px chevron room in selects) are component metrics, not spacing tokens, and stay as tuned.

| # | Finding | Where | Severity |
|---|---|---|---|
| 3 | `tokens.css` defines a Monolith theme the editor doesn't offer; Bone and Obsidian live only in `editor.css`, not in the design system. | `tokens.css`, `editor.css` | P3 |

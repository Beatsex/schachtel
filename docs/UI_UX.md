# schachtel — UI / UX plan

Goal: a sound-design UI on the level of today's best soft synths (in the class of Vital, Serum 2, Phase Plant, Pigments — learn from their interaction ideas, **don't copy their look**) that still feels native in Ableton Live, works with automation, undo, presets and Push, and **never costs audio performance**.

---

## Non-negotiables (moved from CLAUDE.md)
- Surfaces: the **Editor** — one web UI (`ui/editor/`) used in the plugin (webview), later in the standalone app and in M4L (`jweb` window) — plus, in the Live edition only, the 169 px device strip (see `docs/LIVE_EDITION.md`). The editor talks to its host only through one JSON message protocol (documented at the top of `ui/editor/editor.js`) with one bridge per front end (plugin `window.ipc`, browser mock `mock.js`, later Max).
- In the plugin the host parameters are the source of truth: the editor changes them with begin/perform/end-edit gestures, so automation recording and undo work.
- UI never touches the audio thread. Viz data: decimated (≤ 256 points), ≤ 30 Hz, only for visible displays. Closed editor = 0 CPU.
- WCAG AA contrast; reduce-motion setting; keyboard-navigable editor. Design language: `DESIGN.md`.

---

## 1. Principles

1. **See what you hear.** Every engine shows what it is doing *right now*: the scanned wavetable frame, the grain cloud, the spectrum, the stretch playhead, each voice's MPE expression. No dead knobs.
2. **One gesture to any sound change.** Every parameter is reachable in ≤ 2 clicks from the device strip; modulation is drag-and-drop, never a dialog.
3. **Live-native first.** Parameters are real Live parameters: automatable, MIDI-mappable, undoable, saved in sets and presets, on Push banks. Follow Live's theme and conventions (shift-drag fine, double-click reset, Info View hints).
4. **Progressive depth.** The strip is the *performance face* (play, tweak, perform). The **Editor window** is the *sound-design face* (everything). Beginners never need the editor; experts never feel limited.
5. **UI never touches audio.** UI runs on Max's main thread / in a separate web view. Visual data is decimated and rate-limited. A hidden UI costs ~0 CPU.
6. **Calm, precise, readable.** Dense but not cluttered: 4 px grid, one accent per oscillator, motion only to explain state, no decorative glow.

---

## 2. Surfaces
**The plugin is the main product**; the standalone app shares its build; the Max for Live device is the later "Live edition" (docs/ARCHITECTURE.md "Hosts & formats"). **One editor (`ui/`) serves all three**; only the bridge adapter differs. Build order for UI: plugin webview + mock bridge first (U0–U7 target the plugin), Max/jweb adapter and the device strip in the L-track. The device strip (2.1) exists only in the Live edition. In the plugin and standalone, the editor window opens directly and starts with a compact **performance header** (preset, macros, A/B, MPE, output) that mirrors the strip, so the strip's workflow exists everywhere. The standalone adds an audio/MIDI settings page.

### 2.1 Device strip (in Live's device chain, fixed height **169 px**, ~980 px wide)

```
┌────────┬──────────────────────────────────────────────────┬──────────┬──────────────┬────────┬─────┐
│ HEADER │  OSC 1        │  OSC 2        │  OSC 3          │ SUB/NOISE│  8 MACROS    │ FILTER │ OUT │
│ preset │ [WT|GR|SP|ST|SA]  type tabs per osc              │ shape    │ ◯ ◯ ◯ ◯     │ cutoff │ ▮▮  │
│ < >  ★ │ ┌───────────┐ ┌───────────┐ ┌───────────┐       │ color    │ ◯ ◯ ◯ ◯     │ res    │ vol │
│ A/B    │ │ live viz  │ │ live viz  │ │ live viz  │       │ level    │ (Push bank 1)│ drive  │ CPU │
│ MPE ●  │ └───────────┘ └───────────┘ └───────────┘       │          │              │        │     │
│ Q: Nor │  Pos  Level    Pos  Level    Pos  Level          │          │              │        │ ⤢   │
└────────┴──────────────────────────────────────────────────┴──────────┴──────────────┴────────┴─────┘
                                                                                         ⤢ = open Editor
```
- **Header:** preset name with prev/next, favorite ★, **A/B compare**, MPE badge (lights when MPE data arrives), Quality (Eco/Normal/High), Expand ⤢.
- **Osc cards:** engine type tabs, a live mini-visual per engine, the two most important knobs per engine type (Wavetable: Position, Level · Granular: Position, Density · Spectral: Tilt/Freeze, Level · Stretch: Stretch, Freeze · Sampler: Start, Level). The knob meaning changes with the engine type, labels too.
- **8 Macros:** user-assignable, nameable, colored; first Push bank. The main way to perform.
- **Filter, Out:** cutoff/res/drive, output level with peak meter, CPU readout (from the external, averaged).
- All controls here are native `live.*` objects (fast, crisp, theme-aware, Push-mapped). Visuals are `v8ui` (Max 9) / `jsui` fallback.

### 2.2 Editor window (floating, resizable, opened with ⤢)

A full sound-design environment built as a **web UI in `jweb`** (HTML/TypeScript, WebGL2 / Canvas2D), loaded only when opened.

```
┌ Tabs: OSC · FM · SPECTRAL · MOD · MPE · FX · PRESETS ─────────────────────── search ⌘K · undo ↶ ↷ · zoom ┐
│ ┌ Osc 1 ─────────────────────┐ ┌ Osc 2 ───────────┐ ┌ Osc 3 ───────────┐ ┌ Sub / Noise ┐              │
│ │  big engine editor          │ │ collapsed card   │ │ collapsed card   │ │             │              │
│ │  (3D wavetable / grain      │ │                  │ │                  │ │             │              │
│ │   cloud / spectrogram …)    │ └──────────────────┘ └──────────────────┘ └─────────────┘              │
│ └─────────────────────────────┘                                                                         │
│ ── Mod sources dock (always visible, draggable): ENV1 ENV2 LFO1 LFO2 MACRO1-8 VEL │ MPE: PITCH SLIDE PRESS STRIKE LIFT ──│
└──────────────────────────────────────────────────────────────────────────────────────────────────────────┘
```

---

## 3. Screens & key interactions

### 3.1 Oscillators
| Engine | Main visual | Direct manipulation |
|---|---|---|
| **Wavetable** | 3D stacked-frame view (toggle 2D), current frame highlighted and morphing live; harmonic bar view of the frame | drag Position on the 3D view; drop a WAV to load; spectral warps shown as an overlay on the harmonic bars |
| **Granular** | waveform with live grain cloud (dots: position, size, pitch as color, pan as y-offset) | drag position/spray region on the waveform; density/size by dragging the cloud |
| **Spectral** | scrolling spectrogram + current spectrum | **draw** a spectral filter/tilt curve; freeze button freezes the display too |
| **Stretch** | waveform with playhead + loop region, spectrum of the current frame, spectral-chain strip | drag loop region; scrub position; chain stages as reorder-ready cards (fixed order in v1) |
| **Sampler** | waveform with start/end/loop markers + key/velocity zone map | drag markers (snap to zero crossings), drag zones on the keyboard map |

Engine switch: a type tab per osc; switching crossfades audio (engine side) and animates the editor card.

### 3.2 FM / PM / AM
- **Matrix view:** 5 sources × 3 carriers grid; each cell is a drag-value with mode color (PM/FM/AM); feedback on the diagonal.
- **Graph view (toggle):** nodes = oscs, edges = routes, thickness = amount, edges pulse with the live index; cycles visibly marked. Invalid routes (non-phase carriers for PM/FM) are greyed with a reason on hover.

### 3.3 Spectral modulation
- Per-osc warp stack (tilt, odd/even, stretch, shift, phase-random, frame morph) with before/after spectrum overlay.
- Cross-osc mode (Vocode / Morph / Gate) chosen by dragging one osc card onto another → mode picker popover.

### 3.4 Modulation (the core UX)
- **Drag-and-drop:** drag any source from the dock (envelopes, LFOs, macros, velocity, **MPE Pitch/Slide/Pressure/Strike/Lift**) onto any knob → route created.
- **Mod ring** around every modulated knob: a red arc (`--mod`) from the value, as long as the summed amount of the live routes into that parameter (a share of the knob's travel, not converted to the target's units). Alt+drag (Shift = fine) or Alt+arrows set the amount of the knob's first route; the value stays. Planned: a moving dot for the live value (of the most recent voice).
- **Mod list** (MOD tab): searchable table — source, target, amount, curve (linear/exp/S), per-voice/global, mute. Multi-select to scale depths.
- **Envelope/LFO editors:** drawable multi-segment shapes with curve handles, tempo sync, retrigger modes, live playhead per voice.
- **Macros:** name, color, range per assignment; "Learn" mode — move knobs while a macro is armed to assign.

### 3.4b Sound-design depth (docs/SOUND_DESIGN.md)
- **Slot counts:** 10 LFOs and 6 envelopes exist; the dock shows 4 + 4 and a "+" tab reveals the rest (also auto-revealed when an imported preset uses them). Import reports link "dropped" items to their GAPS.md row with a "planned" badge.
- **Mod dock** (bottom of VOICE): tabs ENV 1–4, LFO 1–4, RANDOM, MACROS, MPE, each with a route count. LFO tabs show a toolbar: shape presets (Sine/Tri/Saw/Square/S&H/Random/Chaos/Custom), mode (Free/Trig/Env), rate + sync, grid, delay/rise, smooth; the graph is drawable with per-segment curve handles and a live playhead per voice.
- **Osc rows:** two warp-mode buttons per wavetable osc; unison menu (1–16, stack).
- **Filter panel:** F1/F2 tabs, type selector, serial/parallel; each osc row shows its filter routing.
- **FX tab:** a 10-slot rack (reorder, on/off, mix) on the left, the selected module's editor on the right; Splitter shows two lanes.
- **ARP tab:** arp settings + 16/32-step grid (click to toggle, drag for velocity), transpose row, probability, 2 mod lanes.
- **MATRIX tab:** columns source · aux · target · amount · curve · scope · mute.

### 3.5 MPE
- **Expression monitor:** up to 16 voice "bubbles" — x = pitch bend, y = slide, size = pressure, ring = strike/lift; fade out on release.
- Per-dimension curve editor (input → output) with sensitivity presets ("light touch", "firm"), bend range, zone, and a **test mode** that shows incoming raw data per channel (great for setting up controllers).

### 3.6 FX
Chain of cards (chorus, delay, reverb, later more) with bypass, mix, and a mini visual each. Reorder by drag (once the DSP supports it).

### 3.7 Presets & workflow
- Browser: categories (Pad, Bass, Lead, Keys, Texture, FX, MPE), tags, favorites, search, author; preview on click (plays a short phrase through the device).
- **A/B compare**, **undo/redo** (Live's undo for parameter changes; editor-local history for non-parameter edits), **Init**, **Randomize** with per-section locks and amount.
- **Snapshots:** 4 snapshot slots per preset with a morph slider (performance feature, a macro target).
- **Import:** "Import…" button and drop zone in BROWSE for Vital, Serum and Phase Plant presets and wavetable WAVs (formats as decided in the I0 spike — see docs/IMPORT.md); batch import of folders; an import report per file (mapped / approximated / dropped, with reasons); imported presets land in an "Imported" category tagged with their source format. Drop a wavetable WAV directly on an osc display to load it.
- Presets are Live device presets (`.adv`) so they live in Live's browser; the editor's browser reads the same folder and adds tags/favorites in a sidecar JSON.

### 3.8 Onboarding & help
- Init patch is musically useful; 20+ factory presets that each demonstrate one engine/feature.
- Every `live.*` object has an **Info View annotation** (Live shows it on hover); the editor has hover hints and a `?` overlay mode that labels the current screen.
- Values show on hover/drag with units; double-click resets; shift-drag fine; type-in values on double-click in the editor.

### 3.9 Accessibility
- Full keyboard navigation in the editor (tab order, arrow keys change values, ⌘K command palette for "go to parameter").
- Contrast ≥ WCAG AA for text; mod colors distinguishable for common color-vision deficiencies (validated palette), never color as the only signal (shape/label too).
- UI scale 100 / 125 / 150 / 200 %; **Reduce motion** setting (also lowers CPU).

---

## 4. Visual design system

**Source of truth: [`DESIGN.md`](../DESIGN.md)** (extracted from the shipped editor code). This section only keeps the direction and the rules that hold beyond the editor; the earlier palette and type proposal (sand/clay oscillator colours, Inter Tight / IBM Plex Mono, 11/13/16 px) was replaced by what shipped.

- **Direction:** *layout* in the spirit of Vital (oscillator columns with large live displays, flat arc knobs, a modulation bay docked at the bottom with source tabs and a big graph editor). *Look:* our own Studio Grid: one accent per sound source, **one red reserved for modulation** (mod rings, playheads, armed state), everything else ink on ground. Take inspiration only: no Vital or Serum assets, code or look, and no artist names, logos or album art.
- **Themes:** four, one grid. *Ruled* Bone and Obsidian (square, hairline rules, mono panel text, no motion) and *glass* Dark and Vellum (10 px cards, frosted overlays). Base tokens come unchanged from the design system (`ui/editor/tokens.css`); Bone and Obsidian and the editor-level tokens (`--studio-*`, mod-source families `--src-*`) live in `editor.css`.
- **Colour roles:** `--osc-1/2/3`, `--sub`, `--flt-1/2` per source; `--mod` for modulation; `--warn` (always with ▲) and `--clip` for status; no success/info colour. Mod-source families: Env = Osc 1 blue, LFO = modulation red, Macro = violet, performance and sequencer sources neutral. Text keeps WCAG AA (4.5:1) in every theme, also in switched-off sections (they grey their accent, never fade text).
- **Typography:** Geist (interface), Geist Mono (values, all panel text in ruled themes), Instrument Serif italic for the wordmark only, all embedded (OFL). Interface text ≥ 11 px; labels uppercase with wide tracking; values tabular with units.
- **Grid & shape:** fixed 1100 × 700 CSS px (window size zooms, never reflows), 4 px base unit, 1 px hairlines.
- **Theme in Live (L-track):** the strip follows Live's theme; `v8ui` and `jweb` read Live's theme colours and pass them to the web UI on load and on change.
- **Motion:** 160–200 ms for state changes; live visuals ≤ 30 fps; nothing animates while idle; ruled themes and reduce-motion turn decorative motion off.
- **Iconography:** one stroke icon set drawn as inline SVG; no emoji.

---

## 5. Architecture

```
 live.* objects (source of truth for every parameter: automation, undo, Push, presets)
      │  ▲
      ▼  │ set (no output)                          pattr (blob params): file paths, wavetables,
 schachtel~ (Rust) ── viz data (defer_low, ≤30 Hz) ──► v8ui strip visuals        zone maps, mod routes
      │                                    └────────► bridge.js ⇄ jweb editor (JSON messages)
      ▼
   plugout~
```
- **Parameters:** every user-facing parameter is a `live.*` object (editor-only ones hidden in the strip but still Live parameters). The editor changes a value by messaging the `live.*` object, which then drives the external — so automation recording, undo and Push all just work. Values coming back use `set` to avoid feedback loops.
- **Non-numeric state** (sample/wavetable file paths, zone maps, mod-route list, MPE curves, snapshots): stored in `pattr` objects with parameter mode / blob type so it's saved in Live sets and `.adv` presets — verify the exact mechanism in the Max docs before building.
- **Live parameter count:** keep the *automatable* set focused (target ≤ ~250); routes and curve points are blob state, not individual parameters. Mod depths that users want to automate → expose via macros.
- **Visual data from DSP:** the external sends compact, decimated frames (≤ 256 points per display: spectrum bins in log-frequency, grain list capped at 64, 16 voice expression tuples, wavetable frame index, CPU %). Sent via `defer_low` at ≤ 30 Hz, and **only for displays that are visible** (UI sends `viz <display> on/off`).
- **Bridge:** `bridge.js` (Max JS) translates between Max messages and the web view's JSON messages (`window.max` API in `jweb`). One typed message schema (`ui/src/protocol.ts`) shared by both sides.
- **Web editor stack:** TypeScript + Vite, **Svelte 5** (compiled, tiny runtime) for UI, WebGL2 (via a thin helper) for 3D wavetable and spectrogram, Canvas2D for the rest. Built to a **single self-contained HTML file** (no CDN, works offline) copied into `device/ui/` and frozen with the device.
- **Dev without Max:** a **mock bridge** that simulates parameters and viz data, so the whole editor can be developed and tested in a normal browser (also in the Linux cloud container).
- **Push:** `live.banks` defines Push banks: Bank 1 = Macros, then Osc 1/2/3, Sub/Noise, FM, Filter/Amp, MPE, FX. Short names ≤ 8 characters planned per parameter.

## 6. UI performance budget
| Situation | Target (main thread / web view) |
|---|---|
| Strip visible, idle | < 0.5 % CPU, no redraws |
| Strip visible, playing | < 2 % CPU |
| Editor open, playing, all visuals on | < 6 % CPU, 30 fps steady |
| Editor closed | web view unloaded, 0 % |
| Live window hidden / device collapsed | viz streaming paused |
- Audio thread is never involved in UI work; viz data is copied out at control rate into a lock-free buffer, decimated on the main thread.
- Redraw only on change; reuse WebGL buffers; no layout thrash (fixed-size canvases, CSS transforms for motion).

## 7. Phased plan
| Phase | Deliverable | Exit criterion |
|---|---|---|
| **U0 Spike** | `jweb` floating window in an M4L device + `bridge.js` round trip; one `v8ui` display fed by the external | param change in editor → `live.*` → audio and back < 30 ms; automation records; undo works; CPU numbers measured; decision jweb vs. v8ui-only confirmed |
| **U1 Design** | tokens, wireframes for strip + every editor tab, interaction spec | reviewed and approved by the user |
| **U2 Strip** | final 169 px strip with live visuals, macros, A/B, Push banks | usable without the editor; Push banks correct |
| **U3 Editor shell** | tabs, mod dock, protocol, mock bridge, command palette, scaling | runs in browser (mock) and in Live (real) |
| **U4 Engine editors** | per-engine visual editors (wavetable 3D, grain cloud, spectrogram, stretch, sampler zones) | each passes the UI budget with 16 voices playing |
| **U5 Modulation** | drag-and-drop routes, mod rings with live values, mod list, env/LFO editors, macros learn | route created in one drag; values persist in set + preset |
| **U6 FM, spectral-mod, MPE screens** | matrix/graph, warp stack, expression monitor | MPE test mode shows controller data correctly |
| **U7 Presets & polish** | browser, tags, snapshots, randomize, onboarding, a11y, reduce motion | usability test (below) passed |

## 8. Validation
- **Automated:** Vitest unit tests (protocol, state), Playwright tests of the editor against the mock bridge (screenshots at 100/200 %, keyboard-only flows, reduced motion), bundle-size check (< 1.5 MB single HTML).
- **In Live:** automation record/playback for 10 random parameters, undo after editor edits, save/reload set with samples + routes, preset save/load, Push banks, 4 instances with editors open, theme switch light/dark.
- **Usability test** with 3–5 musicians, think-aloud, tasks timed:
  1. Load a sample and make a pad with Stretch + Freeze (target < 2 min)
  2. Map MPE Pressure to an FM amount (< 30 s)
  3. Find and change the wavetable spectral tilt on Osc 2 (< 20 s)
  4. Save a preset, A/B it against the previous one
  Fix every task that fails or exceeds its target, retest.

## 9. Clickable mockup
A clickable strip + editor mockup served as the visual reference for U1. It is kept outside this repository and was a mockup, not production code; the editor in `ui/editor/` supersedes it.

## 10. Open decisions (owner: user)
1. **Editor tech:** `jweb` web UI (recommended — best visuals and dev speed, testable in a browser) vs. `v8ui`/`jsui` only (lighter, fewer moving parts, less capable). U0 measures both.
2. **Minimum Max version:** Max 9 (needed for `v8ui`; check which Live 12 versions bundle it) or support Max 8 with `jsui` fallback.
3. **Visual identity:** Live-native look everywhere vs. Live-native strip + its own branded editor.
4. **Strip width:** ~980 px (everything visible) vs. a narrower strip with section tabs.

### 10a. Decided for the plugin editor (Nov 2026, user)
- **Editor tech (plugin + standalone): own thin integration of `wry` (Tauri's webview library, Apache-2.0/MIT, ≥ 0.57.3 for the Windows fix for DLLs the host unloads and reloads) inside a `baseview` child window** — not the `nih-plug-webview` crates (original unmaintained since Jan 2025, fork with an old wry and a single maintainer). Code: `crates/schachtel-plugin/src/editor.rs` (~250 lines).
- **Platforms: macOS + Windows first.** wry needs GTK to embed on Linux; there the plugin shows the host's generic parameter view for now. The Linux standalone app can get the editor in its own window later.

- **Design system:** the user's "schachtel" design system (Dark + Vellum themes, liquid-glass material, knob/slider/segmented controls; maintained outside this repository by the owner) is the visual source. Its `tokens.css`, `bundle.css` and `bundle.js` are copied unchanged into `ui/editor/`; when the design system changes, copy them again.
- **No build step for the editor (for now):** the design system's controls are plain JS without dependencies, so the editor is plain HTML/CSS/JS (`ui/editor/`) that the plugin inlines as one string at compile time (`crates/schachtel-plugin/src/page.rs`). This replaces the earlier plan of TypeScript + Vite + Svelte in `ui/`; revisit when the editor grows (mod matrix, LFO drawing) — the bridge messages stay the same either way. **Types (Dec 2026):** `editor.js` and `mock.js` start with `// @ts-check` and use JSDoc types; `ui/editor/tsconfig.json` + `globals.d.ts` (bridge, mock and design-system globals) let `npx -y -p typescript@5 tsc -p ui/editor` check them with no build step and nothing new shipped. `strictNullChecks` is on and CI runs the check (Dec 2026); `noImplicitAny` stays off (about 600 untyped parameters/objects). A full move to `.ts` (with a compile step before `page.rs` inlines the output) stays an option if stricter types are wanted.

### 10c. P3 Studio Grid editor (built, waiting for the DAW test)
The plugin window (1100 × 700) uses a dense, single-screen Studio Grid layout across all 4 themes (**Bone** warm studio paper default, **Obsidian** matte graphite, **Dark** soft cards, **Vellum** ink-ruled cards):
- **Header (42 px):** wordmark, preset box (`‹`, name/menu, `›`, Save), A/B compare, page tabs (**Osc** / **FM** / **FX** / **Global**), VOICES / CPU readouts, live output scope, and Settings popover (Theme + Size 75–150 %).
- **Upper 6-column Rack (`SUB/NSE` · `OSC 1` · `OSC 2` · `OSC 3` · `FLT 1` · `FLT 2`):**
  - Col 1 toggles between **SUB** (waveform display, shape dropdown, filter routing `F1/F2/Both/Direct`, level, pan, `-1/-2 OCT`) and **NSE** (noise display, color dropdown, filter routing, stereo pill, level, pan, tone).
  - Osc 1–3 each pair a header (accent square, engine dropdown **Wavetable / Sampler / Granular / Spectral**, accent **ON** block) with a tall live graphic display (stacked 3D wavetable morph with playhead, sampler waveform + loop region + drop/Zones bar, live granular cloud with grain arches & active dots, or 64-band log bar spectrum with Lo/Hi Cut shading, Tilt slope & Freeze highlight) and a **2×3 primary knob deck** plus a per-source filter routing dropdown (`F1/F2/Both/Direct`) a **MORE** toggle revealing secondary parameters, and an **FM** toggle showing what modulates that osc (PM/FM/AM mode, Sync for Osc 2/3, and the 7 inputs from Osc 1–3 incl. feedback, Sub, Noise, Flt 1, Flt 2 — the same parameters as the FM tab, which stays as the full-matrix overview) (Octave/Unison/Width, Loop mode/Fade, Granular Source/Window/Scan/Spread/Reverse, Spectral Source/Pos/Speed/Lo/Hi Cut/Phase).
  - Cols 5–6 host live **FLT 1** and **FLT 2** modules (12-model type dropdown, accent **ON** toggle, live SVG magnitude response curve with cutoff line & readout, **Serial / Parallel** routing segmented bar, and 2×3 knobs: `Cutoff`, `Res`, `Drive`, `Env`, `Keytrk`, `Mix`).
- **Lower Modulation Bay (`MACROS 1–8` · `ENV 1–3` + `LFO 1–4` · `MATRIX 0/64`):** 8 live Macro knobs (`M1–M8`), switchable **ENV 1 (AMP) / ENV 2 / ENV 3** ADSR curve + knobs, switchable **LFO 1–4** live waveform SVG (7 shapes incl. S&H, Smooth Random, Chaos) + `Free`/`Retrig`/`Env` mode + `Hz`/`Sync` + 15 musical divisions + 5 knobs (`Rate`, `Phase`, `Delay`, `Rise`, `Smooth`), and the live scrollable **64-slot Mod Matrix** (`+` add, Source/Target dropdowns with color dots, draggable bipolar Amount bar, delete).
- **Bottom Status & Live Mixer Footer (44 px):** `LATENCY` + sample rate / Quality readout, plus draggable level bars for **OSC 1–3**, **SUB**, **NOISE**, and **OUT** (double-click resets).
- **FM & Global pages:** 5 × 3 FM/PM/AM matrix + feedback + hard sync; Output Gain, Quality, Bend Range, MPE Zone/Bend, and Expression amounts/curve.
- **FX page (rack):** a chain column lists the 10 rack slots top to bottom in signal order, with the 3 spare modules (not processed) below a dashed line; the selected slot's panel fills the rest. Drag a row by its grip, use ▲ ▼ or Alt + ↑ ↓ to move it; moving a spare module above the line swaps it into the rack. Each move sends `{t:"fx-order", order:[10 ids]}`; the plugin stores it in `PatchBlobs::fx_order` (empty = default order, so older files are unchanged), saves it with the project and in user presets, and the audio thread crossfades to it click-free (4 ms). A spare module that is on shows ▲ (not heard). Not part of A/B, host undo or the `*` marker yet. Tabs **Main / Bus 1 / Bus 2** above the chain switch racks; each bus rack is the same chain + panels with `busN_` parameters (its own order, sent as `{t:"fx-order", rack:N, order}`, stored in `PatchBlobs::bus_fx_order`), with a row of send knobs (Osc 1–3, Sub, Noise; taken before the filters) and the Return knob above it.
- **Mix page:** one strip each for Osc 1–3, Sub, Noise (on, filter route, pan, level fader), Filter 1/2 (on, type, drive, mix fader) and Out (gain fader), each with a peak meter beside the fader (measured only while the Mix page is shown; −60…+6 dBFS, amber from −3 dB, red at 0 dB); filter topology and split above. Faders: drag (the value follows the pointer), arrows 1 % (Shift 0.1 %), PageUp/Down 10 %, Home/End, double-click or Delete resets. Bus 1 / Bus 2 return strips (narrower) sit before Out: return fader with the bus peak meter and "FX ›", which opens that bus rack on the FX page.
- **Matrix page:** every modulation route with all its fields (source, curve, amount, polarity, destination, aux source, aux invert, output, mute, remove) and `+ Route`; curve DRAW opens a curve editor under the list (up to 16 points, double-click adds/removes, drag a segment to bend it, 5 presets); the Osc page's matrix shows the same routes. The route list the host echoes during an amount drag is held until release.
- **Browse page:** search (name, category, author, notes), banks (All / Factory / User), categories with counts (`meta.category`), a list sortable by name / category / author / bank, and the loaded preset's details with Save as… (name, category, author, notes) and, for user presets, Rename and a two-click Delete. Click or ↑ ↓ loads. Import stays drag-and-drop onto the window.
- **Every parameter has a control** (verified by `markup_ids_match_the_registry`).
- **Controls:** drag vertically (Shift = fine), arrow keys 1 % (Shift 5 %), PageUp/Down 10 %, double-click resets, double-click the value (or Enter) to type one (`-6 dB`, `250 ms`, `R20`; parsed by the registry), Delete resets. Every edit is a host gesture (begin/set/end), so automation recording and host undo work; host changes flow back into the page.
- **Size:** Settings → Size (75 / 90 / 100 / 125 / 150 %) asks the host to resize the window (CLAP `request_resize`) and zooms the webview, so the layout stays 1100 × 700 CSS px; if the host refuses, the size stays and the page says so. Saved with the project. Free drag-resizing of the window edge: later, if needed.
- **Themes:** **Bone** (default for new instances and older projects) = warm `#e8e4dc` studio paper with crisp 1 px `#1c1b19` ruled borders and square corners; **Obsidian** = the same ruled grid on matte near-black `#0c0c0f`; **Dark** and **Vellum** keep soft rounded cards over the same 6-column Studio Grid. Switched in Settings; saved with the project (plugin state field `editor`, not part of `.schachtel` presets).
- **Presets:** the header's preset box steps through Init + the factory presets (built into the plugin from `assets/presets`) with ‹ ›, or picks one from the list under the name. Loading sets every parameter that differs as its own host gesture (hosts record it like knob moves; nothing is restored on the audio thread); presets with other wavetable sources go through nih-plug's state restore. `*` after the name while any value differs from the loaded preset (undoing the edit clears it). The loaded name is saved with the project. **User presets:** the save button (or Ctrl/Cmd+S) asks for a name and writes `Documents/schachtel/Presets/<name>.schachtel` (macOS `~/Documents/…`, Windows `%USERPROFILE%\Documents\…`; `SCHACHTEL_PRESET_DIR` overrides it). The list shows them under "User", sorted by name; saving over an existing name asks to replace. No OS file dialog on purpose (modal dialogs from plugin windows misbehave in several hosts); dropping files onto the editor comes with sample loading. **A/B compare:** the A | B buttons next to the preset box hold two full sets of values; the first switch to B copies A, then each switch stores the current values in their slot and sets the other slot's (one host gesture per changed parameter). The slots survive closing the editor, not reloading the project. Wavetable sources are not part of A/B yet (no table loading UI).
- **Samples & zones:** drag one WAV, several WAVs, or a folder of WAVs from the desktop onto an osc's sample box (Sampler engine, or Granular / Spectral engines with Source = Sample). Multiple files are auto-mapped into key/velocity zones from each WAV's `smpl` chunk (unity note + pitch fraction) or note name / MIDI number in the file name (C3 = 60, same-root files split into velocity layers, key ranges meet half-way). Click **Zones** to open the zone dialog (mini key × velocity map + editable table for root, key range, velocity range, tune in cents, gain in dB, and per-zone delete). The plugin keeps the paths (saved with the project and in user presets as absolute paths; moved files show "missing"), loads them on the worker thread, and slots/zones using the same file share one `Arc<SampleData>`. × removes the slot's samples. The page never sees or sends file paths, only slot/zone indices. Changing the engine type affects new notes; held notes keep theirs.
- **Meters, Grain Cloud & Spectrum:** voices, audio-thread load (smoothed), output scope, per-slot granular cloud snapshots (up to 32 active grain dots + `active / cap` count), and per-slot 64-band live spectrum snapshots (lock-free atomics at ≤ 30 Hz) are captured only while the editor is open (closed editor = 0 CPU).
- **Fonts** are embedded (Geist, Geist Mono, Instrument Serif; OFL), so the page loads nothing from the network.
- **Browser preview:** serve `ui/editor/` (e.g. `python3 -m http.server -d ui/editor`) and open `dev.html` — a mock host (`mock.js`, parameter list generated from the registry) stands in for the plugin. `node ui/editor/e2e.mjs [shots-dir]` runs the Playwright checks (gestures, toggles, segmented choices, typed values, presets, sampler zones, granular cloud/source toggle, spectral live spectrum/freeze/source toggle, host → page updates, theme switch, no console errors) and can save screenshots.

**Test checklist (user):** the U0 list below applies unchanged (open/close, automation, undo, save/reload, two instances, keyboard/Esc in Live, CPU editor open vs. closed, WebView2 on Windows), plus: preset ‹ › and the list load the right sound (also while notes play), A/B switches audibly and back, every Size step resizes the window cleanly (no cut-off or blank margin, also at 150 % on a HiDPI display), saving a preset puts a file in Documents/schachtel/Presets and it shows under User (also in a second instance after reopening the list), the `*` appears after an edit and survives save/reload as expected, knobs feel right (speed, Shift fine), typing a value works and isn't swallowed by host shortcuts, the Vellum theme reads well, nothing is cut off at your display scaling. **Sampler:** drop a WAV on Osc 1's box with Sampler selected → it plays at the note relative to Root (60 = recorded pitch); drop multiple WAVs or a folder → auto-maps key/velocity zones, click **Zones** to inspect the map and edit root/key/vel/tune/gain or remove a zone (edits take effect click-free); loop Forward with Fade > 0 sustains without a seam click, Ping-Pong without ticks at the turns; moving loop points / switching loop mode while a note holds stays click-free; dropping onto Osc 2 while Osc 1 holds a note doesn't disturb it; samples and zones come back after saving and reopening the project; a dropped non-WAV file shows a message instead of loading. **Granular:** load *Granular Cloud* or *Granular Swarm* (or switch an osc to Granular → Wavetable) → plays immediately with live grain dots moving in the cloud strip; toggle Source to Sample and drop WAVs/folder → granulizes the mapped zones (shared with Sampler); sweep Pos, Spray, Size, Density (0 = silent), Scan (0 % = freeze, ±200 %), Pitch Spr, Pan Spr, Reverse, Window (Hann/Tukey/Gauss) and Quality (Eco 32 / Normal 96 / High 128 cap) → no clicks even under 16-voice chords or swapping samples mid-cloud; MPE Pitch bends running grains and MPE Slide sweeps Pos. **Spectral:** load *Spectral Freeze* or *Spectral Glass* (or switch an osc to Spectral → Wavetable) → plays immediately with live 64-band spectrum moving; toggle Freeze → latches current spectrum seamlessly and highlights the spectrum frame; toggle Source to Sample and drop WAVs/folder → resynthesizes mapped zones with independent Speed (−200..+200 %) and pitch, Pos scrub, Blur, Bin Shift (±500 Hz), Tilt (±12 dB/oct), 24 dB/oct Lo/Hi Cut, and Phase (0 % locked ↔ 100 % diffuse stereo) with zero clicks or sample-swap glitches.

### 10b. U0 plugin spike (superseded by 10c; checklist still applies)
What existed: the CLAP (and VST3/AU via clap-wrapper) opened a 640 × 420 webview with a spike page (removed with 10c): five sliders (Master Gain, Osc 1 Position, Osc 1 Unison, FM Osc2 > Osc1, Amp Release), an output scope and a round-trip meter.
- **Parameters:** slider → `begin/set/end` gesture → host (automation recording, host undo) → audio; host changes (automation, undo, preset) come back through atomic dirty flags and are sent on the GUI thread's next frame (~60 Hz).
- **Viz:** the audio thread writes 128 points into atomics only while the editor is open; the page gets them at ≤ 30 Hz. Closed editor: one relaxed atomic load per block.
- **Latency meter:** the page pings the plugin every 0.5 s and shows the median/max round trip UI → plugin → UI (bounded by one GUI frame, ~16 ms).

**Test checklist (user, Bitwig or Reaper CLAP on macOS/Windows; Live via VST3/AU):**
1. Open the editor: page shows within ~1 s, no white flash, sliders match the host's values.
2. Move a slider: the sound changes, the host's parameter display follows; round trip median < 30 ms.
3. Arm automation, move a slider: automation is recorded; play it back: the slider follows.
4. Host undo after a slider move restores the old value (and the slider jumps back).
5. Save the project, reopen: values and editor state come back.
6. Close/reopen the editor several times, two plugin instances at once, remove the plugin while the editor is open: no crash.
7. Keyboard: typing in the page doesn't trigger host shortcuts unexpectedly; space still starts the transport when the page isn't focused. In Live on macOS press Esc with the editor focused (a known crash in other webview plugins).
8. CPU: DAW meter with 16 voices playing — editor closed vs. open (scope running): the difference should be small.
9. Windows: needs the WebView2 runtime (part of Windows 10/11; install it from Microsoft if the window stays empty).
Report results here; then U1 (design) and P3 (the real editor) build on whatever works.


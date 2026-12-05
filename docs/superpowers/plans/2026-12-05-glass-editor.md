# Native rust-glass Editor Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the wry webview editor with a native editor drawn by rust-glass, with full parity (all registry parameters, every page, displays, presets, samples, import), plus a Linux editor, keyboard value entry and screen-reader support.

**Architecture:** A new host-agnostic crate `schachtel-editor` holds the whole UI as one `rust_glass::App` and talks to its host only through two typed enums (`ToHost`, `FromHost`) that mirror today's JSON bridge one-to-one. The plugin keeps all its handlers (presets, samples, import, viz) behind an `EditorHost` that consumes `ToHost` and produces `FromHost`; during the transition the web editor keeps working through a JSON↔enum adapter. A baseview child window draws the app through rust-glass's `SurfaceHost` (vendored patch from the spike).

**Tech Stack:** Rust (workspace edition 2021; the vendored rust-glass keeps edition 2024, MSRV 1.90), rust-glass 0.4.0 vendored + `SurfaceHost` patch, wgpu 30 (Metal / DX12 / Vulkan), baseview (same pinned rev), nih-plug (vendored), AccessKit 0.25, arboard.

**Spec:** this request ("port everything, replace the webview", 2026-12-05) + `docs/UI_UX.md` §3 (screens) and §3.9 (accessibility) + `DESIGN.md` (tokens, components) + `prototypes/rust-glass-editor/README.md` (spike findings) + the current editor as the parity reference (`ui/editor/body.html`, `ui/editor/editor.js`, `crates/schachtel-plugin/src/editor.rs`).

## Global Constraints

- `schachtel-editor` depends on `schachtel-core` and rust-glass only — no nih-plug, baseview, wry or OS types (same rule as `ui/src/protocol.ts`: one UI, one bridge per front end).
- `unsafe` only in `crates/schachtel-plugin/src/glass_window.rs` (window/surface glue) and the vendored rust-glass; every block has `// SAFETY:`.
- UI never touches the audio thread. Viz ≤ 256 points, ≤ 30 Hz, only for displays on the visible page. Closed editor = 0 CPU; an idle open editor draws no frames (`SurfaceHost::wants_frame` false).
- Parameter IDs, ranges and option order are frozen (ticket #21); the editor reads names, units, options and formatting only from `schachtel_core::params::PARAMS` (`ParamSpec::format` / `parse` / `to_normalized` / `from_normalized`).
- Gestures: every user edit is begin → set… → end on the host; a click that changes nothing sends nothing.
- Themes: Bone, Obsidian, Dark, Vellum — values from `ui/editor/tokens.css` + `editor.css` (`data-theme` blocks); ink on every ground ≥ 4.5:1 (WCAG AA). Reduce Motion / Reduce Transparency / Increase Contrast map to `rust_glass::Theme` fields.
- Editor sizes: `editor_state::ZOOMS = [0.75, 0.9, 1.0, 1.25, 1.5]`, logical base size 1100 × 700 (today's `SIZE`).
- Licenses: rust-glass MIT OR Apache-2.0, AccessKit MIT/Apache — record in `docs/LICENSES.md`. Project stays GPL-3.0-or-later.
- Lint/test gates per task: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (debug). GPU-render tests run where a Vulkan/Metal/DX12 adapter exists and skip with a printed reason otherwise (CI Linux needs `mesa-vulkan-drivers`; CI minutes are scarce — run locally).
- Commit messages imperative, ending with the session's attribution lines.

## Review Focus

1. **Click on a knob without moving** → no gesture reaches the host (hosts record empty undo steps). Test in Task 4.
2. **Host automation for a parameter the user is dragging** → the control keeps the user's value until the gesture ends, then follows the host. Test in Task 5.
3. **Editor closed mid-drag, reopened, or two instances open** → an `End` is sent on close; no state or GPU objects shared between instances. Test in Task 5.
4. **Typed value that is invalid, has another unit, or is out of range** → invalid sends nothing; valid text is clamped by `ParamSpec::sanitize` and sent as one complete gesture. Test in Task 4.
5. **Zoom 150 % or a HiDPI host scale** → hit-testing matches what is drawn (pixels-per-point = host scale × zoom). Test in Task 5.

---

## File Structure

```
vendor/rust-glass/                    # moved from prototypes/, + SurfaceHost (+ AccessKit in Task 14)
  SCHACHTEL_PATCHES.md                #   what differs from crates.io 0.4.0
crates/schachtel-editor/              # NEW: the whole UI, host-agnostic
  src/lib.rs                          #   pub use EditorApp, protocol::*
  src/protocol.rs                     #   ToHost / FromHost (the bridge, typed)
  src/model.rs                        #   Model: everything the host told us (params, presets, samples, routes, …)
  src/theme.rs                        #   Bone/Obsidian/Dark/Vellum palettes → rust_glass::Theme
  src/app.rs                          #   EditorApp: page routing, header, footer, outbox
  src/controls/{mod,knob,fader,toggle,select,segmented,value_entry}.rs
  src/displays/{scope,osc_wave,grains,spectrum,filter_curve,env,lfo_mseg}.rs
  src/pages/{osc,osc_module,aux,filter,mod_bay,mix,fm,matrix,fx,global,browse}.rs
  src/chrome/{header,presets,save_dialog,settings,footer,import_report}.rs
  tests/{gestures,coverage,pages_render,keyboard,access}.rs
crates/schachtel-plugin/src/
  editor_host.rs                      # NEW: EditorHost (all handlers from editor.rs, typed)
  json_bridge.rs                      # NEW: JSON ↔ ToHost/FromHost for the web editor (deleted in Task 15)
  glass_window.rs                     # NEW: baseview window + SurfaceHost + input/DnD/keys/resize (from spike embed.rs)
  glass_editor.rs                     # NEW: nih_plug::Editor for the glass UI
  editor.rs                           # web editor: shrinks to window + webview, then deleted in Task 15
tools/gui-host/                       # NEW: the spike's minimal X11 CLAP host (manual smoke test)
```

---

### Task 1: Record the decision, move rust-glass into `vendor/`

**Files:**
- Modify: `docs/UI_UX.md` (new §10d after §10c; mark §10a "superseded by 10d" in its heading), `CLAUDE.md` (Stack: editor line; Layout: `schachtel-editor`, `vendor/rust-glass`, `tools/gui-host`; Code style: the `unsafe` exception names `glass_window.rs`; UI/UX non-negotiables: "one native UI in `crates/schachtel-editor`"), `docs/LICENSES.md`, root `Cargo.toml` (`exclude = ["vendor"]` stays; add `rust-glass = { path = "vendor/rust-glass" }` to `[workspace.dependencies]`)
- Create: `vendor/rust-glass/` (git mv from `prototypes/rust-glass-editor/vendor/rust-glass`), `vendor/rust-glass/SCHACHTEL_PATCHES.md` (from `PROTOTYPE_PATCH.md`, same format as `vendor/nih-plug/SCHACHTEL_PATCHES.md`)

- [ ] **Step 1:** Write §10d: decided 2026-12-05 by the user — native rust-glass editor replaces the wry webview on all three OSes; reasons (real refraction, Linux editor, one Rust codebase, spike results with numbers from the prototype README); consequences (design-system copy workflow ends — tokens now live in `schachtel-editor/src/theme.rs`; Playwright/mock checks replaced by Rust tests; wry removed in Task 15 after the DAW test). Keep §10c's DAW checklist, re-titled for the glass editor.
- [ ] **Step 2:** Move the vendored crate, delete `.cargo-ok`/`.cargo_vcs_info.json`, point `prototypes/rust-glass-editor/Cargo.toml` at `../../vendor/rust-glass`.
- [ ] **Step 3:** Run `cargo build --manifest-path prototypes/rust-glass-editor/Cargo.toml --release` → builds. Run `cargo fmt --all --check` → clean.
- [ ] **Step 4:** Commit `Record the switch to a native rust-glass editor`.

### Task 2: Typed bridge (`ToHost` / `FromHost`)

**Files:**
- Create: `crates/schachtel-editor/{Cargo.toml,src/lib.rs,src/protocol.rs}` (add to workspace `members` and `default-members`)
- Create: `crates/schachtel-plugin/src/json_bridge.rs`
- Test: `crates/schachtel-plugin/src/json_bridge.rs` (`#[cfg(test)]`)

**Interfaces:**
- Produces (`schachtel_editor::protocol`), parameters addressed by registry index `usize` into `PARAMS`, values normalized `f32` 0..1:
  ```rust
  pub enum ToHost {
      Hello, Begin(usize), Set(usize, f32), End(usize), Text(usize, String),
      Theme(ThemeName), Zoom(f32), Preset(String), Save { name: String, overwrite: bool },
      Apply(Vec<(usize, f32)>), Ab(AbAction), Sample { slot: usize, clear: bool },
      Zone { slot: usize, index: usize, edit: ZoneEdit }, Route { index: usize, edit: RouteEdit },
      LfoCurve { lfo: usize, points: Vec<CurvePoint> }, FxOrder(Vec<FxModule>),
      Wavetable { slot: usize, key: String }, ImportPreset, Drop { paths: Vec<PathBuf>, target: DropTarget },
      Viz(VizMask),   // which live displays are visible; new (the web page always asked for all)
  }
  pub enum FromHost {
      Params { values: Vec<f32>, theme: ThemeName, zoom: f32 }, Param { index: usize, value: f32, text: String },
      Zoom { value: f32, ok: bool }, Presets(PresetList), Saved(SaveResult), Ab(AbState),
      Samples(Vec<SampleSlot>), Dropped, DroppedPreset, SampleError(String),
      Routes(Vec<Route>), LfoCurves(Vec<Vec<CurvePoint>>), FxOrder(Vec<FxModule>), Wavetables(WavetableList),
      ImportReport(ImportReportView), Viz(Vec<f32>), Grains(Vec<GrainSlot>), Spectrum(Vec<SpectrumSlot>),
      Meters { voices: u32, cpu: f32 },
  }
  ```
  Payload structs (`ZoneEdit`, `RouteEdit`, `CurvePoint`, `FxModule`, `PresetList`, `SampleSlot`, `GrainSlot`, `SpectrumSlot`, …) carry exactly the fields today's JSON carries — read them off `page.rs`, `samples.rs`, `import_bridge.rs` and the `editor.js` `case` arms; `FxModule` reuses `schachtel_core`'s FX id order.
- Produces (`schachtel_plugin::json_bridge`): `fn parse(msg: &serde_json::Value) -> Option<ToHost>` and `fn to_json(m: &FromHost) -> serde_json::Value`, byte-compatible with today's messages.

- [ ] **Step 1: Failing tests** — `every_page_message_parses` (one JSON fixture per `t` in the `editor.rs` match: hello, begin, set, end, text, theme, preset, save, apply, ab, zoom, sample, zone, route, lfo-curve, fx-order, wavetable, import-preset → `Some(..)` with the expected variant and fields); `every_host_message_roundtrips` (`to_json` of each `FromHost` equals the JSON today's code emits for the same data — reuse the fixtures in `page.rs` tests `fx_order_messages_roundtrip_and_reject_garbage`, `lfo_curve_messages_roundtrip_and_reject_garbage`, `grains_message_formats_slots_and_points`, `spectrum_message_formats_active_and_idle_slots`, `preset_message_lists_init_and_factory`); `garbage_is_rejected` (unknown `t`, wrong types, index ≥ `PARAMS.len()` → `None`).
- [ ] **Step 2:** `cargo test -p schachtel-plugin json_bridge` → FAIL (module missing).
- [ ] **Step 3:** Implement `protocol.rs` and `json_bridge.rs`.
- [ ] **Step 4:** Tests pass; `cargo clippy --workspace --all-targets -- -D warnings` clean.
- [ ] **Step 5:** Commit `Add the typed editor bridge`.

### Task 3: `EditorHost` — the plugin's handlers behind the typed bridge

**Files:**
- Create: `crates/schachtel-plugin/src/editor_host.rs`
- Modify: `crates/schachtel-plugin/src/editor.rs` (IPC closure → `json_bridge::parse` → `EditorHost::handle`; `Handler::on_frame` → `EditorHost::poll` → `json_bridge::to_json` → `evaluate_script`), `page.rs` (message builders return `FromHost` payloads; JSON only in `json_bridge`)

**Interfaces:**
- Produces:
  ```rust
  pub struct EditorHost { /* Shared, ParamPtrs, Arc<SchachtelParams>, loader, Arc<VizTap>, state */ }
  impl EditorHost {
      pub fn new(shared: Arc<Shared>, params: Arc<SchachtelParams>, loader: Loader, viz: Arc<VizTap>, context: Arc<dyn GuiContext>) -> Self;
      pub fn handle(&mut self, msg: ToHost);            // GUI thread
      pub fn poll(&mut self, out: &mut Vec<FromHost>);  // GUI thread, once per frame: host param changes, ≤30 Hz viz, ~10 Hz meters, queued replies
      pub fn close(&mut self);                          // ends an open gesture (Review Focus 3)
  }
  ```
  `Shared` (dirty flags, zoom, scale, theme) moves from `editor.rs` into `editor_host.rs` unchanged.

- [ ] **Step 1: Failing tests** (with a `GuiContext` test double recording calls): `set_without_begin_is_wrapped_in_a_gesture`; `close_ends_an_open_gesture`; `poll_reports_host_changes_once` (mark param 3 dirty → one `FromHost::Param{index:3,..}`, second poll → none); `viz_is_throttled_to_every_second_frame`.
- [ ] **Step 2:** Run → FAIL. **Step 3:** Move the handler bodies out of `editor.rs` unchanged in behaviour. **Step 4:** Tests pass; `node ui/editor/e2e.mjs` passes (web editor unchanged).
- [ ] **Step 5:** Commit `Move editor handlers behind EditorHost`.

### Task 4: Editor crate core — model, theme, parameter controls

**Files:**
- Create: `crates/schachtel-editor/src/{model.rs,theme.rs,app.rs,controls/*.rs}`, `tests/gestures.rs`, `tests/keyboard.rs`

**Interfaces:**
- Consumes: Task 2 protocol.
- Produces:
  ```rust
  pub struct EditorApp { pub model: Model, outbox: Vec<ToHost>, page: Page, /* … */ }
  impl EditorApp {
      pub fn new() -> Self;
      pub fn receive(&mut self, msg: FromHost);          // updates Model
      pub fn drain(&mut self) -> std::vec::Drain<'_, ToHost>;
      pub fn controls_seen(&self) -> &BTreeSet<usize>;   // registry indices drawn last frame (coverage test)
  }
  impl rust_glass::App for EditorApp { … }
  pub enum Page { Osc, Mix, Fm, Matrix, Fx, Global, Browse }
  pub enum ThemeName { Bone, Obsidian, Dark, Vellum }   // in protocol.rs; serialized "bone" | "obsidian" | "dark" | "vellum"
  pub struct Palette { ground: [Color; 3], ink: [Color; 3], track: Color, accent: Accents /* osc1..3, sub, flt1, flt2, mod, warn, clip */ }
  pub fn palette(t: ThemeName) -> &'static Palette;
  pub fn apply(theme: &mut rust_glass::Theme, t: ThemeName, a11y: A11y);
  // controls: each takes the registry index and the app's gesture state
  pub fn knob(ui: &mut Ui, cx: &mut ControlCx, index: usize, label: &str) -> Response;
  pub fn fader(ui: &mut Ui, cx: &mut ControlCx, index: usize) -> Response;
  pub fn toggle(ui: &mut Ui, cx: &mut ControlCx, index: usize, label: &str) -> Response;
  pub fn select(ui: &mut Ui, cx: &mut ControlCx, index: usize) -> Response;     // ParamKind::Choice → ComboBox of the option list
  pub fn segmented(ui: &mut Ui, cx: &mut ControlCx, index: usize) -> Response;  // Choice with ≤ 5 options
  pub struct ControlCx<'a> { model: &'a Model, out: &'a mut Vec<ToHost>, gesture: &'a mut Option<usize>, seen: &'a mut BTreeSet<usize>, palette: &'static Palette }
  ```
  Knob behaviour from the spike (`prototypes/rust-glass-editor/src/panel.rs`): 150 pt per full range, Shift = ×0.1, double-click = default as one gesture, solid cap at rest and lens while held, centre-filled arc for bipolar ranges, ticks for ≤ 12 steps. Value entry: double-click on the value text opens a `TextEdit`; Enter → `ParamSpec::parse` → `sanitize` → Begin/Set/End; Esc or invalid text → nothing. Keyboard on a focused control: ↑/↓ = 1 % (Shift 0.1 %), PgUp/PgDn = 10 %, Home/End = min/max, Enter = value entry; each key press is one complete gesture.

- [ ] **Step 1: Failing tests** (logic frames via `Context::begin_frame/end_frame`, no GPU) in `tests/gestures.rs`: `drag_sends_begin_sets_end` (pointer down on knob for `Pid::Osc1Level`, move 30 pt, up → `[Begin(i), Set(i,_)…, End(i)]`, values decreasing monotonic); `click_without_move_sends_nothing` (**Review Focus 1**); `double_click_resets_to_default_as_one_gesture`; `host_param_updates_the_drawn_value`. In `tests/keyboard.rs`: `typed_value_with_unit_is_parsed` (`"440 Hz"` on a Hz parameter → one gesture with `to_normalized(440.0)`); `invalid_text_sends_nothing` and `out_of_range_text_is_clamped` (**Review Focus 4**); `arrow_keys_step_one_percent`; `escape_cancels_entry`. In `theme.rs`: `ink_meets_aa_on_every_ground` (contrast ≥ 4.5 for all 4 themes × 3 grounds).
- [ ] **Step 2:** `cargo test -p schachtel-editor` → FAIL. **Step 3:** Implement. **Step 4:** PASS + clippy.
- [ ] **Step 5:** Commit `Add the native editor core and parameter controls`.

### Task 5: Glass window in the plugin (all OSes) behind a switch

**Files:**
- Create: `crates/schachtel-plugin/src/glass_window.rs` (from `prototypes/rust-glass-editor/src/embed.rs`), `crates/schachtel-plugin/src/glass_editor.rs`, `tools/gui-host/` (from the spike's `src/bin/gui_host.rs`; workspace member, not in default-members)
- Modify: `crates/schachtel-plugin/Cargo.toml` (baseview + rust-glass + schachtel-editor for all targets; wry stays macOS/Windows-only until Task 15), `src/lib.rs` (`editor()` returns `GlassEditor` unless env `SCHACHTEL_WEB_EDITOR=1` on macOS/Windows — kept only for side-by-side comparison until Task 15)

**Interfaces:**
- Consumes: `EditorHost` (Task 3), `EditorApp` (Task 4), `rust_glass::surface_host::SurfaceHost`.
- Produces: `pub struct GlassEditor` implementing `nih_plug::prelude::Editor` (`spawn`, `size` = `scaled(zoom)` × host scale, `set_scale_factor`, `param_value_changed` / `param_values_changed` set `Shared` dirty flags only — atomic stores, callable from the audio thread).
  Per frame in `on_frame`: `host.poll(&mut buf)` → `app.receive(..)` for each; if `surface.wants_frame(events or updates)` → `surface.frame(&mut app, &events)`; then `for m in app.drain() { host.handle(m) }`. While a gesture is open on parameter `i`, `FromHost::Param{index:i}` is held back and applied after `End(i)` (**Review Focus 2**). On `WindowEvent::WillClose` / drop → `host.close()`.
  Input mapping: baseview mouse/wheel/focus as in the spike; keyboard: `keyboard_types::KeyboardEvent` → `rust_glass::input::Event::{Key, Text, Modifiers}` (arrows, Enter, Escape, Tab, Backspace, Delete, Home, End, PageUp/Down, character text); `MouseEvent::DragEntered/DragMoved/DragDropped { data: DropData::Files }` → `ToHost::Drop { paths, target }` where `target` comes from `EditorApp::drop_target(point) -> DropTarget` (osc slot box / browse page / none) and the window answers `EventStatus::AcceptDrop(DropEffect::Copy)` only over a target; cursor: `ctx.cursor` → `window.set_mouse_cursor`; clipboard: rust-glass `arboard` path enabled in `SurfaceHost` (patch). Pixels-per-point = host scale × zoom; Size changes resize the baseview window and the surface in the same frame.

- [ ] **Step 1: Failing tests:** `key_mapping_covers_editor_keys` (table test of the mapping fn); `drop_over_osc_box_targets_its_slot`; `ppp_is_scale_times_zoom` (scale 2.0 × zoom 1.5 → 3.0; a pointer at logical (100,100) hits the control drawn there — **Review Focus 5**); `automation_waits_for_gesture_end` (**Review Focus 2**); `close_mid_drag_sends_end` and `two_editors_share_nothing` (two `GlassEditor`s from two plugin instances: separate `Shared`, separate surfaces — **Review Focus 3**).
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** PASS. Manual: `cargo xtask bundle schachtel-plugin --release`, then under Xvfb + lavapipe `cargo run -p gui-host --release -- target/bundled/schachtel.clap 15` → panel shows, a scripted knob drag prints begin/values/end, `gui destroyed` and exit 0; `clap-validator validate target/bundled/schachtel.clap` passes.
- [ ] **Step 5:** Commit `Open the native editor in the plugin window`.

### Task 6: Chrome — header, presets, A/B, save, settings, footer

**Files:** Create `crates/schachtel-editor/src/chrome/{header,presets,save_dialog,settings,footer}.rs`, `src/displays/scope.rs`; test `tests/chrome.rs`

**Interfaces:** Consumes `Model.presets: PresetList`, `Model.ab: AbState`, `Model.meters`, `Model.scope: Vec<f32>`. Header: wordmark, page tabs (`Page`), preset box (‹ ›, name, `*` when modified, menu grouped Init / Factory banks / User), A/B buttons, save button → modal `save_dialog` (name field, overwrite confirmation on `SaveResult::Exists`), settings menu (theme segmented, Size segmented over `ZOOMS`, Reduce Motion / Transparency / Contrast toggles). Footer: voices, CPU, output scope (≤ 256 pts).

- [ ] **Step 1: Failing tests:** `next_preset_sends_its_key`; `edit_marks_preset_modified`; `save_with_empty_name_is_disabled`; `save_existing_asks_to_overwrite`; `theme_change_sends_theme_and_restyles`; `size_change_sends_zoom`.
- [ ] **Steps 2–4:** FAIL → implement → PASS.
- [ ] **Step 5:** Commit `Add the editor header, preset box and footer`.

### Task 7: Osc page — sub/noise, three osc modules, wavetables

**Files:** Create `src/pages/{osc,osc_module,aux}.rs`, `src/displays/osc_wave.rs`; test `tests/pages_osc.rs`

**Interfaces:** `pub fn osc_page(ui: &mut Ui, cx: &mut ControlCx, app: &mut OscState)`. Parity reference: `body.html` sections `mod-aux` and `mod-osc` (lines 84–672) — the same controls per engine, shown or hidden by `osc{n}_type` exactly as `editor.js` `updateSampleVis` / module visibility does; on/off by `osc{n}_on`; wavetable picker from `Model.wavetables` sends `ToHost::Wavetable`; start-phase knob hidden for non-wavetable engines (decision #19). Osc wave display ports `drawOscViz` (wavetable shape at current position, warp applied) — computed on the GUI thread from the shared table snapshot, ≤ 256 points.

- [ ] **Step 1: Failing tests:** `switching_engine_shows_its_controls` (type = Granular → granular params in `controls_seen`, wavetable-only params not); `wavetable_pick_sends_key`; `start_phase_hidden_off_wavetable`.
- [ ] **Steps 2–4:** FAIL → implement → PASS. **Step 5:** Commit `Add the oscillator page`.

### Task 8: Osc page — sampler zones, grain cloud, spectrum

**Files:** Create `src/pages/zones.rs`, `src/displays/{grains,spectrum}.rs`; test `tests/pages_samples.rs`

**Interfaces:** Each osc box is a `DropTarget::OscSlot(n)`. Zones panel (ports `renderZones`/`openZones`): rows root / key lo–hi / vel lo–hi / tune / gain / remove, edits send `ToHost::Zone{slot,index,edit}`; `FromHost::SampleError` shows inline. Grain cloud and 64-band spectrum draw `Model.grains[slot]` / `Model.spectrum[slot]`; they request viz only while their page is visible: `EditorApp` sends `ToHost::Viz(VizMask)` when the visible set changes, and `EditorHost` skips building messages for hidden displays.

- [ ] **Step 1: Failing tests:** `zone_edit_sends_zone_message`; `remove_zone_sends_remove`; `hidden_page_requests_no_viz`; `sample_error_is_shown`.
- [ ] **Steps 2–4.** **Step 5:** Commit `Add sampler zones and live grain/spectrum displays`.

### Task 9: Filters and the modulation bay

**Files:** Create `src/pages/{filter,mod_bay}.rs`, `src/displays/{filter_curve,env,lfo_mseg}.rs`; test `tests/pages_mod.rs`

**Interfaces:** Two filter modules (`FLT_PIDS`) with response curve (port `drawFilter`). Mod bay (body.html 740–995): macros (`MACRO_PIDS`), CC A–D (`CC_NUM_PIDS`), envelope tabs Amp + `MOD_ENV_PIDS` with the DAHDSR display, LFO tabs (`LFO_PIDS`, 4 shown, "+" reveals up to 8 — the registry has 8) with MSEG editor: add point on double-click, drag points, curve per segment by dragging the segment, grid snap 1–32, remove on right-click; edits send `ToHost::LfoCurve{lfo, points}` (≤ 32 points, x strictly increasing, y in 0..1 — same validation as `page.rs`); route list for the selected source with amount bars (`Model.routes`, `ToHost::Route`).

- [ ] **Step 1: Failing tests:** `mseg_drag_sends_sorted_points`; `mseg_rejects_more_than_32_points`; `route_amount_drag_sends_route_edit`; `plus_reveals_next_lfo`.
- [ ] **Steps 2–4.** **Step 5:** Commit `Add filters and the modulation bay`.

### Task 10: Mix, FM and Matrix pages

**Files:** Create `src/pages/{mix,fm,matrix}.rs`; test `tests/pages_routing.rs`

**Interfaces:** Mix (body.html 996–1078): 8 strips (Osc 1–3, Sub, Noise, Flt 1, Flt 2, Out) with fader, pan, on, filter route (`SRC_FILTER_OPTIONS`), split-mode inactive marking (decision #19). FM (1079–1136): carrier × source grid from `FM_ROUTES` (`FM_SRCS` = 7 sources incl. filters), per-carrier mode (`FM_MODE_OPTIONS`), feedback, sync; non-phase carriers offer AM only. Matrix (1137–1148, `renderMatrixPage`): 64 route rows — source, target, amount, aux, curve, uni/bi, mute; new route row at the end.

- [ ] **Step 1: Failing tests:** `fm_cell_drag_changes_route_amount_param`; `non_phase_carrier_offers_am_only`; `matrix_new_route_sends_route_add`; `mix_strip_route_is_inactive_in_split`.
- [ ] **Steps 2–4.** **Step 5:** Commit `Add the mix, FM and matrix pages`.

### Task 11: FX and Global pages

**Files:** Create `src/pages/{fx,global}.rs`; test `tests/pages_fx_global.rs`

**Interfaces:** FX rack (body.html 1149–1294, `initFx`): 13 module panels, 10 slots, reorder by dragging a panel header (rust-glass reorderable list) → `ToHost::FxOrder`, on/off + mix per module. Global (1295–1346): Output, Voicing & Glide, Arp & Step Sequencer (32 steps: on, velocity, transpose, gate, tie, probability; 2 mod lanes), MPE, Expression.

- [ ] **Step 1: Failing tests:** `dragging_fx_panel_sends_new_order`; `fx_order_from_host_reorders_panels`; `seq_step_toggle_changes_its_param`.
- [ ] **Steps 2–4.** **Step 5:** Commit `Add the FX and global pages`.

### Task 12: Browse page and import

**Files:** Create `src/pages/browse.rs`, `src/chrome/import_report.rs`; test `tests/pages_browse.rs`

**Interfaces:** Ports `renderBrowse`/`brMatches`: category list with counts, tag filter, search field, preset list (click = load, keyboard ↑/↓/Enter), "Import…" button → `ToHost::ImportPreset`, the page is a `DropTarget::Browse` (Vital / Serum 2 files → host's existing `dropped_preset` flow), import report view (mapped / approximated / dropped, filterable) from `FromHost::ImportReport`.

- [ ] **Step 1: Failing tests:** `search_filters_presets_case_insensitive`; `enter_loads_selected_preset`; `report_filter_shows_only_dropped`.
- [ ] **Steps 2–4.** **Step 5:** Commit `Add the browse page and import report`.

### Task 13: Parity gates — coverage, rendering, budget

**Files:** Create `crates/schachtel-editor/tests/{coverage,pages_render}.rs`; modify `crates/schachtel-plugin/src/page.rs` tests

**Interfaces:** Consumes `EditorApp::controls_seen`.

- [ ] **Step 1: Tests:** `every_registry_param_has_a_control` (one logic frame per page, with each osc type and each LFO/env tab selected; union of `controls_seen` ⊇ the set today's `markup_ids_match_the_registry` requires); `every_page_renders_in_every_theme` (Headless 2200 × 1400 at ppp 2: no panic, fully opaque, not single-colour; skips with a message when no adapter); `idle_editor_draws_no_frames` (after `settle`, `wants_frame(false)` stays false for 2 s of simulated time); `ui_frame_under_budget` (release only, `#[ignore]`d in debug: Osc page logic frame < 2 ms median over 100 frames — `docs/UI_UX.md` §6).
- [ ] **Step 2:** Run; fix gaps in the owning page files until green.
- [ ] **Step 3:** Commit `Add editor parity and budget tests`.

### Task 14: Screen-reader support (AccessKit in `SurfaceHost`)

**Files:** Modify `vendor/rust-glass/src/surface_host.rs`, `vendor/rust-glass/Cargo.toml` (`accesskit_macos`, `accesskit_windows`, `accesskit_unix` 0.x matching accesskit 0.25), `SCHACHTEL_PATCHES.md`; `crates/schachtel-plugin/src/glass_window.rs`; test `crates/schachtel-editor/tests/access.rs`

**Interfaces:** `SurfaceHost::enable_access(&mut self, window: RawWindowHandle, title: &str)` installs the platform subclassing adapter on the child NSView / HWND (Linux: AT-SPI unix adapter); each frame `ctx.access_update(title)` feeds it when active; `Event::Access(id, action)` comes back through the adapter's action handler. Controls set role (`Slider` / `CheckBox` / `ComboBox` / `Tab`), name = `ParamSpec::name`, value = `ParamSpec::format`, numeric value/min/max/step.

- [ ] **Step 1: Failing tests:** `every_param_control_is_an_access_node` (logic frame → `ctx.access_update` tree has one node per `controls_seen` index, role and name set); `increment_action_steps_value` (`Action::Increment` on a knob node → one gesture +1 %).
- [ ] **Steps 2–4.** Manual: VoiceOver (macOS) and Narrator (Windows) read the Level knob's name and value — listed in the §10d checklist.
- [ ] **Step 5:** Commit `Expose the native editor to screen readers`.

### Task 15: Remove the webview (gated on the user's DAW test)

**Gate:** do not start until the user reports the §10d DAW checklist passing on macOS and Windows (CLAP + VST3/AU via clap-wrapper).

**Files:** Delete `ui/editor/`, `crates/schachtel-plugin/src/{editor.rs,json_bridge.rs}`, the HTML parts of `page.rs` and its markup/mock tests, the e2e step in `.github/workflows/ci.yml`; remove `wry`, `rwh06` from `schachtel-plugin/Cargo.toml`; remove `prototypes/rust-glass-editor/`. Modify `README.md` (editor on all OSes, preview command removed), `CLAUDE.md` (Commands: drop `python3 -m http.server`/`e2e.mjs`, add `cargo run -p gui-host`), `docs/STATUS.md` (milestone entry with test/bench numbers).

- [ ] **Step 1:** Delete and update; `cargo test --workspace`, clippy, fmt, `cargo xtask bundle schachtel-plugin --release`, `clap-validator` → all pass.
- [ ] **Step 2:** Commit `Remove the webview editor`.

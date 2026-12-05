# PROTOTYPE: schachtel editor on rust-glass

Throwaway. Answers one question: does [rust-glass](https://github.com/MasterKPG/rust-glass)
(MIT OR Apache-2.0, Liquid Glass UI on wgpu) fit the schachtel editor, and can it live in a
plugin window? Verdict and findings: see the bottom of this file.

Run (desktop with a GPU):

```bash
cargo run --release --manifest-path prototypes/rust-glass-editor/Cargo.toml
```

Embedding spike (plugin window), see "Embedding spike" below:

```bash
# glass panel as a child of a stand-in host window (baseview, like nih-plug)
cargo run --release --manifest-path prototypes/rust-glass-editor/Cargo.toml --bin embed
# the test CLAP: a sine with one Level parameter and the glass panel as its editor
prototypes/rust-glass-editor/bundle.sh   # → prototypes/rust-glass-editor/target/bundled/schachtel-glass-spike.clap
```

Render offscreen to PNG (needs a GPU or a software Vulkan driver such as Mesa lavapipe),
with a scripted knob drag; prints the panel state and frame timings:

```bash
cargo run --release --manifest-path prototypes/rust-glass-editor/Cargo.toml -- --png out
```

## Findings (Dec 2026, rust-glass 0.4.0, rendered offscreen on Mesa lavapipe in the Linux container)

**Look & widgets: fits.** Segmented control, sliders, combo box, toggle and glass panels come
built in; the schachtel Dark/Vellum colours apply through `ctx.theme` plus our own background.
There is **no knob**: `Knob` in `src/main.rs` (~60 lines, vertical drag, double-click reset,
stepped values, cap lifts into a clear lens while dragged) shows custom widgets are easy. A
scripted drag of 60 pt moved Level 0.80 → 0.40. UI code costs ~0.15 ms per frame; GPU time on
the software rasterizer (~160–290 ms for 1840×1120 px) says nothing about real GPUs (the
project quotes 3–6 ms on Intel UHD), and it redraws only changed regions, idle = no CPU.

Rough edges seen: some widgets keep iOS styling we'd have to override (the green toggle);
`horizontal_right` clipped a right-aligned segmented control in the header; text uses the
platform font unless we register one (`ctx.text.add_font`).

**Plugin embedding: not possible with the crate as published.** rust-glass only offers
`run()` (opens its own `winit` window and owns the event loop — a plugin can't; the host owns
the loop and gives us a child view) and `Headless` (offscreen). The renderer (`gpu::Gpu`,
`gpu::Renderer`) and the frame driver (`run_ui`) are `pub(crate)`. What a plugin needs:

1. A public "surface host" — `Headless` with a `wgpu::Surface` instead of a texture.
   `Gpu::new` already takes `Option<&wgpu::Surface>`, so this is ~100 lines in a fork or an
   upstream PR (upstream says contributions are not open).
2. Our side: create the surface from baseview's window handle (baseview gives
   raw-window-handle 0.5, wgpu 30 wants 0.6 → manual conversion), translate baseview
   mouse/keyboard events to `rust_glass::input::Event` (a plain enum — easy), drive frames
   from baseview's `on_frame`, handle resize/DPI.
3. Risks: wgpu in plugin child windows (Metal layer inside a host NSView, DX12 swapchain in
   a host HWND, Vulkan on Linux) is a known weak spot; 0.3 s to first frame; the project is
   early (0.x, API churn).

**Cost of switching** (beyond the embedding work): rewrite every editor control, display
(grain cloud, spectrum, zone list, LFO/curve editors) and the mock/Playwright test setup in
Rust; the claude.ai design-system copy workflow ends. Gain: real refraction everywhere and a
Linux editor.

### Checked against Apple's guidance (WWDC25 session 323, "Build a SwiftUI app with the new design")

Applied in the prototype:
- **Glass can't sample glass** → knob caps are solid fills (`--ground-200`) on the glass panel
  and become a clear lens only while dragged ("controls transform into glass during
  interaction"). The first version put glass caps on the glass panel.
- **Tint only for meaning** → the toggle's default iOS green is replaced by neutral ink.
- **Slider `neutralValue`** → bipolar knobs (Pan, Oct, Semi, Fine) fill from the centre.
- **Slider ticks for stepped values** → knobs with ≤ 12 steps (Oct) show tick marks.

rust-glass already follows the rest that applies to us: adaptive light/dark glass, capsule
controls, liquid morphing on springs, and Reduce Transparency / Reduce Motion /
Increase Contrast in `ctx.theme`. Not relevant to a plugin editor: tab bars, sheets,
search, scroll edge effects under toolbars. The same rules apply to the web editor's
`.sg-glass` if we stay on it.

## Embedding spike (Dec 2026)

**Verdict: it embeds.** With a ~150-line patch to rust-glass (a public `SurfaceHost`, see
`vendor/rust-glass/PROTOTYPE_PATCH.md`) and ~200 lines of baseview glue (`src/embed.rs`), the
glass panel runs as a plugin editor in nih-plug's CLAP wrapper.

Pieces:
- `src/embed.rs` — baseview `WindowHandler`: converts baseview's raw-window-handle 0.5 handles
  to wgpu's 0.6 (X11 Xlib/Xcb, AppKit, Win32), mouse/wheel/focus/resize events →
  `rust_glass::input::Event`, and draws a frame only when there is input, an animation or a
  host change (`SurfaceHost::wants_frame`). A `Bridge` trait connects host parameters.
- `glass-clap/` — test CLAP (nih-plug, vendored copy from the repo, no VST3): a sine with one
  `Level` parameter bound to the Level knob; drags become begin/set/end gestures,
  double-click = one complete gesture, host changes flow back into the panel.
- `src/bin/gui_host.rs` — the smallest CLAP host that embeds a GUI (X11), used to test the
  CLAP here without a DAW: flushes and prints parameter events, sends one automation value.
- `bundle.sh` — builds and wraps the `.clap` (macOS bundle + ad-hoc signature, Linux .so).
  Windows: `cargo build --release -p glass-clap`, then copy `target\release\glass_clap.dll` to
  `C:\Program Files\Common Files\CLAP\schachtel-glass-spike.clap`.

Measured in the Linux container (Xvfb + Mesa lavapipe software Vulkan, so GPU numbers are
pessimistic):
- clap-validator 0.3: 36 passed, 0 failed, 8 skipped (same with the bundled file).
- gui-host: `gui.create("x11")` → `set_parent` → panel draws, first frame 260–340 ms after
  open; scripted drag on Level → host received gesture begin, 12 values 0.767…0.400, gesture
  end; double-click → begin, value 0.800, end; host automation 0.25 → panel shows 0.25;
  `gui.destroy` → clean exit.
- Idle: the panel stops drawing ~0.3 s after the last input (traced with `GLASS_TRACE=1`).
  What remains is baseview's own 60 Hz loop (~6 % per window on this container; an empty
  baseview window costs the same, and the current web editor runs on that same loop).
- nih-plug's `gui.show()` returns false for embedded editors (a no-op upstream); hosts ignore
  it, the spike's host had to as well.

Not done / open (for a real editor):
- **DAW test on macOS/Windows** (Metal layer in a host NSView, DX12/Vulkan swapchain in a host
  HWND) — the one thing this container can't check. Please try: Bitwig/Reaper (CLAP), open
  and close the editor several times, drag Level while recording automation, play it back,
  two instances at once, HiDPI display.
- Keyboard (value typing, arrows, Tab focus), cursors, drag-and-drop of WAVs, clipboard,
  AccessKit (screen readers) — `SurfaceHost` skips what `run()` does through winit.
- A click without movement sends an empty begin/end gesture pair (filter in the bridge).
- Resizing from the host and the Settings → Size steps.
- Every other control and display of the real editor, rebuilt in Rust.

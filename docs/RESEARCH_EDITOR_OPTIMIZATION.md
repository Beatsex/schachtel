# Research: Tauri Evaluation & Web Editor Optimization

**Date:** 2026-12-28
**Scope:** Evaluate whether schachtel's UI should adopt full Tauri v2, and identify primary-source-verified optimization levers for the current `baseview` + `wry` 0.58.0 + `ui/editor` architecture (macOS `WKWebView`, Windows `WebView2`, and Linux status).

---

## Executive Summary

1. **Do not adopt full Tauri for the DAW plugin or for 1.0 standalone.** Full Tauri v2 owns the process-wide GUI event loop via `tao` (`EventLoop::run`), which is architecturally incompatible with embedded DAW plugin child windows (CLAP/VST3/AU). Schachtel **already uses Tauri's WebView engine** (`wry = "=0.58.0"`). Wrapping standalone in Tauri would duplicate the editor bridge and diverge from `nih_export_standalone`, violating the shared-editor invariant in `CLAUDE.md`.
2. **The biggest real-world wins in the current stack are pure software fixes in `editor.rs` and `ui/editor/editor.js`:**
   - **Batch outgoing IPC to 1 `evaluate_script` call per frame** (cuts 30 Hz playback from 3–5 calls/tick to 1, and preset loads / `all_dirty` restores from up to 1,905 calls to 1, also mitigating an upstream WebView2 `ExecuteScript` memory growth issue).
   - **Coalesce `render(id)` redraws via `requestAnimationFrame` dirty flags** (collapses hundreds of synchronous SVG rebuilds during preset switches down to at most 1 per display per frame).
   - **Gate `grains` and `spectrum` IPC by active page and oscillator engine** (mirroring the existing `levels_on` pattern).
   - **Cache hot DOM queries and move 30 Hz live visuals (`drawScope`, granular cloud, 64-band spectrum) from `svg.innerHTML` to Canvas 2D.**
3. **Contrary to intuition, sharing `wry::WebContext` on Windows/macOS does nothing** in `wry` 0.58.0 (`WebContextImpl` is a zero-sized unit struct outside GTK). On Windows, environment reuse requires `WebViewExtWindows::environment()` + `WebViewBuilderExtWindows::with_environment()` with strict COM STA + DLL-unload lifetime care. On macOS, `WKProcessPool` is deprecated and a no-op.
4. **`with_custom_protocol` (replacing `with_html(PAGE)`) is optional for 1.0.** At 706 KB, `PAGE` is well below WebView2's 2 MB `NavigateToString` limit, and WebView2's `WebResourceRequested` adds per-request UI-thread IPC overhead. If adopted post-1.0 for binary `.woff2` fonts and HTTP caching, bump `wry` to `>= 0.58.2` to pick up macOS custom-protocol memory leak fixes.

---

## 1. Should schachtel's Interface Use Tauri?

### 1.1 Why Full Tauri Cannot Be Used as an Embedded DAW Plugin Editor

Tauri v2 is an application framework built on two upstream crates maintained by the Tauri organization: **`tao`** (a fork of `winit` for creating and managing top-level OS windows and the application event loop) and **`wry`** (the cross-platform OS WebView rendering library) ([Tauri v2 Architecture](https://v2.tauri.app/concept/architecture/)).

In Tauri's process model, the Rust Core process is the application's entry point: it owns the OS event loop, creates top-level windows, and routes all IPC ([Tauri v2 Process Model](https://v2.tauri.app/concept/process-model/)). `tauri::App::run` delegates to `tao::event_loop::EventLoop::run`, which takes ownership of the main thread and terminates the process with `std::process::exit` on exit ([`tauri-apps/tauri#8631`](https://github.com/tauri-apps/tauri/issues/8631)). Even `tao`'s non-exiting `run_return` still assumes it owns the thread's event loop, and on macOS AppKit mandates main-thread event-loop ownership ([`tauri-apps/tauri#3172`](https://github.com/tauri-apps/tauri/issues/3172)).

An audio plugin (`cdylib`) running inside a DAW (CLAP via `nih-plug`, VST3/AUv2 via `clap-wrapper`) operates under the opposite model:
- The **DAW owns the process and the main GUI event loop**.
- When the user opens a plugin editor, `nih-plug` invokes `Editor::spawn(&self, parent: ParentWindowHandle, context: Arc<dyn GuiContext>)` (`crates/schachtel-plugin/src/editor.rs:422`), passing a native parent handle (`NSView` on macOS, `HWND` on Windows).
- Multiple plugin instances can be loaded, opened, closed, and unloaded inside the same DAW process concurrently.
- `RustAudio/baseview` exists specifically for this constraint: it opens a parented child window (`Window::open_parented`, `crates/schachtel-plugin/src/editor.rs:449`) and attaches frame/event callbacks onto the host's existing platform event loop without taking over the main loop ([`RustAudio/baseview`](https://github.com/RustAudio/baseview)).

### 1.2 What Parts of Tauri schachtel Already Uses

Schachtel already uses Tauri's WebView layer directly:
- `crates/schachtel-plugin/Cargo.toml:29`: `wry = { version = "=0.58.0", default-features = false, features = ["os-webview"] }`.
- `crates/schachtel-plugin/src/editor.rs:1001-1011`: builds a child `wry::WebView` (`WebViewBuilder::build_as_child`) inside `baseview`'s child window, rendering on **WKWebView** (macOS) and **Edge WebView2** (Windows) — the exact same OS webview engines Tauri v2 uses ([`tauri-apps/wry` README](https://github.com/tauri-apps/wry/blob/dev/README.md)).

### 1.3 Does Tauri Make Sense for Standalone?

Currently, `crates/schachtel-plugin/src/bin/standalone.rs:7-9` is 10 lines long:
```rust
fn main() {
    nih_export_standalone::<Schachtel>();
}
```
`nih-plug`'s standalone wrapper hosts the same `Plugin` and `WebEditor` (`baseview` + `wry` + `ui/editor`) over `cpal` (audio) and `midir` (MIDI) (`crates/schachtel-plugin/Cargo.toml:21-24`, [`robbert-vdh/nih-plug`](https://github.com/robbert-vdh/nih-plug)).

Switching standalone to Tauri v2 would:
- **Split the UI bridge in two:** Tauri's IPC (`invoke` commands / `emit` events + capabilities/permissions) vs. `editor.rs`'s `window.ipc.postMessage` / `window.schachtel.receive` bridge ([Tauri v2 IPC](https://v2.tauri.app/concept/inter-process-communication/)).
- **Add heavy build/runtime dependencies** (`tauri`, `tao`, `tauri-runtime-wry`, `tauri-build`, `tokio`) while leaving the CLAP/VST3/AU plugin on `baseview` + `wry`.
- **Conflict with `CLAUDE.md`'s architecture rule** ("Same sound, presets (`.schachtel` JSON) and editor everywhere") and contribute nothing toward the four 1.0 ship criteria.

**Verdict:** Keep `nih_export_standalone` for 1.0. Only revisit Tauri (or a thin `tao` + `wry` standalone shell) post-1.0 if standalone specifically needs OS app-shell features such as native menu bars, audio/MIDI device picker dialogs, auto-updates, or a Linux standalone GUI via WebKitGTK.

---

## 2. Optimizing `baseview` + `wry` 0.58.0 + `ui/editor`

### 2.1 IPC Throughput & Overhead

#### What IPC Primitives `wry` 0.58.0 Actually Exposes
Verified against `wry` `v0.58.0` source ([`src/lib.rs`](https://github.com/tauri-apps/wry/blob/wry-v0.58.0/src/lib.rs)):
- **Host → Page:** `WebView::evaluate_script(&self, js: &str)` (`src/lib.rs:2105`) and `evaluate_script_with_callback` (`src/lib.rs:2116`).
  - **Windows WebView2** (`src/webview2/mod.rs:1487-1524, 1581-1592`): even when no callback is passed (`evaluate_script`), `wry` converts `js` to UTF-16 (`HSTRING::from(js)`), casts to `ICoreWebView2_21`, allocates a boxed COM completion handler (`ExecuteScriptWithResultCompletedHandler` or `ExecuteScriptCompletedHandler`), sends the script across COM/IPC to the WebView2 renderer, parses & evaluates it in V8, and invokes the completion callback back on the host UI thread.
  - **macOS WKWebView** (`src/wkwebview/mod.rs:822-843`): calls `WKWebView.evaluateJavaScript(_:completionHandler:)` ([Apple WKWebView docs](https://developer.apple.com/documentation/webkit/wkwebview/evaluatejavascript(_:completionhandler:))).
  - **Note on `PostWebMessageAsJson`:** WebView2 natively provides `ICoreWebView2::PostWebMessageAsJson` / `PostWebMessageAsString` ([Microsoft Learn: `ICoreWebView2`](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2?view=webview2-1.0.4370.26)), which delivers JSON to `window.chrome.webview`'s `message` event without V8 script parsing. `wry` 0.58.0 does **not** wrap this cross-platform, though `WebViewExtWindows::webview(&self) -> ICoreWebView2` (`src/lib.rs:2373`) exposes the raw COM interface if Windows-only optimization is ever needed.
- **Page → Host:** `WebViewBuilder::with_ipc_handler` (`src/lib.rs:1177`), receiving string payloads from `window.ipc.postMessage(...)` (backed by `WebMessageReceived` on WebView2 and `WKScriptMessageHandler` on WKWebView).
- **Pull / Binary:** `WebViewBuilder::with_custom_protocol` / `with_asynchronous_custom_protocol` (`src/lib.rs:1076`), callable from JS via `fetch()`.

#### Current Bottlenecks in schachtel
1. **One `evaluate_script` call per message (`crates/schachtel-plugin/src/editor.rs:227-231`):**
   - `Handler::send` calls `w.evaluate_script(&format!("window.schachtel&&window.schachtel.receive({msg})"))` individually for every message.
   - **On `all_dirty` (host state restore / preset load, `editor.rs:322-327`):** iterates all **1,905 parameters** (`docs/PARAMETERS.md:9`), issuing up to **1,905 separate `evaluate_script` calls in a single `on_frame` tick**. Editor-initiated preset switches (`apply_values`, `editor.rs:401-419, 811`) similarly flag every changed parameter dirty, triggering hundreds of individual calls in one frame.
   - **During playback at 30 Hz (`editor.rs:329-348`):** every 2nd baseview frame (when `seq != viz_seq`) sends 3 separate `evaluate_script` calls (`viz`, `grains`, `spectrum`), plus `levels` when the Mix page is open, plus `meters` every 6th frame (~10 Hz) — **90 to 130 `evaluate_script` calls per second**.
   - **Upstream WebView2 leak risk:** `tauri-apps/wry#1489` documents continuous memory growth in both the WebView2 process and host backend under high-frequency `evaluate_script` calls, reproduced directly in C++ against WebView2 (`ICoreWebView2::ExecuteScript`) ([`tauri-apps/wry#1489`](https://github.com/tauri-apps/wry/issues/1489)). Reducing call count directly reduces both CPU overhead and memory pressure on Windows.
2. **Missing visibility/engine gating on `grains` and `spectrum` (`editor.rs:331-339`, `page.rs:154-187`):**
   - Mix-page `levels` is already gated by `viz.levels_on()` via `{t:"mix-meters", on}` (`editor.rs:341, 793`; `crates/schachtel-plugin/src/viz.rs:204-212`; `ui/editor/editor.js:4245-4248`).
   - By contrast, `grains_msg` and `spectrum_msg` are serialized and sent at 30 Hz **unconditionally** whenever audio runs (`editor.rs:337-338`), even when no oscillator is set to Granular or Spectral, or when the user is on the FX, Matrix, Mix, or Browse page.

#### Optimization Levers
- **Per-frame batching (High impact, Low effort):** Collect all outgoing messages in `on_frame` into a single `Vec<Value>` (or write directly into a single reusable `String` buffer: `window.schachtel&&window.schachtel.receiveBatch([...])`) and call `evaluate_script` **at most once per frame**. Add `receiveBatch(arr)` in `ui/editor/editor.js` that loops `for (var i = 0; i < arr.length; i++) receive(arr[i])` (with `rAF` redraw coalescing, Section 2.4).
- **Visibility & engine gating (Medium–High impact, Low effort):**
  - Skip `grains_msg` unless the Synth page is active and at least one osc slot has active grains (or is in Granular mode, sending one final empty frame when transitioning to 0 so dots clear).
  - Skip `spectrum_msg` unless the Synth page is active and at least one osc slot has `spec_active != 0` (plus one clear frame on transition to idle).
  - Optionally gate `viz` (the header output scope) only if hidden; since it sits in the top bar, it is visible on all tabs, so keep it at 30 Hz when audio is non-silent (and skip repeated identical silence frames).

---

### 2.2 Asset Delivery & Cold Start

#### Current State
`crates/schachtel-plugin/src/page.rs:9-22` builds `PAGE: &str` at compile time via `concat!(include_str!(...))` and loads it via `WebViewBuilder::with_html(PAGE)` (`editor.rs:1002`). Measured byte sizes in `ui/editor/`:

| File | Bytes | Notes |
|---|---:|---|
| `body.html` | 258,737 | Full DOM markup (including 3 FX racks) |
| `editor.js` | 213,683 | Application logic & displays |
| `fonts.css` | 100,079 | 3 base64-encoded `font/woff2` data URIs (`Geist`, `Geist Mono`, `Instrument Serif`) |
| `editor.css` | 97,284 | Layout & component styles |
| `bundle.js` | 13,149 | Design-system widgets |
| `tokens.css` | 12,067 | Theme CSS variables |
| `bundle.css` | 10,834 | Widget styles |
| **Total (`PAGE`)** | **705,833** | **~689 KiB inline HTML string** |

#### Primary-Source Comparison: `with_html` vs. `with_custom_protocol`

| Aspect | `with_html(PAGE)` (Current) | `with_custom_protocol` (`wry` 0.58) |
|---|---|---|
| **Windows WebView2 backend** | `ICoreWebView2::NavigateToString` (`wry` `src/webview2/mod.rs:643-646`). **Hard 2 MB limit** (2,097,152 bytes); exceeding it returns an error ([Microsoft Learn: Using local content](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/working-with-local-content); `wry` `src/lib.rs:1259`). At 706 KB, schachtel uses ~34% of this limit; `HSTRING::from(html)` allocates ~1.4 MB UTF-16 transiently on every open. | `AddWebResourceRequestedFilter` + `WebResourceRequested` (`wry` `src/webview2/mod.rs:536-540, 1045-1155`). No 2 MB limit. **Caveat:** Microsoft Learn warns `WebResourceRequested` resolves on the host UI thread via cross-process IPC per request and is slower per request than in-process resolution ([Microsoft Learn](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/working-with-local-content)). |
| **macOS WKWebView backend** | `WKWebView.loadHTMLString(_:baseURL:)` with `baseURL: nil` (`wry` `src/wkwebview/mod.rs:935-938`; [Apple Docs](https://developer.apple.com/documentation/webkit/wkwebview/loadhtmlstring(_:baseurl:))). No 2 MB cap. | `WKWebViewConfiguration.setURLSchemeHandler(_:forURLScheme:)` (`wry` `src/wkwebview/mod.rs:327`; [Apple Docs: `WKURLSchemeHandler`](https://developer.apple.com/documentation/webkit/wkurlschemehandler)). Zero-copy owned body transfer into `NSData` since `wry` PR #1719. |
| **Document origin & HTTP cache** | `about:blank` / `null` origin. No HTTP cache; all 706 KB (including 100 KB base64 fonts) are re-parsed and base64-decoded on every editor open. | Windows: `http://<scheme>.localhost/` (or `https://` via `with_https_scheme(true)`). macOS: `<scheme>://localhost/` (`wry` `src/lib.rs:1058-1064`, `examples/custom_protocol.rs:37`). Supports `Cache-Control: public, max-age=31536000, immutable` and raw binary `.woff2` (~75 KB vs. 100 KB base64). |
| **Drag-and-drop & IPC** | Proven in DAWs; `with_drag_drop_handler` returns `false` (`editor.rs:483`) so native OS drop paths and DOM `dragover` both fire. | Native drag-and-drop uses OS hooks (`IDropTarget` / `NSDraggingDestination`), independent of URL scheme, but switching origin from `about:blank` to `http://<scheme>.localhost` / `<scheme>://localhost` requires re-verifying DAW drag-and-drop and `window.ipc.postMessage` origin handling on both OSes. |
| **Known `wry` 0.58.0 bug** | Unaffected. | **`wry` 0.58.0 leaks `WKURLSchemeHandler` and custom protocol task entries on macOS**; fixed in `wry` `0.58.2` (PR #1960, [`wry/CHANGELOG.md`](https://github.com/tauri-apps/wry/blob/dev/CHANGELOG.md)). |

#### Assessment
Switching to `with_custom_protocol` is **not urgent for 1.0**: `PAGE` is 34% of WebView2's 2 MB ceiling, and `with_html` avoids per-resource `WebResourceRequested` UI-thread round-trips on Windows as well as keeping `page.rs:626-630`'s single-document offline guarantee intact. If `PAGE` grows past ~1.2 MB or font-decode latency shows up in profiling, migrate to `with_custom_protocol` (with `wry >= 0.58.2`, binary `.woff2` served via `include_bytes!`, and few coarse bundles to minimize Windows `WebResourceRequested` IPC round-trips).

---

### 2.3 WebView Open/Close & Multi-Instance Latency

#### What `wry::WebContext` Actually Does in `wry` 0.58.0
Inspecting `wry` `v0.58.0` [`src/web_context.rs:25-31, 99-111`](https://github.com/tauri-apps/wry/blob/wry-v0.58.0/src/web_context.rs):
```rust
#[derive(Debug)]
pub struct WebContext {
  data_directory: Option<PathBuf>,
  #[allow(dead_code)] // It's not needed on Windows and macOS.
  pub(crate) os: WebContextImpl,
  #[allow(dead_code)] // It's not needed on Windows and macOS.
  pub(crate) custom_protocols: HashSet<String>,
}
...
#[cfg(not(gtk))]
#[derive(Debug)]
pub(crate) struct WebContextImpl;
```
**Key finding:** On Windows and macOS, `wry::WebContext` holds **only** `Option<PathBuf>`. Sharing a `wry::WebContext` across editor opens or plugin instances has **zero effect** on WebView2 or WKWebView startup latency.

#### Windows WebView2: User Data Folder & `ICoreWebView2Environment`
- **UDF sharing already works:** `crates/schachtel-plugin/src/editor.rs:139-146` points every instance to `%LOCALAPPDATA%\schachtel\WebView2`. Per Microsoft's WebView2 process model ([Microsoft Learn: Process model](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/process-model); [Manage user data folders](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/user-data-folder)):
  - Multiple `CoreWebView2Environment` objects configured identically with the **same UDF** share a single WebView2 browser process (and potentially renderer processes) across plugin instances — no exclusive UDF lock conflict (`ExclusiveUserDataFolderAccess` defaults to `false`).
  - **Pitfall:** If two instances ever pass different `CoreWebView2EnvironmentOptions` (e.g., different `AdditionalBrowserArguments`, `Language`, or `AreBrowserExtensionsEnabled`) against the same UDF, WebView2 creation **fails** with `HRESULT_FROM_WIN32(ERROR_INVALID_STATE)`. Because schachtel constructs all WebViews with identical `wry` options, multi-instance UDF sharing is safe.
- **Per-open environment handshake overhead:** Currently `editor.rs:998-1011` creates a fresh `WebView` without passing a cached environment, so `wry` calls `CreateCoreWebView2EnvironmentWithOptions` + `webview2_com::wait_with_pump` on **every** editor open (`wry` `src/webview2/mod.rs:145-149, 392-415`).
  - `wry` 0.58.0 **does** expose `WebViewExtWindows::environment(&self) -> ICoreWebView2Environment` (`src/lib.rs:2370`) and `WebViewBuilderExtWindows::with_environment(self, environment: ICoreWebView2Environment)` (`src/lib.rs:1864`), which skips `create_environment` (`src/webview2/mod.rs:145-149`).
  - **DAW thread-safety & lifetime constraints:**
    1. `ICoreWebView2Environment` is a COM STA interface bound to the GUI thread; it must live in a `thread_local!` (not `Send`/`Sync`).
    2. **DLL unload safety:** A DAW can unload and reload plugin DLLs during a session. A `thread_local!` holding a live `ICoreWebView2Environment` must be cleared when the last `Schachtel` plugin instance in the process drops (ref-counted), otherwise COM references outlive the DLL's address space. (Note: `wry` `0.57.3` PR #1933 already fixed the related Windows DLL-unload window-class bug; [`wry/CHANGELOG.md`](https://github.com/tauri-apps/wry/blob/dev/CHANGELOG.md).)
    3. **ARM64 / COM STA reentrancy note:** `wry`'s `wait_with_pump` uses a nested Win32 message loop (`MsgWaitForMultipleObjectsEx`), which can deadlock on Windows ARM64 when creating a second controller (`tauri-apps/wry#1665`). Reusing the environment reduces `wait_with_pump` call sites from 2 to 1 per open.

#### macOS WKWebView: Process Pool
Apple Developer Documentation explicitly deprecates `WKProcessPool` and states: *"Creating and using multiple instances of `WKProcessPool` no longer has any effect"* ([Apple Docs: `WKWebViewConfiguration.processPool`](https://developer.apple.com/documentation/webkit/wkwebviewconfiguration/processpool)). WebKit manages process sharing automatically; no context/pool caching is needed or beneficial on macOS.

---

### 2.4 Frontend Rendering (30 Hz Live Visuals & Preset Switches)

Inspecting `ui/editor/editor.js` reveals three high-leverage frontend bottlenecks:

#### 1. `svg.innerHTML` Full Rebuild at 30 Hz in `drawOscViz`
- In `ui/editor/editor.js:3619-3638`, every 30 Hz `grains` and `spectrum` message calls `drawOscViz(slot)` for any oscillator in Granular (`ty === 2`) or Spectral (`ty === 3`) mode.
- `drawOscViz(slot)` (`editor.js:700-904`) builds the entire SVG markup as a string (grid lines + 72 synthetic waveform `<line>`s + up to 16 `<path>` + 16 `<circle>` grain elements, or up to 64 `<rect>` spectrum bars) and assigns **`svg.innerHTML = out`** (`editor.js:903`).
- Assigning `svg.innerHTML` at 30 Hz × up to 3 oscillators forces the browser engine to tear down and re-parse 80–120 SVG DOM nodes and recalculate styles/layout up to **90 times per second**.
- `drawScope(pts)` (`editor.js:1690-1697`) mutates a single `<path>`'s `d` attribute (`$('#scope-path').setAttribute('d', d)`), which is far lighter than `innerHTML` replacement, though still queries `#scope-path` on every 30 Hz tick and runs SVG path tessellation.
- **Fix:** Replace the 30 Hz live visual elements (`#scope`, and the live granular cloud / 64-band spectral displays — or all 3 `.osc-viz` canvases) with `<canvas>` 2D (`CanvasRenderingContext2D`, sized to `devicePixelRatio`). Canvas 2D draws 64 rects or 16 grain arches/dots in microseconds with zero DOM mutations, zero XML parsing, and zero style invalidation. (Static/parameter-driven displays like Filter/Env/LFO/Wavetable can stay SVG if coalesced via `rAF`, or also use Canvas 2D.)

#### 2. Uncached DOM Queries in Hot Paths
- `drawOscViz(slot)` (`editor.js:701-713`) runs **7 `document.querySelector` calls** on every invocation (30 Hz during granular/spectral playback, plus every `oscN_*` param change).
- `drawScope(pts)` (`editor.js:1696`) runs `$('#scope-path')` at 30 Hz.
- `receive` `'meters'` (`editor.js:3640-3646`) runs 3 `querySelector` calls at 10 Hz (`$('#m-voices b')`, `$('#m-cpu')`, `$('b', cpu)`).
- `updateFooter()` (`editor.js:1700-1716`) runs `$$('.mix-cell')` and two nested `$()` queries per cell on every `*_level` or `*_on` parameter update.
- `render(id)` (`editor.js:1796-1804`) runs `$$('[data-param]')` across the entire document (hundreds of nodes) whenever `(fx|bus[12])_split_mode` changes.
- **Fix:** Cache all static element references once in `build()` / `init` (just as `linkedEls` at `editor.js:1749-1753` and `meterEls` at `editor.js:4230-4232` already do).

#### 3. Missing `requestAnimationFrame` Coalescing in `render(id)` During Preset Switches
- `receive` (`editor.js:3529-3536`) calls `render(m.id)` synchronously for every incoming `param` message.
- Inside `render(id)` (`editor.js:1755-1820`), each matching parameter synchronously triggers full redraws:
  - Every `oscN_*` param → `updateSampleVis(slot)` + `drawOscViz(slot)` (`editor.js:1805-1810`)
  - Every `fltN_*` param → `drawFilter(idx)` (`editor.js:1813-1815`)
  - Every `amp_*` / `env1..6_*` param → `drawEnv()` (`editor.js:1816`)
  - Every `lfoN_*` param → `drawLfo()` (`editor.js:1817`)
  - Every `sub_*` / `noise_*` param → `drawSub()` / `drawNoise()` (`editor.js:1811-1812`)
  - Every `*_level` / `*_on` param → `updateFooter()` (`editor.js:1818`)
- On a preset switch (hundreds of changed params) or `all_dirty` (1,905 params), the same oscillator/filter/env/LFO SVG and footer are rebuilt **dozens of times synchronously in a single frame** before the browser ever paints.
- `markPreset()` (`editor.js:1986-1996`) already solves this exact pattern with a `markQueued` flag + `requestAnimationFrame`.
- **Fix:** Introduce a small `dirty` bitmask / object (`osc: [false, false, false]`, `flt: [false, false]`, `env`, `lfo`, `sub`, `noise`, `footer`, `split`) and a single `schedulePaint()` via `requestAnimationFrame`. Every `render(id)` sets dirty flags instead of immediately calling `draw*()`, collapsing a 1,905-param state restore to **at most 1 redraw per display**.

---

### 2.5 Linux Embedded WebView Status (Brief)

Verified from `wry` `v0.58.0` ([`README.md`](https://github.com/tauri-apps/wry/blob/wry-v0.58.0/README.md), [`src/webkitgtk/mod.rs:123-131`](https://github.com/tauri-apps/wry/blob/wry-v0.58.0/src/webkitgtk/mod.rs), [`CHANGELOG.md`](https://github.com/tauri-apps/wry/blob/dev/CHANGELOG.md)):
- `wry` on Linux uses **WebKitGTK** (`webkit2gtk` 3 / `libwebkit2gtk-4.1`), which depends on **GTK3** (`gtk` 0.19).
- `WebViewBuilder::build_as_child` on Linux is **X11-only** (`#[cfg(feature = "x11")]`, using `gdkx11` + `Xlib`), and requires calling `gtk::init()` and pumping `gtk::main_iteration_do` on the host's main thread.
- Supporting Wayland requires `WebViewBuilderExtUnix::build_gtk` with a `gtk::Fixed` container (`src/lib.rs:2032-2040`), which non-GTK DAW hosts (Qt, custom X11/Wayland, or GTK4 hosts) cannot supply; initializing GTK3 inside a DAW host process risks toolkit/symbol collisions and event-loop stalls (`tauri-apps/wry#132`).
- **Conclusion:** Keeping Linux plugins on the host's generic parameter UI (`crates/schachtel-plugin/src/editor.rs:1-3`) remains the right architectural decision for 1.0.

---

## 3. Prioritized Recommendation Table (for schachtel 1.0)

| Priority | Optimization | Target Files | Impact | Effort | Risk | 1.0? |
|---:|---|---|---|---|---|---|
| **1** | **Per-frame `evaluate_script` batching** (`receiveBatch([...])`) | `editor.rs`, `editor.js` | **High** (1,905 → 1 IPC call on restore; 3–5 → 1 at 30 Hz; mitigates WebView2 `ExecuteScript` leak `#1489`) | Low | Very low | **Yes** |
| **2** | **`requestAnimationFrame` dirty-flag coalescing** for `draw*()` / `updateFooter()` in `render(id)` | `ui/editor/editor.js` | **High** (eliminates preset-switch UI stalls; 1 redraw per display per frame) | Low | Very low | **Yes** |
| **3** | **Visibility & engine gating** for `grains` and `spectrum` IPC (matching `levels_on`) | `editor.rs`, `viz.rs`, `editor.js` | **Medium–High** (zero grain/spectrum serialization & IPC when inactive or off-tab) | Low | Very low | **Yes** |
| **4** | **Cache hot DOM queries** (`drawOscViz`, `drawScope`, `meters`, `updateFooter`, `split_mode`) | `ui/editor/editor.js` | **Medium** (removes 200+ `querySelector` calls/sec during playback & preset loads) | Low | Very low | **Yes** |
| **5** | **Canvas 2D for 30 Hz live visuals** (granular cloud, 64-band spectrum, output scope) | `ui/editor/body.html`, `editor.js`, `editor.css` | **High** (eliminates 30–90 Hz `svg.innerHTML` parse/DOM churn during Granular/Spectral playback) | Medium | Low | **Yes (if Granular/Spectral UI CPU shows up in DAW test)** |
| **6** | **Cache `ICoreWebView2Environment` on Windows** via `WebViewExtWindows::environment()` + `with_environment()` | `editor.rs` (`#[cfg(windows)]`) | **Medium** (faster editor reopen & multi-instance open on Windows) | Medium | Medium (COM STA thread affinity + DLL-unload refcount cleanup) | **Post-1.0** |
| **7** | **Migrate `with_html(PAGE)` → `with_custom_protocol` + binary `.woff2` + `wry >= 0.58.2`** | `editor.rs`, `page.rs`, `Cargo.toml`, `ui/editor/` | **Low–Medium** (saves ~25 KB base64 overhead, enables HTTP cache, removes 2 MB ceiling) | Medium | Medium (cross-OS origins, Windows `WebResourceRequested` per-file IPC, DAW drag-drop re-test) | **Post-1.0** |
| **8** | **Adopt full Tauri v2** (plugin or standalone) | — | **Negative** (impossible for DAW plugins; duplicates standalone bridge) | Very high | High | **No** |

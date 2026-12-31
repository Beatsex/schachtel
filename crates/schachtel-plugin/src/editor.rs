//! Web editor in the plugin window: the ui/editor page (see `page.rs`) in a wry webview inside a
//! baseview child window, macOS and Windows only (wry can't embed into a host window on Linux
//! without GTK; the host's generic parameter view is used there).
//!
//! The page talks to the plugin only through JSON messages:
//! - page → plugin (`window.ipc.postMessage`): `{t:"hello"}`, `{t:"begin"|"set"|"end", id, v}`
//!   (host parameter gestures, normalized values), `{t:"text", id, text}` (a typed value, set as
//!   one gesture), `{t:"theme", name}`, `{t:"sample", slot, clear?}` (give osc `slot` the files
//!   dropped last, or remove its sample), `{t:"wavetable-file", slot, mode}` (load them as its
//!   wavetable, cut into frames per drop zone), `{t:"zone", slot, index, ...}` (edit or remove one
//!   sampler zone), `{t:"focus-host"}` (give the keyboard back to the host, Windows only), `{t:"ping", n, at}`;
//! - plugin → page (`window.schachtel.receive`): `{t:"params", list, theme}`,
//!   `{t:"param", id, v, text}`, `{t:"samples", list}`, `{t:"dropped"}` (files were dropped on the
//!   window), `{t:"sample-error", text, slot?}` (shown on that osc's sample box, else on the one
//!   under the pointer), `{t:"viz", pts}`, `{t:"meters", voices, cpu}`,
//!   `{t:"pong", n, at}`.
//!
//! The page never sends file paths: dropped paths stay on the plugin side, the page only names
//! the slot.
//!
//! The editor never touches the audio thread: host parameter changes are flagged with atomics
//! (that callback may come from any thread), the viz tap is lock-free, and everything is sent to
//! the page from baseview's frame callback on the GUI thread. A closed editor costs nothing.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use baseview::{Event, EventStatus, Size, Window, WindowHandler, WindowOpenOptions, WindowScalePolicy};
use nih_plug::prelude::*;
#[cfg(target_os = "macos")]
use objc2_app_kit::NSView;
use raw_window_handle::{HasRawWindowHandle, RawWindowHandle};
use serde_json::{json, Value};
#[cfg(target_os = "macos")]
use wry::WebViewExtMacOS;

use crate::import_bridge;
use crate::page::{self, PAGE};
use crate::presets;
use crate::samples;
use crate::tuning_files;
use crate::viz::{VizTap, VIZ_POINTS};
use crate::SchachtelParams;

/// Logical editor size at 100 %; Settings → Size scales the window and zooms the page.
const SIZE: (u32, u32) = (1100, 700);

/// Window size at zoom `z`.
fn scaled(z: f32) -> (u32, u32) {
    ((SIZE.0 as f32 * z).round() as u32, (SIZE.1 as f32 * z).round() as u32)
}

/// State shared between the editor object (any thread) and the open window (GUI thread).
struct Shared {
    /// Parameter IDs in host order, and the index of each.
    ids: Vec<String>,
    index: HashMap<String, usize>,
    /// Host changed parameter `i` since the page last heard of it.
    dirty: Vec<AtomicBool>,
    /// Everything changed (preset load, state restore).
    all_dirty: AtomicBool,
    /// Scale factor from the host (Windows; macOS scales natively), as f32 bits.
    scale: AtomicU32,
    /// Registry index of each host parameter (same order as `ids`).
    registry: Vec<Option<usize>>,
    /// The page's A/B compare slots, kept while the plugin instance lives so closing and reopening
    /// the editor doesn't lose them (GUI thread only; the lock is never contended).
    ab: Mutex<Value>,
    /// Editor size factor (f32 bits), read by `Editor::size` when the host asks.
    zoom: AtomicU32,
    /// The size changed: the open window resizes itself on its next frame.
    resized: AtomicBool,
}

/// The plugin's [`Editor`].
pub struct WebEditor {
    params: Arc<SchachtelParams>,
    viz: Arc<VizTap>,
    /// Loads dropped samples on the synth's worker thread.
    loader: schachtel_core::TableLoader,
    shared: Arc<Shared>,
}

impl WebEditor {
    /// Editor over `params`, showing output from `viz`; samples load through `loader`.
    pub fn new(params: Arc<SchachtelParams>, viz: Arc<VizTap>, loader: schachtel_core::TableLoader) -> Self {
        let ids: Vec<String> = params.param_map().into_iter().map(|(id, _, _)| id).collect();
        let index = ids.iter().enumerate().map(|(i, id)| (id.clone(), i)).collect();
        let dirty = ids.iter().map(|_| AtomicBool::new(false)).collect();
        let registry = ids.iter().map(|id| page::index_of(id)).collect();
        let shared = Shared {
            ids,
            index,
            dirty,
            all_dirty: AtomicBool::new(false),
            scale: AtomicU32::new(1.0f32.to_bits()),
            registry,
            ab: Mutex::new(Value::Null),
            zoom: AtomicU32::new(params.editor.read().map(|e| e.zoom()).unwrap_or(1.0).to_bits()),
            resized: AtomicBool::new(false),
        };
        Self { params, viz, loader, shared: Arc::new(shared) }
    }
}

/// Closes the window when the host closes the editor.
struct EditorHandle {
    window: baseview::WindowHandle,
    viz: Arc<VizTap>,
}

// SAFETY: baseview's handle is only used to close the window, which nih-plug does from the GUI
// thread that opened it (the same pattern nih-plug's own baseview editors use).
unsafe impl Send for EditorHandle {}

impl Drop for EditorHandle {
    fn drop(&mut self) {
        self.viz.close();
        self.window.close();
    }
}

/// nih-plug's parent handle (raw-window-handle 0.5) as wry wants it (0.6).
struct Parent(rwh06::RawWindowHandle);

impl rwh06::HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<rwh06::WindowHandle<'_>, rwh06::HandleError> {
        // SAFETY: the handle comes from baseview's child window, which outlives the webview: the
        // webview is owned by that window's handler and dropped when the window closes.
        Ok(unsafe { rwh06::WindowHandle::borrow_raw(self.0) })
    }
}

/// Where WebView2 keeps its profile on Windows: `%LOCALAPPDATA%\schachtel\WebView2`. Without
/// one it uses a folder next to the host's .exe (e.g. in `C:\Program Files\…`), which a normal
/// user can't write, so the editor stayed blank. Other platforms keep wry's default.
fn webview_data_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("schachtel").join("WebView2");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The editor can't show an error without its webview: log it, and on Windows also write it to
/// `%LOCALAPPDATA%\schachtel\editor-error.txt` so a user can send it.
fn report_webview_error(e: &wry::Error) {
    nih_error!("schachtel editor: webview could not be created: {e}");
    if let Some(dir) = webview_data_dir().as_deref().and_then(|d| d.parent()) {
        let _ = std::fs::write(dir.join("editor-error.txt"), format!("webview could not be created: {e}\n"));
    }
}

/// Gives the keyboard back to the host's plugin window: a clicked webview keeps it otherwise, and
/// the host's computer MIDI keyboard and shortcuts stop working.
#[cfg(target_os = "windows")]
fn focus_host(hwnd: isize) {
    const GA_ROOT: u32 = 2;
    #[link(name = "user32")]
    extern "system" {
        fn GetAncestor(hwnd: isize, flags: u32) -> isize;
        fn SetFocus(hwnd: isize) -> isize;
    }
    // SAFETY: plain user32 calls on the GUI thread; a stale or zero handle just returns null.
    unsafe {
        let root = GetAncestor(hwnd, GA_ROOT);
        if root != 0 {
            SetFocus(root);
        }
    }
}

fn convert(handle: RawWindowHandle) -> Option<rwh06::RawWindowHandle> {
    match handle {
        RawWindowHandle::AppKit(h) => {
            NonNull::new(h.ns_view).map(|v| rwh06::RawWindowHandle::AppKit(rwh06::AppKitWindowHandle::new(v)))
        }
        RawWindowHandle::Win32(h) => {
            NonZeroIsize::new(h.hwnd as isize).map(|w| rwh06::RawWindowHandle::Win32(rwh06::Win32WindowHandle::new(w)))
        }
        _ => None,
    }
}

/// Frames of an osc's table that the wavetable editor asked for, being read on the worker.
struct PendingFrames {
    slot: usize,
    name: String,
    /// When `Some(i)`, the single resampled frame replaces frame `i` in the open wavetable editor.
    replace_frame: Option<usize>,
    done: std::sync::mpsc::Receiver<Result<Vec<f32>, String>>,
}

/// A dropped wavetable on its way through the worker: saved in the plugin state (and named on the
/// page) once it loads, reported on its osc if it fails.
struct PendingTable {
    slot: usize,
    source: schachtel_core::TableRef,
    /// Switch the osc to the Wavetable engine once the table is built ("Switch to Wavetable").
    switch: bool,
    done: std::sync::mpsc::Receiver<Result<(), String>>,
}

/// The open window: the webview and what feeds it.
struct Handler {
    webview: Option<wry::WebView>,
    /// Kept alive as long as the webview that was built with it.
    _web_context: wry::WebContext,
    shared: Arc<Shared>,
    ptrs: Vec<ParamPtr>,
    viz: Arc<VizTap>,
    /// Messages queued by the IPC handler, sent on the next frame.
    outbox: Rc<RefCell<VecDeque<Value>>>,
    /// Dropped wavetables the worker is still building.
    pending_tables: Rc<RefCell<Vec<PendingTable>>>,
    /// Wavetable editor frame requests the worker is still answering.
    pending_frames: Rc<RefCell<Vec<PendingFrames>>>,
    params: Arc<SchachtelParams>,
    frame: u32,
    viz_seq: u32,
    grains_active: bool,
    spectrum_active: bool,
}

impl Handler {
    fn send_batch(&self, msgs: Vec<Value>) {
        if msgs.is_empty() {
            return;
        }
        if let Some(w) = &self.webview {
            let arr = Value::Array(msgs);
            let _ = w.evaluate_script(&format!("window.schachtel&&window.schachtel.receiveBatch({arr})"));
        }
    }

    fn param_msg(&self, i: usize) -> Value {
        let p = self.ptrs[i];
        // SAFETY: the pointers come from the plugin's Params, which outlive the editor.
        let (v, text) = unsafe {
            let v = p.unmodulated_normalized_value();
            (v, p.normalized_value_to_string(v, true))
        };
        json!({"t": "param", "id": self.shared.ids[i], "v": v, "text": text})
    }
}

impl WindowHandler for Handler {
    fn on_frame(&mut self, window: &mut Window) {
        // Settings → Size: the host has resized our parent, follow with the child window and webview.
        let mut resize = None;
        if self.shared.resized.swap(false, Ordering::AcqRel) {
            let z = f32::from_bits(self.shared.zoom.load(Ordering::Relaxed));
            let (w, h) = scaled(z);
            resize = Some(Size::new(w as f64, h as f64));
            if let Some(v) = &self.webview {
                let _ = v.set_bounds(wry::Rect {
                    position: wry::dpi::LogicalPosition::new(0, 0).into(),
                    size: wry::dpi::LogicalSize::new(w, h).into(),
                });
                let _ = v.zoom(z as f64);
            }
        }
        // Dropped wavetables that finished (or failed) on the worker.
        let mut finished = Vec::new();
        self.pending_tables.borrow_mut().retain(|p| match p.done.try_recv() {
            Ok(r) => {
                finished.push((p.slot, p.source.clone(), p.switch, r));
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                finished.push((p.slot, p.source.clone(), p.switch, Err("table worker stopped".into())));
                false
            }
        });
        for (slot, source, switch, result) in finished {
            match result {
                Ok(()) => {
                    if let Ok(mut b) = self.params.blobs.write() {
                        b.wavetables[slot] = source;
                        self.outbox.borrow_mut().push_back(import_bridge::wavetables_msg(&b));
                    }
                    if switch {
                        self.outbox.borrow_mut().push_back(json!({"t": "wt-switch", "slot": slot}));
                    }
                }
                Err(text) => {
                    self.outbox.borrow_mut().push_back(json!({"t": "sample-error", "text": text, "slot": slot}))
                }
            }
        }
        // Frames for the wavetable editor.
        let mut frames_done = Vec::new();
        self.pending_frames.borrow_mut().retain(|p| match p.done.try_recv() {
            Ok(r) => {
                frames_done.push((p.slot, p.name.clone(), p.replace_frame, r));
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
        for (slot, name, replace_frame, result) in frames_done {
            let msg = match result.and_then(|f| {
                let slice = if replace_frame.is_some() && f.len() >= 2048 { &f[..2048] } else { &f[..] };
                schachtel_core::tables::embed_samples(&name, slice)
            }) {
                Ok(schachtel_core::TableRef::Embedded { name, frames, data }) => {
                    if let Some(frame) = replace_frame {
                        json!({"t": "wt-frame-replaced", "slot": slot, "frame": frame, "name": name, "data": data})
                    } else {
                        json!({"t": "wt-frames", "slot": slot, "name": name, "frames": frames, "data": data})
                    }
                }
                Ok(_) => continue,
                Err(text) => json!({"t": "sample-error", "text": text, "slot": slot}),
            };
            self.outbox.borrow_mut().push_back(msg);
        }
        // Replies and the parameter list requested by the page.
        let mut batch: Vec<Value> = self.outbox.borrow_mut().drain(..).collect();
        // Host-side parameter changes (automation, host undo, presets).
        let all = self.shared.all_dirty.swap(false, Ordering::AcqRel);
        for (i, d) in self.shared.dirty.iter().enumerate() {
            if d.swap(false, Ordering::AcqRel) || all {
                batch.push(self.param_msg(i));
            }
        }
        // Output scope + grain clouds + spectrum at ≤ 30 Hz (baseview frames at ~60 Hz), only when
        // audio wrote. Grain and spectrum payloads are only sent while the Synth tab is shown and
        // active (plus one trailing clear frame on transition to idle).
        self.frame = self.frame.wrapping_add(1);
        let seq = self.viz.seq.load(Ordering::Acquire);
        if self.frame.is_multiple_of(2) && seq != self.viz_seq {
            self.viz_seq = seq;
            let mut pts = [0.0f32; VIZ_POINTS];
            self.viz.read(&mut pts);
            let pts: Vec<f32> = pts.iter().map(|x| (x * 1000.0).round() / 1000.0).collect();
            batch.push(json!({"t": "viz", "pts": pts}));
            if self.viz.synth_on() {
                let has_grains = self.viz.has_grains();
                if has_grains || self.grains_active {
                    self.grains_active = has_grains;
                    batch.push(page::grains_msg(&self.viz));
                }
                let has_spectrum = self.viz.has_spectrum();
                if has_spectrum || self.spectrum_active {
                    self.spectrum_active = has_spectrum;
                    batch.push(page::spectrum_msg(&self.viz));
                }
            }
        }
        // Mix-page level meters at ~30 Hz, only while the page is shown.
        if self.frame.is_multiple_of(2) && self.viz.levels_on() {
            batch.push(page::levels_msg(&self.viz));
        }
        // Voice and CPU readouts at ~10 Hz.
        if self.frame.is_multiple_of(6) {
            let (voices, cpu) = self.viz.meters();
            batch.push(json!({"t": "meters", "voices": voices, "cpu": (cpu * 10.0).round() / 10.0, "sr": self.viz.sample_rate()}));
        }
        self.send_batch(batch);
        // Last: baseview runs the queued resize from any window message, and the WebView2 calls
        // above dispatch messages; that would re-enter this handler and abort the host.
        if let Some(size) = resize {
            window.resize(size);
        }
    }

    fn on_event(&mut self, _window: &mut Window, _event: Event) -> EventStatus {
        EventStatus::Ignored
    }
}

/// Samples of osc 1–3 and the noise, plus each osc's granular X/Y pad Y-axis parameter (`gr_xy`):
/// sent wherever the blobs change (open, preset load, import, edits).
fn samples_msg(params: &SchachtelParams) -> Value {
    let list: Vec<Value> = params
        .blobs
        .read()
        .map(|b| {
            // Osc 1–3, then the noise sample (`NOISE_SLOT`).
            b.samples
                .iter()
                .chain(std::iter::once(&b.noise_sample))
                .map(|p| samples::sample_entry(p.as_ref()))
                .collect()
        })
        .unwrap_or_default();
    let gr_xy: Value = params.blobs.read().map(|b| json!(b.gr_xy_y)).unwrap_or(Value::Null);
    // The user impulse responses of the Convolve in the main rack, bus 1 and bus 2.
    let irs: Vec<Value> = params
        .blobs
        .read()
        .map(|b| {
            b.convolve_ir
                .iter()
                .map(|ir| match ir {
                    Some(ir) => json!({
                        "name": ir.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                        "info": format!(
                            "{}{}",
                            ir.path.display(),
                            if ir.data.is_some() { " (embedded in the preset)" } else { " (path only)" }
                        ),
                        "size": ir.size,
                        "min_phase": ir.min_phase,
                    }),
                    None => Value::Null,
                })
                .collect()
        })
        .unwrap_or_default();
    // The loaded microtuning (name and scale description), or null for 12-TET.
    let tuning = params.blobs.read().ok().and_then(|b| {
        b.tuning.as_ref().map(|t| {
            let desc = schachtel_core::Scale::parse(&t.scl).map(|s| s.description).unwrap_or_default();
            json!({"name": t.name, "info": desc, "map": !t.kbm.is_empty()})
        })
    });
    json!({"t": "samples", "list": list, "irs": irs, "gr_xy": gr_xy, "tuning": tuning})
}

/// Set every host parameter whose target (normalized, by registry index) differs from its value,
/// each as its own gesture, so hosts record it like a knob move and nothing runs on the audio thread.
fn apply_values(
    context: &dyn GuiContext,
    ptrs: &[ParamPtr],
    registry: &[Option<usize>],
    target: impl Fn(usize) -> Option<f32>,
) {
    for (p, r) in ptrs.iter().zip(registry) {
        let Some(v) = r.and_then(&target) else { continue };
        // SAFETY: `p` points into the plugin's Params, alive while the editor is; the context
        // belongs to this plugin instance.
        unsafe {
            if (p.unmodulated_normalized_value() - v).abs() > 1e-6 {
                context.raw_begin_set_parameter(*p);
                context.raw_set_parameter_normalized(*p, v);
                context.raw_end_set_parameter(*p);
            }
        }
    }
}

impl Editor for WebEditor {
    fn spawn(&self, parent: ParentWindowHandle, context: Arc<dyn GuiContext>) -> Box<dyn Any + Send> {
        let shared = self.shared.clone();
        let viz = self.viz.clone();
        let ptrs: Vec<ParamPtr> = self.params.param_map().into_iter().map(|(_, p, _)| p).collect();
        let params = self.params.clone();
        let loader = self.loader.clone();
        #[cfg(target_os = "windows")]
        let host_hwnd = match parent {
            ParentWindowHandle::Win32Hwnd(h) => h as isize,
            _ => 0,
        };
        #[cfg(target_os = "macos")]
        let host_view = match parent {
            ParentWindowHandle::AppKitNsView(v) => v as usize,
            _ => 0,
        };
        let scale = f32::from_bits(shared.scale.load(Ordering::Relaxed));
        let zoom = f32::from_bits(shared.zoom.load(Ordering::Relaxed));
        let (win_w, win_h) = scaled(zoom);
        let options = WindowOpenOptions {
            title: "schachtel".into(),
            size: Size::new(win_w as f64, win_h as f64),
            scale: if cfg!(target_os = "macos") {
                WindowScalePolicy::SystemScaleFactor
            } else {
                WindowScalePolicy::ScaleFactor(scale as f64)
            },
            gl_config: None,
        };
        viz.open();
        let viz_w = viz.clone();
        let params_h = params.clone();
        let window = Window::open_parented(&parent, options, move |window: &mut Window| {
            let outbox: Rc<RefCell<VecDeque<Value>>> = Rc::default();
            // Audio files dropped on the window (a folder counts as its audio files), waiting for
            // the page to name the osc slot and whether they become a sample or a wavetable.
            let dropped: Rc<RefCell<Option<Vec<PathBuf>>>> = Rc::default();
            let dropped_preset: Rc<RefCell<Option<PathBuf>>> = Rc::default();
            // Scala files (.scl, .kbm) dropped on the window, waiting for the page's `tuning` message.
            let dropped_tuning: Rc<RefCell<Option<Vec<PathBuf>>>> = Rc::default();
            // Dropped wavetables being built on the worker.
            let pending_tables: Rc<RefCell<Vec<PendingTable>>> = Rc::default();
            let pending_frames: Rc<RefCell<Vec<PendingFrames>>> = Rc::default();
            let on_drop = {
                let (outbox, dropped, dropped_preset) = (outbox.clone(), dropped.clone(), dropped_preset.clone());
                let dropped_tuning = dropped_tuning.clone();
                move |e: wry::DragDropEvent| {
                    if let wry::DragDropEvent::Drop { paths, .. } = e {
                        let mut out = outbox.borrow_mut();
                        if paths.iter().any(|p| tuning_files::is_tuning_file(p)) {
                            *dropped_tuning.borrow_mut() = Some(paths.clone());
                            out.push_back(json!({"t": "dropped-tuning"}));
                        } else if let Some(preset_path) = import_bridge::dropped_preset(&paths) {
                            *dropped_preset.borrow_mut() = Some(preset_path);
                            out.push_back(json!({"t": "dropped-preset"}));
                        } else {
                            let wavs = samples::dropped_audio(paths.clone());
                            match wavs.is_empty() {
                                false => {
                                    *dropped.borrow_mut() = Some(wavs);
                                    let skipped = samples::skipped_message(&paths);
                                    out.push_back(json!({"t": "dropped", "skipped": skipped}));
                                }
                                // The page shows it on the osc under the pointer.
                                true => out.push_back(json!({
                                    "t": "sample-error",
                                    "text": samples::no_wav_message(&paths)
                                })),
                            }
                        }
                    }
                    // Let the page see the drag too: it tracks which osc is under the pointer.
                    false
                }
            };
            let ipc = {
                let (outbox, shared, ptrs, context) = (outbox.clone(), shared.clone(), ptrs.clone(), context.clone());
                let (dropped, dropped_preset) = (dropped.clone(), dropped_preset.clone());
                let dropped_tuning = dropped_tuning.clone();
                let (pending_tables, pending_frames) = (pending_tables.clone(), pending_frames.clone());
                let (params, loader, viz) = (params.clone(), loader.clone(), viz_w.clone());
                move |req: wry::http::Request<String>| {
                    let Ok(msg) = serde_json::from_str::<Value>(req.body()) else { return };
                    let param = || msg["id"].as_str().and_then(|id| shared.index.get(id)).map(|&i| ptrs[i]);
                    match msg["t"].as_str() {
                        #[cfg(target_os = "windows")]
                        Some("focus-host") => focus_host(host_hwnd),
                        Some("hello") => {
                            let list: Vec<Value> = ptrs
                                .iter()
                                .zip(&shared.registry)
                                .filter_map(|(p, r)| {
                                    // SAFETY: pointers into the plugin's Params, alive while the editor is.
                                    let (v, text) = unsafe {
                                        let v = p.unmodulated_normalized_value();
                                        (v, p.normalized_value_to_string(v, true))
                                    };
                                    r.map(|i| page::param_meta(i, v, &text))
                                })
                                .collect();
                            let ed = params.editor.read().map(|e| e.clone()).unwrap_or_default();
                            let mut out = outbox.borrow_mut();
                            out.push_back(json!({"t": "params", "list": list, "theme": ed.theme, "zoom": ed.zoom()}));
                            let dir = presets::user_dir();
                            let pm = page::preset_msg(&ed.preset, dir.as_deref())
                                .or_else(|| page::preset_msg(presets::INIT_KEY, dir.as_deref()));
                            if let Some(m) = pm {
                                out.push_back(m);
                            }
                            if let Ok(ab) = shared.ab.lock() {
                                if !ab.is_null() {
                                    out.push_back(json!({"t": "ab", "state": *ab}));
                                }
                            }
                            out.push_back(samples_msg(&params));
                            if let Ok(b) = params.blobs.read() {
                                out.push_back(page::routes_msg(&b.mod_routes));
                                out.push_back(page::lfo_curves_msg(&b.lfo_curves));
                                out.push_back(page::clips_msg(&b));
                                out.push_back(page::note_clips_msg(&b));
                                out.push_back(page::lfo_paths_msg(&b.lfo_paths));
                                out.push_back(page::vel_note_curves_msg(&b.vel_curve, &b.note_curve));
                                out.extend(page::fx_order_msgs(&b));
                                out.push_back(import_bridge::wavetables_msg(&b));
                            }
                        }
                        // Reorder the FX rack (or swap a spare module in): saved in the persisted
                        // blobs and synced to the audio thread like the routes, which crossfades
                        // to the new order click-free.
                        Some("fx-order") => {
                            if let Ok(mut b) = params.blobs.write() {
                                if page::apply_fx_order_msg(&mut b, &msg).is_some() {
                                    viz.bump_routes();
                                }
                                outbox.borrow_mut().extend(page::fx_order_msgs(&b));
                            }
                        }
                        // Select a built-in clean-room wavetable for osc `slot`.
                        Some("wavetable") => {
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s < 3) else {
                                return;
                            };
                            let Some(name) = msg["name"].as_str() else { return };
                            if !schachtel_core::BUILTIN_NAMES.contains(&name) {
                                return;
                            }
                            let src = schachtel_core::TableRef::Builtin { name: name.to_string() };
                            loader.load_detached(slot, src.clone());
                            if let Ok(mut b) = params.blobs.write() {
                                b.wavetables[slot] = src;
                                outbox.borrow_mut().push_back(import_bridge::wavetables_msg(&b));
                            }
                        }
                        // Load the dropped audio as osc `slot`'s wavetable, cut into frames the way
                        // `mode` says (several files: one single-cycle frame each). With
                        // `from_sample` the slot's own sample is used instead ("Switch to
                        // Wavetable"), and the page switches the engine once the table is built.
                        Some("wavetable-file") => {
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s < 3) else {
                                return;
                            };
                            let switch = msg["from_sample"].as_bool() == Some(true);
                            let paths = if switch {
                                let first = params.blobs.read().ok().and_then(|b| {
                                    b.samples[slot].as_ref().and_then(|s| s.zones().first().map(|z| z.path.clone()))
                                });
                                let Some(path) = first else {
                                    outbox.borrow_mut().push_back(
                                        json!({"t": "sample-error", "text": "No sample to turn into a wavetable", "slot": slot}),
                                    );
                                    return;
                                };
                                vec![path]
                            } else {
                                let Some(paths) = dropped.borrow_mut().take() else { return };
                                paths
                            };
                            let Some(src) =
                                import_bridge::table_ref_for_drop(&paths, msg["mode"].as_str().unwrap_or("auto"))
                            else {
                                return;
                            };
                            // Decoding and analysis run on the worker; the frame loop saves the
                            // source and tells the page once it is built, or shows the error.
                            let done = loader.load(slot, src.clone());
                            pending_tables.borrow_mut().push(PendingTable { slot, source: src, switch, done });
                        }
                        // Wavetable editor: send osc `slot`'s frames (as it plays them) to the page.
                        Some("wt-get") => {
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s < 3) else {
                                return;
                            };
                            let Some(source) = params.blobs.read().ok().map(|b| b.wavetables[slot].clone()) else {
                                return;
                            };
                            let name = import_bridge::table_label(&source);
                            let done = loader.table_samples(source);
                            pending_frames.borrow_mut().push(PendingFrames { slot, name, replace_frame: None, done });
                        }
                        // Wavetable editor: replace one frame with the first cycle of a dropped audio file.
                        Some("wt-drop-frame") => {
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s < 3) else {
                                return;
                            };
                            let Some(frame) = msg["frame"].as_u64().map(|f| f as usize).filter(|f| *f < 256) else {
                                return;
                            };
                            let Some(paths) = dropped.borrow_mut().take() else { return };
                            let Some(first) = paths.into_iter().next() else { return };
                            let name = first.file_stem().and_then(|s| s.to_str()).unwrap_or("Frame").to_string();
                            let done = loader.table_samples(schachtel_core::TableRef::Cycles { paths: vec![first] });
                            pending_frames.borrow_mut().push(PendingFrames {
                                slot,
                                name,
                                replace_frame: Some(frame),
                                done,
                            });
                        }
                        // Wavetable editor: the edited frames become osc `slot`'s table, embedded in
                        // the preset. Built on the worker; saved once it plays (like a drop).
                        Some("wt-set") => {
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s < 3) else {
                                return;
                            };
                            let (Some(frames), Some(data)) = (msg["frames"].as_u64(), msg["data"].as_str()) else {
                                return;
                            };
                            // 256 frames × 2048 × 4 bytes in base64, plus padding.
                            if frames == 0 || frames > 256 || data.len() > 256 * 2048 * 4 * 4 / 3 + 4 {
                                let text = "The table is too large (at most 256 frames)";
                                outbox.borrow_mut().push_back(json!({"t": "sample-error", "text": text, "slot": slot}));
                                return;
                            }
                            let name: String = msg["name"].as_str().unwrap_or("Edited").chars().take(64).collect();
                            let src =
                                schachtel_core::TableRef::Embedded { name, frames: frames as u32, data: data.into() };
                            let done = loader.load(slot, src.clone());
                            pending_tables.borrow_mut().push(PendingTable { slot, source: src, switch: false, done });
                        }
                        // Wavetable editor: export edited frames as a WAV with a `clm ` chunk into
                        // the user Wavetables folder.
                        Some("wt-export") => {
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s < 3) else {
                                return;
                            };
                            let (Some(frames), Some(data)) = (msg["frames"].as_u64(), msg["data"].as_str()) else {
                                return;
                            };
                            let bits = match msg["bits"].as_u64() {
                                Some(16) => 16u16,
                                _ => 32u16,
                            };
                            let name = msg["name"].as_str().unwrap_or("Edited");
                            let res = schachtel_core::tables::decode_embedded_samples(name, frames as u32, data)
                                .and_then(|samples| {
                                    let dir = presets::wavetables_dir()
                                        .ok_or_else(|| "No Documents folder found.".to_string())?;
                                    presets::export_wavetable(&dir, name, &samples, bits)
                                });
                            let reply = match res {
                                Ok(path) => json!({
                                    "t": "wt-exported",
                                    "slot": slot,
                                    "ok": true,
                                    "path": path.to_string_lossy(),
                                }),
                                Err(text) => json!({"t": "wt-exported", "slot": slot, "ok": false, "text": text}),
                            };
                            outbox.borrow_mut().push_back(reply);
                        }
                        // Give osc `slot` the dropped files (or remove its sample): saved in the
                        // persisted blobs, loaded now on the worker, installed at the next block.
                        // Slot `NOISE_SLOT` is the noise sample: the first dropped file.
                        Some("sample") => {
                            let noise = schachtel_core::tables::NOISE_SLOT;
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s <= noise) else {
                                return;
                            };
                            let source = if msg["clear"].as_bool() == Some(true) {
                                None
                            } else {
                                let Some(paths) = dropped.borrow_mut().take() else { return };
                                if let Some(e) = paths.iter().find_map(|p| schachtel_core::tables::probe_wav(p).err()) {
                                    let text = e.to_string();
                                    outbox
                                        .borrow_mut()
                                        .push_back(json!({"t": "sample-error", "text": text, "slot": slot}));
                                    return;
                                }
                                if slot == noise {
                                    // Embedded in the preset when it fits (stereo, 10 s, 3 MB), else the path.
                                    paths.first().cloned().map(|p| {
                                        match schachtel_core::ir::embed_audio(&p, 2, 10, 3 << 20) {
                                            Ok(data) => schachtel_core::patch::SampleSource::Embedded {
                                                name: p
                                                    .file_name()
                                                    .map(|n| n.to_string_lossy().into_owned())
                                                    .unwrap_or_default(),
                                                data,
                                            },
                                            Err(_) => schachtel_core::patch::SampleSource::File(p),
                                        }
                                    })
                                } else {
                                    schachtel_core::zones::auto_map(&paths)
                                }
                            };
                            loader.load_sample_detached(slot, source.clone());
                            if let Ok(mut b) = params.blobs.write() {
                                match b.samples.get_mut(slot) {
                                    Some(s) => *s = source,
                                    None => b.noise_sample = source,
                                }
                            }
                            outbox.borrow_mut().push_back(samples_msg(&params));
                        }
                        // Convolve impulse response of rack `rack` (0 main, 1/2 bus): the first dropped file, or
                        // clear, or a new SIZE (`size`, percent) or minimum-phase (`min_phase`) for the file it already has.
                        Some("ir") => {
                            let Some(rack) = msg["rack"].as_u64().map(|r| r as usize).filter(|r| *r < 3) else {
                                return;
                            };
                            let current = params.blobs.read().ok().and_then(|b| b.convolve_ir[rack].clone());
                            let source = if msg["clear"].as_bool() == Some(true) {
                                None
                            } else if let Some(size) = msg["size"].as_u64() {
                                let Some(mut cur) = current else { return };
                                cur.size = (size as u16)
                                    .clamp(schachtel_core::ir::IR_SIZE_MIN, schachtel_core::ir::IR_SIZE_MAX);
                                Some(cur)
                            } else if let Some(min_phase) = msg["min_phase"].as_bool() {
                                let Some(mut cur) = current else { return };
                                cur.min_phase = min_phase;
                                Some(cur)
                            } else {
                                let Some(paths) = dropped.borrow_mut().take() else { return };
                                let Some(first) = paths.first() else { return };
                                // Embedded in the preset when it fits; else the path alone (the worker
                                // then reports an unreadable file).
                                let data = schachtel_core::ir::embed(first).ok();
                                Some(schachtel_core::IrSource {
                                    path: first.clone(),
                                    size: current.as_ref().map_or(100, |c| c.size),
                                    min_phase: current.as_ref().map_or(false, |c| c.min_phase),
                                    data,
                                })
                            };
                            loader.load_ir_detached(rack, source.clone());
                            if let Ok(mut b) = params.blobs.write() {
                                b.convolve_ir[rack] = source;
                            }
                            outbox.borrow_mut().push_back(samples_msg(&params));
                        }
                        // Choose which granular parameter of osc `slot` the X/Y pad's Y axis writes
                        // (`null` = none): saved in the blobs with the preset.
                        Some("gr-xy") => {
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s < 3) else {
                                return;
                            };
                            let prefix = format!("osc{}_gr_", slot + 1);
                            let y = msg["y"].as_str().filter(|id| {
                                id.starts_with(&prefix)
                                    && schachtel_core::PARAMS.iter().any(|p| {
                                        p.id == *id && matches!(p.kind, schachtel_core::ParamKind::Float { .. })
                                    })
                            });
                            if let Ok(mut b) = params.blobs.write() {
                                b.gr_xy_y[slot] = y.map(str::to_owned);
                            }
                            outbox.borrow_mut().push_back(samples_msg(&params));
                        }
                        // Microtuning: the Scala files dropped last, or clear (back to 12-TET).
                        Some("tuning") => {
                            let source = if msg["clear"].as_bool() == Some(true) {
                                Ok(None)
                            } else {
                                let Some(paths) = dropped_tuning.borrow_mut().take() else { return };
                                tuning_files::source_from_paths(&paths).map(Some)
                            };
                            match source {
                                Ok(source) => {
                                    loader.load_tuning_detached(source.clone());
                                    if let Ok(mut b) = params.blobs.write() {
                                        b.tuning = source;
                                    }
                                    outbox.borrow_mut().push_back(samples_msg(&params));
                                }
                                Err(text) => outbox.borrow_mut().push_back(json!({"t": "tuning-error", "text": text})),
                            }
                        }
                        // Edit or remove one zone of osc `slot`.
                        Some("zone") => {
                            let Some(slot) = msg["slot"].as_u64().map(|s| s as usize).filter(|s| *s < 3) else {
                                return;
                            };
                            let updated = params.blobs.write().ok().and_then(|mut b| {
                                samples::apply_zone_edit(&mut b.samples[slot], &msg).then(|| b.samples[slot].clone())
                            });
                            if let Some(source) = updated {
                                loader.load_sample_detached(slot, source);
                            }
                            outbox.borrow_mut().push_back(samples_msg(&params));
                        }
                        // Add, edit, or delete a modulation matrix route (M5a).
                        Some("route") => {
                            if let Ok(mut b) = params.blobs.write() {
                                page::apply_route_msg(&mut b.mod_routes, &msg);
                                viz.bump_routes();
                                outbox.borrow_mut().push_back(page::routes_msg(&b.mod_routes));
                            }
                        }
                        // Edit the custom MSEG curve of one LFO (Q4): synced lock-free to the
                        // audio thread through the routes generation counter.
                        Some("lfo-curve") => {
                            if let Ok(mut b) = params.blobs.write() {
                                if page::apply_lfo_curve_msg(&mut b.lfo_curves, &msg) {
                                    viz.bump_routes();
                                }
                                outbox.borrow_mut().push_back(page::lfo_curves_msg(&b.lfo_curves));
                            }
                        }
                        // Copy or clear one of clips 2..=12 (Wave 6); the audio thread picks the new
                        // clip data up through the same generation counter.
                        Some("clip") => {
                            if let Ok(mut b) = params.blobs.write() {
                                let mut values = [0.0f32; schachtel_core::NUM_PARAMS];
                                params.read_values(&mut values);
                                if page::apply_clip_msg(&mut b, &values, &msg) {
                                    viz.bump_routes();
                                }
                                outbox.borrow_mut().push_back(page::clips_msg(&b));
                                outbox.borrow_mut().push_back(page::note_clips_msg(&b));
                            }
                        }
                        // Edit the note clip of one slot (Wave 6).
                        Some("note-clip") => {
                            if let Ok(mut b) = params.blobs.write() {
                                if page::apply_note_clip_msg(&mut b, &msg) {
                                    viz.bump_routes();
                                }
                                outbox.borrow_mut().push_back(page::clips_msg(&b));
                                outbox.borrow_mut().push_back(page::note_clips_msg(&b));
                            }
                        }
                        Some("lfo-path") => {
                            if let Ok(mut b) = params.blobs.write() {
                                if page::apply_lfo_path_msg(&mut b.lfo_paths, &msg) {
                                    viz.bump_routes();
                                }
                                outbox.borrow_mut().push_back(page::lfo_paths_msg(&b.lfo_paths));
                            }
                        }
                        Some("vel-note-curve") => {
                            if let Ok(mut b) = params.blobs.write() {
                                let b = &mut *b;
                                if page::apply_vel_note_curve_msg(&mut b.vel_curve, &mut b.note_curve, &msg) {
                                    viz.bump_routes();
                                }
                                outbox.borrow_mut().push_back(page::vel_note_curves_msg(&b.vel_curve, &b.note_curve));
                            }
                        }
                        // The Mix page opened or closed: its level meters run only while shown.
                        Some("mix-meters") => viz.set_levels_on(msg["on"].as_bool().unwrap_or(false)),
                        // The Synth page opened or closed: grain/spectrum payloads run only while shown.
                        Some("synth-viz") => viz.set_synth_on(msg["on"].as_bool().unwrap_or(true)),
                        Some("theme") => {
                            if let Ok(mut ed) = params.editor.write() {
                                ed.theme = match msg["name"].as_str() {
                                    Some(t @ ("bone" | "obsidian" | "dark" | "vellum" | "canopy")) => t,
                                    _ => "slate",
                                }
                                .to_string();
                            }
                        }
                        // Load a preset (Init, factory or user): one host gesture per parameter
                        // that changes, so hosts record it like a knob move and nothing is
                        // restored on the audio thread.
                        Some("preset") => {
                            let key = msg["key"].as_str().unwrap_or("");
                            let dir = presets::user_dir();
                            let Some((_, patch)) = presets::load(key, dir.as_deref()) else { return };
                            let target = page::patch_normalized(&patch);
                            apply_values(&*context, &ptrs, &shared.registry, |r| Some(target[r]));
                            // Wavetable sources differ (not the case for today's factory
                            // presets): restore through nih-plug's state path, which reloads tables.
                            let blobs_differ = params.blobs.read().map(|b| *b != patch.blobs).unwrap_or(false);
                            if blobs_differ {
                                let mut state = context.get_state();
                                state.fields.insert(
                                    crate::adapter::BLOBS_KEY.to_string(),
                                    serde_json::to_string(&patch.blobs).unwrap_or_default(),
                                );
                                context.set_state(state);
                            }
                            if let Ok(mut ed) = params.editor.write() {
                                ed.preset = presets::canonical_key(key);
                            }
                            let mut out = outbox.borrow_mut();
                            if let Some(m) = page::preset_msg(key, dir.as_deref()) {
                                out.push_back(m);
                            }
                            out.push_back(samples_msg(&params));
                            if blobs_differ {
                                viz.bump_routes();
                            }
                            if let Ok(b) = params.blobs.read() {
                                out.push_back(page::routes_msg(&b.mod_routes));
                                out.push_back(page::lfo_curves_msg(&b.lfo_curves));
                                out.push_back(page::clips_msg(&b));
                                out.push_back(page::note_clips_msg(&b));
                                out.push_back(page::lfo_paths_msg(&b.lfo_paths));
                                out.push_back(page::vel_note_curves_msg(&b.vel_curve, &b.note_curve));
                                out.extend(page::fx_order_msgs(&b));
                            }
                        }
                        // Import a dropped .vital or .SerumPreset file into the live plugin.
                        Some("import-preset") => {
                            let Some(path) = dropped_preset.borrow_mut().take() else { return };
                            let dir = presets::user_dir();
                            let wt_dir = import_bridge::imported_wt_dir(dir.as_deref());
                            match import_bridge::import_preset_file(&path, &wt_dir) {
                                Ok((patch, report_msg)) => {
                                    let target = page::patch_normalized(&patch);
                                    apply_values(&*context, &ptrs, &shared.registry, |r| Some(target[r]));
                                    let blobs_differ = params.blobs.read().map(|b| *b != patch.blobs).unwrap_or(false);
                                    if blobs_differ {
                                        let mut state = context.get_state();
                                        state.fields.insert(
                                            crate::adapter::BLOBS_KEY.to_string(),
                                            serde_json::to_string(&patch.blobs).unwrap_or_default(),
                                        );
                                        context.set_state(state);
                                        viz.bump_routes();
                                    }
                                    let mut out = outbox.borrow_mut();
                                    out.push_back(samples_msg(&params));
                                    if let Ok(b) = params.blobs.read() {
                                        out.push_back(page::routes_msg(&b.mod_routes));
                                        out.push_back(page::lfo_curves_msg(&b.lfo_curves));
                                        out.push_back(page::clips_msg(&b));
                                        out.push_back(page::note_clips_msg(&b));
                                        out.push_back(page::lfo_paths_msg(&b.lfo_paths));
                                        out.push_back(page::vel_note_curves_msg(&b.vel_curve, &b.note_curve));
                                        out.extend(page::fx_order_msgs(&b));
                                    }
                                    out.push_back(report_msg);
                                }
                                Err(e) => {
                                    outbox
                                        .borrow_mut()
                                        .push_back(json!({"t": "sample-error", "text": format!("Import failed: {e}")}));
                                }
                            }
                        }
                        // A/B compare: set the other slot's values (by ID, normalized), and keep
                        // the page's slots for the next time the editor opens.
                        Some("apply") => {
                            let Some(values) = msg["values"].as_object() else { return };
                            apply_values(&*context, &ptrs, &shared.registry, |r| {
                                values
                                    .get(schachtel_core::PARAMS[r].id)
                                    .and_then(Value::as_f64)
                                    .map(|v| v.clamp(0.0, 1.0) as f32)
                            });
                        }
                        // Settings → Size: ask the host for the new window size; keep the old
                        // one if it refuses.
                        Some("zoom") => {
                            let z = crate::editor_state::snap_zoom(msg["value"].as_f64().unwrap_or(1.0) as f32);
                            let old = shared.zoom.swap(z.to_bits(), Ordering::AcqRel);
                            let applied = z.to_bits() == old || context.request_resize();
                            if applied {
                                shared.resized.store(true, Ordering::Release);
                            } else {
                                shared.zoom.store(old, Ordering::Release);
                            }
                            let now = f32::from_bits(shared.zoom.load(Ordering::Relaxed));
                            if let Ok(mut ed) = params.editor.write() {
                                ed.zoom = now;
                            }
                            outbox.borrow_mut().push_back(json!({"t": "zoom", "value": now, "ok": applied}));
                        }
                        Some("ab") => {
                            if let Ok(mut ab) = shared.ab.lock() {
                                *ab = msg["state"].clone();
                            }
                        }
                        // Save the current sound as a user preset (GUI thread file I/O).
                        Some("save") => {
                            let name = msg["name"].as_str().unwrap_or("");
                            let overwrite = msg["overwrite"].as_bool().unwrap_or(false);
                            let mut patch = crate::adapter::patch_from_state(&context.get_state());
                            let text = |k: &str, max: usize| -> String {
                                msg[k].as_str().unwrap_or("").trim().chars().take(max).collect()
                            };
                            patch.meta.author = text("author", 64);
                            patch.meta.category = text("category", 32);
                            patch.meta.comment = text("comment", 1000);
                            patch.meta.tags = presets::parse_tags(&text("tags", 400));
                            let dir = presets::user_dir();
                            let result = match &dir {
                                Some(d) => presets::save(d, name, patch, overwrite),
                                None => Err(presets::SaveError::NoFolder),
                            };
                            let mut out = outbox.borrow_mut();
                            match result {
                                Ok(key) => {
                                    if let Ok(mut ed) = params.editor.write() {
                                        ed.preset = key.clone();
                                    }
                                    out.push_back(json!({"t": "saved", "ok": true, "key": key}));
                                    if let Some(m) = page::preset_msg(&key, dir.as_deref()) {
                                        out.push_back(m);
                                    }
                                }
                                Err(e) => {
                                    let (code, text) = e.code_text();
                                    out.push_back(json!({"t": "saved", "ok": false, "error": code, "text": text}));
                                }
                            }
                        }
                        // Star or unstar a preset (a small file next to the user presets).
                        Some("preset-fav") => {
                            let dir = presets::user_dir();
                            if let (Some(d), Some(key)) = (&dir, msg["key"].as_str()) {
                                let _ = presets::set_favorite(d, key, msg["on"].as_bool().unwrap_or(false));
                            }
                            outbox.borrow_mut().push_back(page::presets_msg(dir.as_deref(), None));
                        }
                        // Audition: a short test note, played by the audio thread.
                        Some("audition") => viz.request_audition(),
                        // Rename or delete a user preset (GUI thread file I/O; factory presets are refused).
                        Some("preset-rename" | "preset-delete") => {
                            let dir = presets::user_dir();
                            if let Ok(mut ed) = params.editor.write() {
                                outbox.borrow_mut().extend(page::preset_op(&msg, dir.as_deref(), &mut ed.preset));
                            }
                        }
                        // A typed value: parsed by the registry, applied as one host gesture.
                        Some("text") => {
                            let id = msg["id"].as_str().and_then(|id| shared.index.get(id));
                            let i = id.and_then(|&i| shared.registry[i].map(|r| (i, r)));
                            let v = i.and_then(|(_, r)| page::parse_text(r, msg["text"].as_str().unwrap_or("")));
                            match (i, v) {
                                (Some((i, _)), Some(v)) => {
                                    let p = ptrs[i];
                                    // SAFETY: `p` points into the plugin's Params, alive while the
                                    // editor is; the context belongs to this plugin instance.
                                    unsafe {
                                        context.raw_begin_set_parameter(p);
                                        context.raw_set_parameter_normalized(p, v);
                                        context.raw_end_set_parameter(p);
                                    }
                                }
                                // Unparsable text: resend the current value so the page shows it again.
                                (Some((i, _)), None) => shared.dirty[i].store(true, Ordering::Release),
                                _ => {}
                            }
                        }
                        Some("ping") => {
                            outbox.borrow_mut().push_back(json!({"t": "pong", "n": msg["n"], "at": msg["at"]}))
                        }
                        // Host parameter gestures, so automation records and host undo works.
                        // SAFETY (all three): `p` points into the plugin's Params, alive while the
                        // editor is; the context belongs to this plugin instance.
                        Some("begin") => {
                            if let Some(p) = param() {
                                unsafe { context.raw_begin_set_parameter(p) }
                            }
                        }
                        Some("set") => {
                            if let (Some(p), Some(v)) = (param(), msg["v"].as_f64()) {
                                unsafe { context.raw_set_parameter_normalized(p, v.clamp(0.0, 1.0) as f32) }
                            }
                        }
                        Some("end") => {
                            if let Some(p) = param() {
                                unsafe { context.raw_end_set_parameter(p) }
                            }
                        }
                        _ => {}
                    }
                }
            };
            let mut web_context = wry::WebContext::new(webview_data_dir());
            let webview = window.raw_window_handle();
            // macOS: baseview attaches its view to the host only after this closure returns, and wry
            // needs a view that is already in a window. Build on the host view, then move it over.
            #[cfg(target_os = "macos")]
            let own_view = convert(webview);
            #[cfg(target_os = "macos")]
            let webview = if host_view == 0 {
                webview
            } else {
                let mut h = raw_window_handle::AppKitWindowHandle::empty();
                h.ns_view = host_view as *mut std::ffi::c_void;
                RawWindowHandle::AppKit(h)
            };
            let webview = convert(webview).and_then(|h| {
                let built = wry::WebViewBuilder::new_with_web_context(&mut web_context)
                    .with_html(PAGE)
                    .with_ipc_handler(ipc)
                    .with_drag_drop_handler(on_drop)
                    .with_background_color((10, 10, 10, 255))
                    .with_devtools(cfg!(debug_assertions))
                    .with_bounds(wry::Rect {
                        position: wry::dpi::LogicalPosition::new(0, 0).into(),
                        size: wry::dpi::LogicalSize::new(win_w, win_h).into(),
                    })
                    .build_as_child(&Parent(h));
                match built {
                    Ok(v) => Some(v),
                    Err(e) => {
                        report_webview_error(&e);
                        None
                    }
                }
            });
            #[cfg(target_os = "macos")]
            if let (Some(rwh06::RawWindowHandle::AppKit(own)), Some(v)) = (own_view, &webview) {
                // SAFETY: baseview's view is alive for this closure, which runs on the main thread.
                let view = v.webview();
                unsafe { own.ns_view.cast::<NSView>().as_ref() }.addSubview(&view);
                // Not `set_bounds`: it unwraps the window, which baseview's view doesn't have yet.
                view.setFrameOrigin(Default::default());
            }
            if let Some(v) = &webview {
                let _ = v.zoom(zoom as f64);
            }
            Handler {
                webview,
                _web_context: web_context,
                shared,
                ptrs,
                viz: viz_w,
                outbox,
                pending_tables,
                pending_frames,
                params: params_h,
                frame: 0,
                viz_seq: 0,
                grains_active: false,
                spectrum_active: false,
            }
        });
        Box::new(EditorHandle { window, viz })
    }

    fn size(&self) -> (u32, u32) {
        scaled(f32::from_bits(self.shared.zoom.load(Ordering::Relaxed)))
    }

    fn set_scale_factor(&self, factor: f32) -> bool {
        self.shared.scale.store(factor.to_bits(), Ordering::Relaxed);
        true
    }

    fn param_value_changed(&self, id: &str, _normalized_value: f32) {
        // May be called from the audio thread: only an atomic store (the lookup doesn't allocate).
        if let Some(&i) = self.shared.index.get(id) {
            self.shared.dirty[i].store(true, Ordering::Release);
        }
    }

    fn param_modulation_changed(&self, _id: &str, _modulation_offset: f32) {}

    fn param_values_changed(&self) {
        self.shared.all_dirty.store(true, Ordering::Release);
    }
}

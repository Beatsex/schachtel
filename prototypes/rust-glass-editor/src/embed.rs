//! PROTOTYPE — throwaway. Puts the glass panel into a baseview window, the window library
//! nih-plug and schachtel-plugin use, either as a child of a host's window (plugin editor)
//! or as a top-level window.

use std::num::NonZeroIsize;
use std::ptr::NonNull;
use std::time::Instant;

use baseview::{
    Event as BvEvent, EventStatus, MouseButton, MouseEvent, ScrollDelta, Size, Window, WindowEvent, WindowHandle,
    WindowHandler, WindowOpenOptions, WindowScalePolicy,
};
use raw_window_handle::{HasRawDisplayHandle, HasRawWindowHandle, RawDisplayHandle, RawWindowHandle};
use rust_glass::input::Event;
use rust_glass::surface_host::SurfaceHost;
use rust_glass::{App, vec2};

use crate::panel::Editor;

/// Logical editor size.
pub const SIZE: (f64, f64) = (920.0, 560.0);

/// Connects the panel to a host's parameters. Both run on the GUI thread, once per frame.
pub trait Bridge: Send + 'static {
    /// Copies host values into the panel; returns `true` if any changed (automation, undo).
    fn pull(&mut self, _app: &mut Editor) -> bool {
        false
    }
    /// Sends panel changes to the host, with gestures for drags.
    fn push(&mut self, _app: &Editor) {}
}

/// No host: the panel's values just live in the panel.
pub struct NoBridge;
impl Bridge for NoBridge {}

struct GlassHandler {
    host: Option<SurfaceHost>,
    app: Editor,
    bridge: Box<dyn Bridge>,
    events: Vec<Event>,
    opened: Instant,
    frames: u64,
}

impl GlassHandler {
    fn new(window: &mut Window, scale: f64, bridge: Box<dyn Bridge>) -> Self {
        let opened = Instant::now();
        let (w, h) = ((SIZE.0 * scale).round() as u32, (SIZE.1 * scale).round() as u32);
        let host = match (convert_window(window.raw_window_handle()), convert_display(window.raw_display_handle())) {
            // SAFETY: the surface lives in this handler, which baseview drops before the window.
            (Some(wh), dh) => match unsafe { SurfaceHost::new(dh, wh, w, h, scale as f32) } {
                Ok(host) => {
                    eprintln!("[glass] rendering on {}", host.describe());
                    Some(host)
                }
                Err(e) => {
                    eprintln!("[glass] no GPU surface: {e}");
                    None
                }
            },
            (None, _) => {
                eprintln!("[glass] unsupported window handle");
                None
            }
        };
        let mut handler = Self { host, app: Editor::default(), bridge, events: Vec::new(), opened, frames: 0 };
        if let Some(host) = &mut handler.host {
            handler.app.setup(&mut host.ctx);
        }
        handler
    }
}

impl WindowHandler for GlassHandler {
    fn on_frame(&mut self, _window: &mut Window) {
        let Some(host) = &mut self.host else { return };
        let pulled = self.bridge.pull(&mut self.app);
        if !host.wants_frame(pulled || !self.events.is_empty()) {
            return;
        }
        let events = std::mem::take(&mut self.events);
        if std::env::var_os("GLASS_TRACE").is_some() {
            eprintln!(
                "[glass] t={:.2} frame: events={} repaint={} deadline={:?} pulled={}",
                self.opened.elapsed().as_secs_f64(),
                events.len(),
                host.ctx.wants_repaint(),
                host.ctx.repaint_deadline(),
                pulled
            );
        }
        if host.frame(&mut self.app, &events) {
            self.frames += 1;
            if self.frames == 1 {
                eprintln!("[glass] first frame {:.0} ms after open", self.opened.elapsed().as_secs_f64() * 1000.0);
            }
        }
        self.bridge.push(&self.app);
    }

    fn on_event(&mut self, _window: &mut Window, event: BvEvent) -> EventStatus {
        let e = match event {
            BvEvent::Mouse(m) => match m {
                MouseEvent::CursorMoved { position, .. } => {
                    Event::PointerMoved(vec2(position.x as f32, position.y as f32))
                }
                MouseEvent::ButtonPressed { button: MouseButton::Left, .. } => Event::PointerDown,
                MouseEvent::ButtonReleased { button: MouseButton::Left, .. } => Event::PointerUp,
                MouseEvent::ButtonPressed { button: MouseButton::Right, .. } => Event::SecondaryDown,
                MouseEvent::WheelScrolled { delta, .. } => Event::Scroll(match delta {
                    ScrollDelta::Lines { x, y } => vec2(x, y) * 56.0,
                    ScrollDelta::Pixels { x, y } => vec2(x, y),
                }),
                MouseEvent::CursorLeft => Event::PointerLeft,
                _ => return EventStatus::Ignored,
            },
            BvEvent::Window(WindowEvent::Resized(info)) => {
                if let Some(host) = &mut self.host {
                    let p = info.physical_size();
                    host.resize(p.width, p.height, info.scale() as f32);
                }
                return EventStatus::Captured;
            }
            BvEvent::Window(WindowEvent::Focused) => Event::Focus(true),
            BvEvent::Window(WindowEvent::Unfocused) => Event::Focus(false),
            // Spike: no keyboard yet (value typing, arrows, Tab focus).
            _ => return EventStatus::Ignored,
        };
        self.events.push(e);
        EventStatus::Captured
    }
}

fn options(scale: Option<f64>) -> WindowOpenOptions {
    WindowOpenOptions {
        title: "PROTOTYPE schachtel glass".into(),
        size: Size::new(SIZE.0, SIZE.1),
        scale: scale.map_or(WindowScalePolicy::SystemScaleFactor, WindowScalePolicy::ScaleFactor),
    }
}

/// Opens the panel as a child of `parent` (a plugin host's window). `scale`: the host's scale
/// factor where it tells us one (Windows/Linux); macOS uses the system's.
pub fn open_parented<P: HasRawWindowHandle>(parent: &P, scale: Option<f64>, bridge: Box<dyn Bridge>) -> WindowHandle {
    let s = scale.unwrap_or(1.0);
    Window::open_parented(parent, options(scale), move |window: &mut Window| GlassHandler::new(window, s, bridge))
}

/// Opens the panel as a top-level window and blocks until it closes.
pub fn open_blocking(scale: Option<f64>, bridge: Box<dyn Bridge>) {
    let s = scale.unwrap_or(1.0);
    Window::open_blocking(options(scale), move |window: &mut Window| GlassHandler::new(window, s, bridge));
}

/// baseview speaks raw-window-handle 0.5, wgpu 0.6.
fn convert_window(h: RawWindowHandle) -> Option<rwh06::RawWindowHandle> {
    Some(match h {
        RawWindowHandle::Xlib(h) => {
            let mut w = rwh06::XlibWindowHandle::new(h.window);
            w.visual_id = h.visual_id;
            rwh06::RawWindowHandle::Xlib(w)
        }
        RawWindowHandle::Xcb(h) => {
            let mut w = rwh06::XcbWindowHandle::new(std::num::NonZeroU32::new(h.window)?);
            w.visual_id = std::num::NonZeroU32::new(h.visual_id);
            rwh06::RawWindowHandle::Xcb(w)
        }
        RawWindowHandle::AppKit(h) => {
            rwh06::RawWindowHandle::AppKit(rwh06::AppKitWindowHandle::new(NonNull::new(h.ns_view)?))
        }
        RawWindowHandle::Win32(h) => {
            let mut w = rwh06::Win32WindowHandle::new(NonZeroIsize::new(h.hwnd as isize)?);
            w.hinstance = NonZeroIsize::new(h.hinstance as isize);
            rwh06::RawWindowHandle::Win32(w)
        }
        _ => return None,
    })
}

fn convert_display(h: RawDisplayHandle) -> Option<rwh06::RawDisplayHandle> {
    Some(match h {
        RawDisplayHandle::Xlib(h) => {
            rwh06::RawDisplayHandle::Xlib(rwh06::XlibDisplayHandle::new(NonNull::new(h.display), h.screen))
        }
        RawDisplayHandle::Xcb(h) => {
            rwh06::RawDisplayHandle::Xcb(rwh06::XcbDisplayHandle::new(NonNull::new(h.connection), h.screen))
        }
        RawDisplayHandle::AppKit(_) => rwh06::RawDisplayHandle::AppKit(rwh06::AppKitDisplayHandle::new()),
        RawDisplayHandle::Windows(_) => rwh06::RawDisplayHandle::Windows(rwh06::WindowsDisplayHandle::new()),
        _ => return None,
    })
}

//! PROTOTYPE — throwaway. The smallest CLAP host that can test a plugin editor on X11:
//! loads a .clap, embeds its GUI (clap.gui, "x11", not floating) in a baseview window, and
//! every frame flushes the plugin's parameter events and prints them (gesture begin/end,
//! values), so a scripted mouse drag on the editor can be checked end to end.
//!
//! Usage: gui-host PATH.clap [SECONDS]  (exits after SECONDS, default 20; needs $DISPLAY)

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use baseview::{Event, EventStatus, Size, Window, WindowHandler, WindowOpenOptions, WindowScalePolicy};
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::*;
use clap_sys::ext::gui::*;
use clap_sys::ext::params::*;
use clap_sys::factory::plugin_factory::*;
use clap_sys::host::clap_host;
use clap_sys::plugin::clap_plugin;
use clap_sys::version::CLAP_VERSION;
use raw_window_handle::{HasRawWindowHandle, RawWindowHandle};

/// The plugin pointers, moved into the window closure (which runs on this same main thread).
struct Ptrs {
    plugin: *const clap_plugin,
    gui: *const clap_plugin_gui,
    params: *const clap_plugin_params,
}
// SAFETY: baseview's open_blocking runs the closure on the calling (main) thread.
unsafe impl Send for Ptrs {}

static CALLBACK: AtomicBool = AtomicBool::new(false);

unsafe extern "C" fn host_get_extension(_: *const clap_host, _: *const c_char) -> *const c_void {
    null()
}
unsafe extern "C" fn host_request(_: *const clap_host) {}
unsafe extern "C" fn host_request_callback(_: *const clap_host) {
    CALLBACK.store(true, Ordering::Release);
}

struct Host {
    plugin: *const clap_plugin,
    gui: *const clap_plugin_gui,
    params: *const clap_plugin_params,
    level_id: u32,
    start: Instant,
    seconds: f64,
    last_value: f64,
    automated: bool,
}

const AUTOMATE_AT: f64 = 12.0;

/// Input list for flush: empty, or one automation value (ctx points at the event).
unsafe extern "C" fn in_size(list: *const clap_input_events) -> u32 {
    // SAFETY: the list lives for the flush call.
    if unsafe { (*list).ctx.is_null() } { 0 } else { 1 }
}
unsafe extern "C" fn in_get(list: *const clap_input_events, _: u32) -> *const clap_event_header {
    // SAFETY: ctx is null or a clap_event_param_value alive for the flush call.
    unsafe { (*list).ctx as *const clap_event_header }
}
unsafe extern "C" fn out_push(_: *const clap_output_events, e: *const clap_event_header) -> bool {
    // SAFETY: the plugin hands us a valid event header for the duration of the call.
    let h = unsafe { &*e };
    match h.type_ {
        CLAP_EVENT_PARAM_GESTURE_BEGIN => println!("[host] event: gesture begin"),
        CLAP_EVENT_PARAM_GESTURE_END => println!("[host] event: gesture end"),
        CLAP_EVENT_PARAM_VALUE => {
            // SAFETY: type says it is a param value event.
            let v = unsafe { &*(e as *const clap_event_param_value) };
            println!("[host] event: value {:.3}", v.value);
        }
        t => println!("[host] event: type {t}"),
    }
    true
}

impl Host {
    fn value(&self) -> f64 {
        let mut v = 0.0;
        // SAFETY: plugin and params extension stay valid while the host runs.
        unsafe { ((*self.params).get_value.unwrap())(self.plugin, self.level_id, &mut v) };
        v
    }
}

impl WindowHandler for Host {
    fn on_frame(&mut self, _: &mut Window) {
        // SAFETY: main-thread calls on a live plugin, as CLAP requires.
        unsafe {
            if CALLBACK.swap(false, Ordering::AcqRel) {
                ((*self.plugin).on_main_thread.unwrap())(self.plugin);
            }
            // At AUTOMATE_AT seconds, send one automation value as a DAW would.
            let mut automation = clap_event_param_value {
                header: clap_event_header {
                    size: std::mem::size_of::<clap_event_param_value>() as u32,
                    time: 0,
                    space_id: CLAP_CORE_EVENT_SPACE_ID,
                    type_: CLAP_EVENT_PARAM_VALUE,
                    flags: 0,
                },
                param_id: self.level_id,
                cookie: null_mut(),
                note_id: -1,
                port_index: -1,
                channel: -1,
                key: -1,
                value: 0.25,
            };
            let send = !self.automated && self.start.elapsed().as_secs_f64() > AUTOMATE_AT;
            let ctx = if send {
                self.automated = true;
                println!("[host] automation: Level = 0.25");
                &mut automation as *mut _ as *mut c_void
            } else {
                null_mut()
            };
            let input = clap_input_events { ctx, size: Some(in_size), get: Some(in_get) };
            let output = clap_output_events { ctx: null_mut(), try_push: Some(out_push) };
            ((*self.params).flush.unwrap())(self.plugin, &input, &output);
        }
        let v = self.value();
        if (v - self.last_value).abs() > 1e-6 {
            println!("[host] get_value(Level) = {v:.3}");
            self.last_value = v;
        }
        if self.start.elapsed().as_secs_f64() > self.seconds {
            // SAFETY: tear down in CLAP order on the main thread, then leave.
            unsafe {
                ((*self.gui).destroy.unwrap())(self.plugin);
                println!("[host] gui destroyed");
                ((*self.plugin).destroy.unwrap())(self.plugin);
            }
            std::process::exit(0);
        }
    }
    fn on_event(&mut self, _: &mut Window, _: Event) -> EventStatus {
        EventStatus::Ignored
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: gui-host PATH.clap [SECONDS]");
    let seconds: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(20.0);
    // SAFETY: loading a CLAP and calling its C ABI; this is a throwaway test host.
    unsafe {
        let lib = Box::leak(Box::new(libloading::Library::new(path).expect("load")));
        let entry: libloading::Symbol<*const clap_plugin_entry> = lib.get(b"clap_entry\0").expect("clap_entry");
        let entry = &**entry;
        let cpath = CString::new(path.as_str()).unwrap();
        assert!((entry.init.unwrap())(cpath.as_ptr()));
        let factory = (entry.get_factory.unwrap())(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory;
        let desc = ((*factory).get_plugin_descriptor.unwrap())(factory, 0);
        println!("[host] plugin: {}", CStr::from_ptr((*desc).name).to_string_lossy());
        let host: &'static clap_host = Box::leak(Box::new(clap_host {
            clap_version: CLAP_VERSION,
            host_data: null_mut(),
            name: c"gui-host".as_ptr(),
            vendor: c"prototype".as_ptr(),
            url: c"".as_ptr(),
            version: c"0".as_ptr(),
            get_extension: Some(host_get_extension),
            request_restart: Some(host_request),
            request_process: Some(host_request),
            request_callback: Some(host_request_callback),
        }));
        let plugin = ((*factory).create_plugin.unwrap())(factory, host, (*desc).id);
        assert!(((*plugin).init.unwrap())(plugin));
        let gui = ((*plugin).get_extension.unwrap())(plugin, CLAP_EXT_GUI.as_ptr()) as *const clap_plugin_gui;
        let params = ((*plugin).get_extension.unwrap())(plugin, CLAP_EXT_PARAMS.as_ptr()) as *const clap_plugin_params;
        assert!(!gui.is_null() && !params.is_null(), "plugin lacks clap.gui or clap.params");
        let mut info: clap_param_info = std::mem::zeroed();
        assert!(((*params).get_info.unwrap())(plugin, 0, &mut info));
        println!("[host] param 0: {}", CStr::from_ptr(info.name.as_ptr()).to_string_lossy());
        let x11 = CLAP_WINDOW_API_X11.as_ptr();
        assert!(((*gui).is_api_supported.unwrap())(plugin, x11, false), "no embedded x11 gui");
        assert!(((*gui).create.unwrap())(plugin, x11, false));
        ((*gui).set_scale.unwrap())(plugin, 1.0);
        let (mut w, mut h) = (0u32, 0u32);
        ((*gui).get_size.unwrap())(plugin, &mut w, &mut h);
        println!("[host] gui size {w}x{h}");
        let options = WindowOpenOptions {
            title: "gui-host".into(),
            size: Size::new(w as f64, h as f64),
            scale: WindowScalePolicy::ScaleFactor(1.0),
        };
        let level_id = info.id;
        let ptrs = Ptrs { plugin, gui, params };
        Window::open_blocking(options, move |window: &mut Window| {
            let ptrs = ptrs; // capture the whole Send wrapper, not its fields
            let Ptrs { plugin, gui, params } = ptrs;
            let x11 = CLAP_WINDOW_API_X11.as_ptr();
            let RawWindowHandle::Xlib(xh) = window.raw_window_handle() else { panic!("X11 only") };
            let cw = clap_window { api: x11, specific: clap_window_handle { x11: xh.window } };
            assert!(((*gui).set_parent.unwrap())(plugin, &cw), "set_parent failed");
            // nih-plug returns false from show() for embedded editors (it is a no-op there).
            ((*gui).show.unwrap())(plugin);
            println!("[host] gui shown in X11 window {}", xh.window);
            let host = Host {
                plugin,
                gui,
                params,
                level_id,
                start: Instant::now(),
                seconds,
                last_value: f64::NAN,
                automated: false,
            };
            println!("[host] get_value(Level) = {:.3}", host.value());
            std::thread::sleep(Duration::from_millis(1));
            host
        });
    }
}

//! PROTOTYPE — throwaway. Stands in for a plugin host: opens a plain baseview window as the
//! "host window" and the glass panel as its child, exactly as a plugin editor is opened.
//! `--top-level`: open the panel as its own window instead.

use baseview::{Event, EventStatus, Size, Window, WindowHandler, WindowOpenOptions, WindowScalePolicy};
use rust_glass_editor_prototype::embed::{self, NoBridge, SIZE};

struct FakeHost {
    _editor: baseview::WindowHandle,
}

impl WindowHandler for FakeHost {
    fn on_frame(&mut self, _: &mut Window) {}
    fn on_event(&mut self, _: &mut Window, _: Event) -> EventStatus {
        EventStatus::Ignored
    }
}

fn main() {
    let scale = std::env::var("GLASS_SCALE").ok().and_then(|s| s.parse().ok());
    if std::env::args().any(|a| a == "--top-level") {
        embed::open_blocking(scale, Box::new(NoBridge));
        return;
    }
    let options = WindowOpenOptions {
        title: "fake host".into(),
        size: Size::new(SIZE.0 + 40.0, SIZE.1 + 40.0),
        scale: WindowScalePolicy::ScaleFactor(1.0),
    };
    Window::open_blocking(options, move |host: &mut Window| FakeHost {
        _editor: embed::open_parented(host, scale, Box::new(NoBridge)),
    });
}

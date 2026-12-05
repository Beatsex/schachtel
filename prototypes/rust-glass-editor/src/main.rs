//! PROTOTYPE — throwaway. Offscreen screenshots (`--png PREFIX`) or a winit window.

use rust_glass::headless::Headless;
use rust_glass::input::Event;
use rust_glass::prelude::*;
use rust_glass_editor_prototype::panel::Editor;

fn save_png(path: &str, w: u32, h: u32, rgba: &[u8]) {
    let file = std::fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut wr| wr.write_image_data(rgba)).expect("write png");
    println!("wrote {path}");
}

/// Offscreen run: screenshots, a scripted knob drag, and frame timings.
fn headless(prefix: &str) -> Result<(), String> {
    let (w, h, ppp) = (1840u32, 1120u32, 2.0f32);
    let mut host = Headless::new(w, h, ppp)?;
    println!("GPU: {}", host.describe());
    let mut app = Editor::default();
    app.setup(&mut host.ctx);
    host.settle(&mut app, 2.0);
    println!("state before: {}", app.state());
    save_png(&format!("{prefix}-dark.png"), w, h, &host.pixels());

    // Drag the Level knob down by 60 pt and hold it, so the lifted lens is visible.
    let (_, level) = *app.knob_rects.iter().find(|(l, _)| *l == "Level").expect("level knob");
    let c = vec2(level.center().x, level.min.y + 30.0);
    let dt = 1.0 / 60.0;
    host.step(&mut app, dt, &[Event::PointerMoved(c)]);
    host.step(&mut app, dt, &[Event::PointerDown]);
    for i in 1..=12 {
        host.step(&mut app, dt, &[Event::PointerMoved(c + vec2(0.0, 5.0 * i as f32))]);
    }
    host.settle(&mut app, 0.5);
    println!("state while dragging Level +60 pt: {}", app.state());
    save_png(&format!("{prefix}-drag.png"), w, h, &host.pixels());
    host.step(&mut app, dt, &[Event::PointerUp]);
    host.settle(&mut app, 1.0);

    app.theme = 1;
    host.settle(&mut app, 2.0);
    save_png(&format!("{prefix}-vellum.png"), w, h, &host.pixels());

    // Full-frame cost (not just the changed part), median of 30 frames.
    host.set_full_redraw(true);
    let (mut ui_ms, mut gpu_ms) = (Vec::new(), Vec::new());
    for _ in 0..30 {
        host.step(&mut app, dt, &[]);
        ui_ms.push(host.info.ui_ms);
        gpu_ms.push(host.info.gpu.gpu_ms_last.unwrap_or(f32::NAN));
    }
    ui_ms.sort_by(f32::total_cmp);
    gpu_ms.sort_by(f32::total_cmp);
    println!(
        "full frame {w}x{h}px: ui {:.2} ms, gpu {:.2} ms (median of 30; software GPU is far slower than real)",
        ui_ms[15], gpu_ms[15]
    );
    Ok(())
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--png") {
        let prefix = args.get(i + 1).map_or("proto", String::as_str);
        return headless(prefix);
    }
    let options =
        Options { title: "PROTOTYPE schachtel on rust-glass".into(), size: (920.0, 560.0), ..Options::default() };
    run(options, Editor::default())
}

//! PROTOTYPE — throwaway. One schachtel editor panel (Osc 1 + amp envelope) drawn with
//! rust-glass, to see whether its widgets, theming and glass fit a synth editor.
//! No host, no parameters, no persistence: values live in `Editor`.

use std::f32::consts::PI;

use rust_glass::headless::Headless;
use rust_glass::input::Event;
use rust_glass::prelude::*;

const ENGINES: [&str; 5] = ["Wavetable", "Granular", "Spectral", "Stretch", "Sampler"];
const ROUTES: [&str; 4] = ["F1", "F2", "F1 + F2", "Direct"];

/// schachtel design-system colours (ui/editor/tokens.css) for the two themes tried here.
struct Palette {
    ground: Color,
    blob_a: Color,
    blob_b: Color,
    ink: Color,
    ink_3: Color,
    track: Color,
    /// Knob cap at rest (--ground-200): a solid control, glass only while held.
    cap: Color,
    dark: bool,
}

fn palette(theme: usize) -> Palette {
    if theme == 0 {
        Palette {
            ground: Color::hex(0x0a0a0a),
            blob_a: Color::hex(0x4a4641),
            blob_b: Color::hex(0x5f5a52),
            ink: Color::hex(0xebe5d8),
            ink_3: Color::hex(0x8a8478),
            track: Color::hex(0x2a2825),
            cap: Color::hex(0x1b1a18),
            dark: true,
        }
    } else {
        Palette {
            ground: Color::hex(0xf2b8c6),
            blob_a: Color::hex(0xf2f1ed),
            blob_b: Color::hex(0xfaf9f6),
            ink: Color::hex(0x111111),
            ink_3: Color::hex(0x4a4a4a),
            track: Color::black(0.15),
            cap: Color::hex(0xe6e4de),
            dark: false,
        }
    }
}

struct Editor {
    theme: usize,
    engine: usize,
    level: f32,
    pan: f32,
    pos: f32,
    unison: f32,
    detune: f32,
    width: f32,
    octave: f32,
    semi: f32,
    fine: f32,
    route: usize,
    keytrack: bool,
    attack: f32,
    decay: f32,
    sustain: f32,
    release: f32,
    /// Knob rects from the last frame, so the headless script can aim at them.
    knob_rects: Vec<(&'static str, Rect)>,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            theme: 0,
            engine: 0,
            level: 0.8,
            pan: 0.0,
            pos: 0.25,
            unison: 1.0,
            detune: 0.2,
            width: 0.5,
            octave: 0.0,
            semi: 0.0,
            fine: 0.0,
            route: 0,
            keytrack: true,
            attack: 0.01,
            decay: 0.3,
            sustain: 0.7,
            release: 0.4,
            knob_rects: Vec::new(),
        }
    }
}

impl Editor {
    fn state(&self) -> String {
        format!(
            "theme={} engine={} level={:.3} pan={:+.2} pos={:.2} unison={} detune={:.2} width={:.2} \
             oct={:+} semi={:+} fine={:+.0} route={} keytrack={} A={:.2} D={:.2} S={:.2} R={:.2}",
            ["Dark", "Vellum"][self.theme],
            ENGINES[self.engine],
            self.level,
            self.pan,
            self.pos,
            self.unison,
            self.detune,
            self.width,
            self.octave,
            self.semi,
            self.fine,
            ROUTES[self.route],
            self.keytrack,
            self.attack,
            self.decay,
            self.sustain,
            self.release
        )
    }
}

/// A rotary knob: vertical drag (150 pt = full range), double-click resets. rust-glass has none.
struct Knob<'a> {
    label: &'static str,
    value: &'a mut f32,
    min: f32,
    max: f32,
    default: f32,
    /// Where the value arc starts (WWDC25 323: slider `neutralValue`); 0 for bipolar knobs.
    neutral: f32,
    step: f32,
    unit: &'static str,
    pal: &'a Palette,
}

impl Widget for Knob<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let mut r = ui.allocate_response(vec2(64.0, 88.0), Sense::Drag);
        let span = self.max - self.min;
        if r.held && r.delta.y != 0.0 {
            let mut v = (*self.value - r.delta.y / 150.0 * span).clamp(self.min, self.max);
            if self.step > 0.0 {
                v = (v / self.step).round() * self.step;
            }
            r.changed = v != *self.value;
            *self.value = v;
        }
        if r.double_clicked {
            *self.value = self.default;
            r.changed = true;
        }
        let t = (*self.value - self.min) / span;
        let c = vec2(r.rect.center().x, r.rect.min.y + 30.0);
        let (start, sweep) = (0.75 * PI, 1.5 * PI);
        // The cap lifts into a clear lens while held, like rust-glass's slider thumb.
        let lift = ui.ctx.animate_bool(r.id.with("lift"), r.held, Tuning::PRESS);
        let pal = self.pal;
        let tn = (self.neutral - self.min) / span;
        {
            let mut p = ui.painter();
            p.arc(c, 25.0, 3.0, start, sweep, pal.track, pal.track);
            let (a0, a1) = (tn.min(t), tn.max(t));
            if a1 - a0 > 0.001 {
                p.arc(c, 25.0, 3.0, start + sweep * a0, sweep * (a1 - a0), pal.ink, pal.ink);
            }
            // Tick marks for stepped knobs with few positions (WWDC25 323: slider ticks).
            let steps = if self.step > 0.0 { (span / self.step).round() as i32 } else { 0 };
            if (1..=12).contains(&steps) {
                for i in 0..=steps {
                    let a = start + sweep * i as f32 / steps as f32;
                    let d = vec2(a.cos(), a.sin());
                    p.line(c + d * 30.0, c + d * 32.0, 1.5, pal.ink_3);
                }
            }
        }
        // At rest the cap is a solid fill: glass never sits on the glass panel (glass can't
        // sample glass). While held it turns into a clear lens, as system controls do.
        let cap = Rect::from_center_size(c, Vec2::splat(34.0 + 10.0 * lift));
        if lift > 0.01 {
            ui.glass(r.id.with("cap"), cap, Corner::Capsule, ui.ctx.theme.lens, true);
        } else {
            let mut p = ui.painter();
            p.shadow(cap.translate(vec2(0.0, 1.5)), Corner::Capsule, 4.0, Color::black(0.35));
            p.fill(cap, Corner::Capsule, pal.cap);
        }
        let a = start + sweep * t;
        let dir = vec2(a.cos(), a.sin());
        let label = ui.layout_text(self.label, &TextStyle::new(11.0).weight(Weight::Semibold));
        let shown = if self.step >= 1.0 {
            format!("{:+}{}", *self.value as i32, self.unit)
        } else {
            format!("{:.2}{}", *self.value, self.unit)
        };
        let value = ui.layout_text(&shown, &TextStyle::new(11.0));
        let mut p = ui.painter();
        p.line(c + dir * 5.0, c + dir * 14.0, 2.5, pal.ink);
        let lr = rect(r.rect.min.x, r.rect.min.y + 60.0, 64.0, 14.0);
        p.text_centered(lr, &label, pal.ink_3, 1.0);
        p.text_centered(lr.translate(vec2(0.0, 14.0)), &value, pal.ink, 1.0);
        r
    }
}

impl App for Editor {
    fn update(&mut self, ctx: &mut Context, _: &FrameInfo) {
        let pal = palette(self.theme);
        ctx.theme.dark = pal.dark;
        ctx.theme.accent = pal.ink;
        let s = ctx.screen;

        // Ground + drifting blobs: the glass needs something to bend (same idea as .sg-blob).
        {
            let mut bg = ctx.background();
            bg.fill(s.expand(64.0), 0.0, pal.ground);
            let blob = |cx: f32, cy: f32, d: f32| Rect::from_center_size(vec2(cx, cy), Vec2::splat(d));
            bg.fill(blob(s.width() * 0.22, s.height() * 0.62, 420.0), Corner::Capsule, pal.blob_a);
            bg.fill(blob(s.width() * 0.78, s.height() * 0.30, 340.0), Corner::Capsule, pal.blob_b);
        }

        // Header bar.
        let theme = &mut self.theme;
        let header = rect(16.0, 16.0, s.width() - 32.0, 56.0);
        let switch = rect(header.max.x - 12.0 - 180.0, header.min.y + 10.0, 180.0, 36.0);
        Panel::new("header", header)
            .corner(Corner::Capsule)
            .padding(10.0)
            .show(ctx, |ui| {
                ui.space(8.0);
                ui.horizontal(|ui| {
                    ui.space(10.0);
                    ui.strong("schachtel");
                    ui.secondary("02 FM Glass Bell");
                });
                ui.in_rect("theme", switch, |ui| ui.add(Segmented::new(theme, &["Dark", "Vellum"])));
            });

        // Osc 1 panel.
        let osc = rect(16.0, 88.0, 600.0, s.height() - 104.0);
        let mut rects = Vec::new();
        Panel::new("osc1", osc).padding(20.0).show(ctx, |ui| {
            ui.subheading("Osc 1");
            ui.add(Segmented::new(&mut self.engine, &ENGINES).fit());
            ui.space(6.0);
            let knobs: [(&'static str, &mut f32, f32, f32, f32, f32, f32); 6] = [
                ("Level", &mut self.level, 0.0, 1.0, 0.8, 0.0, 0.0),
                ("Pan", &mut self.pan, -1.0, 1.0, 0.0, 0.0, 0.0),
                ("Pos", &mut self.pos, 0.0, 1.0, 0.0, 0.0, 0.0),
                ("Unison", &mut self.unison, 1.0, 16.0, 1.0, 1.0, 1.0),
                ("Detune", &mut self.detune, 0.0, 1.0, 0.2, 0.0, 0.0),
                ("Width", &mut self.width, 0.0, 1.0, 0.5, 0.0, 0.0),
            ];
            ui.horizontal(|ui| {
                for (label, value, min, max, default, step, neutral) in knobs {
                    let k = Knob { label, value, min, max, default, neutral, step, unit: "", pal: &pal };
                    let r = ui.add(k);
                    rects.push((label, r.rect));
                }
            });
            let pitch: [(&'static str, &mut f32, f32, f32, f32, &'static str); 3] = [
                ("Oct", &mut self.octave, -3.0, 3.0, 1.0, ""),
                ("Semi", &mut self.semi, -24.0, 24.0, 1.0, ""),
                ("Fine", &mut self.fine, -100.0, 100.0, 1.0, " ct"),
            ];
            ui.horizontal(|ui| {
                for (label, value, min, max, step, unit) in pitch {
                    let k =
                        Knob { label, value, min, max, default: 0.0, neutral: 0.0, step, unit, pal: &pal };
                    let r = ui.add(k);
                    rects.push((label, r.rect));
                }
                ui.space(16.0);
                ui.vertical(200.0, |ui| {
                    ui.caption("Filter route");
                    ComboBox::new(&mut self.route, &ROUTES).width(160.0).show(ui);
                    ui.add(Toggle::new(&mut self.keytrack).label("Keytrack").tint(pal.ink_3));
                });
            });
        });

        // Amp envelope + live state readout.
        let env = rect(osc.max.x + 16.0, 88.0, s.width() - osc.max.x - 32.0, s.height() - 104.0);
        let state = self.state();
        Panel::new("env", env).padding(20.0).show(ctx, |ui| {
            ui.subheading("Amp Env");
            for (label, v, max) in [
                ("Attack", &mut self.attack, 5.0),
                ("Decay", &mut self.decay, 5.0),
                ("Sustain", &mut self.sustain, 1.0),
                ("Release", &mut self.release, 10.0),
            ] {
                ui.caption(label);
                ui.add(Slider::new(v, 0.0..=max).width(ui.available_width()));
            }
            ui.space(8.0);
            for line in state.split(' ').take(5) {
                ui.caption(line);
            }
        });
        self.knob_rects = rects;
    }
}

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
    let options = Options { title: "PROTOTYPE schachtel on rust-glass".into(), size: (920.0, 560.0), ..Options::default() };
    run(options, Editor::default())
}

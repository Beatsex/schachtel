//! The editor page (ui/editor, built from the schachtel design system) as one HTML string, and the
//! parameter metadata the page is built from. Kept outside `editor.rs` so it compiles and is
//! tested on every OS, including Linux where the webview editor isn't built.

use schachtel_core::{ParamKind, PARAMS};
use serde_json::{json, Value};

/// The whole editor as one document: fonts, tokens, design-system controls, layout and logic.
pub const PAGE: &str = concat!(
    "<!doctype html><html lang=\"en\" data-theme=\"slate\"><head><meta charset=\"utf-8\"><title>schachtel</title><style>",
    include_str!("../../../ui/editor/fonts.css"),
    include_str!("../../../ui/editor/tokens.css"),
    include_str!("../../../ui/editor/bundle.css"),
    include_str!("../../../ui/editor/editor.css"),
    "</style></head><body>",
    include_str!("../../../ui/editor/body.html"),
    "<script>",
    include_str!("../../../ui/editor/bundle.js"),
    "</script><script>",
    include_str!("../../../ui/editor/editor.js"),
    "</script></body></html>"
);

/// Stepped parameters with at most this many steps send their value labels (segmented controls,
/// and readouts in the browser mock).
const MAX_LABELS: u32 = 64;

/// Number of steps of registry entry `i` (`None` = continuous).
fn steps(i: usize) -> Option<u32> {
    match PARAMS[i].kind {
        ParamKind::Float { .. } => None,
        ParamKind::Int { min, max, .. } => Some((max - min).max(1) as u32),
        ParamKind::Bool { .. } => Some(1),
        ParamKind::Enum { options, .. } => Some((options.len().max(2) - 1) as u32),
    }
}

/// Metadata of registry entry `i` with its current normalized value `v` and display `text`.
pub fn param_meta(i: usize, v: f32, text: &str) -> Value {
    let spec = &PARAMS[i];
    let steps = steps(i);
    let labels: Option<Vec<String>> = steps
        .filter(|&n| n <= MAX_LABELS)
        .map(|n| (0..=n).map(|k| spec.format(spec.from_normalized(k as f32 / n as f32))).collect());
    json!({
        "id": spec.id,
        "name": spec.name,
        "short": spec.short,
        "info": spec.info,
        "v": v,
        "def": spec.to_normalized(spec.default_value()),
        "steps": steps,
        "text": text,
        "labels": labels,
    })
}

/// Registry index of parameter `id`.
pub fn index_of(id: &str) -> Option<usize> {
    PARAMS.iter().position(|p| p.id == id)
}

/// Normalized value of every registry parameter in `patch`, in registry order.
pub fn patch_normalized(patch: &schachtel_core::Patch) -> Vec<f32> {
    PARAMS.iter().zip(patch.values()).map(|(spec, v)| spec.to_normalized(v)).collect()
}

/// `{t:"preset"}` for the page: the preset list (Init, factory, user folder `dir`), the loaded
/// preset and its normalized values (the page marks the name with `*` while any parameter differs
/// from them). `None`: no such preset.
pub fn preset_msg(key: &str, dir: Option<&std::path::Path>) -> Option<Value> {
    let (name, patch) = crate::presets::load(key, dir)?;
    let list = preset_list(dir);
    let values: serde_json::Map<String, Value> =
        PARAMS.iter().zip(patch_normalized(&patch)).map(|(s, v)| (s.id.to_string(), json!(v))).collect();
    let key = crate::presets::canonical_key(key);
    Some(
        json!({"t": "preset", "key": key, "name": name, "list": list, "comment": patch.meta.comment, "values": values}),
    )
}

/// The preset list entries the editor shows (menu and Browse page).
fn preset_list(dir: Option<&std::path::Path>) -> Vec<Value> {
    let favs = crate::presets::favorites(dir);
    crate::presets::list(dir)
        .into_iter()
        .map(|e| {
            let fav = favs.contains(&e.key);
            json!({"key": e.key, "name": e.name, "group": e.group, "author": e.author, "category": e.category,
                   "comment": e.comment, "tags": e.tags, "fav": fav})
        })
        .collect()
}

/// `{t:"presets", list}` after a rename or delete; `current` = the loaded preset's key and name
/// when the rename touched it.
pub fn presets_msg(dir: Option<&std::path::Path>, current: Option<(&str, &str)>) -> Value {
    let mut m = json!({"t": "presets", "list": preset_list(dir)});
    if let Some((key, name)) = current {
        m["key"] = json!(key);
        m["name"] = json!(name);
    }
    m
}

/// Handle `{t:"preset-rename", key, name}` / `{t:"preset-delete", key}` from the editor: change
/// the user folder `dir`, keep `current` (the loaded preset's key) pointing at a renamed preset,
/// and return the replies (`preset-op` result, then the new list).
pub fn preset_op(msg: &Value, dir: Option<&std::path::Path>, current: &mut String) -> Vec<Value> {
    use crate::presets::{self, SaveError};
    let op = msg["t"].as_str().unwrap_or("");
    let key = msg["key"].as_str().unwrap_or("");
    let result = match (dir, op) {
        (None, _) => Err(SaveError::NoFolder),
        (Some(d), "preset-rename") => presets::rename(d, key, msg["name"].as_str().unwrap_or("")).map(Some),
        (Some(d), "preset-delete") => presets::delete(d, key).map(|()| None),
        _ => Err(SaveError::BadName),
    };
    match result {
        Ok(new_key) => {
            let mut renamed = None;
            if let Some(nk) = &new_key {
                if *current == key {
                    *current = nk.clone();
                    renamed = presets::load(nk, dir).map(|(name, _)| (nk.clone(), name));
                }
            }
            vec![
                json!({"t": "preset-op", "ok": true, "op": op, "key": new_key}),
                presets_msg(dir, renamed.as_ref().map(|(k, n)| (k.as_str(), n.as_str()))),
            ]
        }
        Err(e) => {
            let (code, text) = e.code_text();
            vec![json!({"t": "preset-op", "ok": false, "op": op, "error": code, "text": text})]
        }
    }
}

/// `{t:"levels", db:[osc1, osc2, osc3, sub, noise, flt1, flt2, bus1, bus2, out]}`: peak dBFS per Mix-page
/// channel since the last call (−70 = silent), sent at ≤ 30 Hz while the Mix page is shown.
pub fn levels_msg(viz: &crate::viz::VizTap) -> Value {
    let db: Vec<f32> = viz
        .take_levels()
        .iter()
        .map(|&p| if p > 3.2e-4 { ((20.0 * p.log10()).min(24.0) * 10.0).round() / 10.0 } else { -70.0 })
        .collect();
    json!({"t": "levels", "db": db})
}

/// Normalized value for text typed into the editor (`"-6 dB"`, `"250 ms"`, `"R20"` …).
pub fn parse_text(i: usize, text: &str) -> Option<f32> {
    let spec = &PARAMS[i];
    spec.parse(text).map(|plain| spec.to_normalized(plain))
}

/// `{t:"grains", slots:[{active, cap, pts:[[pos, pan, amp], ...]}, ...]}` for the editor's live
/// grain clouds (called at ≤ 30 Hz from `editor.rs`, tested on every OS here).
pub fn grains_msg(viz: &crate::viz::VizTap) -> Value {
    let mut raw = [0u32; crate::viz::CLOUD_POINTS];
    let slots: Vec<Value> = (0..3)
        .map(|slot| {
            let (active, cap, n) = viz.read_grains(slot, &mut raw);
            let pts: Vec<[f32; 3]> = raw[..n]
                .iter()
                .map(|&packed| {
                    let (p, pn, a) = schachtel_core::unpack_grain_point(packed);
                    [(p * 1000.0).round() / 1000.0, (pn * 1000.0).round() / 1000.0, (a * 1000.0).round() / 1000.0]
                })
                .collect();
            json!({"active": active, "cap": cap, "pts": pts})
        })
        .collect();
    json!({"t": "grains", "slots": slots})
}

/// `{t:"spectrum", slots:[{active, bands:[0..255, ...]}, ...]}` for the editor's live 64-band
/// spectral displays (called at ≤ 30 Hz from `editor.rs`, tested on every OS here).
pub fn spectrum_msg(viz: &crate::viz::VizTap) -> Value {
    let mut bands = [0u8; schachtel_core::SPECTRUM_BANDS];
    let slots: Vec<Value> = (0..3)
        .map(|slot| {
            let active = viz.read_spectrum(slot, &mut bands);
            if active {
                json!({"active": true, "bands": bands.as_slice()})
            } else {
                json!({"active": false, "bands": []})
            }
        })
        .collect();
    json!({"t": "spectrum", "slots": slots})
}

/// Metadata describing all modulation sources, targets, and remap curves for the editor Matrix UI.
pub fn mod_meta_json() -> Value {
    use schachtel_core::{ModCurve, ModSource, ModTarget};
    let sources: Vec<Value> = ModSource::ALL.iter().map(|s| json!({"i": *s as usize, "label": s.label()})).collect();
    let targets: Vec<Value> = ModTarget::ALL
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let p = t.param().map(|p| p.spec().id);
            json!({"i": i, "label": t.label(), "grp": t.color_group(), "param": p, "p": p})
        })
        .collect();
    let curves: Vec<Value> =
        ModCurve::ALL.iter().enumerate().map(|(i, c)| json!({"i": i, "label": c.label()})).collect();
    json!({"sources": sources, "targets": targets, "curves": curves})
}

/// `{t:"routes", list:[...], meta:{sources, targets, curves}}` for the editor's Modulation Matrix.
pub fn routes_msg(routes: &[schachtel_core::ModRoute]) -> Value {
    let list: Vec<Value> = routes
        .iter()
        .map(|r| {
            json!({
                "src": r.src as usize,
                "dst": r.dst as usize,
                "amt": (r.amount * 1000.0).round() / 1000.0,
                "aux": r.aux as usize,
                "curve": r.curve as usize,
                "bipolar": r.bipolar,
                "muted": r.muted,
                "aux_inv": r.aux_invert,
                "out": (r.output * 1000.0).round() / 1000.0,
                "pts": r.points.points().iter().map(|p| p.map(|v| (v * 10_000.0).round() / 10_000.0)).collect::<Vec<_>>(),
                "point": r.point,
                "rise": (r.rise_ms * 100.0).round() / 100.0,
                "fall": (r.fall_ms * 100.0).round() / 100.0,
                "aux_curve": r.aux_curve as usize,
                "aux_pts": r.aux_points.points().iter().map(|p| p.map(|v| (v * 10_000.0).round() / 10_000.0)).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({"t": "routes", "list": list, "meta": mod_meta_json()})
}

/// Apply one `{t:"route", op:"add"|"set"|"del", ...}` message from the editor to `routes`.
pub fn apply_route_msg(routes: &mut Vec<schachtel_core::ModRoute>, m: &Value) {
    use schachtel_core::{ModCurve, ModRoute, ModSource, ModTarget, RouteCurvePoints, MAX_MOD_ROUTES};
    match m.get("op").and_then(Value::as_str).unwrap_or("") {
        "add" => {
            if routes.len() < MAX_MOD_ROUTES {
                let src = m
                    .get("src")
                    .and_then(Value::as_u64)
                    .map(|i| ModSource::from_index(i as usize))
                    .unwrap_or(ModSource::Lfo1);
                let dst = m
                    .get("dst")
                    .and_then(Value::as_u64)
                    .map(|i| ModTarget::from_index(i as usize))
                    .unwrap_or(ModTarget::Flt1Cutoff);
                let amt = m.get("amt").and_then(Value::as_f64).map(|x| (x as f32).clamp(-1.0, 1.0)).unwrap_or(0.5);
                routes.push(ModRoute::new(src, dst, amt));
            }
        }
        "set" => {
            if let Some(idx) = m.get("index").and_then(Value::as_u64).map(|i| i as usize) {
                if let Some(r) = routes.get_mut(idx) {
                    if let Some(i) = m.get("src").and_then(Value::as_u64) {
                        r.src = ModSource::from_index(i as usize);
                    }
                    if let Some(i) = m.get("dst").and_then(Value::as_u64) {
                        r.dst = ModTarget::from_index(i as usize);
                    }
                    if let Some(a) = m.get("amt").and_then(Value::as_f64) {
                        r.amount = (a as f32).clamp(-1.0, 1.0);
                    }
                    if let Some(i) = m.get("aux").and_then(Value::as_u64) {
                        r.aux = ModSource::from_index(i as usize);
                    }
                    if let Some(i) = m.get("curve").and_then(Value::as_u64) {
                        r.curve = ModCurve::from_index(i as usize);
                    }
                    if let Some(b) = m.get("bipolar").and_then(Value::as_bool) {
                        r.bipolar = b;
                    }
                    if let Some(b) = m.get("muted").and_then(Value::as_bool) {
                        r.muted = b;
                    }
                    if let Some(b) = m.get("aux_inv").and_then(Value::as_bool) {
                        r.aux_invert = b;
                    }
                    if let Some(o) = m.get("out").and_then(Value::as_f64) {
                        r.output = (o as f32).clamp(0.0, 1.0);
                    }
                    if let Some(list) = m.get("pts").and_then(Value::as_array) {
                        // `[x, y, tension]`; points without a numeric x and y are skipped.
                        let num = |p: &Value, k: usize| p.get(k).and_then(Value::as_f64).map(|v| v as f32);
                        r.points = RouteCurvePoints::from_points(
                            list.iter().filter_map(|p| Some((num(p, 0)?, num(p, 1)?, num(p, 2).unwrap_or(0.0)))),
                        );
                    }
                    if let Some(v) = m.get("point").and_then(Value::as_u64) {
                        r.point = v.min(schachtel_core::MAX_LFO_POINTS as u64 - 1) as u8;
                    }
                    if let Some(v) = m.get("rise").and_then(Value::as_f64) {
                        r.rise_ms = if v.is_finite() { (v as f32).clamp(0.0, 2000.0) } else { 0.0 };
                    }
                    if let Some(v) = m.get("fall").and_then(Value::as_f64) {
                        r.fall_ms = if v.is_finite() { (v as f32).clamp(0.0, 2000.0) } else { 0.0 };
                    }
                    if let Some(i) = m.get("aux_curve").and_then(Value::as_u64) {
                        r.aux_curve = ModCurve::from_index(i as usize);
                    }
                    if let Some(list) = m.get("aux_pts").and_then(Value::as_array) {
                        let num = |p: &Value, k: usize| p.get(k).and_then(Value::as_f64).map(|v| v as f32);
                        r.aux_points = RouteCurvePoints::from_points(
                            list.iter().filter_map(|p| Some((num(p, 0)?, num(p, 1)?, num(p, 2).unwrap_or(0.0)))),
                        );
                    }
                }
            }
        }
        "del" => {
            if let Some(idx) = m.get("index").and_then(Value::as_u64).map(|i| i as usize) {
                if idx < routes.len() {
                    routes.remove(idx);
                }
            }
        }
        _ => {}
    }
}

/// Maximum number of breakpoints per custom MSEG LFO curve.
pub const MAX_MSEG_POINTS: usize = 32;

/// `{t:"lfo-curves", curves:[[{x, y, curve}, ...] x 10]}` for the editor's MSEG display.
pub fn lfo_curves_msg(curves: &[Vec<schachtel_core::LfoPointSpec>; 10]) -> Value {
    let r = |v: f32| (v * 10_000.0).round() / 10_000.0;
    let list: Vec<Value> = curves
        .iter()
        .map(|c| Value::Array(c.iter().map(|p| json!({"x": r(p.x), "y": r(p.y), "curve": r(p.curve)})).collect()))
        .collect();
    json!({"t": "lfo-curves", "curves": list})
}

/// `{t:"clips", used:[11 bools]}`: which of clips 2..=12 hold something, for the Clips card.
pub fn clips_msg(b: &schachtel_core::PatchBlobs) -> Value {
    let used: Vec<bool> = (2..=schachtel_core::NUM_CLIPS).map(|s| b.clip_used(s)).collect();
    let notes: Vec<bool> = (1..=schachtel_core::NUM_CLIPS).map(|s| b.note_clip(s).is_some()).collect();
    json!({"t": "clips", "used": used, "notes": notes})
}

/// `{t:"note-clips", clips:[{len, notes:[[start, len, key, vel, strum], ...], chord, strums:[[start, len, dir], ...]} x 12]}`:
/// the note clip of every slot (an empty `notes` = the slot plays its steps).
pub fn note_clips_msg(b: &schachtel_core::PatchBlobs) -> Value {
    let r = |v: f32| (v * 1000.0).round() / 1000.0;
    let clips: Vec<Value> = (1..=schachtel_core::NUM_CLIPS)
        .map(|slot| match b.note_clip(slot) {
            Some(c) => {
                let notes: Vec<Value> =
                    c.notes.iter().map(|n| json!([r(n.start), r(n.len), n.key, n.vel, n.strum])).collect();
                let strums: Vec<Value> = c.strums.iter().map(|a| json!([r(a.start), r(a.len), a.dir])).collect();
                json!({"len": r(c.len), "notes": notes, "chord": c.chord, "strums": strums})
            }
            None => json!({"len": 4.0, "notes": [], "chord": false, "strums": []}),
        })
        .collect();
    json!({"t": "note-clips", "clips": clips})
}

/// Apply `{t:"note-clip", slot:1..=12, len, notes:[[start, len, key, vel], ...]}`: clamps every
/// value (length 0.25..=64 beats, at most 128 notes, key 0..=63) and removes the note clip when
/// `notes` is empty. Returns `false` (nothing changes) for a malformed message.
pub fn apply_note_clip_msg(b: &mut schachtel_core::PatchBlobs, m: &Value) -> bool {
    use schachtel_core::{NoteClipSpec, NoteSpec, MAX_CLIP_NOTES};
    let Some(slot) = m.get("slot").and_then(Value::as_u64).map(|s| s as usize).filter(|s| (1..=12).contains(s)) else {
        return false;
    };
    let Some(arr) = m.get("notes").and_then(Value::as_array) else { return false };
    let len = match m.get("len") {
        None => 4.0,
        Some(l) => match l.as_f64().filter(|l| l.is_finite()) {
            Some(l) => l as f32,
            None => return false,
        },
    };
    let len = len.clamp(0.25, 64.0);
    let mut notes = Vec::new();
    for n in arr.iter().take(MAX_CLIP_NOTES) {
        let Some(f) = n.as_array() else { return false };
        let num = |i: usize| f.get(i).and_then(Value::as_f64).filter(|v| v.is_finite());
        let (Some(start), Some(l), Some(key)) = (num(0), num(1), num(2)) else { return false };
        notes.push(NoteSpec {
            start: (start as f32).clamp(0.0, len),
            len: (l as f32).clamp(0.0625, 64.0),
            key: (key as i64).clamp(0, 63) as i8,
            vel: num(3).map_or(100.0, |v| v).clamp(1.0, 127.0) as u8,
            strum: 0,
        });
    }
    // `chord` and `strums` are optional: left out, the clip keeps its own.
    let (old_chord, old_strums) = b.note_clip(slot).map_or((false, Vec::new()), |c| (c.chord, c.strums.clone()));
    let chord = match m.get("chord") {
        None => old_chord,
        Some(v) => match v.as_bool() {
            Some(v) => v,
            None => return false,
        },
    };
    let strums = match m.get("strums") {
        None => old_strums,
        Some(v) => {
            let Some(arr) = v.as_array() else { return false };
            let mut out = Vec::new();
            for a in arr.iter().take(schachtel_core::MAX_STRUM_AREAS) {
                let Some(f) = a.as_array() else { return false };
                let num = |i: usize| f.get(i).and_then(Value::as_f64).filter(|v| v.is_finite());
                let (Some(start), Some(l), Some(dir)) = (num(0), num(1), num(2)) else { return false };
                if !(1.0..=2.0).contains(&dir) {
                    continue;
                }
                out.push(schachtel_core::StrumAreaSpec {
                    start: (start as f32).clamp(0.0, len),
                    len: (l as f32).clamp(0.0625, 64.0),
                    dir: dir as u8,
                });
            }
            out
        }
    };
    b.set_note_clip(slot, if notes.is_empty() { None } else { Some(NoteClipSpec { len, notes, chord, strums }) })
}

/// Apply `{t:"clip", op:"copy", from:1..=12, to:2..=12}` or `{t:"clip", op:"clear", to:1..=12}`.
/// Clip 1 is read from the live parameters in `values` (indexed by `Pid`) and the stored
/// sequencer steps; it cannot be a copy target. A copy brings the note clip along. Returns `false` (nothing changes) for anything else.
pub fn apply_clip_msg(b: &mut schachtel_core::PatchBlobs, values: &[f32], m: &Value) -> bool {
    use schachtel_core::ClipSpec;
    let slot = |k: &str| m.get(k).and_then(Value::as_u64).map(|s| s as usize).filter(|s| (1..=12).contains(s));
    let Some(to) = slot("to") else { return false };
    match m.get("op").and_then(Value::as_str) {
        // Clip 1 keeps its live parameters; clearing it only removes its note clip.
        Some("clear") => {
            let ok = to == 1 || b.set_clip(to, ClipSpec::default());
            ok && b.set_note_clip(to, None)
        }
        Some("copy") if to >= 2 => {
            let Some(from) = slot("from").filter(|f| *f != to) else { return false };
            let src = if from == 1 { ClipSpec::from_live(values, &b.seq_steps) } else { b.clip(from) };
            let notes = b.note_clip(from).cloned();
            b.set_clip(to, src) && b.set_note_clip(to, notes)
        }
        _ => false,
    }
}

/// `{t:"fx-order", rack, order:[10 module ids]}` for the editor, top slot first; rack 0 is the
/// main rack, 1 and 2 the FX buses. An empty stored order means the core's default.
pub fn fx_order_msg(rack: usize, order: &[String]) -> Value {
    use schachtel_core::{DEFAULT_FX_ORDER, FX_SLOTS};
    let list: Vec<&str> = if order.len() == FX_SLOTS {
        order.iter().map(String::as_str).collect()
    } else {
        DEFAULT_FX_ORDER.iter().map(|m| m.id()).collect()
    };
    json!({"t": "fx-order", "rack": rack, "order": list})
}

/// One `fx-order` message per rack: main, bus 1, bus 2.
pub fn fx_order_msgs(b: &schachtel_core::PatchBlobs) -> [Value; 3] {
    [fx_order_msg(0, &b.fx_order), fx_order_msg(1, &b.bus_fx_order[0]), fx_order_msg(2, &b.bus_fx_order[1])]
}

/// The stored order of `rack` (0 main, 1–2 buses).
fn rack_order(b: &mut schachtel_core::PatchBlobs, rack: usize) -> Option<&mut Vec<String>> {
    match rack {
        0 => Some(&mut b.fx_order),
        1 | 2 => Some(&mut b.bus_fx_order[rack - 1]),
        _ => None,
    }
}

/// Apply one `{t:"fx-order", rack, order:[...]}` message (no `rack` = main): exactly 10 distinct
/// known module ids, else `None` and nothing changes. Returns the rack it changed. The default
/// order is stored empty, so files using it stay as before.
pub fn apply_fx_order_msg(b: &mut schachtel_core::PatchBlobs, m: &Value) -> Option<usize> {
    use schachtel_core::{FxModuleId, DEFAULT_FX_ORDER, FX_SLOTS};
    let rack = m.get("rack").map_or(Some(0), |r| r.as_u64().map(|r| r as usize))?;
    let arr = m.get("order").and_then(Value::as_array).filter(|a| a.len() == FX_SLOTS)?;
    let mut ids: Vec<FxModuleId> = Vec::with_capacity(FX_SLOTS);
    for v in arr {
        match v.as_str().and_then(FxModuleId::from_id) {
            Some(id) if !ids.contains(&id) => ids.push(id),
            _ => return None,
        }
    }
    let order = rack_order(b, rack)?;
    *order =
        if ids[..] == DEFAULT_FX_ORDER[..] { Vec::new() } else { ids.iter().map(|m| m.id().to_string()).collect() };
    Some(rack)
}

/// Apply one `{t:"lfo-curve", slot, points:[{x, y, curve}, ...]}` message: clamps every value,
/// sorts by `x`, pins the end points to `x = 0` / `x = 1` and keeps `2..=32` points.
/// Returns `false` (and changes nothing) for a malformed message.
pub fn apply_lfo_curve_msg(curves: &mut [Vec<schachtel_core::LfoPointSpec>; 10], m: &Value) -> bool {
    use schachtel_core::LfoPointSpec;
    let Some(slot) = m.get("slot").and_then(Value::as_u64).map(|s| s as usize).filter(|s| *s < 10) else {
        return false;
    };
    let Some(arr) = m.get("points").and_then(Value::as_array) else { return false };
    let f = |p: &Value, k: &str| p.get(k).and_then(Value::as_f64).map(|v| v as f32).filter(|v| v.is_finite());
    let mut pts: Vec<LfoPointSpec> = arr
        .iter()
        .take(MAX_MSEG_POINTS)
        .filter_map(|p| {
            Some(LfoPointSpec {
                x: f(p, "x")?.clamp(0.0, 1.0),
                y: f(p, "y")?.clamp(0.0, 1.0),
                curve: f(p, "curve").unwrap_or(0.0).clamp(-1.0, 1.0),
            })
        })
        .collect();
    if pts.len() < 2 {
        return false;
    }
    pts.sort_by(|a, b| a.x.total_cmp(&b.x));
    pts[0].x = 0.0;
    let last = pts.len() - 1;
    pts[last].x = 1.0;
    curves[slot] = pts;
    true
}

/// `{t:"lfo-paths", paths:[[[x, y], ...] x 10]}` for the editor's 2D Path LFO display.
pub fn lfo_paths_msg(paths: &[Vec<[f32; 2]>; 10]) -> Value {
    let r = |v: f32| (v * 10_000.0).round() / 10_000.0;
    let list: Vec<Value> =
        paths.iter().map(|pts| Value::Array(pts.iter().map(|p| json!([r(p[0]), r(p[1])])).collect())).collect();
    json!({"t": "lfo-paths", "paths": list})
}

/// Apply `{t:"lfo-path", slot, points:[[x, y], ...]}`: clamps to `[-1, 1]`, keeps `2..=64` points.
pub fn apply_lfo_path_msg(paths: &mut [Vec<[f32; 2]>; 10], m: &Value) -> bool {
    let Some(slot) = m.get("slot").and_then(Value::as_u64).map(|s| s as usize).filter(|s| *s < 10) else {
        return false;
    };
    let Some(arr) = m.get("points").and_then(Value::as_array) else { return false };
    let pts: Vec<[f32; 2]> = arr
        .iter()
        .take(64)
        .filter_map(|p| {
            let x = p.get(0).and_then(Value::as_f64).map(|v| v as f32).filter(|v| v.is_finite())?;
            let y = p.get(1).and_then(Value::as_f64).map(|v| v as f32).filter(|v| v.is_finite())?;
            Some([x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0)])
        })
        .collect();
    if pts.len() < 2 {
        return false;
    }
    paths[slot] = pts;
    true
}

/// `{t:"vel-note-curves", vel:[[x,y,c]...], note:[[x,y,c]...]}` for the editor's Velocity/Note curves.
pub fn vel_note_curves_msg(vel: &schachtel_core::RouteCurvePoints, note: &schachtel_core::RouteCurvePoints) -> Value {
    let ser = |pts: &schachtel_core::RouteCurvePoints| -> Vec<[f32; 3]> {
        pts.points().iter().map(|p| p.map(|v| (v * 10_000.0).round() / 10_000.0)).collect()
    };
    json!({"t": "vel-note-curves", "vel": ser(vel), "note": ser(note)})
}

/// Apply `{t:"vel-note-curve", which:"vel"|"note", points:[[x, y, c], ...]}` (empty resets to linear).
pub fn apply_vel_note_curve_msg(
    vel: &mut schachtel_core::RouteCurvePoints,
    note: &mut schachtel_core::RouteCurvePoints,
    m: &Value,
) -> bool {
    let target = match m.get("which").and_then(Value::as_str) {
        Some("vel") => vel,
        Some("note") => note,
        _ => return false,
    };
    let Some(list) = m.get("points").and_then(Value::as_array) else { return false };
    if list.is_empty() {
        *target = schachtel_core::RouteCurvePoints::default();
        return true;
    }
    let num = |p: &Value, k: usize| p.get(k).and_then(Value::as_f64).map(|v| v as f32).filter(|v| v.is_finite());
    *target = schachtel_core::RouteCurvePoints::from_points(
        list.iter().filter_map(|p| Some((num(p, 0)?, num(p, 1)?, num(p, 2).unwrap_or(0.0)))),
    );
    true
}

/// Every parameter at its default, as the browser mock loads it (`ui/editor/mock-params.js`).
#[cfg(test)]
fn mock_params_js() -> String {
    let mut list: Vec<Value> = (0..PARAMS.len())
        .map(|i| {
            let spec = &PARAMS[i];
            let d = spec.default_value();
            let mut meta = param_meta(i, spec.to_normalized(d), &spec.format(d));
            // What the mock needs to show a moved value in the plugin's unit.
            if let schachtel_core::params::ParamKind::Float { min, max, skew, .. } = spec.kind {
                use schachtel_core::params::Unit;
                if matches!(spec.unit, Unit::Seconds | Unit::Bipolar | Unit::LfoSmooth) {
                    meta["unit"] = json!(format!("{:?}", spec.unit));
                    meta["range"] = json!([min, max, skew]);
                }
            }
            meta
        })
        .collect();
    let mut presets: Vec<Value> = crate::presets::list(None).iter().filter_map(|e| preset_msg(&e.key, None)).collect();
    // `powf`/`exp` differ in the last bit between the platform maths libraries, so the committed
    // file only stays identical on Linux, macOS and Windows with the floats rounded.
    list.iter_mut().chain(presets.iter_mut()).for_each(round_floats);
    format!(
        "// Generated by `SCHACHTEL_BLESS=1 cargo test -p schachtel-plugin` from the parameter registry\n// and the factory presets. Do not edit.\nwindow.SCHACHTEL_MOCK_PARAMS = {};\nwindow.SCHACHTEL_MOCK_PRESETS = {};\nwindow.SCHACHTEL_MOCK_MOD_META = {};\n",
        serde_json::to_string_pretty(&list).unwrap(),
        serde_json::to_string(&presets).unwrap(),
        serde_json::to_string(&mod_meta_json()).unwrap()
    )
}

/// Rounds every non-integer number in `v` to 6 decimals (mock file only).
fn round_floats(v: &mut Value) {
    match v {
        Value::Number(n) if n.is_f64() => {
            let x = (n.as_f64().unwrap_or(0.0) * 1e6).round() / 1e6;
            *v = json!(x);
        }
        Value::Array(a) => a.iter_mut().for_each(round_floats),
        Value::Object(o) => o.values_mut().for_each(round_floats),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// Every `data-param` in the markup names a real parameter (a renamed ID would leave a dead
    /// control), and every user-facing parameter appears in the editor.
    #[test]
    fn markup_ids_match_the_registry() {
        let ids: HashSet<&str> = PARAMS.iter().map(|p| p.id).collect();
        let mut used = HashSet::new();
        for part in PAGE.split("data-param=\"").skip(1) {
            let id = &part[..part.find('"').unwrap()];
            assert!(ids.contains(id), "editor markup names unknown parameter {id}");
            used.insert(id);
        }
        // Second FX instances (#71) get their panels as clones of the first instance's panel
        // (editor.js), so `<rack>_<tag>2_<rest>` is covered by `<rack>_<tag>_<rest>`.
        let first_instance = |id: &str| {
            let (rack, rest) = id.split_once('_')?;
            let (tag2, rest) = rest.split_once('_')?;
            let tag = tag2.strip_suffix('2').filter(|t| schachtel_core::params::FX2_TAGS.contains(t))?;
            Some(format!("{rack}_{tag}_{rest}"))
        };
        let missing: Vec<_> =
            ids.difference(&used).filter(|id| first_instance(id).is_none_or(|f| !used.contains(f.as_str()))).collect();
        assert!(missing.is_empty(), "parameters without an editor control: {missing:?}");
    }

    /// The two FX bus racks in body.html are the main rack with `busN_` parameters, so a control
    /// added to the main rack can't be forgotten on a bus.
    #[test]
    fn bus_rack_markup_mirrors_the_main_rack() {
        let block = |r: usize| {
            let open = format!("<!-- fx-rack {r}");
            let a = PAGE.find(&open).unwrap_or_else(|| panic!("no fx-rack {r} block"));
            let a = a + PAGE[a..].find("-->\n").unwrap() + 4;
            let b = a + PAGE[a..].find(&format!("<!-- /fx-rack {r} -->")).unwrap();
            &PAGE[a..b]
        };
        let main = block(0);
        assert!(main.contains("data-param=\"fx_rev_on\""));
        for b in 1..=2 {
            let want = main
                .replace("data-param=\"fx_", &format!("data-param=\"bus{b}_"))
                .replace("data-on=\"fx_", &format!("data-on=\"bus{b}_"))
                .replace("aria-label=\"", &format!("aria-label=\"Bus {b} "))
                .replace("id=\"fx-", &format!("id=\"b{b}-fx-"))
                .replacen("data-rack=\"0\">", &format!("data-rack=\"{b}\" hidden>"), 1);
            assert_eq!(block(b), want, "bus {b} rack markup differs from the main rack");
        }
    }

    #[test]
    fn fx_order_messages_roundtrip_and_reject_garbage() {
        let mut b = schachtel_core::PatchBlobs::default();
        assert_eq!(fx_order_msg(0, &b.fx_order)["order"][9], "utility", "empty = default order");
        let swapped = json!({"order": ["hyper_dim", "multiband", "eq", "chorus", "flanger", "phaser", "delay", "reverb", "convolve", "distortion"]});
        assert_eq!(apply_fx_order_msg(&mut b, &swapped), Some(0), "no rack = main");
        assert_eq!(b.fx_order[0], "hyper_dim");
        assert_eq!(fx_order_msg(0, &b.fx_order)["order"], swapped["order"]);
        // Rejected, order unchanged: wrong length, unknown id, duplicate, unknown rack.
        assert_eq!(apply_fx_order_msg(&mut b, &json!({"order": ["eq"]})), None);
        let mut bad = swapped.clone();
        bad["order"][3] = json!("wah");
        assert_eq!(apply_fx_order_msg(&mut b, &bad), None);
        bad["order"][3] = json!("eq");
        assert_eq!(apply_fx_order_msg(&mut b, &bad), None);
        let mut far = swapped.clone();
        far["rack"] = json!(3);
        assert_eq!(apply_fx_order_msg(&mut b, &far), None);
        assert_eq!(b.fx_order[0], "hyper_dim");
        // A bus rack keeps its own order.
        let mut bus = swapped.clone();
        bus["rack"] = json!(2);
        assert_eq!(apply_fx_order_msg(&mut b, &bus), Some(2));
        assert_eq!(b.bus_fx_order[1][0], "hyper_dim");
        assert!(b.bus_fx_order[0].is_empty());
        let msgs = fx_order_msgs(&b);
        assert_eq!((msgs[1]["rack"].clone(), msgs[1]["order"][0].clone()), (json!(1), json!("distortion")));
        assert_eq!(msgs[2]["order"], swapped["order"]);
        // Back to the default stores nothing.
        let default = fx_order_msg(0, &[]);
        assert_eq!(apply_fx_order_msg(&mut b, &default), Some(0));
        assert!(b.fx_order.is_empty());
    }

    #[test]
    fn lfo_curve_messages_roundtrip_and_reject_garbage() {
        let mut curves: [Vec<schachtel_core::LfoPointSpec>; 10] = Default::default();
        let ok = apply_lfo_curve_msg(
            &mut curves,
            &json!({"slot": 5, "points": [{"x": 0.7, "y": 2.0, "curve": 0.5}, {"x": 0.1, "y": 0.2}, {"x": 0.4, "y": 0.9}]}),
        );
        assert!(ok);
        let c = &curves[5];
        assert_eq!(c.len(), 3);
        assert_eq!((c[0].x, c[0].y), (0.0, 0.2));
        assert_eq!((c[2].x, c[2].y, c[2].curve), (1.0, 1.0, 0.5));
        let m = lfo_curves_msg(&curves);
        assert_eq!(m["t"], "lfo-curves");
        assert_eq!(m["curves"][5].as_array().unwrap().len(), 3);
        assert!(!apply_lfo_curve_msg(&mut curves, &json!({"slot": 10, "points": []})));
        assert!(!apply_lfo_curve_msg(&mut curves, &json!({"slot": 1, "points": [{"x": 0.5, "y": 0.5}]})));
        assert!(curves[1].is_empty());
    }

    #[test]
    fn page_is_one_document_without_external_loads() {
        assert!(PAGE.starts_with("<!doctype html>"));
        assert!(!PAGE.contains("https://"), "the plugin page must not load anything from the network");
        assert!(!PAGE.contains("src=\"") && !PAGE.contains("<link"), "everything is inlined");
    }

    #[test]
    fn labels_and_text_parse() {
        let q = index_of("quality").unwrap();
        let m = param_meta(q, 0.5, "Normal");
        assert_eq!(m["labels"], json!(["Eco", "Normal", "High"]));
        let oct = index_of("osc1_oct").unwrap();
        assert_eq!(param_meta(oct, 0.5, "")["labels"][0], "-3 oct");
        let gain = index_of("gain").unwrap();
        let n = parse_text(gain, "-6 dB").unwrap();
        assert!((PARAMS[gain].from_normalized(n) - 0.501).abs() < 0.002);
        assert_eq!(parse_text(gain, "loud"), None);
        assert!(param_meta(index_of("mpe_bend_range").unwrap(), 0.5, "")["labels"].is_null());
    }

    #[test]
    fn preset_message_lists_init_and_factory() {
        let m = preset_msg("", None).unwrap();
        assert_eq!((m["name"].as_str(), m["key"].as_str()), (Some("Init"), Some("init")));
        assert_eq!(m["list"][0]["name"], "Init");
        assert_eq!(m["list"].as_array().unwrap().len(), 1 + crate::presets::factory().len());
        let bell = preset_msg("factory/02_fm_glass_bell.schachtel", None).unwrap();
        assert_eq!(bell["name"], "FM Glass Bell");
        assert!((bell["values"]["osc2_on"].as_f64().unwrap() - 1.0).abs() < 1e-6);
        assert_eq!(preset_msg("FM Glass Bell", None).unwrap()["key"], "factory/02_fm_glass_bell.schachtel");
        assert!(preset_msg("nope", None).is_none());
    }

    #[test]
    fn grains_message_formats_slots_and_points() {
        let tap = crate::viz::VizTap::default();
        tap.open();
        let p = schachtel_core::pack_grain_point(0.5, -0.25, 0.75);
        tap.write_grains(0, 7, 96, &[p]);
        let m = grains_msg(&tap);
        assert_eq!(m["t"], "grains");
        let slots = m["slots"].as_array().unwrap();
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0]["active"], 7);
        assert_eq!(slots[0]["cap"], 96);
        let pt = slots[0]["pts"][0].as_array().unwrap();
        assert!((pt[0].as_f64().unwrap() - 0.5).abs() < 0.01);
        assert!((pt[1].as_f64().unwrap() - (-0.25)).abs() < 0.01);
        assert!((pt[2].as_f64().unwrap() - 0.75).abs() < 0.01);
        assert_eq!(slots[1]["active"], 0);
        assert_eq!(slots[1]["pts"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn spectrum_message_formats_active_and_idle_slots() {
        let tap = crate::viz::VizTap::default();
        tap.open();
        let mut bands = [0u8; schachtel_core::SPECTRUM_BANDS];
        bands[10] = 200;
        tap.write_spectrum(1, true, &bands);
        let m = spectrum_msg(&tap);
        assert_eq!(m["t"], "spectrum");
        let slots = m["slots"].as_array().unwrap();
        assert_eq!(slots.len(), 3);
        assert_eq!(slots[0]["active"], false);
        assert_eq!(slots[1]["active"], true);
        assert_eq!(slots[1]["bands"][10], 200);
    }

    /// The browser mock's parameter list is generated from the registry; a stale copy fails here.
    #[test]
    fn mock_params_are_current() {
        let path = root().join("ui/editor/mock-params.js");
        let want = mock_params_js();
        if std::env::var_os("SCHACHTEL_BLESS").is_some() {
            std::fs::write(&path, &want).unwrap();
        }
        let have = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            have == want,
            "ui/editor/mock-params.js is stale: run SCHACHTEL_BLESS=1 cargo test -p schachtel-plugin"
        );
    }
}

#[cfg(test)]
mod levels_tests {
    use super::*;

    #[test]
    fn levels_message_in_dbfs() {
        let tap = crate::viz::VizTap::default();
        let mut p = [0.0; crate::viz::LEVELS];
        p[0] = 1.0;
        p[1] = 0.5;
        tap.write_levels(&p);
        let m = levels_msg(&tap);
        let db: Vec<f64> = m["db"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert_eq!(db.len(), crate::viz::LEVELS);
        assert_eq!((db[0], db[1], db[2]), (0.0, -6.0, -70.0));
    }
}

#[cfg(test)]
mod preset_op_tests {
    use super::*;

    /// Rename keeps the loaded preset's key in step; delete refuses factory presets.
    #[test]
    fn preset_rename_and_delete_messages() {
        let dir = std::env::temp_dir().join(format!("schachtel-preset-op-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let key = crate::presets::save(&dir, "Old", schachtel_core::Patch::default(), false).unwrap();
        let mut current = key.clone();
        let out = preset_op(&json!({"t": "preset-rename", "key": key, "name": "New"}), Some(&dir), &mut current);
        assert_eq!(out[0]["ok"], true);
        assert_eq!(current, "user/New.schachtel");
        assert_eq!(
            (out[1]["t"].as_str(), out[1]["key"].as_str(), out[1]["name"].as_str()),
            (Some("presets"), Some("user/New.schachtel"), Some("New"))
        );
        assert!(out[1]["list"].as_array().unwrap().iter().any(|e| e["name"] == "New"));
        let out =
            preset_op(&json!({"t": "preset-delete", "key": "factory/01_init.schachtel"}), Some(&dir), &mut current);
        assert_eq!((out.len(), out[0]["ok"].as_bool(), out[0]["error"].as_str()), (1, Some(false), Some("name")));
        let out = preset_op(&json!({"t": "preset-delete", "key": current.clone()}), Some(&dir), &mut current);
        assert_eq!(out[0]["ok"], true);
        assert!(out[1].get("key").is_none());
        assert!(!out[1]["list"].as_array().unwrap().iter().any(|e| e["group"] == "user"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod route_msg_tests {
    use super::*;
    use schachtel_core::{ModCurve, ModRoute, ModSource, ModTarget};

    #[test]
    fn aux_invert_output_and_drawn_points_travel_both_ways() {
        let mut routes = vec![ModRoute::new(ModSource::Lfo1, ModTarget::Osc1Pos, 0.5)];
        let set = json!({"t": "route", "op": "set", "index": 0, "aux_inv": true, "out": 1.7, "curve": 5,
            "pts": [[1.0, 0.2, 0.0], [0.0, 0.9, -0.5], ["bad"]]});
        apply_route_msg(&mut routes, &set);
        let r = routes[0];
        assert!(r.aux_invert && r.output == 1.0 && r.curve == ModCurve::Custom);
        // Sorted by x; the malformed point is skipped.
        assert_eq!(r.points.points(), [[0.0, 0.9, -0.5], [1.0, 0.2, 0.0]]);
        let msg = routes_msg(&routes);
        let e = &msg["list"][0];
        assert_eq!((e["aux_inv"].as_bool(), e["out"].as_f64()), (Some(true), Some(1.0)));
        assert_eq!(e["pts"].as_array().map(Vec::len), Some(2));
        assert_eq!(msg["meta"]["curves"][5]["label"], "DRAW");

        apply_route_msg(
            &mut routes,
            &json!({"t": "route", "op": "set", "index": 0, "rise": 35.0, "fall": 120.0, "aux_curve": 3}),
        );
        assert_eq!((routes[0].rise_ms, routes[0].fall_ms, routes[0].aux_curve), (35.0, 120.0, ModCurve::SCurve));
    }

    #[test]
    fn lfo_path_and_vel_note_curve_messages_roundtrip() {
        let mut paths: [Vec<[f32; 2]>; 10] = Default::default();
        assert!(apply_lfo_path_msg(&mut paths, &json!({"slot": 9, "points": [[-1.0, 0.0], [1.0, 0.5]]})));
        assert_eq!(lfo_paths_msg(&paths)["paths"][9].as_array().map(Vec::len), Some(2));
        assert!(!apply_lfo_path_msg(&mut paths, &json!({"slot": 10, "points": [[0.0, 0.0], [1.0, 1.0]]})));

        let (mut vel, mut note) = (Default::default(), Default::default());
        assert!(apply_vel_note_curve_msg(
            &mut vel,
            &mut note,
            &json!({"which": "vel", "points": [[0.0, 0.2, 0.0], [1.0, 1.0, 0.0]]})
        ));
        assert_eq!(vel_note_curves_msg(&vel, &note)["vel"].as_array().map(Vec::len), Some(2));
        assert!(apply_vel_note_curve_msg(&mut vel, &mut note, &json!({"which": "vel", "points": []})));
        assert!(vel.is_empty());
    }

    #[test]
    fn clip_messages_copy_clear_and_reject_garbage() {
        use schachtel_core::{PatchBlobs, Pid, NUM_PARAMS};
        let mut values = vec![0.0f32; NUM_PARAMS];
        values[Pid::ArpMode as usize] = 2.0;
        values[Pid::ArpRate as usize] = 5.0;
        values[Pid::ArpOctaves as usize] = 3.0;
        values[Pid::SeqLen as usize] = 9.0;
        let mut b = PatchBlobs::default();
        assert!(!b.clip_used(4));
        assert!(apply_clip_msg(&mut b, &values, &json!({"op": "copy", "from": 1, "to": 4})));
        assert!(b.clip_used(4) && !b.clip_used(2));
        assert_eq!((b.clip(4).mode, b.clip(4).rate, b.clip(4).octaves, b.clip(4).len), (2, 5, 3, 9));
        assert_eq!(b.clips.len(), 3, "list is only as long as the last used clip");
        assert!(apply_clip_msg(&mut b, &values, &json!({"op": "copy", "from": 4, "to": 7})));
        assert_eq!(b.clip(7), b.clip(4));
        assert_eq!(clips_msg(&b)["used"].as_array().unwrap().iter().filter(|v| v.as_bool() == Some(true)).count(), 2);
        // A note clip travels with a copy, and clearing the target removes it again.
        assert!(b.set_note_clip(4, Some(schachtel_core::NoteClipSpec { len: 2.0, ..Default::default() })));
        assert!(b.note_clip(4).is_none(), "a note clip without notes is no note clip");
        b.set_note_clip(
            4,
            Some(schachtel_core::NoteClipSpec {
                len: 2.0,
                notes: vec![schachtel_core::NoteSpec { start: 0.0, len: 1.0, key: 0, vel: 100, strum: 0 }],
                ..Default::default()
            }),
        );
        assert!(apply_clip_msg(&mut b, &values, &json!({"op": "copy", "from": 4, "to": 8})));
        assert!(b.note_clip(8).is_some());
        assert!(apply_clip_msg(&mut b, &values, &json!({"op": "clear", "to": 8})));
        assert!(b.note_clip(8).is_none() && b.note_clip(4).is_some());
        assert!(apply_clip_msg(&mut b, &values, &json!({"op": "clear", "to": 7})));
        assert!(apply_clip_msg(&mut b, &values, &json!({"op": "clear", "to": 4})));
        assert!(b.clips.is_empty() && b.note_clips.is_empty(), "back to a patch that writes no clips");
        for bad in [
            json!({"op": "copy", "from": 4, "to": 1}),
            json!({"op": "copy", "from": 4, "to": 4}),
            json!({"op": "copy", "from": 0, "to": 4}),
            json!({"op": "copy", "from": 3, "to": 13}),
            json!({"op": "wipe", "to": 3}),
            json!({"to": 3}),
        ] {
            assert!(!apply_clip_msg(&mut b, &values, &bad), "{bad}");
        }
    }

    #[test]
    fn note_clip_chord_and_strums_are_set_kept_and_reported() {
        use schachtel_core::PatchBlobs;
        let mut b = PatchBlobs::default();
        let notes = json!([[0.0, 0.25, 0, 90]]);
        assert!(apply_note_clip_msg(
            &mut b,
            &json!({"slot": 2, "len": 4.0, "notes": notes, "chord": true, "strums": [[1.0, 0.25, 2], [9.0, 0.25, 7], [2.0, 0.25, 1]]}),
        ));
        let c = b.note_clip(2).unwrap();
        assert!(c.chord);
        assert_eq!(c.strums.len(), 2, "a direction outside 1..=2 is dropped");
        // A message without the fields keeps them.
        assert!(apply_note_clip_msg(&mut b, &json!({"slot": 2, "len": 4.0, "notes": [[0.0, 0.5, 1, 90]]})));
        let c = b.note_clip(2).unwrap();
        assert!(c.chord && c.strums.len() == 2);
        let m = note_clips_msg(&b);
        assert_eq!(m["clips"][1]["chord"], json!(true));
        assert_eq!(m["clips"][1]["strums"][0], json!([1.0, 0.25, 2]));
        assert_eq!(m["clips"][0]["chord"], json!(false));
        for bad in [
            json!({"slot": 2, "notes": [], "chord": "yes"}),
            json!({"slot": 2, "notes": [], "strums": 3}),
            json!({"slot": 2, "notes": [], "strums": [[1.0]]}),
        ] {
            assert!(!apply_note_clip_msg(&mut b, &bad), "{bad}");
        }
    }

    #[test]
    fn note_clip_messages_clamp_and_reject_garbage() {
        use schachtel_core::PatchBlobs;
        let mut b = PatchBlobs::default();
        let ok = apply_note_clip_msg(
            &mut b,
            &json!({"slot": 3, "len": 100.0, "notes": [[0.0, 0.25, 0, 90], [9.0, 1.0, 99, 500], [1.0, 0.0, 1]]}),
        );
        assert!(ok);
        let c = b.note_clip(3).unwrap();
        assert_eq!(c.len, 64.0);
        assert_eq!((c.notes[1].key, c.notes[1].vel), (63, 127));
        assert_eq!(c.notes[2].len, 0.0625);
        let m = note_clips_msg(&b);
        assert_eq!(m["clips"][2]["notes"].as_array().unwrap().len(), 3);
        assert_eq!(m["clips"][0]["notes"].as_array().unwrap().len(), 0);
        assert!(apply_note_clip_msg(&mut b, &json!({"slot": 3, "len": 4.0, "notes": []})));
        assert!(b.note_clip(3).is_none() && b.note_clips.is_empty());
        for bad in [
            json!({"slot": 0, "notes": []}),
            json!({"slot": 13, "notes": []}),
            json!({"slot": 2}),
            json!({"slot": 2, "notes": [[0.0]]}),
            json!({"slot": 2, "notes": ["x"]}),
            json!({"slot": 2, "len": "a", "notes": []}),
        ] {
            assert!(!apply_note_clip_msg(&mut b, &bad), "{bad}");
        }
        assert!(b.note_clips.is_empty());
    }
}

//! #71: second instances of 11 FX types in the main rack and the buses.

use schachtel_core::params::{FX2_TAGS, PARAMS};
use schachtel_core::{FxModuleId, Patch, Pid, Synth, DEFAULT_FX_ORDER, FX_SLOTS};

const SR: f32 = 48_000.0;

/// IDs of every parameter of module `tag` in `rack` (`fx`, `bus1`, `bus2`), first instance.
fn module_ids(rack: &str, tag: &str) -> Vec<&'static str> {
    let pre = format!("{rack}_{tag}_");
    PARAMS.iter().map(|p| p.id).filter(|id| id.starts_with(&pre)).collect()
}

/// The same parameter on the second instance.
fn second(id: &str, rack: &str, tag: &str) -> Pid {
    let rest = &id[rack.len() + tag.len() + 2..];
    Pid::from_id(&format!("{rack}_{tag}2_{rest}")).unwrap_or_else(|| panic!("no second instance of {id}"))
}

fn tag_of(id: FxModuleId) -> &'static str {
    let k = FxModuleId::SECOND.iter().position(|&m| m == id).unwrap();
    FX2_TAGS[k]
}

/// Render 48 blocks of a held note; `setup` places modules and sets parameters.
fn render(setup: impl Fn(&mut Synth)) -> Vec<f32> {
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s.set_param(Pid::Osc1Pos, 0.6);
    setup(&mut s);
    // Apply the order at once: a reorder fade would still run the old order's modules.
    s.reset();
    s.queue_midi(0, [0x90, 57, 100]);
    let (mut l, mut r) = (vec![0.0f32; 128], vec![0.0f32; 128]);
    let mut out = Vec::new();
    for _ in 0..48 {
        s.process(&mut l, &mut r);
        out.extend(l.iter().chain(r.iter()).copied());
    }
    assert!(out.iter().all(|x| x.is_finite()));
    out
}

/// Set every parameter of the module to a non-default value and switch it on; `instance2`
/// writes the second instance's copy instead.
fn configure(s: &mut Synth, rack: &str, tag: &str, instance2: bool) {
    for id in module_ids(rack, tag) {
        let pid = if instance2 { second(id, rack, tag) } else { Pid::from_id(id).unwrap() };
        let spec = Pid::from_id(id).unwrap().spec();
        let v = if id.ends_with("_on") {
            1.0
        } else if id.ends_with("_lane") {
            spec.default_value()
        } else {
            spec.from_normalized(0.37)
        };
        s.set_param(pid, v);
    }
}

#[test]
fn every_second_instance_sounds_like_its_first_instance() {
    for id2 in FxModuleId::SECOND {
        let id1 = id2.first_instance();
        let tag = tag_of(id2);
        let with = |m: FxModuleId| {
            let mut order = DEFAULT_FX_ORDER;
            order.retain_first(id1, m);
            order
        };
        let a = render(|s| {
            s.set_fx_order(with(id1));
            configure(s, "fx", tag, false);
        });
        let b = render(|s| {
            s.set_fx_order(with(id2));
            configure(s, "fx", tag, true);
        });
        let dry = render(|_| {});
        assert!(a != dry, "{id1:?} with these settings should change the sound");
        assert!(a == b, "{id2:?} differs from {id1:?}");
    }
}

#[test]
fn both_instances_run_in_series_and_second_instances_work_on_a_bus() {
    // Two delays in series sound different from one.
    let one = render(|s| configure(s, "fx", "dly", false));
    let two = render(|s| {
        let mut order = DEFAULT_FX_ORDER;
        order[9] = FxModuleId::Delay2;
        s.set_fx_order(order);
        configure(s, "fx", "dly", false);
        configure(s, "fx", "dly", true);
    });
    assert!(one != two);

    // Each bus: Reverb 2 in place of Reverb sounds the same.
    for (b, send, rack) in [(0, Pid::Bus1SendOsc1, "bus1"), (1, Pid::Bus2SendOsc1, "bus2")] {
        let bus = |inst2: bool| {
            render(move |s| {
                s.set_param(send, 1.0);
                let mut order = DEFAULT_FX_ORDER;
                order[7] = if inst2 { FxModuleId::Reverb2 } else { FxModuleId::Reverb };
                s.set_bus_fx_order(b, order);
                configure(s, rack, "rev", inst2);
            })
        };
        let (x, y) = (bus(false), bus(true));
        assert!(x != render(|s| s.set_param(send, 1.0)));
        assert!(x == y, "{rack} Reverb 2 differs from Reverb");
    }
}

#[test]
fn second_instance_runs_on_its_splitter_lane() {
    let run = |inst2: bool| {
        render(move |s| {
            let mut order = DEFAULT_FX_ORDER;
            order[0] = FxModuleId::Splitter;
            order[1] = if inst2 { FxModuleId::Delay2 } else { FxModuleId::Delay };
            order[6] = FxModuleId::Utility; // keep Delay in one slot only
            order[9] = FxModuleId::Filter;
            s.set_fx_order(order);
            s.set_param(Pid::FxSplitOn, 1.0);
            configure(s, "fx", "dly", inst2);
            let lane = if inst2 { Pid::FxDly2Lane } else { Pid::FxDlyLane };
            s.set_param(lane, 2.0); // Lane B: only the highs get the delay
        })
    };
    let (a, b) = (run(false), run(true));
    let main_lane = render(|s| {
        let mut order = DEFAULT_FX_ORDER;
        order[0] = FxModuleId::Splitter;
        order[1] = FxModuleId::Delay;
        order[6] = FxModuleId::Utility;
        order[9] = FxModuleId::Filter;
        s.set_fx_order(order);
        s.set_param(Pid::FxSplitOn, 1.0);
        configure(s, "fx", "dly", false);
    });
    assert!(a != main_lane, "the lane should change the sound");
    assert!(a == b, "Delay 2 on Lane B differs from Delay on Lane B");
}

#[test]
fn second_instances_round_trip_through_the_patch_order() {
    let mut order = DEFAULT_FX_ORDER;
    order[6] = FxModuleId::Delay2;
    order[9] = FxModuleId::Delay;
    let mut patch = Patch::default();
    patch.blobs.fx_order = order.iter().map(|m| m.id().to_string()).collect();
    assert_eq!(patch.blobs.fx_order[6], "delay2");
    let back = Patch::from_json(&patch.to_json()).unwrap();
    let mut s = Synth::new();
    s.prepare(SR, 128);
    s.apply_blobs(&back.blobs);
    assert_eq!(s.fx_order(), &order);
    for id in FxModuleId::SECOND {
        assert_eq!(FxModuleId::from_id(id.id()), Some(id));
        assert_eq!(id.first_instance().second_instance(), Some(id));
    }
    assert_eq!(FX_SLOTS, 10);
}

/// Put `m` in place of `first` (or into the last slot when `first` isn't in the default order).
trait RetainFirst {
    fn retain_first(&mut self, first: FxModuleId, m: FxModuleId);
}

impl RetainFirst for [FxModuleId; FX_SLOTS] {
    fn retain_first(&mut self, first: FxModuleId, m: FxModuleId) {
        match self.iter().position(|&x| x == first) {
            Some(i) => self[i] = m,
            None => self[FX_SLOTS - 1] = m,
        }
    }
}

//! Plugin adapter tests: defaults, state ↔ Patch round trip, bit-identical render vs
//! schachtel-render.

use nih_plug::midi::NoteEvent;
use nih_plug::wrapper::state::PluginState;
use schachtel_core::patch::default_values;
use schachtel_core::{Pid, Transport, NUM_PARAMS};
use schachtel_plugin::adapter::{midi_from_event, patch_from_state, state_from_patch, Core};
use schachtel_plugin::SchachtelParams;
use schachtel_render::{golden_chord, golden_patch, note_events, render, RenderOptions};

#[test]
fn generated_params_default_to_registry_defaults() {
    let params = SchachtelParams::default();
    let mut v = [0.0; NUM_PARAMS];
    params.read_values(&mut v);
    assert_eq!(v, default_values());
}

#[test]
fn state_roundtrips_the_patch() {
    let mut patch = golden_patch();
    patch.set(Pid::Osc3Fine, -37.5);
    patch.set(Pid::Quality, 2.0);
    patch.blobs.wavetables[2] = schachtel_core::TableRef::File { path: "/some/table.wav".into() };
    patch.blobs.samples[0] = Some(schachtel_core::SampleSource::File("/some/kick.wav".into()));
    patch.blobs.samples[1] = Some(schachtel_core::SampleSource::Zones(vec![schachtel_core::ZoneSpec {
        path: "/some/p_C3.wav".into(),
        root: 60,
        keys: [0, 63],
        vels: [0, 127],
        tune: -12.5,
        gain_db: -3.0,
    }]));
    let state = state_from_patch(&patch);
    // Through JSON, as nih-plug stores it in the host project.
    let json = serde_json::to_string(&state).unwrap();
    let back: PluginState = serde_json::from_str(&json).unwrap();
    let restored = patch_from_state(&back);
    assert_eq!(restored.values(), patch.values());
    assert_eq!(restored.blobs, patch.blobs);
}

#[test]
fn plugin_process_loop_is_bit_identical_to_render() {
    let patch = golden_patch();
    let opts = RenderOptions { length: Some(1.0), ..Default::default() };
    let (rl, rr) = render(&patch, &golden_chord(), &opts).unwrap();

    let mut core = Core::new();
    assert!(core.load_tables(&patch.blobs).is_empty());
    let values = patch.values();
    core.initialize(&values, opts.sample_rate, opts.block_size);
    let events = note_events(&golden_chord(), opts.sample_rate);
    let total = rl.len();
    let (mut l, mut r) = (vec![0.0f32; total], vec![0.0f32; total]);
    let mut ei = 0;
    let mut start = 0;
    while start < total {
        let stop = (start + opts.block_size).min(total);
        // Build host events the way nih-plug delivers them, then convert back like process() does.
        let mut block_events = vec![];
        while ei < events.len() && events[ei].0 < stop {
            let (t, b) = events[ei];
            let timing = (t - start) as u32;
            let ev = match b[0] & 0xF0 {
                0x90 => NoteEvent::NoteOn {
                    timing,
                    voice_id: None,
                    channel: b[0] & 0x0F,
                    note: b[1],
                    velocity: b[2] as f32 / 127.0,
                },
                _ => NoteEvent::NoteOff { timing, voice_id: None, channel: b[0] & 0x0F, note: b[1], velocity: 0.0 },
            };
            block_events.push(midi_from_event(ev).unwrap());
            ei += 1;
        }
        core.process(&values, Transport::default(), block_events.into_iter(), &mut l[start..stop], &mut r[start..stop]);
        start = stop;
    }
    assert!(l == rl && r == rr, "plugin path and schachtel-render differ");
}

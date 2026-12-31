//! Host-independent part of the plugin: drives [`Synth`] from host parameter values and MIDI
//! events, and maps the plugin state to/from a [`Patch`]. `process` is real-time safe.

use std::collections::BTreeMap;

use nih_plug::midi::{MidiResult, NoteEvent};
use nih_plug::wrapper::state::{ParamValue, PluginState};
use schachtel_core::tables::NOISE_SLOT;
use schachtel_core::{ParamKind, Patch, PatchBlobs, Synth, Transport, NUM_PARAMS, PARAMS};

/// Key of the persisted non-numeric state in the plugin state.
pub const BLOBS_KEY: &str = "blobs";

/// The synth plus what the adapter needs to feed it.
pub struct Core {
    /// The core synth.
    pub synth: Box<Synth>,
    /// Table sources last requested, so re-initialization doesn't reload unchanged tables.
    requested: Option<PatchBlobs>,
    /// Sample rate the user IRs were last requested for (0 = none yet).
    ir_rate: f32,
}

impl Default for Core {
    fn default() -> Self {
        Self::new()
    }
}

impl Core {
    /// New core (allocates; spawns the table worker).
    pub fn new() -> Self {
        Self { synth: Box::new(Synth::new()), requested: None, ir_rate: 0.0 }
    }

    /// Request every slot's wavetable from the worker without waiting, only if the sources changed
    /// since the last request. Safe to call where a host may be on the audio thread (nih-plug calls
    /// `initialize` there when it restores state during playback): no blocking, and no allocation
    /// unless the sources changed. Tables install at the start of a following block; errors are
    /// available from the loader's `take_last_error`.
    pub fn request_tables(&mut self, blobs: &PatchBlobs) {
        if self.requested.as_ref() == Some(blobs) {
            return;
        }
        self.synth.apply_blobs(blobs);
        let loader = self.synth.table_loader();
        let old = self.requested.as_ref();
        for (slot, src) in blobs.wavetables.iter().enumerate() {
            if old.map(|o| &o.wavetables[slot]) != Some(src) {
                loader.load_detached(slot, src.clone());
            }
        }
        // Only changed samples: reloading one stops the notes playing it.
        for (slot, path) in blobs.samples.iter().enumerate() {
            if old.map_or(path.is_some(), |o| &o.samples[slot] != path) {
                loader.load_sample_detached(slot, path.clone());
            }
        }
        if old.map_or(blobs.noise_sample.is_some(), |o| o.noise_sample != blobs.noise_sample) {
            loader.load_sample_detached(NOISE_SLOT, blobs.noise_sample.clone());
        }
        for (rack, ir) in blobs.convolve_ir.iter().enumerate() {
            if old.map_or(ir.is_some(), |o| &o.convolve_ir[rack] != ir) {
                loader.load_ir_detached(rack, ir.clone());
            }
        }
        if old.map_or(blobs.tuning.is_some(), |o| o.tuning != blobs.tuning) {
            loader.load_tuning_detached(blobs.tuning.clone());
        }
        self.requested = Some(blobs.clone());
    }

    /// Load every slot's wavetable and sample (blocking, main thread only: tests, offline use). Returns error messages per failed slot;
    /// a failed slot keeps its previous table.
    pub fn load_tables(&mut self, blobs: &PatchBlobs) -> Vec<String> {
        self.synth.apply_blobs(blobs);
        let loader = self.synth.table_loader();
        self.requested = Some(blobs.clone());
        let tables = blobs.wavetables.iter().enumerate().filter_map(|(slot, src)| {
            loader.load_blocking(slot, src.clone()).err().map(|e| format!("osc {}: {e}", slot + 1))
        });
        let samples = blobs.samples.iter().enumerate().filter_map(|(slot, path)| {
            loader.load_sample_blocking(slot, path.clone()).err().map(|e| format!("osc {} sample: {e}", slot + 1))
        });
        let noise = loader
            .load_sample_blocking(NOISE_SLOT, blobs.noise_sample.clone())
            .err()
            .map(|e| format!("noise sample: {e}"));
        let irs = blobs.convolve_ir.iter().enumerate().filter_map(|(rack, ir)| {
            loader.load_ir_blocking(rack, ir.clone()).err().map(|e| format!("convolve IR {}: {e}", rack + 1))
        });
        let tuning = loader.load_tuning_blocking(blobs.tuning.clone()).err().map(|e| format!("tuning: {e}"));
        tables.chain(samples).chain(noise).chain(irs).chain(tuning).collect()
    }

    /// Apply the host's current values without smoothing and prepare for `sample_rate` / `max_block`.
    /// Real-time safe (no allocation, no blocking).
    pub fn initialize(&mut self, values: &[f32; NUM_PARAMS], sample_rate: f32, max_block: usize) {
        for (i, v) in values.iter().enumerate() {
            self.synth.set_param_index(i, *v);
        }
        // prepare() resets voices and snaps the smoothers to these values.
        self.synth.prepare(sample_rate, max_block);
        // User IRs are built for one rate: build them again for a new one.
        if sample_rate != self.ir_rate {
            self.ir_rate = sample_rate;
            if let Some(b) = &self.requested {
                let loader = self.synth.table_loader();
                for (rack, ir) in b.convolve_ir.iter().enumerate() {
                    if ir.is_some() {
                        loader.load_ir_detached(rack, ir.clone());
                    }
                }
            }
        }
        self.synth.install_pending_tables();
    }

    /// One host block: parameter values, transport, MIDI (sample offset + raw bytes), output.
    pub fn process(
        &mut self,
        values: &[f32; NUM_PARAMS],
        transport: Transport,
        events: impl Iterator<Item = (u32, [u8; 3])>,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        for (i, v) in values.iter().enumerate() {
            self.synth.set_param_index(i, *v);
        }
        self.synth.set_transport(transport);
        for (t, b) in events {
            self.synth.queue_midi(t, b);
        }
        self.synth.process(out_l, out_r);
    }
}

/// Host note/MIDI event → (sample offset, raw MIDI). Note expressions and SysEx are not used yet.
pub fn midi_from_event(event: NoteEvent<()>) -> Option<(u32, [u8; 3])> {
    let timing = event.timing();
    match event.as_midi() {
        Some(MidiResult::Basic(b)) => Some((timing, b)),
        _ => None,
    }
}

/// Patch → plugin state (what nih-plug saves in the host project).
pub fn state_from_patch(patch: &Patch) -> PluginState {
    let mut params = BTreeMap::new();
    for (spec, v) in PARAMS.iter().zip(patch.values()) {
        let pv = match spec.kind {
            ParamKind::Float { .. } => ParamValue::F32(v),
            ParamKind::Int { .. } | ParamKind::Enum { .. } => ParamValue::I32(v.round() as i32),
            ParamKind::Bool { .. } => ParamValue::Bool(v >= 0.5),
        };
        params.insert(spec.id.to_string(), pv);
    }
    let mut fields = BTreeMap::new();
    fields.insert(BLOBS_KEY.to_string(), serde_json::to_string(&patch.blobs).unwrap_or_default());
    PluginState { version: env!("CARGO_PKG_VERSION").to_string(), params, fields }
}

/// Plugin state → Patch (unknown IDs ignored, missing ones default).
pub fn patch_from_state(state: &PluginState) -> Patch {
    let mut patch = Patch::default();
    for (id, pv) in &state.params {
        let Some(pid) = schachtel_core::Pid::from_id(id) else { continue };
        let v = match pv {
            ParamValue::F32(v) => *v,
            ParamValue::I32(v) => *v as f32,
            ParamValue::Bool(b) => *b as u8 as f32,
            ParamValue::String(s) => match pid.spec().parse(s) {
                Some(v) => v,
                None => continue,
            },
        };
        patch.set(pid, v);
    }
    if let Some(b) = state.fields.get(BLOBS_KEY).and_then(|s| serde_json::from_str(s).ok()) {
        patch.blobs = b;
    }
    patch
}

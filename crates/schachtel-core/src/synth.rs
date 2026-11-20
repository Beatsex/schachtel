//! The host-agnostic synthesizer: 16 voices × (3 osc slots + sub + noise) → mixer → master gain.
//!
//! Real-time contract for [`Synth::process`], [`Synth::queue_midi`] and [`Synth::set_param`]:
//! no allocation, no locks, no I/O, no logging, no panics. Everything is allocated in
//! [`Synth::new`] / [`Synth::prepare`].

use std::sync::Arc;

use schachtel_dsp::env::{Adsr, AdsrCoefs, Stage};
use schachtel_dsp::interp::InterpMode;
use schachtel_dsp::math::note_to_hz;
use schachtel_dsp::noise::{NoiseColor, NoiseGen, Tilt};
use schachtel_dsp::pan::pan_gains;
use schachtel_dsp::rng::hash_seed;
use schachtel_dsp::smooth::LinearSmoother;
use schachtel_dsp::subosc::{SubOsc, SubShape};
use schachtel_dsp::wavetable::{sine_table, Wavetable};
use schachtel_dsp::{CONTROL_BLOCK, MAX_VOICES};
use schachtel_engines::midi::{self, MidiMessage};
use schachtel_engines::{Engine, ModFrame, NoteOnResult, OscEngine, VoiceAllocator, VoiceState, WavetableEngine};

use crate::params::{Pid, NUM_PARAMS, OSC_PIDS, PARAMS};
use crate::patch::{default_values, Patch};
use crate::tables::{self, AudioSide, TableLoader, Worker};
use crate::transport::Transport;

/// Capacity of the per-block MIDI event queue.
pub const EVENT_CAPACITY: usize = 1024;
/// Steal fade length in seconds.
const STEAL_FADE_S: f32 = 0.002;
/// Pitch-bend smoothing in seconds.
const BEND_SMOOTH_S: f32 = 0.005;

#[derive(Copy, Clone, Debug, Default)]
struct Event {
    offset: u32,
    bytes: [u8; 3],
}

/// Fixed-capacity, allocation-free event queue (sorted by offset before processing).
struct EventQueue {
    events: Box<[Event; EVENT_CAPACITY]>,
    len: usize,
    dropped: u64,
}

impl EventQueue {
    fn new() -> Self {
        Self { events: Box::new([Event::default(); EVENT_CAPACITY]), len: 0, dropped: 0 }
    }

    fn push(&mut self, e: Event) {
        if self.len < EVENT_CAPACITY {
            self.events[self.len] = e;
            self.len += 1;
        } else {
            self.dropped += 1;
        }
    }

    /// Stable insertion sort by offset (adapters deliver sorted events, so this is O(n)).
    fn sort(&mut self) {
        let ev = &mut self.events[..self.len];
        for i in 1..ev.len() {
            let mut j = i;
            while j > 0 && ev[j - 1].offset > ev[j].offset {
                ev.swap(j - 1, j);
                j -= 1;
            }
        }
    }
}

/// Per-voice DSP state that isn't owned by an engine.
#[derive(Clone, Copy)]
struct VoiceDsp {
    env: Adsr,
    /// Steal / kill fade gain 1 → 0.
    fade: f32,
    sub: SubOsc,
    noise: [NoiseGen; 2],
    tilt: [Tilt; 2],
}

impl Default for VoiceDsp {
    fn default() -> Self {
        Self {
            env: Adsr::default(),
            fade: 1.0,
            sub: SubOsc::default(),
            noise: [NoiseGen::new(1), NoiseGen::new(2)],
            tilt: [Tilt::default(); 2],
        }
    }
}

/// Per-slot control values for one control block.
#[derive(Clone, Copy, Default)]
struct SlotBlock {
    on: bool,
    level: [f32; 2],
    pan: f32,
    pos: [f32; 2],
    unison: u8,
    detune: f32,
    width: f32,
    /// Pitch offset in semitones (octave + semi + fine).
    offset_semis: f32,
}

/// The synthesizer core shared by every front end.
pub struct Synth {
    sample_rate: f32,
    values: [f32; NUM_PARAMS],
    smooth: [LinearSmoother; NUM_PARAMS],
    adsr: AdsrCoefs,
    adsr_dirty: bool,
    slots: [OscEngine; 3],
    sine: Arc<Wavetable>,
    voices: VoiceAllocator,
    dsp: [VoiceDsp; MAX_VOICES],
    events: EventQueue,
    transport: Transport,
    bend: LinearSmoother,
    sustain: bool,
    note_counter: u32,
    tilt_coef: f32,
    fade_step: f32,
    audio_side: AudioSide,
    loader: TableLoader,
    // Declared last: dropped after everything else, joins the worker thread.
    _worker: Worker,
}

impl Synth {
    /// Create a synth with all voices, engines and queues allocated, at registry defaults, using
    /// the built-in table in every slot. Spawns the table worker thread.
    pub fn new() -> Self {
        let basic = Arc::new(schachtel_dsp::wavetable::basic_shapes());
        let (worker, audio_side, loader) = tables::spawn(basic.clone());
        let values = default_values();
        let mut smooth = [LinearSmoother::new(0.0); NUM_PARAMS];
        for (s, v) in smooth.iter_mut().zip(values) {
            s.reset(v);
        }
        let mut synth = Self {
            sample_rate: 48_000.0,
            values,
            smooth,
            adsr: AdsrCoefs::new(0.005, 0.3, 0.8, 0.2, 48_000.0),
            adsr_dirty: true,
            slots: [
                OscEngine::Wavetable(WavetableEngine::new(basic.clone())),
                OscEngine::Wavetable(WavetableEngine::new(basic.clone())),
                OscEngine::Wavetable(WavetableEngine::new(basic)),
            ],
            sine: Arc::new(sine_table()),
            voices: VoiceAllocator::default(),
            dsp: [VoiceDsp::default(); MAX_VOICES],
            events: EventQueue::new(),
            transport: Transport::default(),
            bend: LinearSmoother::new(0.0),
            sustain: false,
            note_counter: 0,
            tilt_coef: Tilt::coef(48_000.0),
            fade_step: 1.0 / (STEAL_FADE_S * 48_000.0),
            audio_side,
            loader,
            _worker: worker,
        };
        synth.prepare(48_000.0, 1024);
        synth
    }

    /// Set sample rate / maximum block size. Resets all voices. Not real-time safe.
    pub fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        self.sample_rate = sample_rate.max(1.0);
        for s in self.slots.iter_mut() {
            s.prepare(self.sample_rate, max_block);
        }
        self.tilt_coef = Tilt::coef(self.sample_rate);
        self.fade_step = 1.0 / (STEAL_FADE_S * self.sample_rate).max(1.0);
        self.adsr_dirty = true;
        self.reset();
    }

    /// Silence everything immediately (host reset / transport jump).
    pub fn reset(&mut self) {
        self.voices.reset();
        for d in self.dsp.iter_mut() {
            *d = VoiceDsp::default();
        }
        for s in self.slots.iter_mut() {
            s.reset();
        }
        for (s, v) in self.smooth.iter_mut().zip(self.values) {
            s.reset(v);
        }
        self.bend.reset(self.bend.target());
        self.events.len = 0;
        self.sustain = false;
        self.note_counter = 0;
    }

    /// Current sample rate.
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Handle for loading wavetables in the background.
    pub fn table_loader(&self) -> TableLoader {
        self.loader.clone()
    }

    /// Current table of osc `slot` (0..3).
    pub fn table(&self, slot: usize) -> &Arc<Wavetable> {
        match &self.slots[slot.min(2)] {
            OscEngine::Wavetable(e) => e.table(),
        }
    }

    /// Install tables finished by the worker. Called at the start of every [`process`](Self::process);
    /// call it directly to apply loads before the first block.
    pub fn install_pending_tables(&mut self) {
        // Only take a new table when the old one can be handed back for dropping off-thread.
        while self.audio_side.garbage.slots() > 0 {
            let Ok(msg) = self.audio_side.incoming.pop() else { break };
            if let Some(OscEngine::Wavetable(e)) = self.slots.get_mut(msg.slot) {
                let old = e.swap_table(msg.table);
                // Cannot fail: we checked for a free slot above and are the only producer.
                let _ = self.audio_side.garbage.push(old);
            } else {
                let _ = self.audio_side.garbage.push(msg.table);
            }
        }
    }

    /// Set a parameter (plain value, clamped). Real-time safe.
    pub fn set_param(&mut self, pid: Pid, value: f32) {
        self.set_param_index(pid as usize, value);
    }

    /// Set a parameter by registry index (plain value, clamped). Real-time safe.
    pub fn set_param_index(&mut self, index: usize, value: f32) {
        let Some(spec) = PARAMS.get(index) else { return };
        let v = spec.sanitize(value);
        if self.values[index] == v {
            return;
        }
        self.values[index] = v;
        if spec.smoothing_ms > 0.0 {
            let ramp = (spec.smoothing_ms * 0.001 * self.sample_rate) as u32;
            self.smooth[index].set_target(v, ramp);
        } else {
            self.smooth[index].reset(v);
        }
        if matches!(Pid::ALL[index], Pid::AmpAttack | Pid::AmpDecay | Pid::AmpSustain | Pid::AmpRelease) {
            self.adsr_dirty = true;
        }
    }

    /// Current plain value (target, not smoothed).
    pub fn param(&self, pid: Pid) -> f32 {
        self.values[pid as usize]
    }

    /// All plain values in registry order.
    pub fn values(&self) -> &[f32; NUM_PARAMS] {
        &self.values
    }

    /// Apply every parameter of a patch (smoothed like automation). Table sources in the patch
    /// are loaded separately through [`table_loader`](Self::table_loader).
    pub fn apply_patch_params(&mut self, patch: &Patch) {
        for (i, v) in patch.values().iter().enumerate() {
            self.set_param_index(i, *v);
        }
    }

    /// Transport for the next block.
    pub fn set_transport(&mut self, t: Transport) {
        self.transport = t;
    }

    /// Last transport set.
    pub fn transport(&self) -> Transport {
        self.transport
    }

    /// Queue a raw 3-byte MIDI message at `offset` samples into the next [`process`](Self::process)
    /// call. Real-time safe; drops events beyond [`EVENT_CAPACITY`] per block.
    pub fn queue_midi(&mut self, offset: u32, bytes: [u8; 3]) {
        self.events.push(Event { offset, bytes });
    }

    /// Events dropped because the queue was full (diagnostics).
    pub fn dropped_events(&self) -> u64 {
        self.events.dropped
    }

    /// Number of voices currently sounding.
    pub fn active_voices(&self) -> usize {
        self.voices.voices().iter().filter(|v| v.state != VoiceState::Free).count()
    }

    /// Render `out_l.len()` samples (both buffers are overwritten), applying queued MIDI at their
    /// sample offsets. Real-time safe.
    pub fn process(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let n = out_l.len().min(out_r.len());
        out_l[..n].fill(0.0);
        out_r[..n].fill(0.0);
        self.install_pending_tables();
        if self.adsr_dirty {
            self.update_adsr();
        }

        // Idle early-out: nothing sounding and nothing to start.
        if self.events.len == 0 && !self.voices.any_active() {
            for s in self.smooth.iter_mut() {
                s.reset(s.target());
            }
            self.bend.reset(self.bend.target());
            return;
        }

        self.events.sort();
        let mut ev = 0;
        let mut pos = 0usize;
        while pos < n {
            while ev < self.events.len && self.events.events[ev].offset as usize <= pos {
                let e = self.events.events[ev];
                self.handle_midi(e.bytes);
                ev += 1;
            }
            let next_event = if ev < self.events.len { self.events.events[ev].offset as usize } else { n };
            let end = (pos + CONTROL_BLOCK).min(next_event).min(n).max(pos + 1);
            self.render_block(&mut out_l[pos..end], &mut out_r[pos..end]);
            pos = end;
        }
        // Events past the end of the buffer apply at its end.
        while ev < self.events.len {
            let e = self.events.events[ev];
            self.handle_midi(e.bytes);
            ev += 1;
        }
        self.events.len = 0;
    }

    fn update_adsr(&mut self) {
        self.adsr = AdsrCoefs::new(
            self.values[Pid::AmpAttack as usize],
            self.values[Pid::AmpDecay as usize],
            self.values[Pid::AmpSustain as usize],
            self.values[Pid::AmpRelease as usize],
            self.sample_rate,
        );
        self.adsr_dirty = false;
    }

    fn handle_midi(&mut self, bytes: [u8; 3]) {
        let Some(msg) = midi::parse(bytes) else { return };
        match msg {
            MidiMessage::NoteOn { channel, note, velocity } => {
                let vel = velocity as f32 / 127.0;
                match self.voices.note_on(channel, note, vel) {
                    NoteOnResult::Start(v) => self.start_voice(v, note, vel),
                    NoteOnResult::Retrigger(v) => self.dsp[v].env.note_on(),
                    // The voice fades out (from wherever an earlier steal left it), then starts the
                    // pending note: see the lifecycle step in `render_block`.
                    NoteOnResult::Steal(_) => {}
                }
            }
            MidiMessage::NoteOff { channel, note, .. } => {
                if let Some(v) = self.voices.note_off(channel, note, self.sustain) {
                    self.release_voice(v);
                }
            }
            MidiMessage::ControlChange { controller, value, .. } => match controller {
                midi::CC_SUSTAIN => {
                    let on = value >= 64;
                    if self.sustain && !on {
                        let dsp = &mut self.dsp;
                        let slots = &mut self.slots;
                        self.voices.sustain_off(|v| {
                            dsp[v].env.note_off();
                            for s in slots.iter_mut() {
                                s.note_off(v);
                            }
                        });
                    }
                    self.sustain = on;
                }
                midi::CC_ALL_NOTES_OFF => {
                    let dsp = &mut self.dsp;
                    self.voices.release_all(|v| dsp[v].env.note_off());
                    self.sustain = false;
                }
                midi::CC_ALL_SOUND_OFF => self.kill_all(),
                _ => {}
            },
            MidiMessage::PitchBend { value, .. } => {
                let range = self.values[Pid::BendRange as usize];
                let semis = (value as f32 - 8192.0) / 8192.0 * range;
                self.bend.set_target(semis, (BEND_SMOOTH_S * self.sample_rate) as u32);
            }
            _ => {}
        }
    }

    fn start_voice(&mut self, v: usize, note: u8, velocity: f32) {
        self.note_counter = self.note_counter.wrapping_add(1);
        let seed = hash_seed(self.note_counter, note as u32);
        let d = &mut self.dsp[v];
        d.env.reset();
        d.env.note_on();
        d.fade = 1.0;
        d.sub.reset();
        d.noise[0].reset(seed);
        d.noise[1].reset(hash_seed(seed, 0x5EED));
        d.tilt[0].reset();
        d.tilt[1].reset();
        for (i, s) in self.slots.iter_mut().enumerate() {
            s.note_on(v, note, velocity, hash_seed(seed, i as u32 + 1));
        }
    }

    fn release_voice(&mut self, v: usize) {
        self.dsp[v].env.note_off();
        for s in self.slots.iter_mut() {
            s.note_off(v);
        }
    }

    /// All sound off: every voice fades out over ~2 ms and is freed.
    fn kill_all(&mut self) {
        self.voices.kill_all();
        self.sustain = false;
    }

    /// Render one control block (≤ 32 samples) into `out` (which is zero on entry).
    fn render_block(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let len = out_l.len();
        let n = len as u32;
        let sr = self.sample_rate;

        // --- control-rate parameters -------------------------------------------------------
        let mut ramps = [(0.0f32, 0.0f32); NUM_PARAMS];
        for (r, s) in ramps.iter_mut().zip(self.smooth.iter_mut()) {
            *r = s.advance(n);
        }
        let val = |p: Pid| ramps[p as usize].1;
        let ramp = |p: Pid| [ramps[p as usize].0, ramps[p as usize].1];
        let (_, bend) = self.bend.advance(n);

        let quality = val(Pid::Quality) as u32;
        let interp = if quality == 0 { InterpMode::Linear } else { InterpMode::Hermite };
        let max_unison = if quality == 0 { 4 } else { 16 };

        let mut slot = [SlotBlock::default(); 3];
        for (sb, ids) in slot.iter_mut().zip(OSC_PIDS.iter()) {
            let level = ramp(ids.level);
            sb.on = val(ids.on) >= 0.5 && (level[0] > 0.0 || level[1] > 0.0);
            sb.level = level;
            sb.pan = val(ids.pan);
            sb.pos = ramp(ids.pos);
            sb.unison = (val(ids.unison) as u8).clamp(1, max_unison);
            sb.detune = val(ids.detune);
            sb.width = val(ids.width);
            sb.offset_semis = val(ids.oct) * 12.0 + val(ids.semi) + val(ids.fine) * 0.01;
        }
        let sub_level = ramp(Pid::SubLevel);
        let sub_on = val(Pid::SubOn) >= 0.5 && (sub_level[0] > 0.0 || sub_level[1] > 0.0);
        let sub_shape = SubShape::from_index(val(Pid::SubShape) as u32);
        let sub_div = if val(Pid::SubOct) >= 0.5 { 4.0 } else { 2.0 };
        let (sub_gl, sub_gr) = pan_gains(val(Pid::SubPan));
        let noise_level = ramp(Pid::NoiseLevel);
        let noise_on = val(Pid::NoiseOn) >= 0.5 && (noise_level[0] > 0.0 || noise_level[1] > 0.0);
        let noise_color = NoiseColor::from_index(val(Pid::NoiseColor) as u32);
        let noise_tone = ramp(Pid::NoiseTone);
        let noise_stereo = val(Pid::NoiseStereo) >= 0.5;
        let (noise_gl, noise_gr) = pan_gains(val(Pid::NoisePan));
        let gain = ramp(Pid::Gain);

        // --- voices --------------------------------------------------------------------------
        let mut vl = [0.0f32; CONTROL_BLOCK];
        let mut vr = [0.0f32; CONTROL_BLOCK];
        let mut tmp = [0.0f32; CONTROL_BLOCK];
        let mut tmp2 = [0.0f32; CONTROL_BLOCK];
        for v in 0..MAX_VOICES {
            let info = *self.voices.voice(v);
            if info.state == VoiceState::Free {
                continue;
            }
            let stealing = info.state == VoiceState::Stealing;
            let d = &mut self.dsp[v];
            let e0 = d.env.value();
            let e1 = d.env.advance(&self.adsr, len);
            let (f0, f1) = if stealing {
                let f0 = d.fade;
                d.fade = (d.fade - self.fade_step * n as f32).max(0.0);
                (f0, d.fade)
            } else {
                (1.0, 1.0)
            };
            let a0 = e0 * f0 * info.velocity;
            let a1 = e1 * f1 * info.velocity;

            if a0 != 0.0 || a1 != 0.0 {
                let (vl, vr) = (&mut vl[..len], &mut vr[..len]);
                vl.fill(0.0);
                vr.fill(0.0);
                let pitch = info.note as f32 + bend;

                for (s, sb) in slot.iter().enumerate() {
                    if !sb.on {
                        continue;
                    }
                    let mf = ModFrame {
                        freq_hz: note_to_hz(pitch + sb.offset_semis),
                        level: sb.level,
                        pan: sb.pan,
                        position: sb.pos,
                        unison: sb.unison,
                        detune_cents: sb.detune,
                        width: sb.width,
                        interp,
                    };
                    self.slots[s].process(v, [&mut *vl, &mut *vr], &mf, None);
                }

                if sub_on {
                    let f1hz = note_to_hz(pitch + slot[0].offset_semis);
                    let inc = (f1hz / sub_div) as f64 / sr as f64;
                    let t = &mut tmp[..len];
                    d.sub.render(sub_shape, inc.min(0.45), self.sine.frame(0, 0), t);
                    add_panned(t, vl, vr, sub_level, sub_gl, sub_gr);
                } else {
                    d.sub.reset();
                }

                if noise_on {
                    let t = &mut tmp[..len];
                    d.noise[0].fill(noise_color, t);
                    d.tilt[0].process(t, self.tilt_coef, noise_tone[0], noise_tone[1]);
                    if noise_stereo {
                        let t2 = &mut tmp2[..len];
                        d.noise[1].fill(noise_color, t2);
                        d.tilt[1].process(t2, self.tilt_coef, noise_tone[0], noise_tone[1]);
                        add_stereo(t, t2, vl, vr, noise_level, noise_gl, noise_gr);
                    } else {
                        add_panned(t, vl, vr, noise_level, noise_gl, noise_gr);
                    }
                }

                // Voice amplitude ramp into the mix.
                let da = (a1 - a0) / len as f32;
                let mut a = a0;
                for ((ol, or), (l, r)) in out_l.iter_mut().zip(out_r.iter_mut()).zip(vl.iter().zip(vr.iter())) {
                    *ol += l * a;
                    *or += r * a;
                    a += da;
                }
            }

            // Voice lifecycle.
            if stealing {
                if self.dsp[v].fade <= 0.0 {
                    match self.voices.finish_steal(v) {
                        Some(p) => {
                            self.start_voice(v, p.note, p.velocity);
                            if p.released {
                                self.release_voice(v);
                            }
                        }
                        None => self.voices.free(v),
                    }
                }
            } else if self.dsp[v].env.stage() == Stage::Idle {
                self.voices.free(v);
            }
        }

        // --- master ----------------------------------------------------------------------------
        let dg = (gain[1] - gain[0]) / len as f32;
        let mut g = gain[0];
        for (l, r) in out_l.iter_mut().zip(out_r.iter_mut()) {
            *l *= g;
            *r *= g;
            g += dg;
        }
        debug_assert!(out_l.iter().chain(out_r.iter()).all(|x| x.is_finite()), "non-finite output");
    }
}

impl Default for Synth {
    fn default() -> Self {
        Self::new()
    }
}

/// Add mono `src` into stereo with a level ramp and constant pan gains.
#[inline]
fn add_panned(src: &[f32], l: &mut [f32], r: &mut [f32], level: [f32; 2], gl: f32, gr: f32) {
    let dg = (level[1] - level[0]) / src.len().max(1) as f32;
    let mut g = level[0];
    for ((s, l), r) in src.iter().zip(l.iter_mut()).zip(r.iter_mut()) {
        *l += s * g * gl;
        *r += s * g * gr;
        g += dg;
    }
}

/// Add a decorrelated stereo pair with a level ramp and pan gains (√2 keeps the centre level).
#[inline]
fn add_stereo(sl: &[f32], sr: &[f32], l: &mut [f32], r: &mut [f32], level: [f32; 2], gl: f32, gr: f32) {
    let k = std::f32::consts::SQRT_2;
    let dg = (level[1] - level[0]) / sl.len().max(1) as f32;
    let mut g = level[0];
    for (((a, b), l), r) in sl.iter().zip(sr).zip(l.iter_mut()).zip(r.iter_mut()) {
        *l += a * g * gl * k;
        *r += b * g * gr * k;
        g += dg;
    }
}

//! The host-agnostic synthesizer: 16 voices × (3 osc slots + sub + noise) → mixer → master gain.
//!
//! Real-time contract for [`Synth::process`], [`Synth::queue_midi`] and [`Synth::set_param`]:
//! no allocation, no locks, no I/O, no logging, no panics. Everything is allocated in
//! [`Synth::new`] / [`Synth::prepare`].

use std::sync::Arc;

use schachtel_dsp::env::{release_coef, Adsr, AdsrCoefs, Stage};
use schachtel_dsp::filter::{Channels, FilterExtType, FilterParams, FilterSlope, FilterType, StereoFilter};
use schachtel_dsp::fx::{
    ChorusParams, CompParams, ConvolveParams, DelayMode, DelayParams, DisperserParams, DistFilterPos, DistMode,
    DistParams, DistShape, EqParams, FilterFxParams, FilterPhaseMode, FilterTableParams, FilterTablePreset,
    FlangerParams, FreqShiftParams, FxLane, FxModuleId, FxRack, FxRackParams, FxSecondParams, HyperDimParams, IrPreset,
    MultibandParams, PhaserParams, PreparedIr, ResonatorHarmonic, ResonatorParams, ReverbParams, ReverbType,
    ShaperEdgeMode, ShaperTableParams, ShaperTablePreset, SplitMode, SplitterParams, TapeStopParams,
    TransientShaperParams, UtilityParams, DEFAULT_FX_ORDER, FX_SLOTS,
};
use schachtel_dsp::interp::InterpMode;
use schachtel_dsp::lfo::{Lfo, LfoCurveLut, LfoDir, LfoExtShape, LfoMode, LfoParams, LfoPathLut, LfoShape};
use schachtel_dsp::math::{fast_exp2, flush_tiny, note_to_hz};
use schachtel_dsp::noise::{NoiseColor, NoiseGen, Tilt};
use schachtel_dsp::output::OutputLimiter;
use schachtel_dsp::oversample::Decimator2x;
use schachtel_dsp::pan::pan_gains;
use schachtel_dsp::paulstretch::StretchWindow;
use schachtel_dsp::phase_warp::{ModWarpKind, ModWarpSrc};
use schachtel_dsp::rng::{hash_seed, XorShift32};
use schachtel_dsp::sample::SampleData;
use schachtel_dsp::smooth::LinearSmoother;
use schachtel_dsp::stft::SPECTRUM_BANDS;
use schachtel_dsp::subosc::{SubOsc, SubShape, SubTables};
use schachtel_dsp::wavetable::Wavetable;
use schachtel_dsp::window::WindowShape;
use schachtel_dsp::{CONTROL_BLOCK, MAX_VOICES};
use schachtel_engines::midi::{self, MidiMessage};
use schachtel_engines::{
    ArpEngine, ArpEvent, ArpMode, ArpParams, ClipData, ClipNote, ClipQuant, DensityMode, Engine, GrainLoop,
    GranularSettings, GranularSource, GranularVoiceMod, LengthMode, LoopMode, ModFrame, NoteOffAction, NoteOnResult,
    OscEngine, OscKind, PhaseWarpExt, PhaseWarpMode, PhaseWarpSlot, SampleMap, SampleSettings, SamplerEngine, ScanMode,
    SeqStep, SpWarpMode, SpawnPattern, SpectralFilterMode, SpectralModMode, SpectralModSource, SpectralSettings,
    SpectralSource, SpectralVoiceMod, SpectralWarpMode, StretchSettings, StretchSource, StretchVoiceMod, Strum,
    StrumArea, UnisonCurve, UnisonMode, UnisonSettings, UnisonStack, VoiceAllocator, VoiceMode, VoiceState,
    WavetableEngine, MAX_CLIP_NOTES, MAX_STRUM_AREAS, NUM_CLIPS, SEQ_STEPS,
};

use crate::drift::{drift_pos, DriftRates, VoiceDrift, DRIFT_PITCH_CENTS, DRIFT_STATIC_CENTS};
use crate::expression::{Expression, VoiceExpr, ZoneMode};
use crate::mod_matrix::{
    ModMatrix, ModOffsets, ModRoute, ModSource, ModSourceValues, ModTarget, ENV_TIME_TARGETS, LFO_SOURCES,
    LFO_Y_SOURCES, MAX_LFO_POINTS, MAX_MOD_ROUTES, MOD_ENV_SOURCES, NUM_LFOS,
};
use crate::params::{
    GrExt, Pid, SpExt, BUS_FLT_SENDS, BUS_FX2_BASE, BUS_FX_BASE, BUS_LEVELS, BUS_OUTS, BUS_SENDS, CC_NUM_PIDS,
    CONV_SYNC_PIDS, ENV_EXT_PIDS, FLT_PIDS, FM_MODE_PIDS, FM_ROUTES, FM_SRCS, FM_SRC_FLT1, FM_SRC_FLT2, FM_SRC_NOISE,
    FM_SRC_SUB, FX2_NONE, FX2_RACK_PARAMS, FX_FLT2_EXT_PIDS, FX_FLT_EXT_PIDS, FX_LEVEL_PIDS, FX_RACK_LEN,
    FX_RACK_PARAMS, LFO_HI_PIDS, LFO_PIDS, MACRO_PIDS, MOD_ENV_PIDS, NUM_PARAMS, OSC_PIDS, PARAMS, SIG_FX_PIDS,
};
use crate::patch::{default_values, Patch};
use crate::pitch_quant::PitchQuant;
use crate::tables::{self, AudioSide, Payload, TableLoader, Worker};
use crate::transport::Transport;

/// Capacity of the per-block MIDI event queue.
pub const EVENT_CAPACITY: usize = 1024;
/// Steal fade length in seconds.
const STEAL_FADE_S: f32 = 0.002;
/// One-pole smoothing time of slide and pressure (7-bit controllers are steppy).
const EXPR_SMOOTH_S: f32 = 0.008;
/// MIDI "reset all controllers".
const CC_RESET_ALL_CONTROLLERS: u8 = 121;
/// Neutral release velocity (lift): no change of the release time.
const LIFT_NEUTRAL: f32 = 0.5;
/// Shortest note: a release arriving earlier is deferred so very short / same-sample notes sound.
const MIN_GATE_S: f32 = 0.003;
/// Fade time of the source on/off switches.
const SOURCE_FADE_S: f32 = 0.005;
/// Source on/off gains: osc 1–3, sub, noise.
const SRC_SUB: usize = FM_SRC_SUB;
const SRC_NOISE: usize = FM_SRC_NOISE;
/// Bus send slots: Osc 1–3, Sub, Noise (source order), then Filter 1 and Filter 2 outputs.
const SEND_SLOTS: usize = 7;
/// Send slot of each filter's output.
const SEND_FLT: [usize; 2] = [5, 6];
const SRC_FLT: [usize; 2] = [FM_SRC_FLT1, FM_SRC_FLT2];
/// FM modulators rendered outside the osc section (sub, noise, filter 1, filter 2).
const SRC_EXT: [usize; 4] = [SRC_SUB, SRC_NOISE, FM_SRC_FLT1, FM_SRC_FLT2];
/// Per-voice history of each filter's mono output (power of two), read one block later as FM.
const FLT_HIST: usize = 64;
/// Per-osc key handling for one block: keytrack on/off and the key range (MIDI notes, inclusive).
#[derive(Clone, Copy)]
struct OscKey {
    track: bool,
    lo: u8,
    hi: u8,
}

impl OscKey {
    fn contains(self, note: u8) -> bool {
        (self.lo..=self.hi).contains(&note)
    }
}

/// One filter's block settings: type and the start/end ramps of its parameters.
#[derive(Clone, Copy)]
struct FltCfg {
    kind: FilterType,
    cutoff: [f32; 2],
    res: [f32; 2],
    drive: [f32; 2],
    env: [f32; 2],
    keytrk: [f32; 2],
    mix: [f32; 2],
    spread: [f32; 2],
    fat: [f32; 2],
    stage_sat: [f32; 2],
    gain: [f32; 2],
    offset: [f32; 2],
    morph: [f32; 2],
    level: [f32; 2],
    clean: bool,
}

/// Write one block of a filter's output into its FM history ring at `wp`: `a` alone (split mode,
/// the heard channel), or the mono sum of `a` and `b`.
fn write_flt_hist(hist: &mut [f32; FLT_HIST], wp: usize, a: &[f32], b: Option<&[f32]>) {
    match b {
        Some(b) => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                hist[(wp + i) & (FLT_HIST - 1)] = 0.5 * (x + y);
            }
        }
        None => {
            for (i, x) in a.iter().enumerate() {
                hist[(wp + i) & (FLT_HIST - 1)] = *x;
            }
        }
    }
}

/// Scale the `len` history samples just written at `wp` by a linear ramp `g[0] → g[1]`.
fn dip_flt_hist(hist: &mut [f32; FLT_HIST], wp: usize, len: usize, g: [f32; 2]) {
    let dg = (g[1] - g[0]) / len as f32;
    let mut gi = g[0];
    for i in 0..len {
        hist[(wp + i) & (FLT_HIST - 1)] *= gi;
        gi += dg;
    }
}

/// Time constant of the CC A–D and mod wheel source smoothing, seconds.
const CC_SMOOTH_S: f32 = 0.008;
/// Modulation index (radians) of an FM route at amount 1.
const FM_INDEX: f32 = 10.0;
/// Modulation index of self-feedback at amount 1 (DX-style range: saw-like, then noise).
const FB_INDEX: f32 = std::f32::consts::PI;
/// Cutoff of the one-pole lowpass in the self-feedback path.
const FB_LOWPASS_HZ: f32 = 5_000.0;

/// Modulation index of the route `src` → `dst` at amount 1.
fn route_index(src: usize, dst: usize) -> f32 {
    if src == dst {
        FB_INDEX
    } else {
        FM_INDEX
    }
}
const TAU: f32 = std::f32::consts::TAU;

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
    noise: NoiseVoice,
    /// Velocity gain; a retrigger with a new velocity ramps to it over [`SOURCE_FADE_S`].
    velocity: LinearSmoother,
    /// Samples until a note-off may take effect.
    gate_left: u32,
    /// A note-off arrived during the minimum gate.
    release_deferred: bool,
    /// Pitch offset (semitones) applied at the end of the last block; bends ramp from it.
    pitch: f32,
    /// Smoothed slide 0..1.
    slide: f32,
    /// Smoothed pressure 0..1.
    pressure: f32,
    /// Release velocity of the note-off, 0..1.
    lift: f32,
    /// Lift of the pending note's key-up while this voice fades out for it (steal).
    pending_lift: f32,
    /// Pitch expression the ramp heads for, its change per sample, and samples left: a new
    /// value ramps over one control block however the block is split by other events.
    pitch_target: f32,
    pitch_step: f32,
    pitch_left: u32,
    /// Phase offset (radians) applied by FM/PM at the last sample, per osc slot. In FM mode it
    /// is also the integrator state (kept in [-π, π)).
    last_off: [f64; 3],
    /// Modulation mode of the last block per osc slot (`None` = no active route).
    last_mode: [Option<FmMode>; 3],
    /// TZ FM warp integrator per osc slot (radians, kept in [-π, π)); 0 while no TZ FM warp runs.
    tz_off: [f64; 3],
    /// Last mono output per osc slot (upward routes read it one sample late).
    fm_prev: [f32; 3],
    /// DC blocker per osc and channel, `(x[n-1], y[n-1])` (#74): runs while FM/PM/AM is active.
    dc: [[[f32; 2]; 2]; 3],
    /// Per osc: samples its DC blocker keeps running after its last FM input (the tail settles).
    dc_hold: [u32; 3],
    /// Lowpassed last output per osc slot (self-feedback path).
    fb_lp: [f32; 3],
    /// Hard-sync master phase in cycles [0, 1): Osc 1's fundamental, no unison, no FM.
    sync_phase: f64,
    /// PolyBLEP correction for the next sample of a synced osc (left, right, mono).
    sync_pend: [[f32; 3]; 3],
    /// Wavetable scan position offset per osc, `[0, 2)` (a triangle fold gives the bounce).
    scan_acc: [f32; 3],
    /// Oscs render 2× oversampled (sticky until the next note: no switching back mid-note).
    os: bool,
    /// At 2×, the oscs feed the FX-bus sends on their own decimators. Latched when the voice
    /// enters 2× (and kept to the note's end) so a send crossing zero can't switch the
    /// decimator layout mid-note.
    os_send_split: bool,
    /// The voice rendered at least one block of this note.
    rendered: bool,
    /// 2× decimators, left and right per oscillator slot (slot 0 used when summed).
    dec: [[Decimator2x; 2]; 3],
    /// First decimator stage (4× → 2×) of an Ultra 4× voice.
    dec4: [[Decimator2x; 2]; 3],
    /// Oversampling factor of a 2× voice: 2, or 4 under Quality Ultra (latched with `os`).
    os_n: usize,
    /// Quality Ultra factor (0 = off, 2, 4) latched at the note's first block: a held note never
    /// switches factor, so no state is re-primed mid-note.
    ultra_n: usize,
    /// Last sample of each external modulator (sub, noise, filter 1, filter 2; `SRC_EXT` order),
    /// for upsampling them as 2× modulators.
    os_ext: [f32; 4],
    /// Mono output history of filter 1 / 2 (ring, `FLT_HIST`) for filter → osc FM routes.
    flt_hist: [[f32; FLT_HIST]; 2],
    /// Next write index into `flt_hist`.
    flt_wp: usize,
    /// Per-osc key-range gain (1 = note inside the osc's range), faded like a source on/off.
    key_gain: [f32; 3],
    /// Secondary modulation envelopes (Env 2–6).
    mod_envs: [Adsr; MOD_ENVS],
    /// Per-voice LFOs (used in Retrig and Env modes when `mono == false`).
    lfos: [Lfo; NUM_LFOS],
    /// Per-note deterministic random modulation source (`0..1`).
    note_rand: f32,
    /// Second per-note deterministic random modulation source (`0..1`).
    note_rand2: f32,
    /// Alternating `0.0` / `1.0` per note-on for `Alt1` / `Alt2`.
    note_alt: f32,
    /// Deterministic per-voice seed for `DiscreteRandom` routes.
    voice_seed: u32,
    /// Modulation matrix offsets at the end of the previous block (for smooth ramping).
    prev_mod: ModOffsets,
    /// Current portamento / glide pitch in MIDI note numbers.
    glide_note: f32,
    /// Target portamento / glide pitch in MIDI note numbers.
    glide_target: f32,
    /// Portamento / glide increment in semitones per sample (`0.0` when inactive).
    glide_step: f32,
    /// Analog Drift state (only advanced while the drift amount is non-zero).
    drift: VoiceDrift,
    /// Remaining samples a filter tail may keep the voice alive when `flt_env_untie` is enabled.
    flt_tail: u32,
}

impl Default for VoiceDsp {
    fn default() -> Self {
        Self {
            env: Adsr::default(),
            fade: 1.0,
            sub: SubOsc::default(),
            noise: NoiseVoice {
                ng: [NoiseGen::new(1), NoiseGen::new(2)],
                tilt: [Tilt::default(); 2],
                smp_r: [0.0; CONTROL_BLOCK],
            },
            velocity: LinearSmoother::new(0.0),
            gate_left: 0,
            release_deferred: false,
            pitch: 0.0,
            slide: 0.5,
            pressure: 0.0,
            lift: LIFT_NEUTRAL,
            pending_lift: LIFT_NEUTRAL,
            pitch_target: 0.0,
            pitch_step: 0.0,
            pitch_left: 0,
            last_off: [0.0; 3],
            tz_off: [0.0; 3],
            last_mode: [None; 3],
            fm_prev: [0.0; 3],
            dc: [[[0.0; 2]; 2]; 3],
            dc_hold: [0; 3],
            fb_lp: [0.0; 3],
            sync_phase: 0.0,
            sync_pend: [[0.0; 3]; 3],
            scan_acc: [0.0; 3],
            os: false,
            os_send_split: false,
            rendered: false,
            dec: [[Decimator2x::default(); 2]; 3],
            dec4: [[Decimator2x::default(); 2]; 3],
            os_n: 2,
            ultra_n: 0,
            os_ext: [0.0; 4],
            flt_hist: [[0.0; FLT_HIST]; 2],
            flt_wp: 0,
            key_gain: [1.0; 3],
            mod_envs: [Adsr::default(); MOD_ENVS],
            lfos: std::array::from_fn(|i| Lfo::new(i as u32 + 1)),
            note_rand: 0.5,
            note_rand2: 0.5,
            note_alt: 0.0,
            voice_seed: 0,
            prev_mod: ModOffsets::default(),
            glide_note: 60.0,
            glide_target: 60.0,
            glide_step: 0.0,
            drift: VoiceDrift::default(),
            flt_tail: 0,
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
    gr_pos: [f32; 2],
    sp_pos: [f32; 2],
    st_pos: [f32; 2],
    unison: u8,
    detune: f32,
    width: f32,
    /// Pitch offset ramp in semitones `[start, end]` (octave + semi + fine + pitch mod).
    offset_semis: [f32; 2],
    /// Per-source filter destination (`0` = F1, `1` = F2, `2` = Both, `3` = Direct).
    flt_dest: u32,
    /// Balance between Filter 1 and Filter 2 in `Both` routing (`0.5` = 1:1).
    flt_blend: f32,
}

/// Number of modulation envelopes (Env 2 … Env 6; Env 1 is the amp envelope).
const MOD_ENVS: usize = MOD_ENV_PIDS.len();

/// Rate modulation targets of LFO 1..10.
const LFO_RATE_TARGETS: [ModTarget; NUM_LFOS] = [
    ModTarget::Lfo1Rate,
    ModTarget::Lfo2Rate,
    ModTarget::Lfo3Rate,
    ModTarget::Lfo4Rate,
    ModTarget::Lfo5Rate,
    ModTarget::Lfo6Rate,
    ModTarget::Lfo7Rate,
    ModTarget::Lfo8Rate,
    ModTarget::Lfo9Rate,
    ModTarget::Lfo10Rate,
];

/// The synthesizer core shared by every front end.
pub struct Synth {
    sample_rate: f32,
    // The three parameter-sized arrays are boxed: inline they made `Synth` ~190 KB, and a host
    // that creates the plugin on a small main-thread stack (Windows: 1 MB) overflowed it.
    values: Box<[f32; NUM_PARAMS]>,
    smooth: Box<[LinearSmoother; NUM_PARAMS]>,
    /// Each parameter's `(start, end)` value over the current control block.
    ramps: Box<[(f32, f32); NUM_PARAMS]>,
    /// Bit per parameter whose ramp must be advanced next block (ramping, or just settled);
    /// settled parameters keep their `ramps` entry and cost nothing per block.
    ramp_dirty: [u64; RAMP_WORDS],
    adsr: AdsrCoefs,
    adsr_dirty: bool,
    /// Secondary modulation envelope coefficients (Env 2–6).
    mod_adsr: [AdsrCoefs; MOD_ENVS],
    mod_adsr_dirty: [bool; MOD_ENVS],
    /// Global LFOs (used when `LfoMode::Free` or `mono == true`).
    global_lfos: [Lfo; NUM_LFOS],
    /// Pre-baked custom MSEG LFO curves for LFO 1..10 (`LfoShape::Custom`).
    lfo_curves: Box<[LfoCurveLut; NUM_LFOS]>,
    /// Unmodulated breakpoints of each custom LFO curve (the source of every live bake).
    lfo_base: Box<[[(f32, f32, f32); MAX_LFO_POINTS]; NUM_LFOS]>,
    /// Number of valid breakpoints in `lfo_base` per LFO (`0` = default curve).
    lfo_base_n: [u8; NUM_LFOS],
    /// Height offsets last baked into `lfo_curves` by breakpoint routes.
    lfo_point_last: Box<[[f32; MAX_LFO_POINTS]; NUM_LFOS]>,
    /// Bit per LFO whose live curve differs from its base curve.
    lfo_point_live: u16,
    /// Pre-baked 2D Path LFO trajectories for LFO 1..10 (`LfoExtShape::Path`).
    lfo_paths: Box<[LfoPathLut; NUM_LFOS]>,
    /// 64-slot modulation matrix (zero-cost when empty).
    mod_matrix: Box<ModMatrix>,
    /// Per-voice, per-route slew filter state (`Box` keeps `Synth` stack tiny).
    mod_slew: Box<[[f32; MAX_MOD_ROUTES]; MAX_VOICES]>,
    /// Global per-route slew filter state (for FX matrix evaluation).
    global_mod_slew: [f32; MAX_MOD_ROUTES],
    /// Separate per-route slew filter state for global/mono LFO rate modulation.
    lfo_mod_slew: [f32; MAX_MOD_ROUTES],
    /// True while a routed high-rate LFO shortens every control block (not just event splits).
    fine_grid: bool,
    /// Global velocity response LUT (`None` = linear identity, 0 CPU).
    vel_curve: Option<LfoCurveLut>,
    /// Global note/keytrack response LUT (`None` = default linear ±4 oct, 0 CPU).
    note_curve: Option<LfoCurveLut>,
    /// Alternates on each voice start (`Alt1`/`Alt2`).
    alt_flag: bool,
    /// Last BPM used when computing tempo-synced envelopes.
    last_env_bpm: f64,
    /// Osc slots, voice state and filters live on the heap (built in place by [`boxed_array`]):
    /// inline they made `Synth` ~180 KB, and the copies made while a host creates the plugin
    /// overflowed the 1 MB main-thread stack on Windows.
    slots: Box<[OscEngine; 3]>,
    /// The noise source's sample player (`noise_smp`; its map comes from `tables::NOISE_SLOT`).
    noise_smp: Box<SamplerEngine>,
    /// Microtuning table; `None` = 12-TET. Swapped in from the table worker, which frees the old one.
    tuning: Option<Arc<crate::tuning::Tuning>>,
    /// Sub oscillator tables (sine, rounded rect).
    sub_tables: Arc<SubTables>,
    /// Voice of the newest note: where a Contiguous sub takes its phase from.
    sub_last_voice: Option<usize>,
    voices: VoiceAllocator,
    dsp: Box<[VoiceDsp; MAX_VOICES]>,
    /// Two preallocated stereo TPT filters per voice (outside `VoiceDsp` so `VoiceDsp` stays Copy).
    filters: Box<[[StereoFilter; 2]; MAX_VOICES]>,
    events: EventQueue,
    transport: Transport,
    expr: Expression,
    /// Smoothed CC A–D source values (one-pole per control block; 7-bit steps would zipper).
    cc_smooth: [f32; 4],
    /// Smoothed mod wheel source value (same one-pole as the CC sources).
    mod_wheel_smooth: f32,
    /// False until the first block after creation/reset, which takes the CC values directly.
    cc_primed: bool,
    /// Per-sample decay of the slide/pressure one-pole smoother.
    expr_decay: f32,
    sustain: bool,
    note_counter: u32,
    tilt_coef: f32,
    /// Analog Drift rates for the current sample rate.
    drift_rates: DriftRates,
    /// One-pole coefficient of the self-feedback lowpass (at 1× and at 2× the sample rate).
    fb_coef: f32,
    fb_coef_2x: f32,
    fb_coef_4x: f32,
    fade_step: f32,
    min_gate: u32,
    /// Smoothed on/off gain per source (osc 1–3, sub, noise) so switching never clicks.
    src_on: [LinearSmoother; 5],
    /// Smoothed on/off gain per filter (F1, F2) so toggling a filter mid-note never clicks.
    flt_on: [LinearSmoother; 2],
    /// Filter topology in use: Split, or Serial/Parallel. Follows `flt_split` through a dip.
    flt_split: bool,
    /// Gain of the filtered signal while Split switches: down to 0, switch, back up (click-free).
    split_dip: LinearSmoother,
    /// Untied filter envelope in effect (`FltEnvUntie`). Follows param changes through `untie_dip`.
    flt_untie_state: bool,
    /// Gain of the filtered signal while `FltEnvUntie` toggles mid-note.
    untie_dip: LinearSmoother,
    /// FM mode in use per carrier (Osc 1–3). Follows `oscN_fm_mode` through `mode_dip`.
    fm_mode: [FmMode; 3],
    /// Scale of the routes into each carrier while its FM mode switches: down to 0, switch,
    /// back up, so a PM/FM offset or AM gain never jumps.
    mode_dip: [LinearSmoother; 3],
    /// Direct Out in effect (follows `direct_out` through `direct_dip`).
    direct_on: bool,
    /// Gain of the Direct sources while Direct Out switches: down to 0, switch, back up.
    direct_dip: LinearSmoother,
    /// Output route in effect per FX bus (0 Out, 1 Main FX, 2 Other Bus), via `bus_dip`.
    bus_route: [u32; 2],
    /// Gain of each bus return while its route switches.
    bus_dip: [LinearSmoother; 2],
    /// Safety peak limiter on the final output (after master gain and FX).
    out_limiter: OutputLimiter,
    /// No voice sounded since the last reset or idle block: parameter switches need no fade.
    was_idle: bool,
    /// Position inside the global 32-sample control grid (independent of host buffer size).
    grid: usize,
    /// Last played MIDI note number (for portamento / glide starting pitch).
    last_note_midi: Option<f32>,
    /// 10-slot reorderable stereo FX rack (M5d).
    fx_rack: FxRack,
    /// Per-channel level meters for the editor's Mix page (off = no work; see [`Synth::set_meters`]).
    meter_on: bool,
    /// Summed voice signal per meter channel in the current control block (after the amp envelope).
    meter_acc: [[[f32; CONTROL_BLOCK]; 2]; METER_CHANNELS],
    /// Peak per meter channel since the last [`Synth::take_meter_peaks`].
    meter_peak: [f32; METER_CHANNELS],
    /// Remaining tail samples while FX tails (Delay/Reverb/Convolve) ring out after notes end.
    fx_tail_samples: u32,
    /// Samples left of the fade after a transport stop (0 = none).
    stop_fade: u32,
    /// FX bus racks (M5f), fed by the sends.
    bus_racks: [FxRack; 2],
    /// Rack parameter → second-instance offset ([`crate::params::fx2_map`]), built once.
    fx2_map: [u16; FX_RACK_LEN],
    /// This control block's send sums per bus.
    bus_acc: [[[f32; CONTROL_BLOCK]; 2]; 2],
    /// Delay for the bus returns, matching the main rack's Compressor lookahead (L, R).
    bus_delay: Box<[[f32; BUS_DELAY_LEN]; 2]>,
    bus_dpos: usize,
    /// `bus_delay` holds audio (cleared once the buses and the main delay are idle).
    bus_delay_dirty: bool,
    /// Samples each bus keeps running after its sends stop (tails).
    bus_tail: [u32; 2],
    /// Direct sources' voice sum while `direct_out` is on (skips the FX rack).
    direct_acc: [[f32; CONTROL_BLOCK]; 2],
    /// Arpeggiator & 32-step Sequencer (M5e).
    arp: ArpEngine,
    /// Last seen `clip_active` value (0-based) so only parameter changes request a clip switch;
    /// `u8::MAX` forces a resync (patch load, reset).
    clip_param: u8,
    audio_side: AudioSide,
    loader: TableLoader,
    // Declared last: dropped after everything else, joins the worker thread.
    _worker: Worker,
}

/// `[T; N]` built element by element directly on the heap, never as a whole on the stack.
fn boxed_array<T, const N: usize>(f: impl FnMut(usize) -> T) -> Box<[T; N]> {
    let v: Box<[T]> = (0..N).map(f).collect();
    match v.try_into() {
        Ok(a) => a,
        Err(_) => unreachable!("iterator yields exactly N items"),
    }
}

impl Synth {
    /// Create a synth with all voices, engines and queues allocated, at registry defaults, using
    /// the built-in table in every slot. Spawns the table worker thread.
    pub fn new() -> Self {
        let basic = Arc::new(schachtel_dsp::wavetable::basic_shapes());
        let (worker, audio_side, loader) = tables::spawn(basic.clone());
        let silent = Arc::new(SampleMap::single(Arc::new(SampleData::silent())));
        let defaults = default_values();
        let values: Box<[f32; NUM_PARAMS]> = boxed_array(|i| defaults[i]);
        let smooth: Box<[LinearSmoother; NUM_PARAMS]> = boxed_array(|i| LinearSmoother::new(defaults[i]));
        let ramps: Box<[(f32, f32); NUM_PARAMS]> = boxed_array(|i| (defaults[i], defaults[i]));
        let mut synth = Self {
            sample_rate: 48_000.0,
            values,
            smooth,
            ramps,
            ramp_dirty: [0; RAMP_WORDS],
            adsr: AdsrCoefs::new(0.005, 0.3, 0.8, 0.2, 48_000.0),
            adsr_dirty: true,
            mod_adsr: [AdsrCoefs::new(0.01, 0.4, 0.0, 0.3, 48_000.0); MOD_ENVS],
            mod_adsr_dirty: [true; MOD_ENVS],
            global_lfos: std::array::from_fn(|i| Lfo::new(101 + i as u32)),
            lfo_curves: boxed_array(|_| LfoCurveLut::default()),
            lfo_base: boxed_array(|_| [(0.0, 0.0, 0.0); MAX_LFO_POINTS]),
            lfo_base_n: [0; NUM_LFOS],
            lfo_point_last: boxed_array(|_| [0.0; MAX_LFO_POINTS]),
            lfo_point_live: 0,
            lfo_paths: boxed_array(|_| LfoPathLut::default()),
            mod_matrix: Box::default(),
            mod_slew: boxed_array(|_| [0.0; MAX_MOD_ROUTES]),
            global_mod_slew: [0.0; MAX_MOD_ROUTES],
            lfo_mod_slew: [0.0; MAX_MOD_ROUTES],
            fine_grid: false,
            vel_curve: None,
            note_curve: None,
            alt_flag: false,
            last_env_bpm: 120.0,
            slots: boxed_array(|_| OscEngine::new(basic.clone(), silent.clone())),
            noise_smp: Box::new(SamplerEngine::new(silent.clone())),
            tuning: None,
            sub_tables: Arc::new(SubTables::new()),
            sub_last_voice: None,
            voices: VoiceAllocator::default(),
            dsp: boxed_array(|_| VoiceDsp::default()),
            filters: boxed_array(|_| [StereoFilter::new(48_000.0), StereoFilter::new(48_000.0)]),
            events: EventQueue::new(),
            transport: Transport::default(),
            expr: Expression::default(),
            cc_smooth: [0.0; 4],
            mod_wheel_smooth: 0.0,
            cc_primed: false,
            expr_decay: 0.0,
            sustain: false,
            note_counter: 0,
            tilt_coef: Tilt::coef(48_000.0),
            drift_rates: DriftRates::new(48_000.0),
            fb_coef: 0.0,
            fb_coef_2x: 0.0,
            fb_coef_4x: 0.0,
            fade_step: 1.0 / (STEAL_FADE_S * 48_000.0),
            min_gate: (MIN_GATE_S * 48_000.0) as u32,
            src_on: [LinearSmoother::new(0.0); 5],
            flt_on: [LinearSmoother::new(0.0); 2],
            flt_split: false,
            split_dip: LinearSmoother::new(1.0),
            flt_untie_state: false,
            untie_dip: LinearSmoother::new(1.0),
            fm_mode: [FmMode::Pm; 3],
            mode_dip: [LinearSmoother::new(1.0); 3],
            direct_on: false,
            direct_dip: LinearSmoother::new(1.0),
            bus_route: [0; 2],
            bus_dip: [LinearSmoother::new(1.0); 2],
            out_limiter: OutputLimiter::default(),
            was_idle: true,
            grid: 0,
            last_note_midi: None,
            fx_rack: FxRack::new(48_000.0),
            meter_on: false,
            meter_acc: [[[0.0; CONTROL_BLOCK]; 2]; METER_CHANNELS],
            meter_peak: [0.0; METER_CHANNELS],
            fx_tail_samples: 0,
            stop_fade: 0,
            bus_racks: [FxRack::new(48_000.0), FxRack::new(48_000.0)],
            fx2_map: crate::params::fx2_map(),
            bus_acc: [[[0.0; CONTROL_BLOCK]; 2]; 2],
            bus_delay: Box::new([[0.0; BUS_DELAY_LEN]; 2]),
            bus_dpos: 0,
            bus_delay_dirty: false,
            bus_tail: [0; 2],
            direct_acc: [[0.0; CONTROL_BLOCK]; 2],
            arp: ArpEngine::new(),
            clip_param: u8::MAX,
            audio_side,
            loader,
            _worker: worker,
        };
        synth.voices.set_mode(VoiceMode::from_index(synth.values[Pid::VoiceMode as usize] as u32));
        synth.voices.set_limit(synth.values[Pid::VoiceLimit as usize] as usize);
        for i in 0..3 {
            synth.apply_slot_settings(i);
        }
        synth.prepare(48_000.0, 1024);
        synth
    }

    /// Push slot `i`'s engine type, sampler and granular settings from the parameter values.
    /// They apply from the next block (start point and engine type: from the next note-on).
    fn apply_slot_settings(&mut self, i: usize) {
        let ids = &OSC_PIDS[i];
        let v = |p: Pid| self.values[p as usize];
        let settings = SampleSettings {
            root: v(ids.root),
            start: v(ids.start),
            // Ext 1 = Reverse, 2 = Tailed (second half looped); Classic (0) uses the legacy menu.
            loop_mode: match (v(ids.loop_ext) as u32, v(ids.looping) as u32) {
                (1, _) => LoopMode::Reverse,
                (2, _) => LoopMode::Forward,
                (_, 1) => LoopMode::Forward,
                (_, 2) => LoopMode::PingPong,
                _ => LoopMode::Off,
            },
            loop_start: v(ids.loop_start),
            loop_end: v(ids.loop_end),
            crossfade: v(ids.xfade),
            end: v(ids.end),
            link: v(ids.loop_link) >= 0.5,
            relative: v(ids.loop_rel) >= 0.5,
            tailed: v(ids.loop_ext) as u32 == 2,
            exit_release: v(ids.loop_exit) >= 0.5,
            start_rand: 0.0,
        };
        let gx = |e: GrExt| v(ids.gr_ext[e as usize]);
        let sx = |e: SpExt| v(ids.sp_ext[e as usize]);
        let gr_settings = GranularSettings {
            source: GranularSource::from_index(v(ids.gr_src) as u32),
            window: WindowShape::from_shape_index(
                gx(GrExt::Shape) as u32,
                WindowShape::from_index(v(ids.gr_win) as u32),
            ),
            spray: v(ids.gr_spray),
            size_s: v(ids.gr_size),
            density: v(ids.gr_density),
            scan: v(ids.gr_scan),
            pitch_spread: v(ids.gr_pitch_spread),
            pan_spread: v(ids.gr_pan_spread),
            reverse: v(ids.gr_reverse),
            root: v(ids.root),
            quality: v(Pid::Quality) as u32,
            win_amt: gx(GrExt::WinAmt),
            win_amt_rand: gx(GrExt::WinAmtRand),
            win_skew: gx(GrExt::WinSkew),
            win_skew_rand: gx(GrExt::WinSkewRand),
            len_rand: gx(GrExt::LenRand),
            level_rand: gx(GrExt::LevelRand),
            reverse_all: gx(GrExt::RevAll) >= 0.5,
            density_mode: DensityMode::from_index(gx(GrExt::DensMode) as u32),
            density_div: gx(GrExt::DensDiv) as usize,
            grains: gx(GrExt::Grains),
            jump_start: gx(GrExt::Jump) >= 0.5,
            max_grains: gx(GrExt::Max) as u32,
            length_mode: LengthMode::from_index(gx(GrExt::LenMode) as u32),
            length_div: gx(GrExt::LenDiv) as usize,
            length_pct: gx(GrExt::LenPct),
            scan_range: [1.0, 2.0, 4.0][(gx(GrExt::ScanRange) as usize).min(2)],
            scan_reverse: gx(GrExt::ScanRev) >= 0.5,
            manual: v(ids.gr_manual) >= 0.5,
            slices: v(ids.gr_slices).round().clamp(0.0, 128.0) as u8,
            scan_keytrack: gx(GrExt::ScanKt) >= 0.5,
            scan_mode: ScanMode::from_index(gx(GrExt::ScanMode) as u32),
            scan_div: gx(GrExt::ScanDiv) as usize,
            loop_mode: GrainLoop::from_index(gx(GrExt::Loop) as u32),
            loop_start: v(ids.loop_start),
            loop_end: v(ids.loop_end),
            crossfade: v(ids.xfade),
            loop_grains: gx(GrExt::LoopGrains) >= 0.5,
            uni_stack: UnisonStack::from_index(v(ids.uni_stack) as u32),
            uni_curve: UnisonCurve::from_index(v(ids.uni_curve) as u32),
            uni_blend: v(ids.uni_blend),
            uni_start: gx(GrExt::UniStart),
            uni_span: gx(GrExt::UniSpan),
            spawn: SpawnPattern::from_index(gx(GrExt::UniSpawn) as u32),
        };
        let sp_settings = SpectralSettings {
            source: SpectralSource::from_index(v(ids.sp_src) as u32),
            freeze: v(ids.sp_freeze) >= 0.5,
            speed: v(ids.sp_speed),
            blur: v(ids.sp_blur),
            bin_shift_hz: v(ids.sp_shift),
            tilt_db: v(ids.sp_tilt),
            lo_cut_hz: v(ids.sp_lo_cut),
            hi_cut_hz: v(ids.sp_hi_cut),
            phase_rand: v(ids.sp_phase),
            mod_src: SpectralModSource::from_index(v(ids.sp_mod_src) as u32),
            mod_mode: SpectralModMode::from_index(v(ids.sp_mod_mode) as u32),
            mod_amt: v(ids.sp_mod_amt),
            motion_depth: v(ids.sp_motion),
            motion_rate_hz: v(ids.sp_motion_rate),
            root: v(ids.root),
            quality: v(Pid::Quality) as u32,
            scan_range: [1.0, 2.0, 4.0][(sx(SpExt::ScanRange) as usize).min(2)],
            scan_reverse: sx(SpExt::ScanRev) >= 0.5,
            scan_keytrack: sx(SpExt::ScanKt) >= 0.5,
            scan_mode: ScanMode::from_index(sx(SpExt::ScanMode) as u32),
            scan_div: sx(SpExt::ScanDiv) as usize,
            loop_mode: GrainLoop::from_index(sx(SpExt::Loop) as u32),
            loop_start: v(ids.loop_start),
            loop_end: v(ids.loop_end),
            crossfade: v(ids.xfade),
            transients: sx(SpExt::Transients) >= 0.5,
            flt_mode: SpectralFilterMode::from_index(sx(SpExt::FltMode) as u32),
            flt_cut_hz: sx(SpExt::FltCut),
            flt_sharp: sx(SpExt::FltSharp),
            flt_mix: sx(SpExt::FltMix),
            flt_wt_pos: v(ids.pos),
            warp_mode: [
                SpWarpMode::from_index(sx(SpExt::Warp1Mode) as u32),
                SpWarpMode::from_index(sx(SpExt::Warp2Mode) as u32),
            ],
            warp_amt: [sx(SpExt::Warp1Amt), sx(SpExt::Warp2Amt)],
            uni_on: sx(SpExt::UniOn) >= 0.5,
            uni: UnisonSettings {
                curve: UnisonCurve::from_index(v(ids.uni_curve) as u32),
                blend: v(ids.uni_blend),
                mode: UnisonMode::from_index(v(ids.uni_mode) as u32),
                ..UnisonSettings::default()
            },
            uni_span: sx(SpExt::UniSpan),
            uni_warp: [sx(SpExt::UniW1), sx(SpExt::UniW2)],
            ..SpectralSettings::default()
        };
        let st_settings = StretchSettings {
            source: StretchSource::from_index(v(ids.st_src) as u32),
            window: StretchWindow::from_index(v(ids.st_win) as u32),
            freeze: v(ids.st_freeze) >= 0.5,
            stretch: v(ids.st_stretch),
            pos: v(ids.st_pos),
            harmonics: v(ids.st_harm),
            oct_sub: v(ids.st_oct_sub),
            oct_hi: v(ids.st_oct_hi),
            spread: v(ids.st_spread),
            tonal: v(ids.st_tonal),
            lo_cut_hz: v(ids.st_lo_cut),
            hi_cut_hz: v(ids.st_hi_cut),
            comp: v(ids.st_comp),
            root: v(ids.root),
            loop_start: v(ids.loop_start),
            loop_end: v(ids.loop_end),
        };
        let wt_warp_mode = SpectralWarpMode::from_index(v(ids.wt_warp) as u32);
        let wt_warp_amt = v(ids.wt_warp_amt);
        let phase_warps = [
            PhaseWarpSlot {
                mode: PhaseWarpMode::from_index(v(ids.warp1_mode) as u32),
                amount: v(ids.warp1_amt),
                ext: PhaseWarpExt::from_index(v(ids.warp1_ext) as u32),
            },
            PhaseWarpSlot {
                mode: PhaseWarpMode::from_index(v(ids.warp2_mode) as u32),
                amount: v(ids.warp2_amt),
                ext: PhaseWarpExt::from_index(v(ids.warp2_ext) as u32),
            },
        ];
        let uni_settings = UnisonSettings {
            stack: UnisonStack::from_index(v(ids.uni_stack) as u32),
            curve: UnisonCurve::from_index(v(ids.uni_curve) as u32),
            blend: v(ids.uni_blend),
            rand_phase: v(ids.uni_phase),
            start_phase: v(ids.phase),
            mode: UnisonMode::from_index(v(ids.uni_mode) as u32),
            drift: v(ids.uni_drift),
            phase_mem: v(ids.phase_mem) >= 0.5,
        };
        let kind = OscKind::from_index(v(ids.kind) as u32);
        let slot = &mut self.slots[i];
        slot.set_kind(kind);
        slot.wavetable_mut().set_warp(wt_warp_mode, [wt_warp_amt, wt_warp_amt]);
        slot.wavetable_mut().set_phase_warps(phase_warps);
        slot.wavetable_mut().set_unison_settings(uni_settings);
        slot.sampler_mut().set_settings(settings);
        slot.granular_mut().set_settings(gr_settings);
        slot.spectral_mut().set_settings(sp_settings);
        slot.stretch_mut().set_settings(st_settings);
    }

    /// Enable synchronous offline rendering for background-worker engines (PaulStretch, Wavetable warps).
    /// Call off the audio thread before offline rendering (`schachtel-render` and deterministic tests).
    pub fn set_offline(&mut self, offline: bool) {
        for s in self.slots.iter_mut() {
            s.wavetable_mut().set_offline(offline);
            s.stretch_mut().set_offline(offline);
        }
    }

    /// Set sample rate / maximum block size. Resets all voices. Not real-time safe.
    pub fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        self.sample_rate = sample_rate.max(1.0);
        self.loader.set_sample_rate(self.sample_rate);
        for s in self.slots.iter_mut() {
            s.prepare(self.sample_rate, max_block);
        }
        self.noise_smp.prepare(self.sample_rate, max_block);
        for vf in self.filters.iter_mut() {
            vf[0].prepare(self.sample_rate);
            vf[1].prepare(self.sample_rate);
        }
        self.fx_rack.prepare(self.sample_rate);
        for r in self.bus_racks.iter_mut() {
            r.prepare(self.sample_rate);
        }
        self.tilt_coef = Tilt::coef(self.sample_rate);
        self.drift_rates = DriftRates::new(self.sample_rate);
        self.fb_coef = 1.0 - (-TAU * FB_LOWPASS_HZ / self.sample_rate).exp();
        self.fb_coef_2x = 1.0 - (-TAU * FB_LOWPASS_HZ / (2.0 * self.sample_rate)).exp();
        self.fb_coef_4x = 1.0 - (-TAU * FB_LOWPASS_HZ / (4.0 * self.sample_rate)).exp();
        self.fade_step = 1.0 / (STEAL_FADE_S * self.sample_rate).max(1.0);
        self.out_limiter = OutputLimiter::new(self.sample_rate);
        self.min_gate = (MIN_GATE_S * self.sample_rate) as u32;
        self.expr_decay = (-1.0 / (EXPR_SMOOTH_S * self.sample_rate)).exp();
        self.adsr_dirty = true;
        self.mod_adsr_dirty = [true; MOD_ENVS];
        self.reset();
    }

    /// Silence everything immediately (host reset / transport jump).
    pub fn reset(&mut self) {
        self.voices.reset();
        self.sub_last_voice = None;
        for d in self.dsp.iter_mut() {
            *d = VoiceDsp::default();
        }
        for s in self.mod_slew.iter_mut() {
            *s = [0.0; MAX_MOD_ROUTES];
        }
        self.global_mod_slew = [0.0; MAX_MOD_ROUTES];
        self.lfo_mod_slew = [0.0; MAX_MOD_ROUTES];
        self.alt_flag = false;
        for (i, lfo) in self.global_lfos.iter_mut().enumerate() {
            lfo.reset(101 + i as u32);
        }
        for vf in self.filters.iter_mut() {
            vf[0].reset();
            vf[1].reset();
        }
        self.fx_rack.reset();
        self.fx_tail_samples = 0;
        self.stop_fade = 0;
        for r in self.bus_racks.iter_mut() {
            r.reset();
        }
        self.bus_tail = [0; 2];
        self.arp.reset();
        self.arp.reset_clip();
        self.clip_param = u8::MAX;
        for s in self.slots.iter_mut() {
            s.reset();
        }
        self.noise_smp.reset();
        for (s, v) in self.smooth.iter_mut().zip(self.values.iter().copied()) {
            s.reset(v);
        }
        self.ramp_dirty = [u64::MAX; RAMP_WORDS];
        self.expr.reset();
        self.cc_primed = false;
        self.configure_expression();
        let on = self.source_on_flags();
        for (s, f) in self.src_on.iter_mut().zip(on) {
            s.reset(f);
        }
        let fon = self.filter_on_flags();
        for (s, f) in self.flt_on.iter_mut().zip(fon) {
            s.reset(f);
        }
        self.flt_split = self.values[Pid::FltSplit as usize] >= 0.5;
        self.split_dip.reset(1.0);
        self.flt_untie_state = self.values[Pid::FltEnvUntie as usize] >= 0.5;
        self.untie_dip.reset(1.0);
        self.reset_fm_modes();
        self.out_limiter.reset();
        self.was_idle = true;
        self.events.len = 0;
        self.sustain = false;
        self.note_counter = 0;
        self.grid = 0;
        self.last_note_midi = None;
    }

    /// Target on-gains (1/0) of osc 1–3, sub, noise from the current parameter values.
    fn source_on_flags(&self) -> [f32; 5] {
        let on = |p: Pid| if self.values[p as usize] >= 0.5 { 1.0 } else { 0.0 };
        [on(Pid::Osc1On), on(Pid::Osc2On), on(Pid::Osc3On), on(Pid::SubOn), on(Pid::NoiseOn)]
    }

    /// Take the FM modes from the current parameter values at once (no voice sounds).
    fn reset_fm_modes(&mut self) {
        for (dst, pid) in FM_MODE_PIDS.iter().enumerate() {
            self.fm_mode[dst] = FmMode::from_index(self.values[*pid as usize] as u32);
            self.mode_dip[dst].reset(1.0);
        }
    }

    /// Target on-gains (1/0) of Filter 1 and Filter 2 from the current parameter values.
    fn filter_on_flags(&self) -> [f32; 2] {
        let on = |p: Pid| if self.values[p as usize] >= 0.5 { 1.0 } else { 0.0 };
        [on(Pid::Flt1On), on(Pid::Flt2On)]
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
        self.slots[slot.min(2)].wavetable_ref().table()
    }

    /// Current sampler map (zones) of osc `slot` (0..3).
    pub fn sample_map(&self, slot: usize) -> &Arc<SampleMap> {
        self.slots[slot.min(2)].sampler_ref().map()
    }

    /// Snapshot of active grains for osc `slot` (0..3) into `out` (packed `(pos, pan, amp)`).
    /// Returns `(active_grains, grain_cap, written_points)`. Call only when editor is open.
    pub fn granular_cloud(&self, slot: usize, out: &mut [u32]) -> (usize, usize, usize) {
        self.slots[slot.min(2)].granular_ref().cloud_snapshot(out)
    }

    /// Enable or disable the per-channel level meters ([`METER_CHANNELS`]: Osc 1–3, Sub, Noise,
    /// Filter 1, Filter 2), measured per voice after the amp envelope. `false` (editor closed or
    /// Mix page hidden) costs nothing.
    pub fn set_meters(&mut self, on: bool) {
        if on != self.meter_on {
            self.meter_on = on;
            self.meter_peak = [0.0; METER_CHANNELS];
        }
    }

    /// Peak level (linear, ≥ 0) per meter channel since the last call; resets them.
    pub fn take_meter_peaks(&mut self) -> [f32; METER_CHANNELS] {
        std::mem::replace(&mut self.meter_peak, [0.0; METER_CHANNELS])
    }

    /// Enable or disable spectral magnitude aggregation for the editor's live spectrum display
    /// (`false` = zero viz CPU when the editor is closed).
    pub fn set_viz_enabled(&mut self, enabled: bool) {
        for s in self.slots.iter_mut() {
            s.spectral_mut().set_viz_enabled(enabled);
        }
    }

    /// Snapshot 64 logarithmic spectrum bands (`0..=255`) for osc `slot` (0..3). Returns `true`
    /// while `slot` is enabled and spectral voices are sounding on it. Call only when editor is open.
    pub fn spectral_bands(&mut self, slot: usize, out: &mut [u8; SPECTRUM_BANDS]) -> bool {
        let idx = slot.min(2);
        if self.source_on_flags()[idx] < 0.5 {
            out.fill(0);
            return false;
        }
        self.slots[idx].spectral_mut().spectrum_snapshot(out)
    }

    /// Reported audio pipeline latency in samples.
    /// Random-access oscillators (`Wavetable`, `Sampler`, `Granular`, `Spectral`) start outputting
    /// from sample 0 with no streaming pre-delay, so host PDC stays `0` (keeping all oscillators
    /// aligned in time; streaming STFT processors in later milestones will report `SPECTRAL_LATENCY`).
    /// A Compressor in the main FX rack's 10 slots adds its 1.5 ms lookahead (in every state);
    /// the bus returns are delayed to match. A bus's own Compressor delays only its return.
    pub fn latency_samples(&self) -> u32 {
        self.fx_rack.latency() as u32
    }

    /// Install tables finished by the worker. Called at the start of every [`process`](Self::process);
    /// call it directly to apply loads before the first block.
    pub fn install_pending_tables(&mut self) {
        // Need room for 4 retired Arcs per message (wt/smp + granular + spectral + stretch share each source)
        // and room in every slot's Stretch source ring so updates are never silently dropped.
        while self.audio_side.garbage.slots() >= 4 && self.slots.iter().all(|e| e.stretch_ref().can_accept_source()) {
            let Ok(msg) = self.audio_side.incoming.pop() else { break };
            // Cannot fail: we checked for ≥ 4 free slots above and are the only producer.
            match (self.slots.get_mut(msg.slot), msg.data) {
                (_, Payload::Tuning(t)) => {
                    let old = std::mem::replace(&mut self.tuning, t);
                    let _ = self.audio_side.garbage.push(Payload::Tuning(old));
                }
                (_, Payload::Ir(ir)) => {
                    let rack = msg.slot.saturating_sub(tables::IR_SLOT_BASE);
                    // Built for another rate (a request that crossed a rate change): never played,
                    // sent back to the worker; the adapter has asked for a rebuild.
                    let stale = ir.as_ref().is_some_and(|i| (i.sample_rate() - self.sample_rate).abs() >= 0.5);
                    let old = match rack {
                        _ if stale => ir,
                        0 => self.fx_rack.set_convolve_ir(ir),
                        1 | 2 => self.bus_racks[rack - 1].set_convolve_ir(ir),
                        _ => ir,
                    };
                    let _ = self.audio_side.garbage.push(Payload::Ir(old));
                }
                (Some(e), Payload::Table(t)) => {
                    let old_st = e.stretch_mut().swap_table(t.clone());
                    let old_sp = e.spectral_mut().swap_table(t.clone());
                    let old_gr = e.granular_mut().swap_table(t.clone());
                    let old_wt = e.wavetable_mut().swap_table(t);
                    let _ = self.audio_side.garbage.push(Payload::Table(old_wt));
                    let _ = self.audio_side.garbage.push(Payload::Table(old_gr));
                    let _ = self.audio_side.garbage.push(Payload::Table(old_sp));
                    let _ = self.audio_side.garbage.push(Payload::Table(old_st));
                }
                // Sounding sampler/granular/spectral notes fade out first; old maps retire in advance_sample_swaps.
                (Some(e), Payload::Sample(smp)) => {
                    let old_st = e.stretch_mut().swap_samples(smp.clone());
                    let _ = self.audio_side.garbage.push(Payload::Sample(old_st));
                    if let Some(old_sp) = e.spectral_mut().begin_swap(smp.clone()) {
                        let _ = self.audio_side.garbage.push(Payload::Sample(old_sp));
                    }
                    if let Some(old_gr) = e.granular_mut().begin_swap(smp.clone()) {
                        let _ = self.audio_side.garbage.push(Payload::Sample(old_gr));
                    }
                    if let Some(old_smp) = e.sampler_mut().begin_swap(smp) {
                        let _ = self.audio_side.garbage.push(Payload::Sample(old_smp));
                    }
                }
                // The noise sample: its notes fade out first like an osc slot's.
                (None, Payload::Sample(smp)) if msg.slot == tables::NOISE_SLOT => {
                    if let Some(old) = self.noise_smp.begin_swap(smp) {
                        let _ = self.audio_side.garbage.push(Payload::Sample(old));
                    }
                }
                (None, data) => {
                    let _ = self.audio_side.garbage.push(data);
                }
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
        self.ramp_dirty[index / 64] |= 1 << (index % 64);
        if spec.smoothing_ms > 0.0 && self.values[Pid::SmoothingOff as usize] < 0.5 {
            let ramp = (spec.smoothing_ms * 0.001 * self.sample_rate) as u32;
            self.smooth[index].set_target(v, ramp);
        } else {
            self.smooth[index].reset(v);
        }
        if matches!(
            Pid::ALL[index],
            Pid::AmpAttack
                | Pid::AmpDecay
                | Pid::AmpSustain
                | Pid::AmpRelease
                | Pid::Env1Delay
                | Pid::Env1Hold
                | Pid::Env1AtkCurve
                | Pid::Env1DecCurve
                | Pid::Env1RelCurve
                | Pid::Env1Sync
                | Pid::EnvScale
        ) {
            self.adsr_dirty = true;
        }
        for (i, (dirty, e)) in self.mod_adsr_dirty.iter_mut().zip(MOD_ENV_PIDS).enumerate() {
            let ext = ENV_EXT_PIDS[i + 1];
            let pid = Pid::ALL[index];
            if [
                e.attack,
                e.decay,
                e.sustain,
                e.release,
                ext.delay,
                ext.hold,
                ext.atk_curve,
                ext.dec_curve,
                ext.rel_curve,
                ext.sync,
                Pid::EnvScale,
            ]
            .contains(&pid)
            {
                *dirty = true;
            }
        }
        let pid = Pid::ALL[index];
        if pid == Pid::VoiceMode {
            self.voices.set_mode(VoiceMode::from_index(self.values[index] as u32));
        } else if pid == Pid::VoiceLimit {
            self.voices.set_limit(self.values[index] as usize);
        } else if pid == Pid::Quality {
            for i in 0..3 {
                self.apply_slot_settings(i);
            }
        } else if let Some(i) = OSC_PIDS.iter().position(|o| {
            [
                o.kind,
                o.root,
                o.start,
                o.looping,
                o.loop_start,
                o.loop_end,
                o.xfade,
                o.gr_src,
                o.gr_win,
                o.gr_pos,
                o.gr_spray,
                o.gr_size,
                o.gr_density,
                o.gr_scan,
                o.gr_pitch_spread,
                o.gr_pan_spread,
                o.gr_reverse,
                o.sp_src,
                o.sp_freeze,
                o.sp_pos,
                o.sp_speed,
                o.sp_blur,
                o.sp_shift,
                o.sp_tilt,
                o.sp_lo_cut,
                o.sp_hi_cut,
                o.sp_phase,
                o.wt_warp,
                o.sp_mod_src,
                o.sp_mod_mode,
                o.sp_mod_amt,
                o.sp_motion,
                o.sp_motion_rate,
                o.st_src,
                o.st_win,
                o.st_freeze,
                o.st_stretch,
                o.st_pos,
                o.st_harm,
                o.st_oct_sub,
                o.st_oct_hi,
                o.st_spread,
                o.st_tonal,
                o.st_lo_cut,
                o.st_hi_cut,
                o.st_comp,
                o.warp1_mode,
                o.warp2_mode,
                o.warp1_ext,
                o.warp2_ext,
                o.loop_ext,
                o.loop_link,
                o.gr_manual,
                o.gr_slices,
                o.loop_rel,
                o.loop_exit,
                o.end,
                o.uni_stack,
                o.uni_curve,
                o.uni_mode,
                o.uni_drift,
                o.uni_blend,
                o.uni_phase,
                o.phase,
                o.phase_mem,
            ]
            .contains(&pid)
                || o.gr_ext.contains(&pid)
                || o.sp_ext.contains(&pid)
        }) {
            self.apply_slot_settings(i);
        } else if let Some(i) = OSC_PIDS.iter().position(|o| o.pos == pid) {
            // The spectral Wavetable filter follows the knob position (frame-quantized, cached).
            self.slots[i].spectral_mut().set_filter_wt_pos(v);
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

    /// Replace all 64-slot modulation matrix routes. Real-time safe (no allocation).
    pub fn set_mod_routes(&mut self, routes: &[ModRoute]) {
        self.mod_matrix.set_routes(routes);
    }

    /// Currently active modulation matrix routes.
    pub fn mod_routes(&self) -> &[ModRoute] {
        self.mod_matrix.routes()
    }

    /// Control block length in samples: 32, or 4 / 2 while a routed high-rate LFO needs a finer
    /// modulation rate (4 up to 250 Hz, 2 above). Divides [`CONTROL_BLOCK`] so the grid stays aligned.
    fn control_block_len(&self) -> usize {
        let mut len = CONTROL_BLOCK;
        for i in 0..NUM_LFOS {
            if self.mod_matrix.lfo_used(i)
                && self.values[LFO_HI_PIDS[i] as usize] >= 0.5
                && self.values[LFO_PIDS[i].sync as usize] < 0.5
            {
                len = len.min(if self.lfo_params(i).free_rate_hz() > 250.0 { 2 } else { 4 });
            }
        }
        len
    }

    /// Build [`LfoParams`] for LFO slot `idx` (0..10) from current parameter values.
    fn lfo_params(&self, idx: usize) -> LfoParams {
        let p = LFO_PIDS[idx];
        let v = |pid: Pid| self.values[pid as usize];
        let base_shape = LfoShape::from_index(v(p.shape) as u32);
        let shape = LfoExtShape::from_index(v(p.ext_shape) as u32).resolve(base_shape);
        LfoParams {
            shape,
            mode: LfoMode::from_index(v(p.mode) as u32),
            sync: v(p.sync) >= 0.5,
            rate_hz: v(p.rate) * v(Pid::LfoScale),
            sync_div: v(p.div) as usize,
            phase_offset: v(p.phase),
            delay_s: v(p.delay),
            rise_s: v(p.rise),
            smooth: v(p.smooth),
            dir: LfoDir::from_index(v(p.dir) as u32),
            mono: v(p.mono) >= 0.5,
            anchor: v(p.anchor) >= 0.5,
            hi: v(LFO_HI_PIDS[idx]) >= 0.5,
        }
    }

    /// Reorder the 10 FX rack slots with a click-free 4 ms crossfade. Real-time safe (no allocation).
    pub fn set_fx_order(&mut self, order: [FxModuleId; FX_SLOTS]) {
        self.fx_rack.set_order(order);
    }

    /// Current 10-slot FX rack order.
    pub fn fx_order(&self) -> &[FxModuleId; FX_SLOTS] {
        self.fx_rack.order()
    }

    /// Reorder FX bus `bus` (0 or 1) like [`set_fx_order`](Self::set_fx_order).
    pub fn set_bus_fx_order(&mut self, bus: usize, order: [FxModuleId; FX_SLOTS]) {
        if let Some(r) = self.bus_racks.get_mut(bus) {
            r.set_order(order);
        }
    }

    /// Current slot order of FX bus `bus` (0 or 1; anything else reads bus 1).
    pub fn bus_fx_order(&self, bus: usize) -> &[FxModuleId; FX_SLOTS] {
        self.bus_racks[bus.min(1)].order()
    }

    /// Install a custom pre-FFT'd IR into the Convolution FX slot (call off the audio thread or
    /// drop the returned `Arc` off the audio thread).
    pub fn set_convolve_ir(&mut self, ir: Option<Arc<PreparedIr>>) -> Option<Arc<PreparedIr>> {
        self.fx_rack.set_convolve_ir(ir)
    }

    /// Replace sequencer step definitions (up to 32 steps). Real-time safe.
    pub fn set_seq_steps(&mut self, steps: &[SeqStep]) {
        self.arp.set_steps(steps);
    }

    /// Inspect all 32 sequencer steps.
    pub fn seq_steps(&self) -> &[SeqStep; SEQ_STEPS] {
        self.arp.steps()
    }

    /// Store clip `clip` (`2..=12`). Not for the audio thread while rendering: call it between blocks.
    pub fn set_clip(&mut self, clip: usize, data: &ClipData) {
        self.arp.set_clip(clip, data);
    }

    /// Stored data of clip `clip` (`2..=12`).
    pub fn clip(&self, clip: usize) -> Option<&ClipData> {
        self.arp.clip(clip)
    }

    /// Note clip of slot `slot` (`1..=12`); `count == 0` means the slot plays its steps.
    pub fn note_clip(&self, slot: usize) -> Option<&schachtel_engines::NoteClip> {
        self.arp.note_clip(slot)
    }

    /// Active arp / sequence clip, `0..12` (`0` = clip 1).
    pub fn active_clip(&self) -> usize {
        self.arp.active_clip()
    }

    /// Follow `clip_active` automation: a changed value requests a switch at the `clip_quant` point.
    fn sync_clip_param(&mut self) {
        let want = (self.values[Pid::ClipActive as usize] as i32 - 1).clamp(0, NUM_CLIPS as i32 - 1) as u8;
        if want != self.clip_param {
            self.clip_param = want;
            let quant = ClipQuant::from_index(self.values[Pid::ClipQuant as usize] as u32);
            self.arp.request_clip(want as usize, quant);
        }
    }

    /// Key-switch note → clip index (`0..12`), if the key switch is on and `note` is inside its range.
    fn clip_key(&self, note: u8) -> Option<usize> {
        if self.values[Pid::ClipKeySwitch as usize] < 0.5 {
            return None;
        }
        let base = self.values[Pid::ClipKeyBase as usize] as i32;
        let k = note as i32 - base;
        (0..NUM_CLIPS as i32).contains(&k).then_some(k as usize)
    }

    fn arp_params(&self) -> ArpParams {
        let v = |p: Pid| self.values[p as usize];
        ArpParams {
            on: v(Pid::ArpOn) >= 0.5,
            mode: ArpMode::from_index(v(Pid::ArpMode) as u32),
            rate_div: v(Pid::ArpRate) as usize,
            octaves: (v(Pid::ArpOctaves) as u8).clamp(1, 4),
            gate: v(Pid::ArpGate),
            swing: v(Pid::ArpSwing),
            latch: v(Pid::ArpLatch) >= 0.5,
            retrigger: v(Pid::ArpRetrig) >= 0.5,
            seq_on: v(Pid::SeqOn) >= 0.5,
            seq_len: (v(Pid::SeqLen) as u8).clamp(1, 32),
        }
    }

    /// Store the base breakpoints of LFO `slot` and bake them (clears any live breakpoint offsets).
    fn set_lfo_base(&mut self, slot: usize, points: &[(f32, f32, f32)]) {
        let n = points.len().min(MAX_LFO_POINTS);
        self.lfo_base[slot][..n].copy_from_slice(&points[..n]);
        self.lfo_base_n[slot] = if n >= 2 { n as u8 } else { 0 };
        self.lfo_curves[slot] =
            if n >= 2 { LfoCurveLut::from_breakpoints(&points[..n]) } else { LfoCurveLut::default() };
        self.lfo_point_last[slot] = [0.0; MAX_LFO_POINTS];
        self.lfo_point_live &= !(1 << slot);
    }

    /// Re-bake the LFO curves that breakpoint routes move (`Lfo*Point` targets), once per block.
    /// Only LFOs whose offsets changed are baked; LFOs that lost their routes go back to the base.
    fn update_lfo_points(&mut self, src: &ModSourceValues) {
        if self.mod_matrix.point_mask() == 0 && self.lfo_point_live == 0 {
            return;
        }
        let mut offs = [[0.0f32; MAX_LFO_POINTS]; NUM_LFOS];
        self.mod_matrix.evaluate_points(src, &mut offs);
        for (slot, offs) in offs.iter().enumerate() {
            let used = self.mod_matrix.point_mask() & (1 << slot) != 0;
            let n = self.lfo_base_n[slot] as usize;
            if n < 2 || (!used && self.lfo_point_live & (1 << slot) == 0) {
                continue;
            }
            let o = if used { *offs } else { [0.0; MAX_LFO_POINTS] };
            if o == self.lfo_point_last[slot] {
                continue;
            }
            let mut pts = self.lfo_base[slot];
            for (p, d) in pts[..n].iter_mut().zip(o.iter()) {
                p.1 = (p.1 + d).clamp(0.0, 1.0);
            }
            self.lfo_curves[slot] = LfoCurveLut::from_breakpoints(&pts[..n]);
            self.lfo_point_last[slot] = o;
            if used {
                self.lfo_point_live |= 1 << slot;
            } else {
                self.lfo_point_live &= !(1 << slot);
            }
        }
    }

    /// Bake a custom MSEG breakpoint curve for LFO `slot` (`0..10`, zero heap allocation).
    pub fn set_lfo_curve(&mut self, slot: usize, points: &[(f32, f32, f32)]) {
        if slot < NUM_LFOS {
            self.set_lfo_base(slot, points);
        }
    }

    /// Live value of LFO `slot`'s custom curve at phase `phi` in `[0, 1]` (bipolar; tests and viz).
    pub fn lfo_curve_value(&self, slot: usize, phi: f32) -> f32 {
        self.lfo_curves.get(slot).map_or(0.0, |c| c.eval(phi))
    }

    /// Bake a custom 2D Path trajectory for LFO `slot` (`0..10`, zero heap allocation).
    pub fn set_lfo_path(&mut self, slot: usize, points: &[(f32, f32)]) {
        if slot < NUM_LFOS {
            self.lfo_paths[slot] = LfoPathLut::from_points(points);
        }
    }

    /// Bake a custom global Velocity response curve (`points.len() < 2` clears back to linear; zero heap allocation).
    pub fn set_vel_curve(&mut self, points: &[(f32, f32, f32)]) {
        self.vel_curve = if points.len() >= 2 { Some(LfoCurveLut::from_breakpoints(points)) } else { None };
    }

    /// Bake a custom global Keytrack/Note response curve (`points.len() < 2` clears back to linear; zero heap allocation).
    pub fn set_note_curve(&mut self, points: &[(f32, f32, f32)]) {
        self.note_curve = if points.len() >= 2 { Some(LfoCurveLut::from_breakpoints(points)) } else { None };
    }

    /// Apply non-numeric patch blobs (mod routes, FX order, sequencer steps, custom LFO curves).
    /// Zero heap allocation so it can be called safely from `process()` when UI edits arrive.
    pub fn apply_blobs(&mut self, blobs: &crate::patch::PatchBlobs) {
        self.set_mod_routes(&blobs.mod_routes);
        if blobs.fx_order.len() == FX_SLOTS {
            if let Some(order) = parse_fx_order(&blobs.fx_order) {
                self.fx_rack.set_order(order);
            }
        } else {
            self.fx_rack.set_order(DEFAULT_FX_ORDER);
        }
        for (rack, ids) in self.bus_racks.iter_mut().zip(&blobs.bus_fx_order) {
            rack.set_order(parse_fx_order(ids).unwrap_or(DEFAULT_FX_ORDER));
        }
        for slot in 1..=NUM_CLIPS {
            let mut notes = [ClipNote::default(); MAX_CLIP_NOTES];
            let mut n = 0;
            let mut len = 4.0;
            let mut chord = false;
            let mut strums = [StrumArea::default(); MAX_STRUM_AREAS];
            let mut ns = 0;
            if let Some(nc) = blobs.note_clip(slot) {
                chord = nc.chord;
                for (dst, src) in strums.iter_mut().zip(nc.strums.iter()) {
                    let dir = match src.dir {
                        1 => Strum::Up,
                        2 => Strum::Down,
                        _ => Strum::None,
                    };
                    *dst = StrumArea { start: src.start, len: src.len, dir };
                    ns += 1;
                }
                len = nc.len;
                for (dst, src) in notes.iter_mut().zip(nc.notes.iter()) {
                    *dst = src.into();
                    n += 1;
                }
            }
            self.arp.set_note_clip(slot, len, &notes[..n]);
            self.arp.set_note_clip_options(slot, chord, &strums[..ns]);
        }
        for clip in 2..=NUM_CLIPS {
            let data = blobs.clips.get(clip - 2).map(ClipData::from).unwrap_or_default();
            self.arp.set_clip(clip, &data);
        }
        if !blobs.seq_steps.is_empty() {
            let mut steps = [SeqStep::default(); SEQ_STEPS];
            for (dst, src) in steps.iter_mut().zip(blobs.seq_steps.iter()) {
                *dst = (*src).into();
            }
            self.arp.set_steps(&steps);
        }
        for (slot, pts) in blobs.lfo_curves.iter().enumerate().take(NUM_LFOS) {
            if pts.len() >= 2 {
                let mut raw = [(0.0f32, 0.0f32, 0.0f32); 64];
                let n = pts.len().min(raw.len());
                for (dst, p) in raw[..n].iter_mut().zip(pts.iter()) {
                    *dst = (p.x, p.y, p.curve);
                }
                self.set_lfo_base(slot, &raw[..n]);
            } else {
                self.set_lfo_base(slot, &[]);
            }
        }
        for (slot, pts) in blobs.lfo_paths.iter().enumerate().take(NUM_LFOS) {
            if pts.len() >= 2 {
                let mut raw = [(0.0f32, 0.0f32); 64];
                let n = pts.len().min(raw.len());
                for (dst, p) in raw[..n].iter_mut().zip(pts.iter()) {
                    *dst = (p[0], p[1]);
                }
                self.lfo_paths[slot] = LfoPathLut::from_points(&raw[..n]);
            } else {
                self.lfo_paths[slot] = LfoPathLut::default();
            }
        }
        self.vel_curve = if blobs.vel_curve.is_empty() { None } else { Some(blobs.vel_curve.bake()) };
        self.note_curve = if blobs.note_curve.is_empty() { None } else { Some(blobs.note_curve.bake()) };
    }

    /// Apply every parameter, modulation route, custom FX order, sequencer steps, and custom LFO
    /// curves of a patch (smoothed like automation). Table sources in the patch are loaded
    /// separately through [`table_loader`](Self::table_loader).
    pub fn apply_patch_params(&mut self, patch: &Patch) {
        for (i, v) in patch.values().iter().enumerate() {
            self.set_param_index(i, *v);
        }
        self.apply_blobs(&patch.blobs);
    }

    /// Transport for the next block.
    pub fn set_transport(&mut self, t: Transport) {
        if self.transport.playing && !t.playing && self.values[Pid::StopOnTransport as usize] >= 0.5 {
            self.kill_all();
            self.arp.reset();
            self.stop_fade = self.stop_fade_len();
        }
        self.transport = t;
    }

    /// Length of the output fade before the effect tails are cleared (5 ms).
    fn stop_fade_len(&self) -> u32 {
        (0.005 * self.sample_rate) as u32 + 1
    }

    /// Fade `l`/`r` out after a transport stop, then clear every effect tail.
    fn apply_stop_fade(&mut self, l: &mut [f32], r: &mut [f32]) {
        let step = 1.0 / self.stop_fade_len() as f32;
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            self.stop_fade = self.stop_fade.saturating_sub(1);
            let g = self.stop_fade as f32 * step;
            *a *= g;
            *b *= g;
        }
        if self.stop_fade == 0 {
            self.fx_rack.reset();
            for rack in self.bus_racks.iter_mut() {
                rack.reset();
            }
            self.fx_tail_samples = 0;
            self.bus_tail = [0; 2];
        }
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
        self.advance_sample_swaps(0);
        let bpm =
            if self.transport.tempo_bpm.is_finite() { self.transport.tempo_bpm.clamp(20.0, 400.0) } else { 120.0 };
        if (bpm - self.last_env_bpm).abs() > 1e-4 {
            self.last_env_bpm = bpm;
            if self.values[ENV_EXT_PIDS[0].sync as usize] >= 0.5 {
                self.adsr_dirty = true;
            }
            for (dirty, ext) in self.mod_adsr_dirty.iter_mut().zip(&ENV_EXT_PIDS[1..]) {
                if self.values[ext.sync as usize] >= 0.5 {
                    *dirty = true;
                }
            }
        }
        if self.adsr_dirty {
            self.update_adsr();
        }
        for (i, ((dirty, adsr), p)) in
            self.mod_adsr_dirty.iter_mut().zip(self.mod_adsr.iter_mut()).zip(MOD_ENV_PIDS).enumerate()
        {
            if *dirty {
                let ext = ENV_EXT_PIDS[i + 1];
                let sync = if self.values[ext.sync as usize] >= 0.5 { (120.0 / bpm) as f32 } else { 1.0 };
                let scale = sync * self.values[Pid::EnvScale as usize];
                *adsr = AdsrCoefs::new_dahdsr(
                    self.values[ext.delay as usize] * scale,
                    self.values[p.attack as usize] * scale,
                    self.values[ext.hold as usize] * scale,
                    self.values[p.decay as usize] * scale,
                    self.values[p.sustain as usize],
                    self.values[p.release as usize] * scale,
                    self.values[ext.atk_curve as usize],
                    self.values[ext.dec_curve as usize],
                    self.values[ext.rel_curve as usize],
                    self.sample_rate,
                );
                *dirty = false;
            }
        }
        self.configure_expression();
        // Pick up `clip_active` changes made while idle, before any key-switch note in this block.
        self.sync_clip_param();

        // Nothing sounding: no fade left to do.
        if self.stop_fade > 0 && !self.voices.any_active() && self.fx_tail_samples == 0 {
            self.stop_fade = 0;
        }
        // Idle early-out: nothing sounding, no FX tail ringing, no arp active, and nothing to start.
        if self.events.len == 0 && !self.voices.any_active() && self.fx_tail_samples == 0 && !self.arp.is_active() {
            for s in self.smooth.iter_mut() {
                s.reset(s.target());
            }
            let on = self.source_on_flags();
            for (s, f) in self.src_on.iter_mut().zip(on) {
                s.reset(f);
            }
            let fon = self.filter_on_flags();
            for (s, f) in self.flt_on.iter_mut().zip(fon) {
                s.reset(f);
            }
            self.flt_split = self.values[Pid::FltSplit as usize] >= 0.5;
            self.split_dip.reset(1.0);
            self.flt_untie_state = self.values[Pid::FltEnvUntie as usize] >= 0.5;
            self.untie_dip.reset(1.0);
            self.reset_fm_modes();
            self.out_limiter.reset();
            self.was_idle = true;
            // Controllers moved while nothing sounds apply at once to the next note.
            self.cc_primed = false;
            self.grid = (self.grid + n) % CONTROL_BLOCK;
            self.advance_sample_swaps(n);
            return;
        }

        self.events.sort();
        let ctl = self.control_block_len();
        self.fine_grid = ctl < CONTROL_BLOCK;
        let mut ev = 0;
        let mut pos = 0usize;
        let mut arp_evs = [ArpEvent { offset: 0, is_note_on: false, channel: 0, note: 0, velocity: 0 }; 32];
        while pos < n {
            while ev < self.events.len && self.events.events[ev].offset as usize <= pos {
                let e = self.events.events[ev];
                self.handle_midi(e.bytes);
                ev += 1;
            }
            let next_event = if ev < self.events.len { self.events.events[ev].offset as usize } else { n };
            // Control blocks follow a global 32-sample grid (split only by events), so the output
            // does not depend on how the host slices its buffers.
            let end = (pos + ctl - self.grid % ctl).min(next_event).min(n).max(pos + 1);
            self.sync_clip_param();
            let ap = self.arp_params();
            if ap.on || self.arp.is_active() {
                let bpm = if self.transport.tempo_bpm.is_finite() && self.transport.tempo_bpm > 0.0 {
                    self.transport.tempo_bpm
                } else {
                    120.0
                };
                let k = self.arp.advance(end - pos, self.sample_rate, bpm, &ap, &mut arp_evs);
                if k == 0 {
                    self.render_block(&mut out_l[pos..end], &mut out_r[pos..end], pos);
                } else {
                    let mut sub = pos;
                    let mut ai = 0usize;
                    while sub < end {
                        while ai < k && pos + arp_evs[ai].offset <= sub {
                            let ae = arp_evs[ai];
                            if ae.is_note_on {
                                self.dispatch_note_on(ae.channel, ae.note, ae.velocity);
                            } else {
                                self.dispatch_note_off(ae.channel, ae.note, 0);
                            }
                            ai += 1;
                        }
                        let sub_end = if ai < k { (pos + arp_evs[ai].offset).min(end) } else { end };
                        if sub_end > sub {
                            self.render_block(&mut out_l[sub..sub_end], &mut out_r[sub..sub_end], sub);
                            sub = sub_end;
                        }
                    }
                    while ai < k {
                        let ae = arp_evs[ai];
                        if ae.is_note_on {
                            self.dispatch_note_on(ae.channel, ae.note, ae.velocity);
                        } else {
                            self.dispatch_note_off(ae.channel, ae.note, 0);
                        }
                        ai += 1;
                    }
                }
            } else {
                self.render_block(&mut out_l[pos..end], &mut out_r[pos..end], pos);
            }
            self.advance_sample_swaps(end - pos);
            self.grid = (self.grid + end - pos) % CONTROL_BLOCK;
            pos = end;
        }
        self.out_limiter.process(&mut out_l[..n], &mut out_r[..n]);
        if self.stop_fade > 0 {
            self.apply_stop_fade(&mut out_l[..n], &mut out_r[..n]);
        }
        // Events past the end of the buffer apply at its end.
        while ev < self.events.len {
            let e = self.events.events[ev];
            self.handle_midi(e.bytes);
            ev += 1;
        }
        self.events.len = 0;
    }

    /// Finish sample swaps whose fade-out is over (old samples go back to the worker).
    fn advance_sample_swaps(&mut self, n: usize) {
        for e in self.slots.iter_mut() {
            let (_, smp, gr, sp, _) = e.parts_mut();
            if smp.swapping() {
                let room = self.audio_side.garbage.slots() > 0;
                if let Some(old) = smp.advance_swap(n, room) {
                    // Cannot fail: room was checked and we are the only producer.
                    let _ = self.audio_side.garbage.push(Payload::Sample(old));
                }
            }
            if gr.swapping() {
                let room = self.audio_side.garbage.slots() > 0;
                if let Some(old) = gr.advance_swap(n, room) {
                    let _ = self.audio_side.garbage.push(Payload::Sample(old));
                }
            }
            if sp.swapping() {
                let room = self.audio_side.garbage.slots() > 0;
                if let Some(old) = sp.advance_swap(n, room) {
                    let _ = self.audio_side.garbage.push(Payload::Sample(old));
                }
            }
        }
        if self.noise_smp.swapping() {
            let room = self.audio_side.garbage.slots() > 0;
            if let Some(old) = self.noise_smp.advance_swap(n, room) {
                let _ = self.audio_side.garbage.push(Payload::Sample(old));
            }
        }
    }

    /// Expression settings from the parameters (cheap no-op when unchanged).
    fn configure_expression(&mut self) {
        let v = &self.values;
        self.expr.configure(
            v[Pid::Mpe as usize] >= 0.5,
            ZoneMode::from_index(v[Pid::MpeZone as usize] as u32),
            v[Pid::MpeBendRange as usize],
            v[Pid::BendRange as usize],
        );
    }

    /// Current expression of every sounding voice (for UI displays; `None` = voice free).
    pub fn voice_expressions(&self) -> [Option<VoiceExpr>; MAX_VOICES] {
        let mut out = [None; MAX_VOICES];
        for (i, (o, d)) in out.iter_mut().zip(self.dsp.iter()).enumerate() {
            if self.voices.voice(i).state != VoiceState::Free {
                *o = Some(VoiceExpr { pitch: d.pitch, slide: d.slide, pressure: d.pressure });
            }
        }
        out
    }

    fn release_ctx(&self) -> ReleaseCtx {
        ReleaseCtx {
            release_s: self.values[Pid::AmpRelease as usize] * self.values[Pid::EnvScale as usize],
            lift_amt: self.values[Pid::LiftAmt as usize],
            sample_rate: self.sample_rate,
        }
    }

    fn update_adsr(&mut self) {
        let ext = ENV_EXT_PIDS[0];
        let scale = if self.values[ext.sync as usize] >= 0.5 {
            let bpm =
                if self.transport.tempo_bpm.is_finite() { self.transport.tempo_bpm.clamp(20.0, 400.0) } else { 120.0 };
            (120.0 / bpm) as f32
        } else {
            1.0
        } * self.values[Pid::EnvScale as usize];
        self.adsr = AdsrCoefs::new_dahdsr(
            self.values[ext.delay as usize] * scale,
            self.values[Pid::AmpAttack as usize] * scale,
            self.values[ext.hold as usize] * scale,
            self.values[Pid::AmpDecay as usize] * scale,
            self.values[Pid::AmpSustain as usize],
            self.values[Pid::AmpRelease as usize] * scale,
            self.values[ext.atk_curve as usize],
            self.values[ext.dec_curve as usize],
            self.values[ext.rel_curve as usize],
            self.sample_rate,
        );
        self.adsr_dirty = false;
    }

    fn handle_midi(&mut self, bytes: [u8; 3]) {
        let Some(msg) = midi::parse(bytes) else { return };
        match msg {
            MidiMessage::NoteOn { channel, note, velocity } => {
                if let Some(clip) = self.clip_key(note) {
                    let quant = ClipQuant::from_index(self.values[Pid::ClipQuant as usize] as u32);
                    self.arp.request_clip(clip, quant);
                    return;
                }
                let ap = self.arp.effective_params(&self.arp_params());
                if ap.on {
                    self.arp.note_on(channel, note, velocity, &ap);
                } else {
                    self.dispatch_note_on(channel, note, velocity);
                }
            }
            MidiMessage::NoteOff { channel, note, velocity } => {
                if self.clip_key(note).is_some() {
                    return;
                }
                let ap = self.arp.effective_params(&self.arp_params());
                if ap.on {
                    self.arp.note_off(channel, note, &ap);
                } else {
                    self.dispatch_note_off(channel, note, velocity);
                }
            }
            MidiMessage::ControlChange { controller, value, .. } => match controller {
                midi::CC_SUSTAIN => self.set_sustain(value >= 64),
                // Reset all controllers also lifts the sustain pedal.
                CC_RESET_ALL_CONTROLLERS => {
                    self.set_sustain(false);
                    self.expr.handle(msg);
                }
                midi::CC_ALL_NOTES_OFF => {
                    let rel = self.release_ctx();
                    let dsp = &mut self.dsp;
                    let slots = &mut self.slots;
                    self.voices.release_all(|v| release(&mut dsp[v], slots, v, rel));
                    self.arp.reset();
                    self.sustain = false;
                }
                midi::CC_ALL_SOUND_OFF => self.kill_all(),
                _ => self.expr.handle(msg),
            },
            // Bend, pressure, poly pressure: per channel (MPE) or global (fallback).
            _ => self.expr.handle(msg),
        }
    }

    fn dispatch_note_on(&mut self, channel: u8, note: u8, velocity: u8) {
        let vel = velocity as f32 / 127.0;
        let was_held = self.voices.any_held();
        let result = if self.expr.is_per_note_channel(channel) {
            self.voices.note_on_exclusive(channel, note, vel)
        } else {
            self.voices.note_on(channel, note, vel)
        };
        match result {
            NoteOnResult::Start(v) => {
                self.start_voice(v, note, vel);
                self.start_glide(v, note as f32, was_held, false);
            }
            NoteOnResult::Retrigger(v) => {
                self.note_counter = self.note_counter.wrapping_add(1);
                let seed = hash_seed(self.note_counter, note as u32);
                self.trigger_note_lfos(v, seed, true);
                self.reseed_voice_randoms(v, seed);
                let d = &mut self.dsp[v];
                d.velocity.set_target(vel, (SOURCE_FADE_S * self.sample_rate) as u32);
                if self.values[ENV_EXT_PIDS[0].legato as usize] < 0.5 {
                    d.env.note_on_with(&self.adsr);
                }
                for (i, env) in d.mod_envs.iter_mut().enumerate() {
                    if self.values[ENV_EXT_PIDS[i + 1].legato as usize] < 0.5 {
                        env.note_on_with(&self.mod_adsr[i]);
                    }
                }
                d.gate_left = self.min_gate;
                d.release_deferred = false;
                self.start_glide(v, note as f32, was_held, true);
            }
            NoteOnResult::Legato(v) => {
                let d = &mut self.dsp[v];
                d.velocity.set_target(vel, (SOURCE_FADE_S * self.sample_rate) as u32);
                d.gate_left = self.min_gate;
                d.release_deferred = false;
                self.start_glide(v, note as f32, true, true);
            }
            // The voice fades out (from wherever an earlier steal left it), then starts the
            // pending note: see the lifecycle step in `render_block`.
            NoteOnResult::Steal(v) => self.dsp[v].pending_lift = LIFT_NEUTRAL,
        }
    }

    fn dispatch_note_off(&mut self, channel: u8, note: u8, velocity: u8) {
        // Release velocity 0 ("not sent", common in hosts) and 64 (the MIDI default, also what a
        // note-on with velocity 0 becomes) are neutral.
        let lift = if velocity == 0 || velocity == 64 { LIFT_NEUTRAL } else { velocity as f32 / 127.0 };
        // A key released while its note waits for a steal fade: keep its lift for the release.
        if !self.sustain {
            let waiting = self.voices.voices().iter().position(|v| {
                v.state == VoiceState::Stealing
                    && v.pending.is_some_and(|p| p.channel == channel && p.note == note && !p.released && !p.sustained)
            });
            if let Some(v) = waiting {
                self.dsp[v].pending_lift = lift;
            }
        }
        match self.voices.note_off_ex(channel, note, self.sustain) {
            NoteOffAction::None => {}
            NoteOffAction::Release(v) => {
                self.dsp[v].lift = lift;
                self.release_voice(v);
            }
            NoteOffAction::ReturnTo { voice: v, note: prev_note, velocity: prev_vel, retrigger, .. } => {
                if retrigger {
                    self.note_counter = self.note_counter.wrapping_add(1);
                    let seed = hash_seed(self.note_counter, prev_note as u32);
                    self.trigger_note_lfos(v, seed, true);
                    self.reseed_voice_randoms(v, seed);
                    let d = &mut self.dsp[v];
                    d.velocity.set_target(prev_vel, (SOURCE_FADE_S * self.sample_rate) as u32);
                    if self.values[ENV_EXT_PIDS[0].legato as usize] < 0.5 {
                        d.env.note_on_with(&self.adsr);
                    }
                    for (i, env) in d.mod_envs.iter_mut().enumerate() {
                        if self.values[ENV_EXT_PIDS[i + 1].legato as usize] < 0.5 {
                            env.note_on_with(&self.mod_adsr[i]);
                        }
                    }
                    d.gate_left = self.min_gate;
                    d.release_deferred = false;
                } else {
                    let d = &mut self.dsp[v];
                    d.velocity.set_target(prev_vel, (SOURCE_FADE_S * self.sample_rate) as u32);
                    d.gate_left = self.min_gate;
                    d.release_deferred = false;
                }
                self.start_glide(v, prev_note as f32, true, true);
            }
        }
        // Unless a newer note already owns the channel (its note-on came first).
        let newer = self
            .voices
            .voices()
            .iter()
            .any(|v| v.state == VoiceState::Held && !v.sustained && v.channel == channel && v.note != note);
        if !newer || !self.expr.is_per_note_channel(channel) {
            self.expr.note_off(channel, note);
        }
    }

    fn set_sustain(&mut self, on: bool) {
        if self.sustain && !on {
            let rel = self.release_ctx();
            let dsp = &mut self.dsp;
            let slots = &mut self.slots;
            self.voices.sustain_off(|v| release(&mut dsp[v], slots, v, rel));
        }
        self.sustain = on;
    }

    fn reseed_voice_randoms(&mut self, v: usize, seed: u32) {
        self.alt_flag = !self.alt_flag;
        let d = &mut self.dsp[v];
        d.note_alt = if self.alt_flag { 1.0 } else { 0.0 };
        d.note_rand = XorShift32::new(hash_seed(seed, 0x2A4D)).next_unipolar();
        d.note_rand2 = XorShift32::new(hash_seed(seed, 0x7B31)).next_unipolar();
        d.voice_seed = seed;
    }

    fn trigger_note_lfos(&mut self, v: usize, seed: u32, only_retrig: bool) {
        let lfo_cfgs: [LfoParams; NUM_LFOS] = std::array::from_fn(|i| self.lfo_params(i));
        for (i, cfg) in lfo_cfgs.iter().enumerate() {
            if cfg.mono && cfg.mode != LfoMode::Free {
                self.global_lfos[i].note_on_with(
                    hash_seed(seed, 0x1F00 + i as u32),
                    cfg,
                    Some(&self.lfo_curves[i]),
                    Some(&self.lfo_paths[i]),
                );
            }
        }
        let d = &mut self.dsp[v];
        let curves = &self.lfo_curves;
        let paths = &self.lfo_paths;
        for (i, lfo) in d.lfos.iter_mut().enumerate() {
            if !only_retrig || (!lfo_cfgs[i].mono && lfo_cfgs[i].mode != LfoMode::Free) {
                lfo.note_on_with(hash_seed(seed, 0x1F00 + i as u32), &lfo_cfgs[i], Some(&curves[i]), Some(&paths[i]));
            }
        }
    }

    fn start_voice(&mut self, v: usize, note: u8, velocity: f32) {
        self.note_counter = self.note_counter.wrapping_add(1);
        let seed = hash_seed(self.note_counter, note as u32);
        let sub_phase = match self.values[Pid::SubPhaseMode as usize] as u32 {
            1 => self.sub_last_voice.map_or(self.values[Pid::SubPhase as usize] as f64, |pv| self.dsp[pv].sub.phase()),
            2 => XorShift32::new(hash_seed(seed, 0x5B0B)).next_unipolar() as f64,
            _ => self.values[Pid::SubPhase as usize] as f64,
        };
        self.sub_last_voice = Some(v);
        let channel = self.voices.voice(v).channel;
        let ex = self.expr.voice(channel, note);
        self.trigger_note_lfos(v, seed, false);
        self.reseed_voice_randoms(v, seed);
        let d = &mut self.dsp[v];
        // Expression that arrived before the note-on applies from the first sample.
        d.pitch = ex.pitch;
        d.pitch_target = ex.pitch;
        d.pitch_left = 0;
        d.slide = ex.slide;
        d.pressure = ex.pressure;
        d.lift = LIFT_NEUTRAL;
        d.env.reset();
        d.env.note_on_with(&self.adsr);
        for (i, env) in d.mod_envs.iter_mut().enumerate() {
            env.reset();
            env.note_on_with(&self.mod_adsr[i]);
        }
        d.drift.note_on(seed, &self.drift_rates);
        d.prev_mod = ModOffsets::default();
        d.fade = 1.0;
        d.sub.set_phase(sub_phase);
        d.noise.ng[0].reset(seed);
        d.noise.ng[1].reset(hash_seed(seed, 0x5EED));
        d.noise.tilt[0].reset();
        d.noise.tilt[1].reset();
        d.velocity.reset(velocity);
        d.last_off = [0.0; 3];
        d.tz_off = [0.0; 3];
        d.last_mode = [None; 3];
        d.fm_prev = [0.0; 3];
        d.dc = [[[0.0; 2]; 2]; 3];
        d.dc_hold = [0; 3];
        d.fb_lp = [0.0; 3];
        d.sync_phase = 0.0;
        d.sync_pend = [[0.0; 3]; 3];
        d.scan_acc = [0.0; 3];
        d.os = false;
        d.os_send_split = false;
        d.rendered = false;
        d.dec = [[Decimator2x::default(); 2]; 3];
        d.dec4 = [[Decimator2x::default(); 2]; 3];
        d.os_n = 2;
        d.ultra_n = 0;
        d.os_ext = [0.0; 4];
        d.flt_hist = [[0.0; FLT_HIST]; 2];
        d.flt_wp = 0;
        d.gate_left = self.min_gate;
        d.release_deferred = false;
        d.flt_tail = 0;
        self.filters[v][0].reset();
        self.filters[v][1].reset();
        for (i, s) in self.slots.iter_mut().enumerate() {
            s.note_on(v, note, velocity, hash_seed(seed, i as u32 + 1));
        }
        self.noise_smp.note_on(v, note, velocity, hash_seed(seed, 0x0153));
    }

    /// Configure portamento / glide on voice `v` toward `target_note`.
    /// `overlapping` is true when another note was already held; `from_current` uses the voice's
    /// live `glide_note` instead of `last_note_midi`.
    fn start_glide(&mut self, v: usize, target_note: f32, overlapping: bool, from_current: bool) {
        let glide_time = self.values[Pid::GlideTime as usize];
        let glide_legato_only = self.values[Pid::GlideMode as usize] >= 0.5;
        let glide_rate = self.values[Pid::GlideType as usize] >= 0.5;
        let d = &mut self.dsp[v];
        let start = if from_current {
            d.glide_note
        } else if let Some(prev) = self.last_note_midi {
            prev
        } else {
            target_note
        };
        let should_glide =
            glide_time > 1e-6 && (!glide_legato_only || overlapping) && (start - target_note).abs() > 1e-6;
        if should_glide {
            let delta = target_note - start;
            let duration_s = if glide_rate { glide_time * (delta.abs() / 12.0) } else { glide_time };
            let samples = (duration_s * self.sample_rate).max(1.0);
            d.glide_note = start;
            d.glide_target = target_note;
            d.glide_step = delta / samples;
        } else {
            d.glide_note = target_note;
            d.glide_target = target_note;
            d.glide_step = 0.0;
        }
        self.last_note_midi = Some(target_note);
    }

    fn release_voice(&mut self, v: usize) {
        let rel = self.release_ctx();
        release(&mut self.dsp[v], &mut self.slots, v, rel);
    }

    /// All sound off: every voice fades out over ~2 ms and is freed.
    fn kill_all(&mut self) {
        self.voices.kill_all();
        self.sustain = false;
    }

    /// Render one control block (≤ 32 samples) into `out` (which is zero on entry).
    fn render_block(&mut self, out_l: &mut [f32], out_r: &mut [f32], block_offset: usize) {
        let len = out_l.len();
        let n = len as u32;
        let sr = self.sample_rate;
        // A4 reference as semitones from 440 Hz (one `log2` per block, none at the default).
        let a4_hz = self.values[Pid::TuneA4 as usize];
        let a4_semis = if a4_hz == 440.0 { 0.0 } else { 12.0 * (a4_hz / 440.0).log2() };

        // --- control-rate parameters -------------------------------------------------------
        for (w, word) in self.ramp_dirty.iter_mut().enumerate() {
            let mut bits = *word;
            while bits != 0 {
                let i = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let Some(s) = self.smooth.get_mut(i) else { continue };
                let r = s.advance(n);
                self.ramps[i] = r;
                if r.0 == r.1 && !s.is_ramping() {
                    *word &= !(1 << (i % 64));
                }
            }
        }
        let ramps = *self.ramps;
        let val = |p: Pid| ramps[p as usize].1;
        let ramp = |p: Pid| [ramps[p as usize].0, ramps[p as usize].1];
        // Slide/pressure one-pole for this block length; expression routing amounts.
        let kx = 1.0 - self.expr_decay.powi(len as i32);
        let slide_amt = ramp(Pid::SlideAmt);
        let pressure_amt = ramp(Pid::PressureAmt);
        let pressure_curve = val(Pid::PressureCurve) as u32;
        let amp_vel = val(Pid::AmpVel);
        let vel_gain = |v: f32| 1.0 - amp_vel + amp_vel * v;

        let on_targets = self.source_on_flags();
        let src_ramp_len = (SOURCE_FADE_S * sr) as u32;
        let mut on = [(0.0f32, 0.0f32); 5];
        for ((o, s), t) in on.iter_mut().zip(self.src_on.iter_mut()).zip(on_targets) {
            s.set_target(t, src_ramp_len);
            *o = s.advance(n);
        }
        let gated = |level: [f32; 2], g: (f32, f32)| [level[0] * g.0, level[1] * g.1];

        let quality = val(Pid::Quality) as u32;
        // Quality Ultra: 0 = off, else the whole-voice oversampling factor (2 or 4).
        let ultra_global = match val(Pid::QualityUltra) as u32 {
            0 => 0,
            1 => 2,
            _ => 4,
        };
        let interp = if quality == 0 { InterpMode::Linear } else { InterpMode::Hermite };
        let max_unison = if quality == 0 { 4 } else { 16 };

        let mut raw_osc_level = [[0.0f32; 2]; 3];
        let mut slot = [SlotBlock::default(); 3];
        for (i, (sb, ids)) in slot.iter_mut().zip(OSC_PIDS.iter()).enumerate() {
            raw_osc_level[i] = ramp(ids.level);
            let level = gated(raw_osc_level[i], on[i]);
            sb.on = level[0] > 0.0 || level[1] > 0.0;
            sb.level = level;
            sb.pan = val(ids.pan);
            sb.pos = ramp(ids.pos);
            sb.gr_pos = ramp(ids.gr_pos);
            sb.sp_pos = ramp(ids.sp_pos);
            sb.st_pos = ramp(ids.st_pos);
            sb.unison = (val(ids.unison) as u8).clamp(1, max_unison);
            sb.detune = val(ids.detune);
            sb.width = val(ids.width);
            let base_semi = val(ids.oct) * 12.0 + val(ids.semi) + val(ids.fine) * 0.01;
            sb.offset_semis = [base_semi, base_semi];
            sb.flt_dest = val(ids.flt) as u32;
            sb.flt_blend = val(ids.flt_blend);
            let wt_warp_mode = SpectralWarpMode::from_index(val(ids.wt_warp) as u32);
            let wt_warp_ramp = ramp(ids.wt_warp_amt);
            self.slots[i].wavetable_mut().set_warp(wt_warp_mode, wt_warp_ramp);
            let phase_warps = [
                PhaseWarpSlot {
                    mode: PhaseWarpMode::from_index(val(ids.warp1_mode) as u32),
                    amount: val(ids.warp1_amt),
                    ext: PhaseWarpExt::from_index(val(ids.warp1_ext) as u32),
                },
                PhaseWarpSlot {
                    mode: PhaseWarpMode::from_index(val(ids.warp2_mode) as u32),
                    amount: val(ids.warp2_amt),
                    ext: PhaseWarpExt::from_index(val(ids.warp2_ext) as u32),
                },
            ];
            self.slots[i].wavetable_mut().set_phase_warps(phase_warps);
            self.slots[i].granular_mut().set_tempo(self.transport.tempo_bpm as f32);
            self.slots[i].spectral_mut().set_tempo(self.transport.tempo_bpm as f32);
        }
        let osc_key: [OscKey; 3] = std::array::from_fn(|i| {
            let ids = &OSC_PIDS[i];
            OscKey { track: val(ids.keytrack) >= 0.5, lo: val(ids.key_lo) as u8, hi: val(ids.key_hi) as u8 }
        });
        // Hard sync of Osc 2 / 3 to Osc 1: per-sample path for the voices.
        // An osc that only modulates (not heard) stays synced too, so its timbre doesn't change
        // when its level reaches 0.
        let used = |s: usize| FM_ROUTES.iter().any(|r| r.src == s && self.values[r.pid as usize] != 0.0);
        let sync = [
            false,
            val(Pid::Osc2Sync) >= 0.5 && (slot[1].on || used(1)),
            val(Pid::Osc3Sync) >= 0.5 && (slot[2].on || used(2)),
        ];
        let raw_sub_level = ramp(Pid::SubLevel);
        let sub_level = gated(raw_sub_level, on[SRC_SUB]);
        let sub_on = sub_level[0] > 0.0 || sub_level[1] > 0.0;
        let sub_shape = match val(Pid::SubShapeX) as u32 {
            1 => SubShape::RoundRect,
            2 => SubShape::Pulse,
            _ => SubShape::from_index(val(Pid::SubShape) as u32),
        };
        // Sub pitch relative to its source (Osc 1 or the note): octave + coarse, semitones.
        let sub_oct = ((if val(Pid::SubOct) >= 0.5 { -2 } else { -1 }) + val(Pid::SubOctShift) as i32).clamp(-4, 4);
        // Source / sub frequency ratio of the octave alone: an exact power of two.
        let sub_oct_div = 2.0f32.powi(-sub_oct);
        let sub_coarse = ramp(Pid::SubCoarse);
        let sub_track_osc1 = val(Pid::SubTrack) < 0.5;
        let (sub_gl, sub_gr) = pan_gains(val(Pid::SubPan));
        let sub_flt = val(Pid::SubFlt) as u32;
        let sub_flt_blend = val(Pid::SubFltBlend);
        let raw_noise_level = ramp(Pid::NoiseLevel);
        let noise_level = gated(raw_noise_level, on[SRC_NOISE]);
        let noise_on = noise_level[0] > 0.0 || noise_level[1] > 0.0;
        let noise_color = NoiseColor::from_index(val(Pid::NoiseColor) as u32);
        let noise_tone = ramp(Pid::NoiseTone);
        let noise_stereo = val(Pid::NoiseStereo) >= 0.5;
        let (noise_gl, noise_gr) = pan_gains(val(Pid::NoisePan));
        let noise_flt = val(Pid::NoiseFlt) as u32;
        let noise_flt_blend = val(Pid::NoiseFltBlend);
        // Noise sample mode: only with a sample installed (the silent placeholder has 1 frame),
        // so a load still fading in or a missing file keeps the noise color.
        let noise_smp = val(Pid::NoiseSmp) >= 0.5 && self.noise_smp.map().zone(0).sample.len() > 1;
        let noise_smp_kt = val(Pid::NoiseSmpKt) >= 0.5;
        let noise_smp_st = val(Pid::NoiseSmpPitch) + ramp(Pid::NoiseSmpFine)[1] * 0.01;
        if noise_smp {
            let st = SampleSettings {
                loop_mode: if val(Pid::NoiseSmpOneShot) >= 0.5 { LoopMode::Off } else { LoopMode::Forward },
                start: val(Pid::NoiseSmpStart),
                start_rand: val(Pid::NoiseSmpRand),
                ..SampleSettings::default()
            };
            if *self.noise_smp.settings() != st {
                self.noise_smp.set_settings(st);
            }
        }
        let gain = ramp(Pid::Gain);
        let drift_amt = ramp(Pid::Drift);

        // Filter 1 & 2 control-rate parameters (zero cost when both are off and settled).
        let flt_targets = self.filter_on_flags();
        let flt_fade = (SOURCE_FADE_S * sr).round().max(1.0) as u32;
        let mut flt_on_ramp = [[0.0f32; 2]; 2];
        for ((r, s), t) in flt_on_ramp.iter_mut().zip(self.flt_on.iter_mut()).zip(flt_targets) {
            if (s.target() - t).abs() > 1e-6 {
                s.set_target(t, flt_fade);
            }
            let (start, end) = s.advance(len as u32);
            *r = [start, end];
        }
        let flt_active = [
            flt_on_ramp[0][0] > 1e-5 || flt_on_ramp[0][1] > 1e-5,
            flt_on_ramp[1][0] > 1e-5 || flt_on_ramp[1][1] > 1e-5,
        ];
        let flt_any = flt_active[0] || flt_active[1];
        // Split overrides Serial/Parallel; its bus feeding follows Serial (a "Both" source enters once).
        // Switching it while a filter runs dips the filtered signal to 0 over half the source fade,
        // switches topology with cleared filter memories (the other topology's states don't fit),
        // and fades back in. No cost while not switching.
        let split_target = val(Pid::FltSplit) >= 0.5;
        if self.was_idle {
            self.flt_split = split_target;
            self.split_dip.reset(1.0);
        } else if !flt_any {
            // No filter runs: switch at once; a dip cut short by the filters fading off ramps back.
            self.flt_split = split_target;
            if self.split_dip.target() < 1.0 {
                self.split_dip.set_target(1.0, flt_fade / 2);
            }
        } else if split_target != self.flt_split {
            if self.split_dip.value() <= 0.0 {
                self.flt_split = split_target;
                for v in 0..MAX_VOICES {
                    if self.voices.voice(v).state != VoiceState::Free {
                        for f in self.filters[v].iter_mut() {
                            f.reset();
                        }
                    }
                }
                self.split_dip.set_target(1.0, flt_fade / 2);
            } else {
                self.split_dip.set_target(0.0, flt_fade / 2);
            }
        } else if self.split_dip.target() < 1.0 {
            self.split_dip.set_target(1.0, flt_fade / 2);
        }
        let (dip0, dip1) = self.split_dip.advance(len as u32);
        let split_dip = (dip0 < 1.0 || dip1 < 1.0).then_some([dip0, dip1]);
        // Switching a carrier's FM mode while its routes play dips their amounts to 0 over half
        // the source fade, switches, and fades back in (the same amounts mean a phase offset in
        // PM/FM and a gain in AM, so a hard switch would step). No cost while not switching.
        let mut mode_dip = [[1.0f32; 2]; 3];
        for (dst, md) in mode_dip.iter_mut().enumerate() {
            let target = FmMode::from_index(val(FM_MODE_PIDS[dst]) as u32);
            let pending = target != self.fm_mode[dst] || self.mode_dip[dst].value() < 1.0;
            // Routes into `dst`: its FM route parameters (filter sources only while that filter
            // runs) and the mod-matrix targets that add to them per voice.
            let routed = pending
                && (FM_ROUTES.iter().any(|r| {
                    r.dst == dst
                        && ramp(r.pid) != [0.0, 0.0]
                        && SRC_FLT.iter().position(|&s| s == r.src).is_none_or(|f| flt_active[f])
                }) || FM_MOD_TARGETS.iter().any(|&(t, _, d)| d == dst && self.mod_matrix.targets(t)));
            let dip = &mut self.mode_dip[dst];
            if self.was_idle || !routed {
                self.fm_mode[dst] = target;
                dip.reset(1.0);
            } else if target != self.fm_mode[dst] {
                if dip.value() <= 0.0 {
                    self.fm_mode[dst] = target;
                    dip.set_target(1.0, flt_fade / 2);
                } else {
                    dip.set_target(0.0, flt_fade / 2);
                }
            } else if dip.target() < 1.0 {
                dip.set_target(1.0, flt_fade / 2);
            }
            let (d0, d1) = dip.advance(len as u32);
            *md = [d0, d1];
        }
        let flt_split = self.flt_split;
        self.was_idle = false;
        let flt_parallel = !flt_split && val(Pid::FltRouting) >= 0.5;
        // Split: only F1's left and F2's right are heard, so each filter runs one channel.
        let (f1_ch, f2_ch) =
            if flt_split { (Channels::Left, Channels::Right) } else { (Channels::Both, Channels::Both) };
        let flt_cfg = [0, 1].map(|f| {
            let p = FLT_PIDS[f];
            let base_kind = FilterType::from_index(val(p.kind) as u32)
                .with_slope(FilterSlope::from_index(val(p.slope) as u32))
                .with_pair(val(p.pair) as u32);
            let kind = FilterExtType::from_index(val(p.ext_type) as u32).resolve(base_kind);
            FltCfg {
                kind,
                cutoff: ramp(p.cutoff),
                res: ramp(p.res),
                drive: ramp(p.drive),
                env: ramp(p.env),
                keytrk: ramp(p.keytrk),
                mix: ramp(p.mix),
                spread: ramp(p.spread),
                fat: ramp(p.fat),
                stage_sat: ramp(p.stage_sat),
                gain: ramp(p.gain),
                offset: ramp(p.offset),
                morph: ramp(p.morph),
                level: ramp(p.level),
                clean: val(p.clean) >= 0.5,
            }
        });
        let untie_dip = dip_switch(
            &mut self.flt_untie_state,
            flt_any && val(Pid::FltEnvUntie) >= 0.5,
            &mut self.untie_dip,
            flt_fade / 2,
            self.was_idle || !flt_any,
            len,
        );
        let untie_flt = self.flt_untie_state && flt_any;
        let untie_dip = (untie_dip != [1.0, 1.0] && flt_any).then_some(untie_dip);
        // Direct Out: sources routed to Direct skip the FX rack, so the voice must separate them
        // even while no filter runs.
        let any_direct = (0..3).any(|i| slot[i].on && slot[i].flt_dest == 3)
            || (sub_on && sub_flt == 3)
            || (noise_on && noise_flt == 3);
        let direct_dip = dip_switch(
            &mut self.direct_on,
            val(Pid::DirectOut) >= 0.5,
            &mut self.direct_dip,
            flt_fade / 2,
            self.was_idle || !any_direct,
            len,
        );
        let direct_out = self.direct_on && any_direct;
        // While switching, the Direct sources are dipped on both sides of the switch.
        let direct_dip = (direct_dip != [1.0, 1.0] && any_direct).then_some(direct_dip);
        let route_any = flt_any || direct_out || direct_dip.is_some();
        if direct_out {
            for ch in self.direct_acc.iter_mut() {
                ch[..len].fill(0.0);
            }
        }
        const OSC_BLEND_TGTS: [ModTarget; 3] =
            [ModTarget::Osc1FltBlend, ModTarget::Osc2FltBlend, ModTarget::Osc3FltBlend];
        let oscs_split_flt = route_any
            && (slot[0].flt_dest != slot[1].flt_dest
                || slot[0].flt_dest != slot[2].flt_dest
                || (0..3).any(|i| {
                    slot[i].flt_dest == 2
                        && ((slot[i].flt_blend - 0.5).abs() > 1e-6 || self.mod_matrix.targets(OSC_BLEND_TGTS[i]))
                }));

        // FM / PM / AM routes: amount ramps per [modulator][carrier]; which modulators are used.
        let mut fm = FmBlock::default();
        for r in FM_ROUTES {
            let mut a = ramp(r.pid);
            // A filter route follows its filter's on/off fade (click-free), and is skipped while
            // that filter is off, which keeps the no-FM fast path.
            if let Some(f) = SRC_FLT.iter().position(|&s| s == r.src) {
                if !flt_active[f] {
                    continue;
                }
                a = [a[0] * flt_on_ramp[f][0], a[1] * flt_on_ramp[f][1]];
            }
            let md = mode_dip[r.dst];
            if md != [1.0, 1.0] {
                a = [a[0] * md[0], a[1] * md[1]];
            }
            if a[0] != 0.0 || a[1] != 0.0 {
                fm.amt[r.src][r.dst] = a;
                fm.used[r.src] = true;
                fm.any = true;
                // Upward routes and feedback read an osc that renders later in the 3 → 2 → 1
                // order: only the per-sample path can feed them.
                fm.interleave |= r.src < 3 && r.src <= r.dst;
            }
        }
        // Pitch quantizer (#92): snaps each osc's pitch modulation; inactive when Off or amount 0.
        let scan_rate = [Pid::Osc1Scan, Pid::Osc2Scan, Pid::Osc3Scan].map(val);
        let pq: [PitchQuant; 3] = [
            PitchQuant::new(val(Pid::Osc1PqScale) as u32, val(Pid::Osc1PqAmt)),
            PitchQuant::new(val(Pid::Osc2PqScale) as u32, val(Pid::Osc2PqAmt)),
            PitchQuant::new(val(Pid::Osc3PqScale) as u32, val(Pid::Osc3PqAmt)),
        ];
        fm.mode = self.fm_mode;
        fm.dip = mode_dip;
        fm.sync = sync;
        if sync[1] || sync[2] {
            fm.any = true;
            fm.interleave = true;
        }
        // Modulator-driven phase warps: their base amounts; each voice adds its matrix offsets
        // and keeps those of wavetable carriers (see `FmBlock::set_warps`).
        let mut warp_base = [[WarpRoute::default(); 2]; 3];
        let mut warp_any = false;
        for (s, row) in warp_base.iter_mut().enumerate() {
            let ids = &OSC_PIDS[s];
            for (k, (ext, amt)) in
                [(ids.warp1_ext, ids.warp1_amt), (ids.warp2_ext, ids.warp2_amt)].into_iter().enumerate()
            {
                if let Some((kind, src)) = PhaseWarpExt::from_index(val(ext) as u32).mod_driven() {
                    row[k] = WarpRoute { kind: Some(kind), src: warp_src(src), amt: ramp(amt) };
                    warp_any = true;
                }
            }
        }

        // Modulation system (M5a): zero cost when no active routes exist.
        let mod_active = self.mod_matrix.active_count() > 0;
        let lfo_cfgs = if mod_active {
            std::array::from_fn::<LfoParams, NUM_LFOS, _>(|i| {
                let p = LFO_PIDS[i];
                let base_shape = LfoShape::from_index(val(p.shape) as u32);
                let shape = LfoExtShape::from_index(val(p.ext_shape) as u32).resolve(base_shape);
                LfoParams {
                    shape,
                    mode: LfoMode::from_index(val(p.mode) as u32),
                    sync: val(p.sync) >= 0.5,
                    rate_hz: val(p.rate),
                    sync_div: val(p.div) as usize,
                    phase_offset: val(p.phase),
                    delay_s: val(p.delay),
                    rise_s: val(p.rise),
                    smooth: val(p.smooth),
                    dir: LfoDir::from_index(val(p.dir) as u32),
                    mono: val(p.mono) >= 0.5,
                    anchor: val(p.anchor) >= 0.5,
                    hi: val(LFO_HI_PIDS[i]) >= 0.5,
                }
            })
        } else {
            [LfoParams::default(); NUM_LFOS]
        };
        let bpm =
            if self.transport.tempo_bpm.is_finite() { self.transport.tempo_bpm.clamp(20.0, 400.0) } else { 120.0 };
        // Advance host beat position by `block_offset` so synced Free LFOs never staircase at host buffer rate,
        // and fall back to free-running at `bpm` when the host transport is stopped.
        let block_beats = if self.transport.playing {
            self.transport.beat_position.map(|b| b + block_offset as f64 * (bpm / 60.0) / sr as f64)
        } else {
            None
        };
        // LFO Rate Scale for tempo-synced LFOs (free rates are scaled in `lfo_params`).
        let lfo_scale = val(Pid::LfoScale) as f64;
        let (lfo_bpm, lfo_beats) = (bpm * lfo_scale, block_beats.map(|b| b * lfo_scale));
        // Global voice control: per-note random amounts.
        let (pan_rand, det_rand) = (val(Pid::VoicePanRand), val(Pid::VoiceDetuneRand));
        let (cut_rand, env_rand) = (val(Pid::VoiceCutoffRand), val(Pid::VoiceEnvRand));
        let mut global_lfo_start = [0.0f32; NUM_LFOS];
        let mut global_lfo_val = [0.0f32; NUM_LFOS];
        let mut global_lfo_start_y = [0.0f32; NUM_LFOS];
        let mut global_lfo_val_y = [0.0f32; NUM_LFOS];
        let mut macro_val = [0.0f32; 8];
        let cc_coef = 1.0 - (-(len as f32) / (CC_SMOOTH_S * sr)).exp();
        let primed = self.cc_primed;
        let smooth =
            |y: &mut f32, target: f32| *y = if primed { flush_tiny(*y + (target - *y) * cc_coef) } else { target };
        for (i, y) in self.cc_smooth.iter_mut().enumerate() {
            smooth(y, self.expr.cc(val(CC_NUM_PIDS[i]) as u8));
        }
        smooth(&mut self.mod_wheel_smooth, self.expr.mod_wheel());
        self.cc_primed = true;
        let mod_wheel = self.mod_wheel_smooth;
        let cc_val = self.cc_smooth;
        let global_bend = self.expr.global_bend();
        let bend_norm_inv =
            1.0 / if self.expr.mpe() { val(Pid::MpeBendRange).max(1.0) } else { val(Pid::BendRange).max(1.0) };
        let voice_limit = (val(Pid::VoiceLimit) as usize).clamp(1, MAX_VOICES);
        let active_voice_ratio = (self.active_voices() as f32 / voice_limit as f32).clamp(0.0, 1.0);
        if mod_active {
            for (m, pid) in macro_val.iter_mut().zip(MACRO_PIDS) {
                *m = val(pid);
            }
            // Evaluate global-source rate modulation (Macros, ModWheel, PitchBend) for Free / Mono LFOs.
            let mut gsrc = ModSourceValues::default();
            gsrc.v[ModSource::Macro1 as usize..ModSource::Macro1 as usize + 8].copy_from_slice(&macro_val);
            gsrc.v[ModSource::ModWheel as usize] = mod_wheel;
            gsrc.v[ModSource::PitchBend as usize] = global_bend;
            gsrc.v[ModSource::ActiveVoices as usize] = active_voice_ratio;
            gsrc.v[ModSource::Fixed as usize] = 1.0;
            gsrc.set_ccs(cc_val);
            self.update_lfo_points(&gsrc);
            let slew_opt = if self.mod_matrix.any_slew() { Some(&mut self.lfo_mod_slew) } else { None };
            let gmod = self.mod_matrix.evaluate_with_slew(&gsrc, 0x670B_A101, slew_opt, len as f32 / sr);
            let rate_targets = LFO_RATE_TARGETS;
            for i in 0..NUM_LFOS {
                if self.mod_matrix.lfo_used(i) && (lfo_cfgs[i].mode == LfoMode::Free || lfo_cfgs[i].mono) {
                    global_lfo_start[i] = self.global_lfos[i].value();
                    global_lfo_start_y[i] = self.global_lfos[i].value_y();
                    let mut cfg = lfo_cfgs[i];
                    let rmod = gmod.get(rate_targets[i]);
                    if rmod != 0.0 {
                        cfg.rate_hz = (cfg.rate_hz * fast_exp2(rmod * 3.0)).clamp(0.02, 40.0);
                    }
                    let (vx, vy) = self.global_lfos[i].advance_full(
                        &cfg,
                        Some(&self.lfo_curves[i]),
                        Some(&self.lfo_paths[i]),
                        sr,
                        len,
                        lfo_bpm,
                        lfo_beats,
                    );
                    global_lfo_val[i] = vx;
                    global_lfo_val_y[i] = vy;
                }
            }
        }

        // --- voices --------------------------------------------------------------------------
        let meter_on = self.meter_on;
        if meter_on {
            for ch in self.meter_acc.iter_mut().flatten() {
                ch[..len].fill(0.0);
            }
        }
        // FX bus sends: per bus and source (Osc 1–3, Sub, Noise) a gain ramp over the block.
        let mut send = [[[0.0f32; 2]; SEND_SLOTS]; 2];
        for (b, row) in send.iter_mut().enumerate() {
            for (s, g) in row.iter_mut().take(5).enumerate() {
                *g = ramp(BUS_SENDS[b][s]);
            }
            // Filter sends only while their filter runs (its output is silent otherwise).
            for f in 0..2 {
                if flt_active[f] {
                    // Follows the filter's on/off fade (its output fades to the dry input).
                    let [g0, g1] = ramp(BUS_FLT_SENDS[b][f]);
                    row[SEND_FLT[f]] = [g0 * flt_on_ramp[f][0], g1 * flt_on_ramp[f][1]];
                }
            }
        }
        let sends_of = |s: usize| (0..2).any(|b| send[b][s] != [0.0, 0.0]);
        let osc_send_any = (0..3).any(sends_of);
        let sn_send = [sends_of(SRC_SUB), sends_of(SRC_NOISE)];
        let bus_send_on = [0, 1].map(|b| send[b].iter().any(|g| *g != [0.0, 0.0]));
        for (b, on) in bus_send_on.iter().enumerate() {
            if *on || self.bus_tail[b] > 0 {
                for ch in self.bus_acc[b].iter_mut() {
                    ch[..len].fill(0.0);
                }
            }
        }
        let mut vl = [0.0f32; CONTROL_BLOCK];
        let mut vr = [0.0f32; CONTROL_BLOCK];
        let mut tmp2 = [0.0f32; CONTROL_BLOCK];
        for v in 0..MAX_VOICES {
            let info = *self.voices.voice(v);
            if info.state == VoiceState::Free {
                continue;
            }
            let stealing = info.state == VoiceState::Stealing;
            let no_phase = [0, 1, 2].map(|s| !self.slots[s].voice_kind(v).has_phase());
            let mut fm = if fm.any && no_phase.iter().any(|x| *x) {
                fm.for_voice(no_phase, [slot[0].on, slot[1].on, slot[2].on])
            } else {
                fm
            };
            let d = &mut self.dsp[v];
            let (f0, f1) = if stealing {
                let f0 = d.fade;
                d.fade = (d.fade - self.fade_step * n as f32).max(0.0);
                (f0, d.fade)
            } else {
                (1.0, 1.0)
            };
            let (vel0, vel1) = d.velocity.advance(n);

            // Expression: pitch ramps linearly across the block; slide/pressure one-pole. A voice
            // being stolen keeps its last values: its channel may already carry the next note's
            // initial bend/slide/pressure, which must not sweep the fading note.
            let ex = if stealing {
                VoiceExpr { pitch: d.pitch, slide: d.slide, pressure: d.pressure }
            } else {
                self.expr.voice(info.channel, info.note)
            };
            let ep0 = d.pitch;
            if ex.pitch != d.pitch_target {
                d.pitch_target = ex.pitch;
                d.pitch_left = CONTROL_BLOCK as u32;
                d.pitch_step = (ex.pitch - d.pitch) / CONTROL_BLOCK as f32;
            }
            if d.pitch_left as usize <= len {
                d.pitch = d.pitch_target;
                d.pitch_left = 0;
            } else {
                d.pitch += d.pitch_step * len as f32;
                d.pitch_left -= len as u32;
            }
            let ep1 = d.pitch;
            let base_note = info.note as f32;
            let g0 = d.glide_note;
            if d.glide_step != 0.0 && !stealing {
                let next = g0 + d.glide_step * len as f32;
                if (d.glide_step > 0.0 && next >= d.glide_target) || (d.glide_step < 0.0 && next <= d.glide_target) {
                    d.glide_note = d.glide_target;
                    d.glide_step = 0.0;
                } else {
                    d.glide_note = next;
                }
            }
            let g1 = d.glide_note;
            let glide_off = [g0 - base_note, g1 - base_note];
            let (p0, p1) = (ep0 + glide_off[0], ep1 + glide_off[1]);
            let s0 = d.slide;
            d.slide += (ex.slide - d.slide) * kx;
            let q0 = d.pressure;
            d.pressure += (ex.pressure - d.pressure) * kx;
            let (s1, q1) = (d.slide, d.pressure);
            let voice_bend0 = (ep0 * bend_norm_inv).clamp(-1.0, 1.0);
            let voice_bend1 = (ep1 * bend_norm_inv).clamp(-1.0, 1.0);

            let voice_vel0 = match &self.vel_curve {
                Some(lut) => 0.5 * (lut.eval(vel0.clamp(0.0, 1.0)) + 1.0),
                None => vel0,
            };
            let voice_vel1 = match &self.vel_curve {
                Some(lut) => 0.5 * (lut.eval(vel1.clamp(0.0, 1.0)) + 1.0),
                None => vel1,
            };
            let voice_idx_norm =
                if voice_limit > 1 { (v as f32 / (voice_limit - 1) as f32).clamp(0.0, 1.0) } else { 0.0 };

            let e0 = d.env.value();
            // Seed block-0 `prev` before advancing Env1 so Env1 timing modulation works from sample 0.
            let keytrk_val = if mod_active {
                match &self.note_curve {
                    Some(lut) => lut.eval((info.note as f32 / 127.0).clamp(0.0, 1.0)),
                    None => ((info.note as f32 - 60.0) * (1.0 / 48.0)).clamp(-1.0, 1.0),
                }
            } else {
                0.0
            };
            let prev = if mod_active {
                if !d.rendered {
                    let mut init_src = ModSourceValues::default();
                    init_src.v[ModSource::Env1 as usize] = e0;
                    for (i, src) in MOD_ENV_SOURCES.iter().enumerate() {
                        if self.mod_matrix.env_used(i) {
                            init_src.v[*src as usize] = d.mod_envs[i].value();
                        }
                    }
                    init_src.set_ccs(cc_val);
                    for i in 0..NUM_LFOS {
                        if self.mod_matrix.lfo_used(i) {
                            let (vx, vy) = if lfo_cfgs[i].mode == LfoMode::Free || lfo_cfgs[i].mono {
                                (global_lfo_start[i], global_lfo_start_y[i])
                            } else {
                                (d.lfos[i].value(), d.lfos[i].value_y())
                            };
                            init_src.v[LFO_SOURCES[i] as usize] = vx;
                            init_src.v[LFO_Y_SOURCES[i] as usize] = vy;
                        }
                    }
                    init_src.v[ModSource::Macro1 as usize..ModSource::Macro1 as usize + 8].copy_from_slice(&macro_val);
                    init_src.v[ModSource::Velocity as usize] = voice_vel0;
                    init_src.v[ModSource::Keytrack as usize] = keytrk_val;
                    init_src.v[ModSource::Random as usize] = d.note_rand;
                    init_src.v[ModSource::Random2 as usize] = d.note_rand2;
                    init_src.v[ModSource::Alt1 as usize] = d.note_alt;
                    init_src.v[ModSource::Alt2 as usize] = 1.0 - d.note_alt;
                    init_src.v[ModSource::ActiveVoices as usize] = active_voice_ratio;
                    init_src.v[ModSource::VoiceIndex as usize] = voice_idx_norm;
                    init_src.v[ModSource::Fixed as usize] = 1.0;
                    init_src.v[ModSource::ModWheel as usize] = mod_wheel;
                    init_src.v[ModSource::PitchBend as usize] = voice_bend0;
                    init_src.v[ModSource::Aftertouch as usize] = q0;
                    init_src.v[ModSource::Slide as usize] = s0;
                    init_src.v[ModSource::Lift as usize] = d.lift;
                    let seq_m = self.arp.mod_lanes();
                    init_src.v[ModSource::SeqMod1 as usize] = seq_m[0];
                    init_src.v[ModSource::SeqMod2 as usize] = seq_m[1];
                    self.mod_matrix.init_slew_state(&init_src, d.voice_seed, &mut self.mod_slew[v]);
                    self.mod_matrix.evaluate_with_slew(&init_src, d.voice_seed, None, 0.0)
                } else {
                    d.prev_mod
                }
            } else {
                ModOffsets::default()
            };
            // Envelope time factor of this note, in octaves (0 = as set).
            let r_env = if env_rand > 0.0 {
                (XorShift32::new(hash_seed(d.voice_seed, 0xE27F)).next_unipolar() * 2.0 - 1.0) * env_rand
            } else {
                0.0
            };
            let e1 = if r_env != 0.0 || (mod_active && self.mod_matrix.env_time_modulated(0)) {
                let [ta, td, tr] = ENV_TIME_TARGETS[0];
                let c = self.adsr.scaled(
                    fast_exp2((prev.get(ta) * 2.0).clamp(-4.0, 4.0) + r_env),
                    fast_exp2((prev.get(td) * 2.0).clamp(-4.0, 4.0) + r_env),
                    fast_exp2((prev.get(tr) * 2.0).clamp(-4.0, 4.0) + r_env),
                    sr,
                );
                d.env.advance(&c, len)
            } else {
                d.env.advance(&self.adsr, len)
            };

            // Evaluate M5a/Wave1B modulation matrix for this voice (skipped completely when empty).
            let (m0, m1) = if mod_active {
                let mut src = ModSourceValues::default();
                src.v[ModSource::Env1 as usize] = e1;
                for (i, s) in MOD_ENV_SOURCES.iter().enumerate() {
                    if self.mod_matrix.env_used(i) {
                        src.v[*s as usize] = if r_env != 0.0 || self.mod_matrix.env_time_modulated(i + 1) {
                            let [ta, td, tr] = ENV_TIME_TARGETS[i + 1];
                            let c = self.mod_adsr[i].scaled(
                                fast_exp2((prev.get(ta) * 2.0).clamp(-4.0, 4.0) + r_env),
                                fast_exp2((prev.get(td) * 2.0).clamp(-4.0, 4.0) + r_env),
                                fast_exp2((prev.get(tr) * 2.0).clamp(-4.0, 4.0) + r_env),
                                sr,
                            );
                            d.mod_envs[i].advance(&c, len)
                        } else {
                            d.mod_envs[i].advance(&self.mod_adsr[i], len)
                        };
                    }
                }
                src.set_ccs(cc_val);
                let rate_targets = LFO_RATE_TARGETS;
                for i in 0..NUM_LFOS {
                    if self.mod_matrix.lfo_used(i) {
                        let (vx, vy) = if lfo_cfgs[i].mode == LfoMode::Free || lfo_cfgs[i].mono {
                            (global_lfo_val[i], global_lfo_val_y[i])
                        } else {
                            let mut cfg = lfo_cfgs[i];
                            let rmod = prev.get(rate_targets[i]);
                            if rmod != 0.0 {
                                cfg.rate_hz = (cfg.rate_hz * fast_exp2(rmod * 3.0)).clamp(0.02, 40.0);
                            }
                            d.lfos[i].advance_full(
                                &cfg,
                                Some(&self.lfo_curves[i]),
                                Some(&self.lfo_paths[i]),
                                sr,
                                len,
                                lfo_bpm,
                                lfo_beats,
                            )
                        };
                        src.v[LFO_SOURCES[i] as usize] = vx;
                        src.v[LFO_Y_SOURCES[i] as usize] = vy;
                    }
                }
                src.v[ModSource::Macro1 as usize..ModSource::Macro1 as usize + 8].copy_from_slice(&macro_val);
                src.v[ModSource::Velocity as usize] = voice_vel1;
                src.v[ModSource::Keytrack as usize] = keytrk_val;
                src.v[ModSource::Random as usize] = d.note_rand;
                src.v[ModSource::Random2 as usize] = d.note_rand2;
                src.v[ModSource::Alt1 as usize] = d.note_alt;
                src.v[ModSource::Alt2 as usize] = 1.0 - d.note_alt;
                src.v[ModSource::ActiveVoices as usize] = active_voice_ratio;
                src.v[ModSource::VoiceIndex as usize] = voice_idx_norm;
                src.v[ModSource::Fixed as usize] = 1.0;
                src.v[ModSource::ModWheel as usize] = mod_wheel;
                src.v[ModSource::PitchBend as usize] = voice_bend1;
                src.v[ModSource::Aftertouch as usize] = q1;
                src.v[ModSource::Slide as usize] = s1;
                src.v[ModSource::Lift as usize] = d.lift;
                let seq_m = self.arp.mod_lanes();
                src.v[ModSource::SeqMod1 as usize] = seq_m[0];
                src.v[ModSource::SeqMod2 as usize] = seq_m[1];

                let slew_opt = if self.mod_matrix.any_slew() { Some(&mut self.mod_slew[v]) } else { None };
                let cur = self.mod_matrix.evaluate_with_slew(&src, d.voice_seed, slew_opt, len as f32 / sr);
                d.prev_mod = cur;
                (prev, cur)
            } else {
                (ModOffsets::default(), ModOffsets::default())
            };

            // Pressure → level boost up to +6 dB; strike (velocity) → level; optional ModMatrix AmpLevel.
            let press0 = 1.0 + pressure_amt[0] * curve(pressure_curve, q0);
            let press1 = 1.0 + pressure_amt[1] * curve(pressure_curve, q1);
            let amp_mod0 = if mod_active { (1.0 + m0.get(ModTarget::AmpLevel)).clamp(0.0, 2.0) } else { 1.0 };
            let amp_mod1 = if mod_active { (1.0 + m1.get(ModTarget::AmpLevel)).clamp(0.0, 2.0) } else { 1.0 };
            let pre_vca0 = e0 * vel_gain(voice_vel0) * press0 * amp_mod0;
            let pre_vca1 = e1 * vel_gain(voice_vel1) * press1 * amp_mod1;
            let a0 = pre_vca0 * f0;
            let a1 = pre_vca1 * f1;
            // Slide → wavetable position offset (bipolar around 0.5).
            let pos_off = [slide_amt[0] * (s0 - 0.5) * 2.0, slide_amt[1] * (s1 - 0.5) * 2.0];
            d.gate_left = d.gate_left.saturating_sub(n);
            let deferred_release = d.gate_left == 0 && d.release_deferred;

            let env_active = a0 != 0.0 || a1 != 0.0;
            let tail_run = untie_flt && d.flt_tail > 0;
            if env_active || tail_run {
                let (vl, vr) = (&mut vl[..len], &mut vr[..len]);
                vl.fill(0.0);
                vr.fill(0.0);
                // Microtuning and the A4 reference shift the note (in semitones); both are exactly 0
                // by default, so plain 12-TET at 440 Hz renders as before.
                // This note's random offsets, each −amount..amount.
                let seed = d.voice_seed;
                let rnd = |salt: u32, amt: f32| {
                    if amt > 0.0 {
                        (XorShift32::new(hash_seed(seed, salt)).next_unipolar() * 2.0 - 1.0) * amt
                    } else {
                        0.0
                    }
                };
                let (r_pan, r_cut) = (rnd(0x9A17, pan_rand), rnd(0xC07F, cut_rand));
                let note = info.note as f32
                    + tune_semis(self.tuning.as_deref(), info.note, a4_semis)
                    + rnd(0xDE70, det_rand) * 0.5;
                let (mut f1_l, mut f1_r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                let (mut f2_l, mut f2_r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                let (mut dir_l, mut dir_r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);

                if env_active {
                    // Apply per-voice modulation offsets to oscillator slots, sub, noise, and FM when active.
                    // Levels are modulated before multiplying by the 5 ms `on` fade so 0-level sources
                    // can be opened by modulation and switching a source off never clicks.
                    let mut slot_v = slot;
                    let mut sub_level_v = sub_level;
                    let mut sub_on_v = sub_on;
                    let mut sub_gl_v = sub_gl;
                    let mut sub_gr_v = sub_gr;
                    let mut noise_level_v = noise_level;
                    let mut noise_on_v = noise_on;
                    let mut noise_tone_v = noise_tone;
                    let mut noise_gl_v = noise_gl;
                    let mut noise_gr_v = noise_gr;
                    if r_pan != 0.0 {
                        for sb in slot_v.iter_mut() {
                            sb.pan = (sb.pan + r_pan).clamp(-1.0, 1.0);
                        }
                        (sub_gl_v, sub_gr_v) = pan_gains((val(Pid::SubPan) + r_pan).clamp(-1.0, 1.0));
                        (noise_gl_v, noise_gr_v) = pan_gains((val(Pid::NoisePan) + r_pan).clamp(-1.0, 1.0));
                    }
                    // Per-osc keytrack (off = pitch fixed at C4 + offsets) and key range (outside = muted
                    // in the mix like level 0; the osc still runs if it modulates another one). The range
                    // applies at once on a voice's first block, and fades over 5 ms when it changes later
                    // (range edited, or a legato note crossing its edge).
                    let key_step = len as f32 / (SOURCE_FADE_S * sr).round().max(1.0);
                    let mut key_g = [(1.0f32, 1.0f32); 3];
                    for (s, sb) in slot_v.iter_mut().enumerate() {
                        if !osc_key[s].track {
                            // Cancel the key and the glide offset; bend (MPE pitch) still applies.
                            sb.offset_semis[0] += 60.0 - note - glide_off[0];
                            sb.offset_semis[1] += 60.0 - note - glide_off[1];
                        }
                        let target = if osc_key[s].contains(info.note) { 1.0 } else { 0.0 };
                        let g0 = if d.rendered { d.key_gain[s] } else { target };
                        let g1 = if g0 < target { (g0 + key_step).min(target) } else { (g0 - key_step).max(target) };
                        d.key_gain[s] = g1;
                        key_g[s] = (g0, g1);
                        if g0 != 1.0 || g1 != 1.0 {
                            sb.level = [sb.level[0] * g0, sb.level[1] * g1];
                            sb.on = sb.level[0] > 0.0 || sb.level[1] > 0.0;
                        }
                    }
                    // Wavetable scan (#92): the position runs on from its set value at `rate` table
                    // passes per second and bounces at both ends; idle (rate 0, nothing accumulated) costs nothing.
                    // Initial-phase target: read once, in the voice's first block, as a phase shift.
                    for s in 0..3 {
                        let r0 = scan_rate[s] + m0.get(SCAN_TGTS[s]) * 8.0;
                        let r1 = scan_rate[s] + m1.get(SCAN_TGTS[s]) * 8.0;
                        if r0 != 0.0 || r1 != 0.0 || d.scan_acc[s] != 0.0 {
                            let acc = (d.scan_acc[s] + 0.5 * (r0 + r1) * len as f32 / sr).rem_euclid(2.0);
                            d.scan_acc[s] = acc;
                            let pos = |p: f32| {
                                let x = (p + acc).rem_euclid(2.0);
                                if x > 1.0 {
                                    2.0 - x
                                } else {
                                    x
                                }
                            };
                            slot_v[s].pos = [pos(slot_v[s].pos[0]), pos(slot_v[s].pos[1])];
                        }
                        if !d.rendered {
                            let ph = m0.get(INIT_PHASE_TGTS[s]);
                            if ph != 0.0 {
                                self.slots[s].shift_phase(v, ph as f64 * std::f64::consts::TAU);
                            }
                        }
                    }
                    if mod_active {
                        const OSC_MOD_TGTS: [(ModTarget, ModTarget, ModTarget, ModTarget, ModTarget, ModTarget); 3] = [
                            (
                                ModTarget::Osc1Pos,
                                ModTarget::Osc1Level,
                                ModTarget::Osc1Pan,
                                ModTarget::Osc1Pitch,
                                ModTarget::Osc1Detune,
                                ModTarget::Osc1GrPos,
                            ),
                            (
                                ModTarget::Osc2Pos,
                                ModTarget::Osc2Level,
                                ModTarget::Osc2Pan,
                                ModTarget::Osc2Pitch,
                                ModTarget::Osc2Detune,
                                ModTarget::Osc2GrPos,
                            ),
                            (
                                ModTarget::Osc3Pos,
                                ModTarget::Osc3Level,
                                ModTarget::Osc3Pan,
                                ModTarget::Osc3Pitch,
                                ModTarget::Osc3Detune,
                                ModTarget::Osc3GrPos,
                            ),
                        ];
                        for (s, &(t_pos, t_lvl, t_pan, t_pit, t_det, t_gpos)) in OSC_MOD_TGTS.iter().enumerate() {
                            let sb = &mut slot_v[s];
                            sb.pos[0] = (sb.pos[0] + m0.get(t_pos)).clamp(0.0, 1.0);
                            sb.pos[1] = (sb.pos[1] + m1.get(t_pos)).clamp(0.0, 1.0);
                            sb.gr_pos[0] = (sb.gr_pos[0] + m0.get(t_gpos)).clamp(0.0, 1.0);
                            sb.gr_pos[1] = (sb.gr_pos[1] + m1.get(t_gpos)).clamp(0.0, 1.0);
                            let l0 = (raw_osc_level[s][0] + m0.get(t_lvl)).clamp(0.0, 1.0) * on[s].0;
                            let l1 = (raw_osc_level[s][1] + m1.get(t_lvl)).clamp(0.0, 1.0) * on[s].1;
                            let (l0, l1) = (l0 * key_g[s].0, l1 * key_g[s].1);
                            sb.level = [l0, l1];
                            sb.on = l0 > 0.0 || l1 > 0.0;
                            sb.pan = (sb.pan + m1.get(t_pan)).clamp(-1.0, 1.0);
                            sb.offset_semis[0] += pq[s].apply(m0.get(t_pit) * 24.0);
                            sb.offset_semis[1] += pq[s].apply(m1.get(t_pit) * 24.0);
                            sb.detune = (sb.detune + m1.get(t_det) * 50.0).clamp(0.0, 100.0);
                            sb.flt_blend = (sb.flt_blend + m1.get(OSC_BLEND_TGTS[s])).clamp(0.0, 1.0);
                        }
                        let sl0 = (raw_sub_level[0] + m0.get(ModTarget::SubLevel)).clamp(0.0, 1.0) * on[SRC_SUB].0;
                        let sl1 = (raw_sub_level[1] + m1.get(ModTarget::SubLevel)).clamp(0.0, 1.0) * on[SRC_SUB].1;
                        sub_level_v = [sl0, sl1];
                        sub_on_v = sl0 > 0.0 || sl1 > 0.0;
                        if sub_on_v {
                            let sp = m1.get(ModTarget::SubPan);
                            if sp != 0.0 {
                                (sub_gl_v, sub_gr_v) = pan_gains((val(Pid::SubPan) + sp + r_pan).clamp(-1.0, 1.0));
                            }
                        }
                        let nl0 =
                            (raw_noise_level[0] + m0.get(ModTarget::NoiseLevel)).clamp(0.0, 1.0) * on[SRC_NOISE].0;
                        let nl1 =
                            (raw_noise_level[1] + m1.get(ModTarget::NoiseLevel)).clamp(0.0, 1.0) * on[SRC_NOISE].1;
                        noise_level_v = [nl0, nl1];
                        noise_on_v = nl0 > 0.0 || nl1 > 0.0;
                        if noise_on_v {
                            noise_tone_v[0] = (noise_tone_v[0] + m0.get(ModTarget::NoiseTone)).clamp(-1.0, 1.0);
                            noise_tone_v[1] = (noise_tone_v[1] + m1.get(ModTarget::NoiseTone)).clamp(-1.0, 1.0);
                            let np = m1.get(ModTarget::NoisePan);
                            if np != 0.0 {
                                (noise_gl_v, noise_gr_v) =
                                    pan_gains((val(Pid::NoisePan) + np + r_pan).clamp(-1.0, 1.0));
                            }
                        }
                        // FM matrix modulation targets.
                        let mut fm_modded = false;
                        for &(tgt, src_i, dst_i) in &FM_MOD_TARGETS {
                            let d0 = m0.get(tgt);
                            let d1 = m1.get(tgt);
                            if d0 != 0.0 || d1 != 0.0 {
                                // The base amount already carries the mode-switch dip; scale the
                                // offset and the range by it too (= clamp(base + offset) · dip).
                                let [p0, p1] = fm.dip[dst_i];
                                let a = &mut fm.amt[src_i][dst_i];
                                a[0] = (a[0] + d0 * p0).clamp(0.0, p0);
                                a[1] = (a[1] + d1 * p1).clamp(0.0, p1);
                                if fm.amt[src_i][dst_i][0] != 0.0 || fm.amt[src_i][dst_i][1] != 0.0 {
                                    fm.used[src_i] = true;
                                    fm.any = true;
                                    fm_modded = true;
                                    if src_i < 3 && src_i <= dst_i {
                                        fm.interleave = true;
                                    }
                                }
                            }
                        }
                        if fm_modded && no_phase.iter().any(|x| *x) {
                            fm = fm.for_voice(no_phase, [slot_v[0].on, slot_v[1].on, slot_v[2].on]);
                        }
                        // M4d: Wavetable Spectral Warp, Spectral Engine, and Stretch Engine mod-matrix targets.
                        #[allow(clippy::type_complexity)]
                        const SPEC_MOD_TGTS: [(
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                            ModTarget,
                        ); 3] = [
                            (
                                ModTarget::Osc1WtWarpAmt,
                                ModTarget::Osc1SpPos,
                                ModTarget::Osc1SpSpeed,
                                ModTarget::Osc1SpBlur,
                                ModTarget::Osc1SpShift,
                                ModTarget::Osc1SpTilt,
                                ModTarget::Osc1SpLoCut,
                                ModTarget::Osc1SpHiCut,
                                ModTarget::Osc1SpPhase,
                                ModTarget::Osc1SpModAmt,
                                ModTarget::Osc1SpMotion,
                                ModTarget::Osc1StPos,
                                ModTarget::Osc1StHarm,
                                ModTarget::Osc1StOctSub,
                                ModTarget::Osc1StOctHi,
                                ModTarget::Osc1StSpread,
                                ModTarget::Osc1StTonal,
                                ModTarget::Osc1StLoCut,
                                ModTarget::Osc1StHiCut,
                                ModTarget::Osc1StComp,
                            ),
                            (
                                ModTarget::Osc2WtWarpAmt,
                                ModTarget::Osc2SpPos,
                                ModTarget::Osc2SpSpeed,
                                ModTarget::Osc2SpBlur,
                                ModTarget::Osc2SpShift,
                                ModTarget::Osc2SpTilt,
                                ModTarget::Osc2SpLoCut,
                                ModTarget::Osc2SpHiCut,
                                ModTarget::Osc2SpPhase,
                                ModTarget::Osc2SpModAmt,
                                ModTarget::Osc2SpMotion,
                                ModTarget::Osc2StPos,
                                ModTarget::Osc2StHarm,
                                ModTarget::Osc2StOctSub,
                                ModTarget::Osc2StOctHi,
                                ModTarget::Osc2StSpread,
                                ModTarget::Osc2StTonal,
                                ModTarget::Osc2StLoCut,
                                ModTarget::Osc2StHiCut,
                                ModTarget::Osc2StComp,
                            ),
                            (
                                ModTarget::Osc3WtWarpAmt,
                                ModTarget::Osc3SpPos,
                                ModTarget::Osc3SpSpeed,
                                ModTarget::Osc3SpBlur,
                                ModTarget::Osc3SpShift,
                                ModTarget::Osc3SpTilt,
                                ModTarget::Osc3SpLoCut,
                                ModTarget::Osc3SpHiCut,
                                ModTarget::Osc3SpPhase,
                                ModTarget::Osc3SpModAmt,
                                ModTarget::Osc3SpMotion,
                                ModTarget::Osc3StPos,
                                ModTarget::Osc3StHarm,
                                ModTarget::Osc3StOctSub,
                                ModTarget::Osc3StOctHi,
                                ModTarget::Osc3StSpread,
                                ModTarget::Osc3StTonal,
                                ModTarget::Osc3StLoCut,
                                ModTarget::Osc3StHiCut,
                                ModTarget::Osc3StComp,
                            ),
                        ];
                        for (s, t) in SPEC_MOD_TGTS.iter().enumerate() {
                            self.slots[s].wavetable_mut().set_voice_warp_mod(v, [m0.get(t.0), m1.get(t.0)]);
                            slot_v[s].sp_pos[0] = (slot_v[s].sp_pos[0] + m0.get(t.1)).clamp(0.0, 1.0);
                            slot_v[s].sp_pos[1] = (slot_v[s].sp_pos[1] + m1.get(t.1)).clamp(0.0, 1.0);
                            self.slots[s].spectral_mut().set_voice_mod(
                                v,
                                SpectralVoiceMod {
                                    speed: m1.get(t.2) * 2.0,
                                    blur: m1.get(t.3),
                                    bin_shift_hz: m1.get(t.4) * 500.0,
                                    tilt_db: m1.get(t.5) * 12.0,
                                    lo_cut_oct: m1.get(t.6) * 4.0,
                                    hi_cut_oct: m1.get(t.7) * 4.0,
                                    phase_rand: m1.get(t.8),
                                    mod_amt: m1.get(t.9),
                                    motion_depth: m1.get(t.10),
                                    warp_amt: [m1.get(SP_WARP_TGTS[s][0]), m1.get(SP_WARP_TGTS[s][1])],
                                    flt_cut_oct: m1.get(SP_WARP_TGTS[s][2]) * 4.0,
                                    flt_mix: m1.get(SP_WARP_TGTS[s][3]),
                                },
                            );
                            slot_v[s].st_pos[0] = (slot_v[s].st_pos[0] + m0.get(t.11)).clamp(0.0, 1.0);
                            slot_v[s].st_pos[1] = (slot_v[s].st_pos[1] + m1.get(t.11)).clamp(0.0, 1.0);
                            self.slots[s].stretch_mut().set_voice_mod(
                                v,
                                StretchVoiceMod {
                                    harmonics: m1.get(t.12),
                                    oct_sub: m1.get(t.13),
                                    oct_hi: m1.get(t.14),
                                    spread: m1.get(t.15),
                                    tonal: m1.get(t.16),
                                    lo_cut_oct: m1.get(t.17) * 4.0,
                                    hi_cut_oct: m1.get(t.18) * 4.0,
                                    comp: m1.get(t.19),
                                },
                            );
                        }
                        // Spectral warps and filter: only a block's end value matters (frame rate).
                        const SP_WARP_TGTS: [[ModTarget; 4]; 3] = [
                            [
                                ModTarget::Osc1SpWarp1,
                                ModTarget::Osc1SpWarp2,
                                ModTarget::Osc1SpFltCut,
                                ModTarget::Osc1SpFltMix,
                            ],
                            [
                                ModTarget::Osc2SpWarp1,
                                ModTarget::Osc2SpWarp2,
                                ModTarget::Osc2SpFltCut,
                                ModTarget::Osc2SpFltMix,
                            ],
                            [
                                ModTarget::Osc3SpWarp1,
                                ModTarget::Osc3SpWarp2,
                                ModTarget::Osc3SpFltCut,
                                ModTarget::Osc3SpFltMix,
                            ],
                        ];
                        const PW_MOD_TGTS: [(ModTarget, ModTarget); 3] = [
                            (ModTarget::Osc1Warp1Amt, ModTarget::Osc1Warp2Amt),
                            (ModTarget::Osc2Warp1Amt, ModTarget::Osc2Warp2Amt),
                            (ModTarget::Osc3Warp1Amt, ModTarget::Osc3Warp2Amt),
                        ];
                        for (s, &(w1, w2)) in PW_MOD_TGTS.iter().enumerate() {
                            self.slots[s].wavetable_mut().set_voice_phase_warp_mod(v, [m1.get(w1), m1.get(w2)]);
                        }
                        const LOOP_TGTS: [ModTarget; 3] =
                            [ModTarget::Osc1LoopStart, ModTarget::Osc2LoopStart, ModTarget::Osc3LoopStart];
                        for (s, &t) in LOOP_TGTS.iter().enumerate() {
                            self.slots[s].sampler_mut().set_voice_loop_shift(v, m1.get(t));
                        }
                        // Granular: Density, Size, Spray, Reverse, Pitch/Pan Spread, Window
                        // Amt/Skew, Length/Level/Window Amt/Window Skew Rand, in that order.
                        const GR_TGTS: [[ModTarget; 12]; 3] = [
                            [
                                ModTarget::Osc1GrDensity,
                                ModTarget::Osc1GrSize,
                                ModTarget::Osc1GrSpray,
                                ModTarget::Osc1GrReverse,
                                ModTarget::Osc1GrPitchSpread,
                                ModTarget::Osc1GrPanSpread,
                                ModTarget::Osc1GrWinAmt,
                                ModTarget::Osc1GrWinSkew,
                                ModTarget::Osc1GrLenRand,
                                ModTarget::Osc1GrLevelRand,
                                ModTarget::Osc1GrWinAmtRand,
                                ModTarget::Osc1GrWinSkewRand,
                            ],
                            [
                                ModTarget::Osc2GrDensity,
                                ModTarget::Osc2GrSize,
                                ModTarget::Osc2GrSpray,
                                ModTarget::Osc2GrReverse,
                                ModTarget::Osc2GrPitchSpread,
                                ModTarget::Osc2GrPanSpread,
                                ModTarget::Osc2GrWinAmt,
                                ModTarget::Osc2GrWinSkew,
                                ModTarget::Osc2GrLenRand,
                                ModTarget::Osc2GrLevelRand,
                                ModTarget::Osc2GrWinAmtRand,
                                ModTarget::Osc2GrWinSkewRand,
                            ],
                            [
                                ModTarget::Osc3GrDensity,
                                ModTarget::Osc3GrSize,
                                ModTarget::Osc3GrSpray,
                                ModTarget::Osc3GrReverse,
                                ModTarget::Osc3GrPitchSpread,
                                ModTarget::Osc3GrPanSpread,
                                ModTarget::Osc3GrWinAmt,
                                ModTarget::Osc3GrWinSkew,
                                ModTarget::Osc3GrLenRand,
                                ModTarget::Osc3GrLevelRand,
                                ModTarget::Osc3GrWinAmtRand,
                                ModTarget::Osc3GrWinSkewRand,
                            ],
                        ];
                        for (s, t) in GR_TGTS.iter().enumerate() {
                            self.slots[s].granular_mut().set_voice_mod(
                                v,
                                GranularVoiceMod {
                                    density_oct: m1.get(t[0]) * 3.0,
                                    size_oct: m1.get(t[1]) * 2.0,
                                    spray: m1.get(t[2]),
                                    reverse: m1.get(t[3]),
                                    pitch_spread_st: m1.get(t[4]) * 12.0,
                                    pan_spread: m1.get(t[5]),
                                    win_amt: m1.get(t[6]),
                                    win_skew: m1.get(t[7]) * 2.0,
                                    len_rand: m1.get(t[8]),
                                    level_rand: m1.get(t[9]),
                                    win_amt_rand: m1.get(t[10]),
                                    win_skew_rand: m1.get(t[11]),
                                },
                            );
                        }
                    } else {
                        for s in 0..3 {
                            self.slots[s].sampler_mut().set_voice_loop_shift(v, 0.0);
                            self.slots[s].granular_mut().set_voice_mod(v, GranularVoiceMod::default());
                            self.slots[s].wavetable_mut().set_voice_warp_mod(v, [0.0; 2]);
                            self.slots[s].wavetable_mut().set_voice_phase_warp_mod(v, [0.0; 2]);
                            self.slots[s].spectral_mut().set_voice_mod(v, SpectralVoiceMod::default());
                            self.slots[s].stretch_mut().set_voice_mod(v, StretchVoiceMod::default());
                        }
                    }

                    // Cross-osc spectral modulation routing (Spectral engine slots reading another source).
                    let mut sp_mod_bus = [None; 3];
                    let mut sp_mod_needed = [false; 5];
                    for s in 0..3 {
                        if self.slots[s].voice_kind(v) == OscKind::Spectral && slot_v[s].on {
                            if let Some(bus) = self.slots[s].spectral_ref().settings().mod_src.bus_index() {
                                if bus != s {
                                    sp_mod_bus[s] = Some(bus);
                                    sp_mod_needed[bus] = true;
                                }
                            }
                        }
                    }

                    // Analog Drift: control-rate wander of each osc's pitch (cents) and wavetable position.
                    // One branch per block; nothing runs (RNG, lowpass) while the amount is 0. Unison
                    // lanes share their osc's drift. The sub follows Osc 1's offset, so it inherits it.
                    let drift_a = if mod_active {
                        [
                            (drift_amt[0] + m0.get(ModTarget::Drift)).clamp(0.0, 1.0),
                            (drift_amt[1] + m1.get(ModTarget::Drift)).clamp(0.0, 1.0),
                        ]
                    } else {
                        drift_amt
                    };
                    if drift_a[0] > 0.0 || drift_a[1] > 0.0 {
                        // The block-end value serves both edges: pitch and position stay constant within
                        // the block (the wavetable keeps its constant-frequency kernel; the step is tiny).
                        let (_, w) = d.drift.advance(n, &self.drift_rates);
                        let stat = d.drift.stat();
                        for (s, sb) in slot_v.iter_mut().enumerate() {
                            let st = stat[s] * DRIFT_STATIC_CENTS;
                            for (o, &a) in sb.offset_semis.iter_mut().zip(&drift_a) {
                                *o += a * (w[s] * DRIFT_PITCH_CENTS + st) * 0.01;
                            }
                            if self.slots[s].voice_kind(v) == OscKind::Wavetable {
                                let frames = self.slots[s].wavetable_ref().table().num_frames();
                                for (p, &a) in sb.pos.iter_mut().zip(&drift_a) {
                                    *p = drift_pos(*p, a, w[3 + s], frames);
                                }
                            }
                        }
                    }

                    // Sub pitch: semitones from its source, and Osc 1 / sub frequency ratio (FM band limit).
                    // Coarse + SubPitch go through exp2 only when non-zero, so the octave-only default
                    // stays exact (bit-identical to the former -1/-2 oct sub).
                    let mut sub_crs = sub_coarse;
                    if mod_active {
                        sub_crs[0] += m0.get(ModTarget::SubPitch) * 24.0;
                        sub_crs[1] += m1.get(ModTarget::SubPitch) * 24.0;
                    }
                    let semis_div = |st: f32| if st == 0.0 { 1.0 } else { (-st * (1.0 / 12.0)).exp2() };
                    let sub_k_div = [sub_oct_div * semis_div(sub_crs[0]), sub_oct_div * semis_div(sub_crs[1])];
                    let o1 = slot_v[0].offset_semis;
                    let sub_base = if sub_track_osc1 { o1 } else { [0.0; 2] };
                    // Osc 1 / sub frequency (FM band limit, oversampling): may overestimate the sub.
                    let sub_div = sub_oct_div
                        * semis_div(sub_crs[0].max(sub_crs[1]))
                        * semis_div(sub_base[0].max(sub_base[1]) - o1[0].max(o1[1]));

                    if warp_any {
                        let carrier =
                            [0, 1, 2].map(|s| slot_v[s].on && self.slots[s].voice_kind(v) == OscKind::Wavetable);
                        let modv = PW_AMT_TGTS.map(|t| t.map(|t| [m0.get(t), m1.get(t)]));
                        fm.set_warps(&warp_base, carrier, modv);
                    }
                    // Mono signals of osc 1–3 (before level/pan), sub and noise: FM & spectral modulators.
                    let mut mods = [[0.0f32; CONTROL_BLOCK]; FM_SRCS];

                    // Filter outputs as modulators, delayed by exactly CONTROL_BLOCK samples: a fixed delay,
                    // so blocks shortened by host buffers or MIDI events don't shift the modulator in time.
                    let flt_fm = flt_any && (fm.used[SRC_FLT[0]] || fm.used[SRC_FLT[1]]);
                    if flt_fm {
                        for (f, src) in SRC_FLT.into_iter().enumerate() {
                            if fm.used[src] {
                                let start = d.flt_wp.wrapping_sub(CONTROL_BLOCK);
                                for (i, m) in mods[src][..len].iter_mut().enumerate() {
                                    *m = d.flt_hist[f][start.wrapping_add(i) & (FLT_HIST - 1)];
                                }
                            }
                        }
                    }

                    // Sub and noise first: they can modulate the oscillators. Mixed after them.
                    if sub_on_v || fm.used[SRC_SUB] || sp_mod_needed[SRC_SUB] {
                        let inc = |k: usize, p: f32| {
                            let to_inc = 1.0 / (sub_k_div[k] * sr) as f64;
                            (note_to_hz(note + p + sub_base[k]) as f64 * to_inc).min(0.45)
                        };
                        let (inc0, inc1) = (inc(0, p0), inc(1, p1));
                        let t = &mut mods[SRC_SUB][..len];
                        d.sub.render(sub_shape, inc0, (inc1 - inc0) / len as f64, &self.sub_tables, t);
                    }
                    let nmix = NoiseMix {
                        color: noise_color,
                        stereo: noise_stereo,
                        coef: self.tilt_coef,
                        tone: noise_tone_v,
                        level: noise_level_v,
                        gl: noise_gl_v,
                        gr: noise_gr_v,
                        smp: noise_smp,
                    };
                    if noise_on_v || fm.used[SRC_NOISE] || sp_mod_needed[SRC_NOISE] {
                        let t = &mut mods[SRC_NOISE][..len];
                        if noise_smp {
                            // Keytrack on: note + bend/glide; off: the recorded pitch (root 60).
                            let mut q = [noise_smp_st; 2];
                            if mod_active {
                                q[0] += m0.get(ModTarget::NoisePitch) * 24.0;
                                q[1] += m1.get(ModTarget::NoisePitch) * 24.0;
                            }
                            let base = if noise_smp_kt { [note + p0, note + p1] } else { [60.0; 2] };
                            let mf = ModFrame {
                                freq_hz: [note_to_hz(base[0] + q[0]), note_to_hz(base[1] + q[1])],
                                level: [1.0; 2],
                                pan: 0.0,
                                position: [0.0; 2],
                                unison: 1,
                                detune_cents: 0.0,
                                width: 0.0,
                                interp,
                                fm_hz: 0.0,
                            };
                            self.noise_smp.render_dry(v, &mf, t, &mut d.noise.smp_r[..len]);
                        }
                        nmix.fill_mono(&mut d.noise, t);
                    }

                    // Oscillators: direct, or 2× oversampled when FM would alias (Quality).
                    let c = OscCtx {
                        fm: &fm,
                        slot: &slot_v,
                        sp_mod_bus,
                        sp_mod_needed,
                        note,
                        pitch: [p0, p1],
                        pos_off,
                        interp,
                        sr,
                        sub_div,
                        fb_coef: self.fb_coef,
                        fb_coef_2x: self.fb_coef_2x,
                        fb_coef_4x: self.fb_coef_4x,
                        freq_scale: 1.0,
                        force_step: false,
                    };
                    // Entering 2× mid-note needs a crossfade long enough to hide the decimator's
                    // delay: in a short block (split by a MIDI event) wait for the next one.
                    let warp_os = quality >= 1
                        && (quality >= 2 || note + p0.max(p1) > 72.0)
                        && (0..3).any(|s| {
                            let ids = &OSC_PIDS[s];
                            slot_v[s].on
                                && self.slots[s].kind() == OscKind::Wavetable
                                && (warp_needs_os(&self.values[..], ids.warp1_mode, ids.warp1_ext, ids.warp1_amt)
                                    || warp_needs_os(&self.values[..], ids.warp2_mode, ids.warp2_ext, ids.warp2_amt))
                        });
                    if !d.rendered {
                        d.ultra_n = ultra_global;
                    }
                    let ultra_n = d.ultra_n;
                    let want = d.os
                        || ultra_n > 0
                        || warp_os
                        || needs_oversampling(&fm, &slot_v, note, p0.max(p1), sub_div, sr, quality);
                    // A 2× voice keeps its factor to the note's end; Quality Ultra picks 2× or 4× for new ones.
                    let os_n = if d.os {
                        d.os_n
                    } else if ultra_n > 0 {
                        ultra_n
                    } else {
                        2
                    };
                    let os = want && (d.os || !d.rendered || len >= CONTROL_BLOCK / 2 || self.fine_grid);
                    let mut osc_bus = [[[0.0f32; CONTROL_BLOCK]; 2]; 3];
                    // Metering needs each osc on its own bus; the voice sums them below as usual. At 2× the
                    // decimator layout follows `oscs_split_flt` alone (so opening the Mix page can't click);
                    // there the summed path hands per-osc copies out for the meters instead.
                    // Sends need each osc on its own bus too. At 2× that layout is latched per voice
                    // when it enters 2× (`os_send_split`): a 2× voice that started without sends feeds
                    // the buses from its next note on.
                    let send_split = if os && d.os { d.os_send_split } else { osc_send_any };
                    let osc_split = oscs_split_flt || send_split || (meter_on && !os);
                    let meter_2x = meter_on && !oscs_split_flt && !send_split && os;
                    if os && !d.os && d.rendered {
                        // Entering 2× mid-note: render this block both ways from the same state and
                        // crossfade, so the decimator's delay doesn't click.
                        let (saved, eng) = (*d, self.slots.each_mut().map(|e| e.save_voice_state(v)));
                        let mut m = mods;
                        if osc_split {
                            let mut a_bus = [[[0.0f32; CONTROL_BLOCK]; 2]; 3];
                            let (mut al, mut ar) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                            render_oscs(
                                &c,
                                &mut self.slots,
                                v,
                                d,
                                &mut m,
                                len,
                                &mut al[..len],
                                &mut ar[..len],
                                Some(&mut a_bus),
                            );
                            *d = saved;
                            for (e, st) in self.slots.iter_mut().zip(eng) {
                                e.restore_voice_state(v, st);
                            }
                            let mut b_bus = [[[0.0f32; CONTROL_BLOCK]; 2]; 3];
                            let (mut bl, mut br) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                            render_oscs_os(
                                &c,
                                os_n,
                                &mut self.slots,
                                v,
                                d,
                                &mods,
                                len,
                                &mut bl[..len],
                                &mut br[..len],
                                true,
                                Some(&mut b_bus),
                                None,
                            );
                            let step = 1.0 / len as f32;
                            for s in 0..3 {
                                for i in 0..len {
                                    let x = (i + 1) as f32 * step;
                                    osc_bus[s][0][i] = a_bus[s][0][i] + (b_bus[s][0][i] - a_bus[s][0][i]) * x;
                                    osc_bus[s][1][i] = a_bus[s][1][i] + (b_bus[s][1][i] - a_bus[s][1][i]) * x;
                                }
                            }
                        } else {
                            let (mut al, mut ar) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                            render_oscs(&c, &mut self.slots, v, d, &mut m, len, &mut al[..len], &mut ar[..len], None);
                            *d = saved;
                            for (e, st) in self.slots.iter_mut().zip(eng) {
                                e.restore_voice_state(v, st);
                            }
                            let (mut bl, mut br) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                            render_oscs_os(
                                &c,
                                os_n,
                                &mut self.slots,
                                v,
                                d,
                                &mods,
                                len,
                                &mut bl[..len],
                                &mut br[..len],
                                true,
                                None,
                                meter_2x.then_some(&mut osc_bus),
                            );
                            let step = 1.0 / len as f32;
                            for (i, (l, r)) in vl.iter_mut().zip(vr.iter_mut()).enumerate() {
                                let x = (i + 1) as f32 * step;
                                *l += al[i] + (bl[i] - al[i]) * x;
                                *r += ar[i] + (br[i] - ar[i]) * x;
                            }
                        }
                    } else if os {
                        if osc_split {
                            render_oscs_os(
                                &c,
                                os_n,
                                &mut self.slots,
                                v,
                                d,
                                &mods,
                                len,
                                vl,
                                vr,
                                false,
                                Some(&mut osc_bus),
                                None,
                            );
                        } else {
                            let meter = meter_2x.then_some(&mut osc_bus);
                            render_oscs_os(&c, os_n, &mut self.slots, v, d, &mods, len, vl, vr, false, None, meter);
                        }
                    } else {
                        let split = osc_split.then_some(&mut osc_bus);
                        render_oscs(&c, &mut self.slots, v, d, &mut mods, len, vl, vr, split);
                        // Sub / noise history for upsampling them should the voice enter 2×.
                        d.os_ext = SRC_EXT.map(|src| mods[src][len - 1]);
                    }
                    d.os_send_split = os && send_split;
                    d.os = os;
                    d.os_n = os_n;
                    d.rendered = true;
                    if meter_on || send_split {
                        // Without its own decimators (a 2× voice latched without sends) the per-osc
                        // copies are picked samples for the meters: never send those.
                        let osc_send = if send_split { &send } else { &NO_SEND };
                        for (s, [bl, br]) in osc_bus.iter().enumerate() {
                            let acc = &mut self.meter_acc[s];
                            tap(meter_on, acc, &mut self.bus_acc, osc_send, s, &bl[..len], &br[..len], a0, a1);
                        }
                        if osc_split && !oscs_split_flt {
                            for [bl, br] in osc_bus.iter() {
                                for i in 0..len {
                                    vl[i] += bl[i];
                                    vr[i] += br[i];
                                }
                            }
                        }
                    }

                    if !route_any && (meter_on || sn_send[0] || sn_send[1]) {
                        // Same mix as below, through a temporary so each source can be metered.
                        let (mut tl, mut tr) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                        if sub_on_v {
                            add_panned(
                                &mods[SRC_SUB][..len],
                                &mut tl[..len],
                                &mut tr[..len],
                                sub_level_v,
                                sub_gl_v,
                                sub_gr_v,
                            );
                            let acc = &mut self.meter_acc[SRC_SUB];
                            tap(meter_on, acc, &mut self.bus_acc, &send, SRC_SUB, &tl[..len], &tr[..len], a0, a1);
                            add_into(vl, vr, &tl[..len], &tr[..len]);
                        }
                        if noise_on_v {
                            tl[..len].fill(0.0);
                            tr[..len].fill(0.0);
                            let t = &mods[SRC_NOISE][..len];
                            nmix.add(&mut d.noise, t, &mut tmp2[..len], &mut tl[..len], &mut tr[..len]);
                            let acc = &mut self.meter_acc[SRC_NOISE];
                            tap(meter_on, acc, &mut self.bus_acc, &send, SRC_NOISE, &tl[..len], &tr[..len], a0, a1);
                            add_into(vl, vr, &tl[..len], &tr[..len]);
                        }
                    } else if !route_any {
                        if sub_on_v {
                            add_panned(&mods[SRC_SUB][..len], vl, vr, sub_level_v, sub_gl_v, sub_gr_v);
                        }

                        if noise_on_v {
                            let t = &mods[SRC_NOISE][..len];
                            nmix.add(&mut d.noise, t, &mut tmp2[..len], vl, vr);
                        }
                    } else {
                        // Per-source filter routing: 0 = F1, 1 = F2, 2 = Both, 3 = Direct.
                        let dpre = (pre_vca1 - pre_vca0) / len as f32;
                        let mut route_buf = |dest: u32, blend: f32, sl: &[f32], sr_in: &[f32]| {
                            let add_scaled = |dst_l: &mut [f32], dst_r: &mut [f32], gain: f32| {
                                if gain <= 0.0 {
                                    return;
                                }
                                if untie_flt {
                                    let mut pv = pre_vca0;
                                    for i in 0..len {
                                        let k = gain * pv;
                                        dst_l[i] += sl[i] * k;
                                        dst_r[i] += sr_in[i] * k;
                                        pv += dpre;
                                    }
                                } else if gain == 1.0 {
                                    for i in 0..len {
                                        dst_l[i] += sl[i];
                                        dst_r[i] += sr_in[i];
                                    }
                                } else {
                                    for i in 0..len {
                                        dst_l[i] += sl[i] * gain;
                                        dst_r[i] += sr_in[i] * gain;
                                    }
                                }
                            };
                            match dest {
                                1 => add_scaled(&mut f2_l[..len], &mut f2_r[..len], 1.0),
                                2 => {
                                    // In Parallel mode only feed active filter(s) so turning one off
                                    // never leaks an extra +6 dB dry copy.
                                    let (g1, g2) = if flt_parallel {
                                        let f1 = if flt_active[0] || !flt_any {
                                            if blend > 0.5 {
                                                ((1.0 - blend) * 2.0).clamp(0.0, 1.0)
                                            } else {
                                                1.0
                                            }
                                        } else {
                                            0.0
                                        };
                                        let f2 = if flt_active[1] {
                                            if blend < 0.5 {
                                                (blend * 2.0).clamp(0.0, 1.0)
                                            } else {
                                                1.0
                                            }
                                        } else {
                                            0.0
                                        };
                                        (f1, f2)
                                    } else if !flt_split && flt_active[1] && blend > 0.5 {
                                        let t = ((blend - 0.5) * 2.0).clamp(0.0, 1.0);
                                        (1.0 - t, t)
                                    } else {
                                        (1.0, 0.0)
                                    };
                                    add_scaled(&mut f1_l[..len], &mut f1_r[..len], g1);
                                    add_scaled(&mut f2_l[..len], &mut f2_r[..len], g2);
                                }
                                3 => {
                                    for i in 0..len {
                                        dir_l[i] += sl[i];
                                        dir_r[i] += sr_in[i];
                                    }
                                }
                                _ => add_scaled(&mut f1_l[..len], &mut f1_r[..len], 1.0),
                            }
                        };

                        if oscs_split_flt {
                            for s in 0..3 {
                                if slot_v[s].on {
                                    route_buf(
                                        slot_v[s].flt_dest,
                                        slot_v[s].flt_blend,
                                        &osc_bus[s][0][..len],
                                        &osc_bus[s][1][..len],
                                    );
                                }
                            }
                        } else {
                            route_buf(slot_v[0].flt_dest, slot_v[0].flt_blend, vl, vr);
                        }

                        if sub_on_v {
                            let (mut sl, mut sr_b) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                            add_panned(
                                &mods[SRC_SUB][..len],
                                &mut sl[..len],
                                &mut sr_b[..len],
                                sub_level_v,
                                sub_gl_v,
                                sub_gr_v,
                            );
                            if meter_on || sn_send[0] {
                                let acc = &mut self.meter_acc[SRC_SUB];
                                tap(meter_on, acc, &mut self.bus_acc, &send, SRC_SUB, &sl[..len], &sr_b[..len], a0, a1);
                            }
                            route_buf(sub_flt, sub_flt_blend, &sl[..len], &sr_b[..len]);
                        }
                        if noise_on_v {
                            let (mut nl, mut nr) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
                            let t = &mods[SRC_NOISE][..len];
                            nmix.add(&mut d.noise, t, &mut tmp2[..len], &mut nl[..len], &mut nr[..len]);
                            if meter_on || sn_send[1] {
                                let acc = &mut self.meter_acc[SRC_NOISE];
                                tap(meter_on, acc, &mut self.bus_acc, &send, SRC_NOISE, &nl[..len], &nr[..len], a0, a1);
                            }
                            route_buf(noise_flt, noise_flt_blend, &nl[..len], &nr[..len]);
                        }
                    }
                } // end env_active

                if route_any {
                    // Helper: compute modulated cutoff [start, end] with amp-env (±4 oct), keytrack, & matrix.
                    let mod_cut = |base: [f32; 2], env_amt: [f32; 2], keytrk: [f32; 2], m_oct: [f32; 2]| -> [f32; 2] {
                        let oct0 =
                            e0 * env_amt[0] * 4.0 + (note + p0 - 60.0) * keytrk[0] * (1.0 / 12.0) + m_oct[0] + r_cut;
                        let oct1 =
                            e1 * env_amt[1] * 4.0 + (note + p1 - 60.0) * keytrk[1] * (1.0 / 12.0) + m_oct[1] + r_cut;
                        [
                            (base[0] * fast_exp2(oct0)).clamp(20.0, 22_050.0),
                            (base[1] * fast_exp2(oct1)).clamp(20.0, 22_050.0),
                        ]
                    };

                    if flt_split {
                        // Split: one filtered sum; F1 takes its left channel, F2 its right channel.
                        for i in 0..len {
                            f1_l[i] += f2_l[i];
                            f1_r[i] += f2_r[i];
                        }
                        f2_l[..len].copy_from_slice(&f1_l[..len]);
                        f2_r[..len].copy_from_slice(&f1_r[..len]);
                    }
                    let [sd0, sd1] = split_dip.unwrap_or([1.0, 1.0]);
                    let [ud0, ud1] = untie_dip.unwrap_or([1.0, 1.0]);
                    let (dip0, dip1) = (sd0 * ud0, sd1 * ud1);
                    let hist_dip = (dip0 < 1.0 || dip1 < 1.0).then_some([dip0, dip1]);
                    let (tail_g0, tail_g1) = if untie_flt && !env_active {
                        let fade_len = (0.002 * sr).max(1.0);
                        (
                            (d.flt_tail as f32 / fade_len).min(1.0),
                            (d.flt_tail.saturating_sub(n) as f32 / fade_len).min(1.0),
                        )
                    } else {
                        (1.0, 1.0)
                    };
                    let (post_g0, post_g1) = (f0 * tail_g0, f1 * tail_g1);
                    let (fa0, fa1) = if untie_flt { (post_g0, post_g1) } else { (a0, a1) };
                    if flt_active[0] {
                        let FltCfg {
                            kind,
                            cutoff: cut,
                            res,
                            drive: drv,
                            env: env_a,
                            keytrk: kt,
                            mix,
                            spread,
                            fat,
                            stage_sat,
                            gain,
                            offset,
                            morph,
                            level,
                            clean,
                        } = flt_cfg[0];
                        let m_oct = [m0.get(ModTarget::Flt1Cutoff) * 4.0, m1.get(ModTarget::Flt1Cutoff) * 4.0];
                        let (cut_l, cut_r) = spread_cut(mod_cut(cut, env_a, kt, m_oct), spread);
                        let fp = FilterParams {
                            kind,
                            cutoff_hz: cut_l,
                            cutoff_r_hz: cut_r,
                            res: [
                                (res[0] + m0.get(ModTarget::Flt1Res)).clamp(0.0, 0.995),
                                (res[1] + m1.get(ModTarget::Flt1Res)).clamp(0.0, 0.995),
                            ],
                            drive_db: [
                                (drv[0] + m0.get(ModTarget::Flt1Drive) * 24.0).clamp(0.0, 24.0),
                                (drv[1] + m1.get(ModTarget::Flt1Drive) * 24.0).clamp(0.0, 24.0),
                            ],
                            mix: [
                                (mix[0] + m0.get(ModTarget::Flt1Mix)).clamp(0.0, 1.0) * flt_on_ramp[0][0],
                                (mix[1] + m1.get(ModTarget::Flt1Mix)).clamp(0.0, 1.0) * flt_on_ramp[0][1],
                            ],
                            fat,
                            stage_sat,
                            gain_db: [
                                (gain[0] + m0.get(ModTarget::Flt1Gain) * 24.0).clamp(-24.0, 24.0),
                                (gain[1] + m1.get(ModTarget::Flt1Gain) * 24.0).clamp(-24.0, 24.0),
                            ],
                            dual_offset_st: [
                                (offset[0] + m0.get(ModTarget::Flt1Offset) * 48.0).clamp(-48.0, 48.0),
                                (offset[1] + m1.get(ModTarget::Flt1Offset) * 48.0).clamp(-48.0, 48.0),
                            ],
                            morph: [
                                (morph[0] + m0.get(ModTarget::Flt1Morph)).clamp(0.0, 1.0),
                                (morph[1] + m1.get(ModTarget::Flt1Morph)).clamp(0.0, 1.0),
                            ],
                            clean,
                            level_db: [
                                (level[0] + m0.get(ModTarget::Flt1Level) * 24.0).clamp(-24.0, 24.0),
                                (level[1] + m1.get(ModTarget::Flt1Level) * 24.0).clamp(-24.0, 24.0),
                            ],
                        };
                        let flt_os = quality >= 2
                            || (quality == 1
                                && (fp.drive_db[0].max(fp.drive_db[1]) > 3.0
                                    || fp.res[0].max(fp.res[1]) > 0.72
                                    || fp.fat[0].max(fp.fat[1]) > 0.0));
                        let ultra_n = d.ultra_n;
                        let flt_n = if ultra_n > 0 { ultra_n as u32 } else { flt_os as u32 + 1 };
                        self.filters[v][0].process_os_ch_n(&mut f1_l[..len], &mut f1_r[..len], &fp, flt_n, f1_ch);
                        // Post-filter bus send (in Split only F1's left channel is heard).
                        let zero = [0.0f32; CONTROL_BLOCK];
                        let r = if flt_split { &zero[..len] } else { &f1_r[..len] };
                        let [sd0, sd1] = hist_dip.unwrap_or([1.0, 1.0]);
                        flt_send(&mut self.bus_acc, &send, SEND_FLT[0], &f1_l[..len], r, fa0 * sd0, fa1 * sd1);
                        if meter_on {
                            // In Split mode F1 only filters (and is heard on) the left channel.
                            let r = if flt_split { &f1_l[..len] } else { &f1_r[..len] };
                            meter_add(&mut self.meter_acc[METER_FLT1], &f1_l[..len], r, fa0, fa1);
                        }
                    }
                    // F1's output (its bus when F1 is off) for filter → osc FM next block, the heard
                    // channel in split mode. Kept while any filter runs, so a route that starts
                    // mid-note reads fresh output.
                    write_flt_hist(&mut d.flt_hist[0], d.flt_wp, &f1_l[..len], (!flt_split).then_some(&f1_r[..len]));
                    if let Some(g) = hist_dip {
                        // The filter → osc FM modulator follows the dip, so the switch can't step it.
                        dip_flt_hist(&mut d.flt_hist[0], d.flt_wp, len, g);
                    }
                    if !flt_parallel && !flt_split {
                        // Serial topology: F1 output feeds into F2 input.
                        for i in 0..len {
                            f2_l[i] += f1_l[i];
                            f2_r[i] += f1_r[i];
                        }
                    }
                    if flt_active[1] {
                        let FltCfg {
                            kind,
                            cutoff: cut,
                            res,
                            drive: drv,
                            env: env_a,
                            keytrk: kt,
                            mix,
                            spread,
                            fat,
                            stage_sat,
                            gain,
                            offset,
                            morph,
                            level,
                            clean,
                        } = flt_cfg[1];
                        let m_oct = [m0.get(ModTarget::Flt2Cutoff) * 4.0, m1.get(ModTarget::Flt2Cutoff) * 4.0];
                        let (cut_l, cut_r) = spread_cut(mod_cut(cut, env_a, kt, m_oct), spread);
                        let fp = FilterParams {
                            kind,
                            cutoff_hz: cut_l,
                            cutoff_r_hz: cut_r,
                            res: [
                                (res[0] + m0.get(ModTarget::Flt2Res)).clamp(0.0, 0.995),
                                (res[1] + m1.get(ModTarget::Flt2Res)).clamp(0.0, 0.995),
                            ],
                            drive_db: [
                                (drv[0] + m0.get(ModTarget::Flt2Drive) * 24.0).clamp(0.0, 24.0),
                                (drv[1] + m1.get(ModTarget::Flt2Drive) * 24.0).clamp(0.0, 24.0),
                            ],
                            mix: [
                                (mix[0] + m0.get(ModTarget::Flt2Mix)).clamp(0.0, 1.0) * flt_on_ramp[1][0],
                                (mix[1] + m1.get(ModTarget::Flt2Mix)).clamp(0.0, 1.0) * flt_on_ramp[1][1],
                            ],
                            fat,
                            stage_sat,
                            gain_db: [
                                (gain[0] + m0.get(ModTarget::Flt2Gain) * 24.0).clamp(-24.0, 24.0),
                                (gain[1] + m1.get(ModTarget::Flt2Gain) * 24.0).clamp(-24.0, 24.0),
                            ],
                            dual_offset_st: [
                                (offset[0] + m0.get(ModTarget::Flt2Offset) * 48.0).clamp(-48.0, 48.0),
                                (offset[1] + m1.get(ModTarget::Flt2Offset) * 48.0).clamp(-48.0, 48.0),
                            ],
                            morph: [
                                (morph[0] + m0.get(ModTarget::Flt2Morph)).clamp(0.0, 1.0),
                                (morph[1] + m1.get(ModTarget::Flt2Morph)).clamp(0.0, 1.0),
                            ],
                            clean,
                            level_db: [
                                (level[0] + m0.get(ModTarget::Flt2Level) * 24.0).clamp(-24.0, 24.0),
                                (level[1] + m1.get(ModTarget::Flt2Level) * 24.0).clamp(-24.0, 24.0),
                            ],
                        };
                        let flt_os = quality >= 2
                            || (quality == 1
                                && (fp.drive_db[0].max(fp.drive_db[1]) > 3.0
                                    || fp.res[0].max(fp.res[1]) > 0.72
                                    || fp.fat[0].max(fp.fat[1]) > 0.0));
                        let ultra_n = d.ultra_n;
                        let flt_n = if ultra_n > 0 { ultra_n as u32 } else { flt_os as u32 + 1 };
                        self.filters[v][1].process_os_ch_n(&mut f2_l[..len], &mut f2_r[..len], &fp, flt_n, f2_ch);
                        let zero = [0.0f32; CONTROL_BLOCK];
                        let l = if flt_split { &zero[..len] } else { &f2_l[..len] };
                        let [sd0, sd1] = hist_dip.unwrap_or([1.0, 1.0]);
                        flt_send(&mut self.bus_acc, &send, SEND_FLT[1], l, &f2_r[..len], fa0 * sd0, fa1 * sd1);
                        if meter_on {
                            let l = if flt_split { &f2_r[..len] } else { &f2_l[..len] };
                            meter_add(&mut self.meter_acc[METER_FLT1 + 1], l, &f2_r[..len], fa0, fa1);
                        }
                    }
                    if untie_flt {
                        if env_active {
                            d.flt_tail = (4.0 * sr) as u32;
                        } else {
                            let mut peak = 0.0f32;
                            if flt_split || flt_parallel || !flt_active[1] {
                                for i in 0..len {
                                    peak = peak.max(f1_l[i].abs()).max(f1_r[i].abs());
                                }
                            }
                            if flt_active[1] || !flt_parallel {
                                for i in 0..len {
                                    peak = peak.max(f2_l[i].abs()).max(f2_r[i].abs());
                                }
                            }
                            d.flt_tail = if peak <= 1e-5 { 0 } else { d.flt_tail.saturating_sub(n) };
                        }
                    }
                    write_flt_hist(&mut d.flt_hist[1], d.flt_wp, &f2_r[..len], (!flt_split).then_some(&f2_l[..len]));
                    if let Some(g) = hist_dip {
                        dip_flt_hist(&mut d.flt_hist[1], d.flt_wp, len, g);
                    }
                    d.flt_wp = (d.flt_wp + len) & (FLT_HIST - 1);
                    if let Some([g0, g1]) = direct_dip {
                        // Direct Out is switching: dip the Direct sources on either path.
                        let dg = (g1 - g0) / len as f32;
                        let mut g = g0;
                        for i in 0..len {
                            dir_l[i] *= g;
                            dir_r[i] *= g;
                            g += dg;
                        }
                    }
                    if direct_out {
                        // Direct Out: the Direct sources leave the voice mix and skip the FX rack.
                        meter_add(&mut self.direct_acc, &dir_l[..len], &dir_r[..len], a0, a1);
                        dir_l[..len].fill(0.0);
                        dir_r[..len].fill(0.0);
                    } else if untie_flt {
                        let da = (a1 - a0) / len as f32;
                        let mut a = a0;
                        for i in 0..len {
                            dir_l[i] *= a;
                            dir_r[i] *= a;
                            a += da;
                        }
                    }
                    let flt_mix_dip = if untie_flt {
                        let (mg0, mg1) = (post_g0 * dip0, post_g1 * dip1);
                        (mg0 != 1.0 || mg1 != 1.0).then_some([mg0, mg1])
                    } else {
                        hist_dip
                    };
                    if let Some([g0, g1]) = flt_mix_dip {
                        // Split is switching: scale the filtered signal by the dip ramp.
                        let dg = (g1 - g0) / len as f32;
                        let (fl, fr) = if flt_split {
                            (&f1_l[..len], &f2_r[..len])
                        } else if flt_parallel {
                            for i in 0..len {
                                f1_l[i] += f2_l[i];
                                f1_r[i] += f2_r[i];
                            }
                            (&f1_l[..len], &f1_r[..len])
                        } else {
                            (&f2_l[..len], &f2_r[..len])
                        };
                        let mut g = g0;
                        for i in 0..len {
                            vl[i] = dir_l[i] + fl[i] * g;
                            vr[i] = dir_r[i] + fr[i] * g;
                            g += dg;
                        }
                    } else if flt_split {
                        for i in 0..len {
                            vl[i] = dir_l[i] + f1_l[i];
                            vr[i] = dir_r[i] + f2_r[i];
                        }
                    } else if flt_parallel {
                        for i in 0..len {
                            vl[i] = dir_l[i] + f1_l[i] + f2_l[i];
                            vr[i] = dir_r[i] + f1_r[i] + f2_r[i];
                        }
                    } else {
                        for i in 0..len {
                            vl[i] = dir_l[i] + f2_l[i];
                            vr[i] = dir_r[i] + f2_r[i];
                        }
                    }
                }

                // Voice amplitude ramp into the mix (already pre-applied when `untie_flt`).
                if untie_flt {
                    for ((ol, or), (l, r)) in out_l.iter_mut().zip(out_r.iter_mut()).zip(vl.iter().zip(vr.iter())) {
                        *ol += *l;
                        *or += *r;
                    }
                } else {
                    let da = (a1 - a0) / len as f32;
                    let mut a = a0;
                    for ((ol, or), (l, r)) in out_l.iter_mut().zip(out_r.iter_mut()).zip(vl.iter().zip(vr.iter())) {
                        *ol += l * a;
                        *or += r * a;
                        a += da;
                    }
                }
            }

            // Voice lifecycle.
            if deferred_release {
                self.dsp[v].release_deferred = false;
                self.release_voice(v);
            }
            if stealing {
                if self.dsp[v].fade <= 0.0 {
                    match self.voices.finish_steal(v) {
                        Some(p) => {
                            self.start_voice(v, p.note, p.velocity);
                            self.start_glide(v, p.note as f32, true, false);
                            if p.released {
                                self.dsp[v].lift = self.dsp[v].pending_lift;
                                self.release_voice(v);
                            }
                        }
                        None => {
                            self.voices.free(v);
                            for s in self.slots.iter_mut() {
                                s.stop_voice(v);
                            }
                        }
                    }
                }
            } else if self.dsp[v].env.stage() == Stage::Idle && !(untie_flt && self.dsp[v].flt_tail > 0) {
                self.voices.free(v);
                for s in self.slots.iter_mut() {
                    s.stop_voice(v);
                }
            }
        }

        if meter_on {
            for (peak, acc) in self.meter_peak.iter_mut().zip(self.meter_acc.iter()) {
                let p = acc.iter().flat_map(|c| c[..len].iter()).fold(0.0f32, |a, &x| a.max(x.abs()));
                *peak = peak.max(p);
            }
        }

        // --- FX buses (M5f, #68): the sends' sum through each bus rack. Before the main rack so a
        // bus can return into it (Main FX); Out returns after it, Other Bus feeds the other bus.
        let val_i = |i: usize| ramps[i].1;
        let zero_mod = ModOffsets::default();
        let mut bus_ran = false;
        let mut bus_wet = 0.0f32;
        let voices_on = self.voices.any_active();
        let mut ret_l = [0.0f32; CONTROL_BLOCK];
        let mut ret_r = [0.0f32; CONTROL_BLOCK];
        let mut main_in = [[0.0f32; CONTROL_BLOCK]; 2];
        let mut main_in_on = false;
        // 0 = Out, 1 = Main FX, 2 = Other Bus; two buses feeding each other would loop, so then
        // bus 1 returns to Out. A bus feeding the other one runs first.
        let mut want = BUS_OUTS.map(|p| self.values[p as usize] as u32);
        if want == [2, 2] {
            want[0] = 0;
        }
        let mut bus_dip = [[1.0f32; 2]; 2];
        for b in 0..2 {
            let idle = self.was_idle || !(bus_send_on[b] || self.bus_tail[b] > 0);
            bus_dip[b] = dip_switch(&mut self.bus_route[b], want[b], &mut self.bus_dip[b], flt_fade / 2, idle, len);
        }
        let mut route = self.bus_route;
        if route == [2, 2] {
            route[0] = 0;
        }
        let order = if route[1] == 2 { [1, 0] } else { [0, 1] };
        let mut fed = [false; 2];
        for b in order {
            if !(bus_send_on[b] || fed[b] || self.bus_tail[b] > 0) {
                continue;
            }
            bus_ran = true;
            let off = BUS_FX_BASE[b] - FX_RACK_PARAMS.start();
            let off2 = BUS_FX2_BASE[b] - FX2_RACK_PARAMS.start();
            let note = self.last_note_midi.unwrap_or(60.0);
            let mut p = rack_params(&val_i, off, off2, &zero_mod, bpm as f32, note, self.note_counter);
            if self.bus_racks[b].uses_second() {
                second_params(&mut p, &val_i, &self.fx2_map, BUS_FX2_BASE[b], bpm as f32, note, self.note_counter);
            }
            let [bl, br] = &mut self.bus_acc[b];
            let (bl, br) = (&mut bl[..len], &mut br[..len]);
            self.bus_racks[b].process(bl, br, &p);
            let [g0, g1] = ramp(BUS_LEVELS[b]);
            let (g0, g1) = (g0 * bus_dip[b][0], g1 * bus_dip[b][1]);
            let dg = (g1 - g0) / len as f32;
            let mut g = g0;
            let (mut peak, mut wet) = (0.0f32, 0.0f32);
            let other = 1 - b;
            if route[b] == 2 && !(bus_send_on[other] || fed[other] || self.bus_tail[other] > 0) {
                // The other bus had no input yet this block: start its sum clean.
                for ch in self.bus_acc[other].iter_mut() {
                    ch[..len].fill(0.0);
                }
            }
            let [bl, br] = &self.bus_acc[b];
            let mut out = [[0.0f32; CONTROL_BLOCK]; 2];
            for i in 0..len {
                wet = wet.max(bl[i].abs()).max(br[i].abs());
                out[0][i] = bl[i] * g;
                out[1][i] = br[i] * g;
                peak = peak.max(out[0][i].abs()).max(out[1][i].abs());
                g += dg;
            }
            match route[b] {
                1 => {
                    main_in_on = true;
                    let [ml, mr] = &mut main_in;
                    add_into(&mut ml[..len], &mut mr[..len], &out[0][..len], &out[1][..len]);
                }
                2 => {
                    fed[other] = true;
                    let [ol, or] = &mut self.bus_acc[other];
                    add_into(&mut ol[..len], &mut or[..len], &out[0][..len], &out[1][..len]);
                }
                _ => add_into(&mut ret_l[..len], &mut ret_r[..len], &out[0][..len], &out[1][..len]),
            }
            if meter_on {
                self.meter_peak[METER_BUS1 + b] = self.meter_peak[METER_BUS1 + b].max(peak);
            }
            // Keep the bus running while a voice sends into it or its rack still rings (measured
            // before the return level, so a tail behind a closed return isn't frozen).
            bus_wet = bus_wet.max(wet);
            if (bus_send_on[b] && voices_on) || fed[b] || wet > 1e-5 {
                self.bus_tail[b] = (0.5 * sr) as u32;
            } else {
                self.bus_tail[b] = self.bus_tail[b].saturating_sub(n);
            }
        }
        if main_in_on {
            add_into(out_l, out_r, &main_in[0][..len], &main_in[1][..len]);
        }
        // --- FX rack (M5d) ---------------------------------------------------------------------
        let fx_enabled = rack_enabled(&val_i, 0, 0);
        let main_fx = fx_enabled.iter().any(|&on| on) || self.fx_rack.latency() > 0;
        if main_fx {
            let fx_mod = if mod_active {
                let mut gsrc = ModSourceValues::default();
                gsrc.v[ModSource::Macro1 as usize..ModSource::Macro1 as usize + 8].copy_from_slice(&macro_val);
                for i in 0..NUM_LFOS {
                    gsrc.v[LFO_SOURCES[i] as usize] = global_lfo_val[i];
                    gsrc.v[LFO_Y_SOURCES[i] as usize] = global_lfo_val_y[i];
                }
                gsrc.v[ModSource::ModWheel as usize] = mod_wheel;
                gsrc.v[ModSource::PitchBend as usize] = global_bend;
                gsrc.v[ModSource::ActiveVoices as usize] = active_voice_ratio;
                gsrc.v[ModSource::Fixed as usize] = 1.0;
                gsrc.set_ccs(cc_val);
                let seq_m = self.arp.mod_lanes();
                gsrc.v[ModSource::SeqMod1 as usize] = seq_m[0];
                gsrc.v[ModSource::SeqMod2 as usize] = seq_m[1];
                let slew_opt = if self.mod_matrix.any_slew() { Some(&mut self.global_mod_slew) } else { None };
                self.mod_matrix.evaluate_with_slew(&gsrc, 0xF100_0001, slew_opt, len as f32 / sr)
            } else {
                ModOffsets::default()
            };
            let note = self.last_note_midi.unwrap_or(60.0);
            let mut fx_p = rack_params(&val_i, 0, 0, &fx_mod, bpm as f32, note, self.note_counter);
            if self.fx_rack.uses_second() {
                second_params(
                    &mut fx_p,
                    &val_i,
                    &self.fx2_map,
                    *FX2_RACK_PARAMS.start(),
                    bpm as f32,
                    note,
                    self.note_counter,
                );
            }
            self.fx_rack.process(out_l, out_r, &fx_p);
        }

        if direct_out {
            // Direct Out sources skip the FX rack: they join with the bus returns (latency-aligned).
            add_into(&mut ret_l[..len], &mut ret_r[..len], &self.direct_acc[0][..len], &self.direct_acc[1][..len]);
            bus_ran = true;
        }
        // Bus returns join the main output delayed by the main rack's latency (its Compressor).
        let lat = self.fx_rack.latency();
        if lat > 0 && (bus_ran || self.bus_delay_dirty) {
            let lat = lat.min(BUS_DELAY_LEN - 1);
            for i in 0..len {
                let rd = (self.bus_dpos + BUS_DELAY_LEN - lat) % BUS_DELAY_LEN;
                out_l[i] += self.bus_delay[0][rd];
                out_r[i] += self.bus_delay[1][rd];
                self.bus_delay[0][self.bus_dpos] = ret_l[i];
                self.bus_delay[1][self.bus_dpos] = ret_r[i];
                self.bus_dpos = (self.bus_dpos + 1) % BUS_DELAY_LEN;
            }
            self.bus_delay_dirty = bus_ran || self.bus_tail.iter().any(|&t| t > 0);
            if !self.bus_delay_dirty {
                // One more pass of zeros flushed the line; start clean next time.
                self.bus_delay[0].fill(0.0);
                self.bus_delay[1].fill(0.0);
            }
        } else {
            if self.bus_delay_dirty {
                self.bus_delay[0].fill(0.0);
                self.bus_delay[1].fill(0.0);
                self.bus_delay_dirty = false;
            }
            if bus_ran {
                for i in 0..len {
                    out_l[i] += ret_l[i];
                    out_r[i] += ret_r[i];
                }
            }
        }
        if main_fx || bus_ran {
            let peak = out_l.iter().chain(out_r.iter()).fold(0.0f32, |a, &b| a.max(b.abs()));
            if voices_on || peak > 1e-5 || bus_wet > 1e-5 {
                self.fx_tail_samples = (0.5 * sr) as u32;
            } else {
                self.fx_tail_samples = self.fx_tail_samples.saturating_sub(n);
            }
        } else {
            self.fx_tail_samples = 0;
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

/// Words of [`Synth::ramp_dirty`].
const RAMP_WORDS: usize = NUM_PARAMS.div_ceil(64);

/// One FX rack's on switches: `off` = 0 for the main rack, else a bus's offset into its copy of
/// the rack parameters ([`BUS_FX_BASE`] minus the start of [`FX_RACK_PARAMS`]); `off2` likewise
/// for the second instances ([`BUS_FX2_BASE`] minus the start of [`FX2_RACK_PARAMS`]).
#[inline]
fn rack_index(off: usize) -> usize {
    if off == 0 {
        0
    } else if off == BUS_FX_BASE[0] - FX_RACK_PARAMS.start() {
        1
    } else {
        2
    }
}

fn rack_enabled(val: &impl Fn(usize) -> f32, off: usize, off2: usize) -> [bool; FxModuleId::COUNT] {
    let on = |p: Pid| val(p as usize + off) >= 0.5;
    let on2 = |p: Pid| val(p as usize + off2) >= 0.5;
    let sig = SIG_FX_PIDS[rack_index(off)];
    let sig_on = |p: Pid| val(p as usize) >= 0.5;
    [
        on(Pid::FxDistOn),
        on(Pid::FxMbOn),
        on(Pid::FxEqOn),
        on(Pid::FxChrOn),
        on(Pid::FxFlgOn),
        on(Pid::FxPhsOn),
        on(Pid::FxDlyOn),
        on(Pid::FxRevOn),
        on(Pid::FxConvOn),
        on(Pid::FxFshOn),
        on(Pid::FxUtilOn),
        on(Pid::FxSplitOn),
        on(Pid::FxHypOn),
        on(Pid::FxCompOn),
        on(Pid::FxFltOn),
        on2(Pid::FxDist2On),
        on2(Pid::FxMb2On),
        on2(Pid::FxEq2On),
        on2(Pid::FxChr2On),
        on2(Pid::FxFlg2On),
        on2(Pid::FxPhs2On),
        on2(Pid::FxDly2On),
        on2(Pid::FxRev2On),
        on2(Pid::FxFsh2On),
        on2(Pid::FxUtil2On),
        on2(Pid::FxFlt2On),
        sig_on(sig.disp_on),
        sig_on(sig.res_on),
        sig_on(sig.trans_on),
        sig_on(sig.shaper_on),
        sig_on(sig.tape_on),
        sig_on(sig.flttbl_on),
    ]
}

/// Fill the second-instance parameters of `p` (#71): the first-instance parameter set read
/// through [`crate::params::fx2_map`] from the copy starting at `base2`, without matrix offsets.
fn second_params(
    p: &mut FxRackParams,
    val: &impl Fn(usize) -> f32,
    map: &[u16; FX_RACK_LEN],
    base2: usize,
    bpm: f32,
    note: f32,
    notes: u32,
) {
    let start = *FX_RACK_PARAMS.start();
    let val2 = |i: usize| match i.checked_sub(start).and_then(|k| map.get(k)) {
        Some(&k) if k != FX2_NONE => val(base2 + k as usize),
        _ => 0.0,
    };
    let q = rack_params(&val2, 0, 0, &ModOffsets::default(), bpm, note, notes);
    let rack = if base2 == *FX2_RACK_PARAMS.start() {
        0
    } else if base2 == BUS_FX2_BASE[0] {
        1
    } else {
        2
    };
    let ext2 = FX_FLT2_EXT_PIDS[rack];
    let mut flt2 = q.filter;
    flt2.ext_type = FilterExtType::from_index(val(ext2.ext_type as usize) as u32);
    flt2.morph = val(ext2.morph as usize);
    flt2.clean = val(ext2.clean as usize) >= 0.5;
    p.second = FxSecondParams {
        dist: q.dist,
        mb: q.mb,
        eq: q.eq,
        chorus: q.chorus,
        flanger: q.flanger,
        phaser: q.phaser,
        delay: q.delay,
        reverb: q.reverb,
        freq_shift: q.freq_shift,
        utility: q.utility,
        filter: flt2,
    };
    for id in FxModuleId::SECOND {
        let first = id.first_instance() as usize;
        p.lanes[id as usize] = q.lanes[first];
        p.level_db[id as usize] = q.level_db[first];
    }
}

/// One FX rack's parameters for this block (`off` as in [`rack_enabled`]); `m` = matrix offsets,
/// which reach the main rack only (the buses get zeros); `note` = last played MIDI note (Filter
/// keytrack, 60 when none).
fn rack_params(
    val: &impl Fn(usize) -> f32,
    off: usize,
    off2: usize,
    m: &ModOffsets,
    bpm: f32,
    note: f32,
    notes: u32,
) -> FxRackParams {
    let v = |p: Pid| val(p as usize + off);
    let sig = SIG_FX_PIDS[rack_index(off)];
    let s = |p: Pid| val(p as usize);
    FxRackParams {
        enabled: rack_enabled(val, off, off2),
        dist: DistParams {
            mode: DistMode::from_index(v(Pid::FxDistMode) as u32),
            drive_db: (v(Pid::FxDistDrive) + m.get(ModTarget::FxDistDrive) * 18.0).clamp(0.0, 36.0),
            tone_hz: v(Pid::FxDistTone),
            mix: (v(Pid::FxDistMix) + m.get(ModTarget::FxDistMix)).clamp(0.0, 1.0),
            shape: DistShape::from_index(v(Pid::FxDistShape) as u32),
            bias: v(Pid::FxDistBias),
            filter: DistFilterPos::from_index(v(Pid::FxDistFlt) as u32),
            filter_morph: v(Pid::FxDistFltMorph),
            filter_hz: keytracked(v(Pid::FxDistFltFreq), v(Pid::FxDistFltKeytrk), note),
            filter_res: v(Pid::FxDistFltRes),
        },
        mb: MultibandParams {
            amount: (v(Pid::FxMbAmt) + m.get(ModTarget::FxMbAmt)).clamp(0.0, 1.0),
            time: v(Pid::FxMbTime),
            upward: v(Pid::FxMbUp),
            downward: v(Pid::FxMbDown),
            in_gain_db: v(Pid::FxMbIn),
            out_gain_db: v(Pid::FxMbOut),
            low_gain_db: v(Pid::FxMbLow),
            mid_gain_db: v(Pid::FxMbMid),
            high_gain_db: v(Pid::FxMbHigh),
            mix: (v(Pid::FxMbMix) + m.get(ModTarget::FxMbMix)).clamp(0.0, 1.0),
        },
        eq: EqParams {
            low_freq: v(Pid::FxEqLoFreq),
            low_gain_db: (v(Pid::FxEqLoGain) + m.get(ModTarget::FxEqLoGain) * 18.0).clamp(-18.0, 18.0),
            mid1_freq: v(Pid::FxEqM1Freq),
            mid1_gain_db: v(Pid::FxEqM1Gain),
            mid2_freq: v(Pid::FxEqM2Freq),
            mid2_gain_db: v(Pid::FxEqM2Gain),
            high_freq: v(Pid::FxEqHiFreq),
            high_gain_db: (v(Pid::FxEqHiGain) + m.get(ModTarget::FxEqHiGain) * 18.0).clamp(-18.0, 18.0),
            mix: v(Pid::FxEqMix),
            q: [v(Pid::FxEqLoQ), v(Pid::FxEqM1Q), v(Pid::FxEqM2Q), v(Pid::FxEqHiQ)],
            outer: [v(Pid::FxEqLoType) as u8, v(Pid::FxEqHiType) as u8],
        },
        chorus: ChorusParams {
            rate_hz: (v(Pid::FxChrRate) + m.get(ModTarget::FxChrRate) * 4.0).clamp(0.05, 10.0),
            depth: v(Pid::FxChrDepth),
            delay_ms: v(Pid::FxChrDelay) * 1000.0,
            feedback: v(Pid::FxChrFb),
            mix: (v(Pid::FxChrMix) + m.get(ModTarget::FxChrMix)).clamp(0.0, 1.0),
            sync: v(Pid::FxChrSync) >= 0.5,
            div_idx: v(Pid::FxChrDiv) as usize,
            bpm,
            delay2_ms: v(Pid::FxChrDelay2) * 1000.0,
            lpf_hz: v(Pid::FxChrLpf),
            hpf_hz: v(Pid::FxChrHpf),
        },
        flanger: FlangerParams {
            rate_hz: (v(Pid::FxFlgRate) + m.get(ModTarget::FxFlgRate) * 4.0).clamp(0.05, 10.0),
            depth: v(Pid::FxFlgDepth),
            feedback: v(Pid::FxFlgFb),
            mix: (v(Pid::FxFlgMix) + m.get(ModTarget::FxFlgMix)).clamp(0.0, 1.0),
            sync: v(Pid::FxFlgSync) >= 0.5,
            div_idx: v(Pid::FxFlgDiv) as usize,
            bpm,
            stereo_deg: v(Pid::FxFlgStereo) * 180.0,
        },
        phaser: PhaserParams {
            rate_hz: (v(Pid::FxPhsRate) + m.get(ModTarget::FxPhsRate) * 4.0).clamp(0.05, 10.0),
            depth: v(Pid::FxPhsDepth),
            center_hz: v(Pid::FxPhsFreq),
            feedback: v(Pid::FxPhsFb),
            mix: (v(Pid::FxPhsMix) + m.get(ModTarget::FxPhsMix)).clamp(0.0, 1.0),
            sync: v(Pid::FxPhsSync) >= 0.5,
            div_idx: v(Pid::FxPhsDiv) as usize,
            bpm,
            stereo_deg: v(Pid::FxPhsStereo) * 180.0,
            poles: (v(Pid::FxPhsPoles) as usize + 1) * 2,
            depth2: v(Pid::FxPhsDepth2),
        },
        delay: DelayParams {
            mode: DelayMode::from_index(v(Pid::FxDlyMode) as u32),
            sync: v(Pid::FxDlySync) >= 0.5,
            time_s: v(Pid::FxDlyTime),
            div_idx: v(Pid::FxDlyDiv) as usize,
            bpm,
            feedback: (v(Pid::FxDlyFb) + m.get(ModTarget::FxDlyFb) * 0.5).clamp(0.0, 0.95),
            damp_hz: v(Pid::FxDlyDamp),
            mix: (v(Pid::FxDlyMix) + m.get(ModTarget::FxDlyMix)).clamp(0.0, 1.0),
            offset: [v(Pid::FxDlyOffL), v(Pid::FxDlyOffR)],
            link: v(Pid::FxDlyLink) >= 0.5,
            bp_on: v(Pid::FxDlyBp) >= 0.5,
            bp_hz: v(Pid::FxDlyBpFreq),
            bp_q: v(Pid::FxDlyBpQ),
        },
        reverb: ReverbParams {
            size: v(Pid::FxRevSize),
            decay_s: (v(Pid::FxRevDecay) + m.get(ModTarget::FxRevDecay) * 5.0).clamp(0.2, 15.0),
            damp_hz: v(Pid::FxRevDamp),
            predelay_s: v(Pid::FxRevPre),
            mix: (v(Pid::FxRevMix) + m.get(ModTarget::FxRevMix)).clamp(0.0, 1.0),
            kind: ReverbType::from_index(v(Pid::FxRevType) as u32),
            spin: v(Pid::FxRevSpin),
            diffusion: v(Pid::FxRevDiff),
            lo_cut_hz: v(Pid::FxRevLoCut),
            hi_cut_hz: v(Pid::FxRevHiCut),
            width: v(Pid::FxRevWidth),
        },
        convolve: {
            let (pre_sync_pid, pre_div_pid) = CONV_SYNC_PIDS[rack_index(off)];
            ConvolveParams {
                preset: IrPreset::from_index(v(Pid::FxConvIr) as u32),
                tone_hz: v(Pid::FxConvTone),
                mix: (v(Pid::FxConvMix) + m.get(ModTarget::FxConvMix)).clamp(0.0, 1.0),
                predelay_s: v(Pid::FxConvPre),
                pre_sync: s(pre_sync_pid) >= 0.5,
                pre_div: s(pre_div_pid) as usize,
                bpm,
                attack_s: v(Pid::FxConvAttack),
                decay: v(Pid::FxConvDecay),
                damp: v(Pid::FxConvDamp),
                ir_gain_db: v(Pid::FxConvGain),
            }
        },
        freq_shift: FreqShiftParams {
            shift_hz: (v(Pid::FxFshHz) + m.get(ModTarget::FxFshHz) * 500.0).clamp(-1000.0, 1000.0),
            fine_hz: v(Pid::FxFshFine),
            feedback: v(Pid::FxFshFb),
            mix: (v(Pid::FxFshMix) + m.get(ModTarget::FxFshMix)).clamp(0.0, 1.0),
            opposite: v(Pid::FxFshDir) >= 0.5,
            balance: v(Pid::FxFshBal),
            delay_s: v(Pid::FxFshDelay),
            sync: v(Pid::FxFshSync) >= 0.5,
            div_idx: v(Pid::FxFshDiv) as usize,
            bpm,
            blur: v(Pid::FxFshBlur),
            retrig: v(Pid::FxFshRetrig) >= 0.5,
            note_count: notes,
        },
        utility: UtilityParams {
            gain_db: (v(Pid::FxUtilGain) + m.get(ModTarget::FxUtilGain) * 12.0).clamp(-24.0, 24.0),
            width: (v(Pid::FxUtilWidth) + m.get(ModTarget::FxUtilWidth)).clamp(0.0, 2.0),
            mono_bass_hz: v(Pid::FxUtilMono),
            mix: v(Pid::FxUtilMix),
            invert: [v(Pid::FxUtilInvL) >= 0.5, v(Pid::FxUtilInvR) >= 0.5],
            hpf_hz: v(Pid::FxUtilHpf),
            lpf_hz: v(Pid::FxUtilLpf),
            pan: v(Pid::FxUtilPan),
        },
        splitter: SplitterParams {
            mode: SplitMode::from_index(v(Pid::FxSplitMode) as u32),
            freq_hz: (v(Pid::FxSplitFreq) * fast_exp2(m.get(ModTarget::FxSplitFreq) * 3.0)).clamp(60.0, 8000.0),
            gain_a_db: v(Pid::FxSplitA),
            gain_b_db: v(Pid::FxSplitB),
            freq2_hz: (v(Pid::FxSplitFreq2) * fast_exp2(m.get(ModTarget::FxSplitFreq2) * 3.0)).clamp(120.0, 16_000.0),
            gain_c_db: v(Pid::FxSplitC),
            bypass: [v(Pid::FxSplitBypA) >= 0.5, v(Pid::FxSplitBypB) >= 0.5, v(Pid::FxSplitBypC) >= 0.5],
            mix: v(Pid::FxSplitMix),
        },
        hyper_dim: HyperDimParams {
            rate_hz: v(Pid::FxHypRate),
            detune: v(Pid::FxHypDetune),
            voices: v(Pid::FxHypVoices).round().clamp(1.0, 7.0) as u8,
            hyper_mix: v(Pid::FxHypMix),
            dim_size: v(Pid::FxDimSize),
            dim_mix: v(Pid::FxDimMix),
        },
        comp: CompParams {
            limit: v(Pid::FxCompMode) >= 0.5,
            thresh_db: v(Pid::FxCompThresh),
            ratio: v(Pid::FxCompRatio),
            attack_s: v(Pid::FxCompAttack),
            release_s: v(Pid::FxCompRelease),
            gain_db: v(Pid::FxCompGain),
            mix: v(Pid::FxCompMix),
        },
        filter: {
            let ext_pids = FX_FLT_EXT_PIDS[rack_index(off)];
            FilterFxParams {
                kind: FilterType::from_index(v(Pid::FxFltType) as u32).with_pair(v(Pid::FxFltPair) as u32),
                cutoff_hz: keytracked(v(Pid::FxFltCutoff), v(Pid::FxFltKeytrk), note),
                res: v(Pid::FxFltRes),
                drive_db: v(Pid::FxFltDrive),
                mix: v(Pid::FxFltMix),
                gain_db: v(Pid::FxFltGain),
                dual_offset_st: v(Pid::FxFltOffset),
                ext_type: FilterExtType::from_index(val(ext_pids.ext_type as usize) as u32),
                morph: val(ext_pids.morph as usize),
                clean: val(ext_pids.clean as usize) >= 0.5,
            }
        },
        disperser: DisperserParams {
            amount: s(sig.disp_amount),
            freq_hz: s(sig.disp_freq),
            pinch_q: s(sig.disp_pinch),
            spread: s(sig.disp_spread),
            mix: s(sig.disp_mix),
        },
        resonator: ResonatorParams {
            note: s(sig.res_note) + s(sig.res_keytrk) * (note - 60.0),
            decay: s(sig.res_decay),
            tone: s(sig.res_tone),
            harmonic: ResonatorHarmonic::from_index(s(sig.res_harm) as u32),
            damp_hz: s(sig.res_damp),
            mix: s(sig.res_mix),
        },
        transient_shaper: TransientShaperParams {
            attack: s(sig.trans_atk),
            pump: s(sig.trans_pump),
            sustain: s(sig.trans_sus),
            speed: s(sig.trans_speed),
            clip: s(sig.trans_clip) >= 0.5,
            mix: s(sig.trans_mix),
        },
        shaper_table: ShaperTableParams {
            preset: ShaperTablePreset::from_index(s(sig.shaper_preset) as u32),
            frame: s(sig.shaper_frame),
            drive_db: s(sig.shaper_drive),
            bias: s(sig.shaper_bias),
            edge: ShaperEdgeMode::from_index(s(sig.shaper_edge) as u32),
            dc_block: s(sig.shaper_dc) >= 0.5,
            mix: s(sig.shaper_mix),
        },
        tape_stop: TapeStopParams {
            stop: s(sig.tape_stop) >= 0.5,
            stop_time_s: s(sig.tape_stop_tm),
            start_time_s: s(sig.tape_start_tm),
            curve: s(sig.tape_curve),
            mix: s(sig.tape_mix),
        },
        filter_table: FilterTableParams {
            preset: FilterTablePreset::from_index(s(sig.flttbl_preset) as u32),
            frame: s(sig.flttbl_frame),
            cutoff_hz: s(sig.flttbl_cutoff),
            q: s(sig.flttbl_q),
            tilt: s(sig.flttbl_tilt),
            phase_mode: FilterPhaseMode::from_index(s(sig.flttbl_phase) as u32),
            mix: s(sig.flttbl_mix),
        },
        level_db: {
            let mut db = [0.0; FxModuleId::COUNT];
            for (d, pid) in db.iter_mut().zip(FX_LEVEL_PIDS) {
                *d = v(pid);
            }
            let sig_levels = [
                s(sig.disp_level),
                s(sig.res_level),
                s(sig.trans_level),
                s(sig.shaper_level),
                s(sig.tape_level),
                s(sig.flttbl_level),
            ];
            db[FxModuleId::Disperser as usize..].copy_from_slice(&sig_levels);
            db
        },
        second: FxSecondParams::default(),
        // `FxModuleId` order; the Splitter and the Compressor always stay on the main lane.
        lanes: {
            let first = [
                Pid::FxDistLane,
                Pid::FxMbLane,
                Pid::FxEqLane,
                Pid::FxChrLane,
                Pid::FxFlgLane,
                Pid::FxPhsLane,
                Pid::FxDlyLane,
                Pid::FxRevLane,
                Pid::FxConvLane,
                Pid::FxFshLane,
                Pid::FxUtilLane,
                Pid::FxSplitOn,
                Pid::FxHypLane,
                Pid::FxCompOn,
                Pid::FxFltLane,
            ]
            .map(|pid| match pid {
                Pid::FxSplitOn | Pid::FxCompOn => FxLane::Main,
                _ => FxLane::from_index(v(pid) as u32),
            });
            let mut lanes = [FxLane::Main; FxModuleId::COUNT];
            lanes[..first.len()].copy_from_slice(&first);
            let sig_lanes =
                [sig.disp_lane, sig.res_lane, sig.trans_lane, sig.shaper_lane, sig.tape_lane, sig.flttbl_lane]
                    .map(|pid| FxLane::from_index(s(pid) as u32));
            lanes[FxModuleId::Disperser as usize..].copy_from_slice(&sig_lanes);
            lanes
        },
    }
}

/// `hz` moved by `keytrk` (0..1) of the distance from C4 to the MIDI `note`, clamped to 20..20k.
/// Semitones to add to MIDI `note` for the loaded microtuning plus `a4_semis` (the A4 reference
/// as an offset from 440 Hz). Exactly `0.0` for 12-TET at 440 Hz.
#[inline]
fn tune_semis(tuning: Option<&crate::tuning::Tuning>, note: u8, a4_semis: f32) -> f32 {
    tuning.map_or(0.0, |t| t.offset(note)) + a4_semis
}

fn keytracked(hz: f32, keytrk: f32, note: f32) -> f32 {
    (hz * fast_exp2((note - 60.0) / 12.0 * keytrk)).clamp(20.0, 20_000.0)
}

/// Length of the bus-return delay line (covers the Compressor's lookahead up to 192 kHz).
const BUS_DELAY_LEN: usize = 512;

/// Meter channels: Osc 1–3, Sub, Noise (the `SRC_*` indices), Filter 1 and 2, then FX bus 1 and 2.
pub const METER_CHANNELS: usize = 9;
/// Meter channel of Filter 1 (Filter 2 follows).
const METER_FLT1: usize = 5;
/// Meter channel of FX bus 1 (bus 2 follows).
const METER_BUS1: usize = 7;

/// `acc += sig · amp`, the voice's amp ramp `a0 → a1` over the block (as the voice is mixed).
fn meter_add(acc: &mut [[f32; CONTROL_BLOCK]; 2], l: &[f32], r: &[f32], a0: f32, a1: f32) {
    let da = (a1 - a0) / l.len().max(1) as f32;
    let mut a = a0;
    for i in 0..l.len() {
        acc[0][i] += l[i] * a;
        acc[1][i] += r[i] * a;
        a += da;
    }
}

/// All sends off (see `tap`).
const NO_SEND: [[[f32; 2]; SEND_SLOTS]; 2] = [[[0.0; 2]; SEND_SLOTS]; 2];

/// One source's signal (before the voice amp) into its meter and, scaled by its send ramps, into
/// the FX bus accumulators.
#[allow(clippy::too_many_arguments)]
fn tap(
    meter_on: bool,
    meter: &mut [[f32; CONTROL_BLOCK]; 2],
    buses: &mut [[[f32; CONTROL_BLOCK]; 2]; 2],
    send: &[[[f32; 2]; SEND_SLOTS]; 2],
    src: usize,
    l: &[f32],
    r: &[f32],
    a0: f32,
    a1: f32,
) {
    if meter_on {
        meter_add(meter, l, r, a0, a1);
    }
    for (bus, g) in buses.iter_mut().zip(send) {
        let [g0, g1] = g[src];
        if g0 != 0.0 || g1 != 0.0 {
            meter_add(bus, l, r, a0 * g0, a1 * g1);
        }
    }
}

/// Click-free switch of a routing `state` toward `target`: dips `dip` to 0, switches, fades
/// back in over `fade` samples. Switches at once when `idle` (nothing audible on that path).
/// Returns the dip gain at the start and end of this block.
fn dip_switch<T: PartialEq + Copy>(
    state: &mut T,
    target: T,
    dip: &mut LinearSmoother,
    fade: u32,
    idle: bool,
    len: usize,
) -> [f32; 2] {
    if idle {
        *state = target;
        dip.reset(1.0);
    } else if target != *state {
        if dip.value() <= 0.0 {
            *state = target;
            dip.set_target(1.0, fade);
        } else {
            dip.set_target(0.0, fade);
        }
    } else if dip.target() < 1.0 {
        dip.set_target(1.0, fade);
    }
    let (d0, d1) = dip.advance(len as u32);
    [d0, d1]
}

/// Add a filter's output `l`/`r` (voice amplitude ramp `a0 → a1`) into the buses it sends to.
#[allow(clippy::too_many_arguments)]
fn flt_send(
    buses: &mut [[[f32; CONTROL_BLOCK]; 2]; 2],
    send: &[[[f32; 2]; SEND_SLOTS]; 2],
    slot: usize,
    l: &[f32],
    r: &[f32],
    a0: f32,
    a1: f32,
) {
    for (bus, g) in buses.iter_mut().zip(send) {
        let [g0, g1] = g[slot];
        if g0 != 0.0 || g1 != 0.0 {
            meter_add(bus, l, r, a0 * g0, a1 * g1);
        }
    }
}

/// A saved 10-slot order (module IDs); `None` unless it has exactly 10 known IDs.
fn parse_fx_order(ids: &[String]) -> Option<[FxModuleId; FX_SLOTS]> {
    if ids.len() != FX_SLOTS {
        return None;
    }
    let mut order = DEFAULT_FX_ORDER;
    for (i, s) in ids.iter().enumerate() {
        let id = FxModuleId::from_id(s)?;
        // A module may sit in one slot only: twice would run one state twice per block.
        if order[..i].contains(&id) {
            return None;
        }
        order[i] = id;
    }
    Some(order)
}

/// `l += sl`, `r += sr`.
fn add_into(l: &mut [f32], r: &mut [f32], sl: &[f32], sr: &[f32]) {
    for i in 0..sl.len() {
        l[i] += sl[i];
        r[i] += sr[i];
    }
}

/// One voice's noise-source state: the left and right generators and their tilt filters.
#[derive(Clone, Copy)]
struct NoiseVoice {
    ng: [NoiseGen; 2],
    tilt: [Tilt; 2],
    /// Right channel of the noise sample this block (sample mode; the left is the mono signal).
    smp_r: [f32; CONTROL_BLOCK],
}

/// One voice's noise-source settings for a control block: color, stereo, tilt and mix gains.
/// Built after the per-voice modulation, so it holds the modulated values.
#[derive(Clone, Copy)]
struct NoiseMix {
    color: NoiseColor,
    stereo: bool,
    /// Tilt one-pole coefficient (`Tilt::coef`).
    coef: f32,
    /// Tilt amount at block start and end, −1..1.
    tone: [f32; 2],
    /// Linear level at block start and end.
    level: [f32; 2],
    /// Constant left pan gain.
    gl: f32,
    /// Constant right pan gain.
    gr: f32,
    /// Sample mode: `t` already holds the sample's left channel and `NoiseVoice::smp_r` its
    /// right; always mixed in stereo (`stereo` is ignored), the tilt still applies.
    smp: bool,
}

impl NoiseMix {
    /// Render the noise source's mono signal (the left channel in stereo) into `t`; in sample
    /// mode only tilt the sample already rendered there.
    #[inline]
    fn fill_mono(&self, nv: &mut NoiseVoice, t: &mut [f32]) {
        if !self.smp {
            nv.ng[0].fill(self.color, t);
        }
        nv.tilt[0].process(t, self.coef, self.tone[0], self.tone[1]);
    }

    /// Mix the noise source into `l`/`r`: mono `t` panned, or in stereo with a decorrelated
    /// right channel (or the sample's right channel) rendered into `tmp` (`tmp.len() == t.len()`).
    #[inline]
    fn add(&self, nv: &mut NoiseVoice, t: &[f32], tmp: &mut [f32], l: &mut [f32], r: &mut [f32]) {
        if self.smp {
            tmp.copy_from_slice(&nv.smp_r[..tmp.len()]);
            nv.tilt[1].process(tmp, self.coef, self.tone[0], self.tone[1]);
            add_stereo(t, tmp, l, r, self.level, self.gl, self.gr);
        } else if self.stereo {
            nv.ng[1].fill(self.color, tmp);
            nv.tilt[1].process(tmp, self.coef, self.tone[0], self.tone[1]);
            add_stereo(t, tmp, l, r, self.level, self.gl, self.gr);
        } else {
            add_panned(t, l, r, self.level, self.gl, self.gr);
        }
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

/// How a carrier osc is modulated by its incoming routes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
enum FmMode {
    /// Phase modulation (DX-style, pitch stays stable).
    #[default]
    Pm,
    /// Linear through-zero frequency modulation.
    Fm,
    /// Amplitude modulation: `carrier × (1 − d + d·mod)`, ring modulation at d = 1.
    Am,
}

impl FmMode {
    fn from_index(i: u32) -> Self {
        match i {
            1 => FmMode::Fm,
            2 => FmMode::Am,
            _ => FmMode::Pm,
        }
    }
}

/// DC blocker corner in Hz (#74).
const DC_BLOCK_HZ: f32 = 5.0;
/// How long the DC blocker keeps running after the last FM block, in seconds.
const DC_HOLD_S: f32 = 0.5;
/// At the end of the hold the output blends from blocked to unblocked over this long, so DC
/// in the source itself (or a low note's phase shift) never comes back as a step.
const DC_FADE_S: f32 = 0.02;

/// True when a phase-warp slot raises the oscillator's bandwidth enough to want 2× oversampling: an
/// active legacy mode, or an extended phase / amp-shaping mode (not Downsample, filters or
/// the modulator-driven modes).
fn warp_needs_os(values: &[f32], mode: Pid, ext: Pid, amt: Pid) -> bool {
    let e = values[ext as usize];
    let on = if e >= 0.5 { e < 12.5 } else { values[mode as usize] >= 0.5 };
    on && values[amt as usize] > 1e-4
}

/// One-pole DC blocker `y = x - x[n-1] + r·y[n-1]` in place; `st` = `(x[n-1], y[n-1])`.
/// `mix` ramps the output from `y` (0) toward the unblocked `x` (1) across the block.
#[inline]
fn dc_block(x: &mut [f32], st: &mut [f32; 2], r: f32, mix: [f32; 2]) {
    let [mut x1, mut y1] = *st;
    if mix == [0.0, 0.0] {
        for v in x.iter_mut() {
            let y = *v - x1 + r * y1;
            x1 = *v;
            *v = y;
            y1 = y;
        }
    } else {
        let step = (mix[1] - mix[0]) / x.len().max(1) as f32;
        let mut g = mix[0];
        for v in x.iter_mut() {
            g += step;
            let y = *v - x1 + r * y1;
            x1 = *v;
            *v = y + g * (x1 - y);
            y1 = y;
        }
    }
    // Flush the tail to exact zero (no denormals in a silent voice).
    if y1.abs() < 1e-20 {
        y1 = 0.0;
    }
    *st = [x1, y1];
}

/// FM / PM / AM routes of one control block.
#[derive(Default, Clone, Copy)]
struct FmBlock {
    /// Amount ramp (start, end) per [modulator][carrier]; 0 when the route is off.
    amt: [[[f32; 2]; 3]; FM_SRCS],
    /// Modulator has at least one active route (it must run even when not heard).
    used: [bool; FM_SRCS],
    /// Any route active.
    any: bool,
    /// An upward route, self-feedback or hard sync is active: voices render sample by sample.
    interleave: bool,
    /// Osc slot is hard-synced to Osc 1.
    sync: [bool; 3],
    mode: [FmMode; 3],
    /// Mode-switch dip per carrier (start, end), already applied to `amt`.
    dip: [[f32; 2]; 3],
    /// Modulator-driven phase warps (`osc*_warp*_ext` 16..=33) per carrier and warp slot.
    warp: [[WarpRoute; 2]; 3],
}

/// One modulator-driven phase warp: what it does, its modulator (FM source index) and amount ramp.
#[derive(Default, Clone, Copy, PartialEq)]
struct WarpRoute {
    /// `None`: the slot runs no modulator-driven mode (or it is silent this block).
    kind: Option<ModWarpKind>,
    src: usize,
    amt: [f32; 2],
}

impl WarpRoute {
    /// Branch-free per-sample coefficients `(pm, tz, gain_a, gain_b)`: phase offset `a·pm·m`,
    /// TZ FM input `a·tz·m`, gain `1 + a·(gain_a + gain_b·clamp(m))` (see `phase_warp::am_gain` / `rm_gain`).
    fn coefs(&self, dst: usize) -> (f32, f32, f32, f32) {
        let idx = route_index(self.src, dst);
        match self.kind {
            Some(ModWarpKind::Pm) => (idx, 0.0, 0.0, 0.0),
            Some(ModWarpKind::Tz) => (0.0, idx, 0.0, 0.0),
            Some(ModWarpKind::Am) => (0.0, 0.0, -0.5, 0.5),
            Some(ModWarpKind::Rm) => (0.0, 0.0, -1.0, 1.0),
            None => (0.0, 0.0, 0.0, 0.0),
        }
    }
}

/// FM source index of a warp modulator.
const fn warp_src(src: ModWarpSrc) -> usize {
    match src {
        ModWarpSrc::Sub => SRC_SUB,
        ModWarpSrc::Noise => SRC_NOISE,
        ModWarpSrc::Osc(k) => k as usize,
    }
}

/// Per-voice warp amount targets per osc slot and warp slot.
const PW_AMT_TGTS: [[ModTarget; 2]; 3] = [
    [ModTarget::Osc1Warp1Amt, ModTarget::Osc1Warp2Amt],
    [ModTarget::Osc2Warp1Amt, ModTarget::Osc2Warp2Amt],
    [ModTarget::Osc3Warp1Amt, ModTarget::Osc3Warp2Amt],
];

/// Scan-rate mod targets per osc.
const SCAN_TGTS: [ModTarget; 3] = [ModTarget::Osc1Scan, ModTarget::Osc2Scan, ModTarget::Osc3Scan];
/// Initial-phase mod targets per osc (read in a voice's first block).
const INIT_PHASE_TGTS: [ModTarget; 3] = [ModTarget::Osc1InitPhase, ModTarget::Osc2InitPhase, ModTarget::Osc3InitPhase];
/// Mod-matrix targets that add to an FM route amount: (target, modulator, carrier).
const FM_MOD_TARGETS: [(ModTarget, usize, usize); 4] =
    [(ModTarget::Fm2To1, 1, 0), (ModTarget::Fm3To1, 2, 0), (ModTarget::Fm3To2, 2, 1), (ModTarget::Fm1Fb, 0, 0)];

impl FmBlock {
    /// The routes as heard by a voice whose slots marked in `sampler` play the sampler: those
    /// have no phase, so PM/FM routes into them and hard sync do nothing and are dropped here,
    /// so they don't force the per-sample path or 2× oversampling.
    fn for_voice(&self, sampler: [bool; 3], slot_on: [bool; 3]) -> Self {
        let mut b = *self;
        for (s, &smp) in sampler.iter().enumerate() {
            if !smp {
                continue;
            }
            b.sync[s] = false;
            if b.mode[s] != FmMode::Am {
                for src in b.amt.iter_mut() {
                    src[s] = [0.0; 2];
                }
            }
        }
        let on = |a: [f32; 2]| a[0] != 0.0 || a[1] != 0.0;
        b.used = [false; FM_SRCS];
        let mut route_interleave = false;
        for (src, row) in b.amt.iter().enumerate() {
            for (dst, a) in row.iter().enumerate() {
                if on(*a) {
                    b.used[src] = true;
                    route_interleave |= src < 3 && src <= dst;
                }
            }
        }
        b.sync[1] &= slot_on[1] || b.used[1];
        b.sync[2] &= slot_on[2] || b.used[2];
        b.interleave = route_interleave || b.sync[1] || b.sync[2];
        b.any = b.used.iter().any(|u| *u) || b.sync[1] || b.sync[2];
        b.add_warp_flags();
        b
    }

    /// Set the voice's modulator-driven warps from the block's `base` routes: per-voice amount
    /// offsets `modv` [slot][warp] = (start, end) added and clamped to `[0, 1]`; only carriers
    /// that play the wavetable engine and are heard (`carrier`) get them.
    fn set_warps(&mut self, base: &[[WarpRoute; 2]; 3], carrier: [bool; 3], modv: [[[f32; 2]; 2]; 3]) {
        for s in 0..3 {
            for k in 0..2 {
                let mut r = base[s][k];
                if r.kind.is_none() || !carrier[s] {
                    continue;
                }
                let [d0, d1] = modv[s][k];
                r.amt = [(r.amt[0] + d0).clamp(0.0, 1.0), (r.amt[1] + d1).clamp(0.0, 1.0)];
                if r.amt != [0.0, 0.0] {
                    self.warp[s][k] = r;
                }
            }
        }
        self.add_warp_flags();
    }

    /// Mark the modulators of active warps as used (upward and self warps need the per-sample path).
    fn add_warp_flags(&mut self) {
        for dst in 0..3 {
            for r in self.warp[dst] {
                if r.kind.is_some() {
                    self.used[r.src] = true;
                    self.any = true;
                    self.interleave |= r.src < 3 && r.src <= dst;
                }
            }
        }
    }

    /// Active modulator-driven warps of carrier `dst`.
    fn warps(&self, dst: usize) -> impl Iterator<Item = &WarpRoute> + '_ {
        self.warp[dst].iter().filter(|r| r.kind.is_some())
    }

    /// Carrier `dst` has a modulator-driven warp.
    fn has_warp(&self, dst: usize) -> bool {
        self.warps(dst).next().is_some()
    }

    /// Carrier `dst` has a warp of one of `kinds`.
    fn has_warp_of(&self, dst: usize, kinds: &[ModWarpKind]) -> bool {
        self.warps(dst).any(|r| r.kind.is_some_and(|k| kinds.contains(&k)))
    }

    /// Peak frequency deviation in Hz added by the PM / TZ FM warps of `dst` (carrier at `fc`).
    fn warp_deviation(&self, dst: usize, fc: f32, rate: impl Fn(usize) -> f32) -> f32 {
        self.warps(dst)
            .map(|r| {
                let (pm, tz, _, _) = r.coefs(dst);
                r.amt[0].max(r.amt[1]) * (pm * rate(r.src) + tz * fc)
            })
            .sum()
    }

    /// Highest fundamental of the modulators of `dst`'s PM / TZ FM warps.
    fn warp_fmax(&self, dst: usize, rate: impl Fn(usize) -> f32) -> f32 {
        self.warps(dst)
            .filter(|r| matches!(r.kind, Some(ModWarpKind::Pm | ModWarpKind::Tz)))
            .map(|r| rate(r.src))
            .fold(0.0, f32::max)
    }

    /// The routes of the first (`h` = 0) or second half of the block (amount ramps split).
    fn sub(&self, h: usize, n: usize) -> Self {
        let mut b = *self;
        for a in b.amt.iter_mut().flatten() {
            *a = sub(*a, h, n);
        }
        for r in b.warp.iter_mut().flatten() {
            r.amt = half(r.amt, h);
        }
        b
    }

    /// Whether carrier `dst` has an active route.
    fn has_input(&self, dst: usize) -> bool {
        self.amt.iter().any(|a| a[dst] != [0.0, 0.0])
    }

    /// Active routes into `dst`: (modulator, amount at block start, change per sample).
    fn routes(&self, dst: usize, len: usize) -> impl Iterator<Item = (usize, f32, f32)> + '_ {
        let n = len.max(1) as f32;
        self.amt.iter().enumerate().filter(move |(_, a)| a[dst] != [0.0, 0.0]).map(move |(src, a)| {
            let a = a[dst];
            (src, a[0], (a[1] - a[0]) / n)
        })
    }

    /// Σ amount · modulator into `out` (overwritten), amounts ramped per sample.
    fn sum_input(&self, dst: usize, mods: &[[f32; CONTROL_BLOCK]; FM_SRCS], out: &mut [f32]) {
        out.fill(0.0);
        for (src, a0, da) in self.routes(dst, out.len()) {
            let mut w = a0;
            for (o, x) in out.iter_mut().zip(&mods[src]) {
                *o += w * x;
                w += da;
            }
        }
    }

    /// AM gain Π (1 − d + d·mod) over the routes into `dst` (overwritten): every factor stays in
    /// [−1, 1] by clamping modulators to [−1, 1], so stacking routes or >0 dBFS samples never boost.
    fn am_gain(&self, dst: usize, mods: &[[f32; CONTROL_BLOCK]; FM_SRCS], out: &mut [f32]) {
        out.fill(1.0);
        for (src, a0, da) in self.routes(dst, out.len()) {
            let mut w = a0;
            for (o, x) in out.iter_mut().zip(&mods[src]) {
                *o *= 1.0 - w + w * x.clamp(-1.0, 1.0);
                w += da;
            }
        }
    }

    /// Peak frequency deviation in Hz of carrier `dst`: Σ index · `rate(modulator)`.
    fn deviation(&self, dst: usize, rate: impl Fn(usize) -> f32) -> f32 {
        self.amt.iter().enumerate().map(|(src, a)| route_index(src, dst) * a[dst][0].max(a[dst][1]) * rate(src)).sum()
    }
}

impl SlotBlock {
    /// Level and position ramps of the first (`h` = 0) or second half of the block.
    fn sub(self, h: usize, n: usize) -> Self {
        Self {
            level: sub(self.level, h, n),
            pos: sub(self.pos, h, n),
            gr_pos: sub(self.gr_pos, h, n),
            sp_pos: sub(self.sp_pos, h, n),
            st_pos: sub(self.st_pos, h, n),
            offset_semis: sub(self.offset_semis, h, n),
            ..self
        }
    }
}

/// Above this share of the sample rate the estimated FM bandwidth of a carrier (Carson:
/// carrier + peak deviation + highest modulator) aliases audibly: Normal quality oversamples.
const OS_BANDWIDTH: f32 = 0.33;

/// Whether a voice needs 2× oversampling this block: never in Eco, whenever PM/FM (or
/// feedback) is active in High, in Normal when a carrier's FM bandwidth reaches
/// [`OS_BANDWIDTH`].
fn needs_oversampling(
    fm: &FmBlock,
    slot: &[SlotBlock; 3],
    note: f32,
    pitch: f32,
    sub_div: f32,
    sr: f32,
    quality: u32,
) -> bool {
    if quality == 0 || !fm.any {
        return false;
    }
    let f = |s: usize| note_to_hz(note + pitch + slot[s].offset_semis[0].max(slot[s].offset_semis[1]));
    let rate = |src: usize| match src {
        0..=2 => f(src),
        SRC_SUB => f(0) / sub_div,
        _ => 0.0,
    };
    (0..3).any(|s| {
        let route = fm.has_input(s) && fm.mode[s] != FmMode::Am;
        let warp = fm.has_warp_of(s, &[ModWarpKind::Pm, ModWarpKind::Tz]);
        if !route && !warp {
            return false;
        }
        if quality >= 2 {
            return true;
        }
        let fc = f(s);
        let (mut dev, mut fmax) = (0.0, 0.0);
        if route {
            dev = match fm.mode[s] {
                FmMode::Fm => fm.deviation(s, |_| fc),
                _ => fm.deviation(s, rate),
            };
            fmax = fm
                .amt
                .iter()
                .enumerate()
                .filter(|(_, a)| a[s] != [0.0, 0.0])
                .map(|(src, _)| rate(src))
                .fold(0.0, f32::max);
        }
        dev += fm.warp_deviation(s, fc, rate);
        fmax = fmax.max(fm.warp_fmax(s, rate));
        fc + dev + fmax > OS_BANDWIDTH * sr
    })
}

/// Block-constant inputs of the oscillator section of one voice.
#[derive(Clone, Copy)]
struct OscCtx<'a> {
    fm: &'a FmBlock,
    slot: &'a [SlotBlock; 3],
    /// Cross-osc spectral modulator bus (`0..=4`) per osc slot, if active.
    sp_mod_bus: [Option<usize>; 3],
    /// Whether each bus (`0..=2` oscs, `3` sub, `4` noise) is needed as a spectral modulator.
    sp_mod_needed: [bool; 5],
    note: f32,
    /// Expression pitch offset (semitones) at block start and end.
    pitch: [f32; 2],
    pos_off: [f32; 2],
    interp: InterpMode,
    sr: f32,
    sub_div: f32,
    /// Self-feedback lowpass coefficient at the rate this block renders at, and at 2×.
    fb_coef: f32,
    fb_coef_2x: f32,
    fb_coef_4x: f32,
    /// 1, or 0.5 when rendering at twice the sample rate (all frequencies halved).
    freq_scale: f32,
    /// Render on the per-sample path even without upward routes / feedback / sync.
    force_step: bool,
}

/// Render osc 1–3 of voice `v` for `len` samples into `vl`/`vr` (added). Sub and noise must
/// already be in `mods`; the oscs' mono signals are written there.
#[allow(clippy::too_many_arguments)]
fn render_oscs(
    c: &OscCtx,
    slots: &mut [OscEngine; 3],
    v: usize,
    d: &mut VoiceDsp,
    mods: &mut [[f32; CONTROL_BLOCK]; FM_SRCS],
    len: usize,
    vl: &mut [f32],
    vr: &mut [f32],
    mut split_out: Option<&mut [[[f32; CONTROL_BLOCK]; 2]; 3]>,
) {
    let (fm, slot, sr, scale) = (c.fm, c.slot, c.sr, c.freq_scale);
    // The block path doesn't scale carrier frequencies: 2× always renders per sample.
    debug_assert!(c.force_step || scale == 1.0);
    // Hard-sync master: Osc 1's fundamental (pitch ramp across the block).
    // Clamped below Nyquist: extreme transposition + bend never wraps more than once.
    let master = [
        (note_to_hz(c.note + c.pitch[0] + slot[0].offset_semis[0]) as f64 * scale as f64 / sr as f64).min(0.45),
        (note_to_hz(c.note + c.pitch[1] + slot[0].offset_semis[1]) as f64 * scale as f64 / sr as f64).min(0.45),
    ];

    // Fundamental of every modulator, for the band limit of the carriers (noise: none,
    // its phase noise is not tonal aliasing).
    let mut f_mod = [0.0f32; FM_SRCS];
    for (f, sb) in f_mod.iter_mut().zip(slot.iter()) {
        *f = note_to_hz(c.note + c.pitch[0].max(c.pitch[1]) + sb.offset_semis[0].max(sb.offset_semis[1])) * scale;
    }
    f_mod[SRC_SUB] = f_mod[0] / c.sub_div;

    // Carriers in the fixed order 3 → 2 → 1 when FM is active so every downward modulator is ready.
    // Without FM, sort `[0, 1, 2]` so any cross-osc spectral modulator renders before its carrier.
    let mut order = if fm.any { [2, 1, 0] } else { [0, 1, 2] };
    if !fm.any {
        for _ in 0..2 {
            for idx in 0..2 {
                let a = order[idx];
                let b = order[idx + 1];
                if c.sp_mod_bus[a] == Some(b) && c.sp_mod_bus[b] != Some(a) {
                    order.swap(idx, idx + 1);
                }
            }
        }
        // Check first vs last pair as well (e.g. Osc 1 modulated by Osc 3).
        if c.sp_mod_bus[order[0]] == Some(order[2]) && c.sp_mod_bus[order[2]] != Some(order[0]) {
            order.swap(0, 2);
        }
    }
    let mut osc_out = [[[0.0f32; CONTROL_BLOCK]; 2]; 3];
    let mut ran = [false; 3];
    let stepped = fm.interleave || c.force_step;
    // A TZ FM warp that stopped: its last phase offset moves into the oscillator phase (no jump).
    for (s, tz) in d.tz_off.iter_mut().enumerate() {
        if *tz != 0.0 && !fm.has_warp_of(s, &[ModWarpKind::Tz]) {
            slots[s].shift_phase(v, *tz);
            *tz = 0.0;
        }
    }
    // FM / PM / AM can leave DC on a carrier (#74): an osc with FM input goes through a ~5 Hz
    // DC blocker, which keeps running for DC_HOLD_S after its input ends so its tail settles.
    // Oscs without FM input stay untouched.
    // Rate of the samples this call renders (2× renders halves with `freq_scale` 0.5).
    let eff_sr = sr / scale;
    let fade_len = DC_FADE_S * eff_sr;
    // Blend toward the unblocked signal over the last DC_FADE_S of the hold (0 = blocked).
    let dc_mix = |h: u32| 1.0 - (h as f32).min(fade_len) / fade_len;
    let mut dc_g = [[0.0f32; 2]; 3];
    let mut dc_on = [false; 3];
    for (s, h) in d.dc_hold.iter_mut().enumerate() {
        let before = *h;
        let dc_warp = slots[s].voice_kind(v) == OscKind::Wavetable && slots[s].wavetable_mut().has_dc_warp(v);
        if fm.has_input(s) || fm.has_warp(s) || dc_warp {
            if *h == 0 {
                // Starts from silence state, so its first output equals its input (no step).
                d.dc[s] = [[0.0; 2]; 2];
            }
            *h = (DC_HOLD_S * eff_sr) as u32;
        } else {
            *h = h.saturating_sub(len as u32);
        }
        // Active while the hold ran during this block (including the block it reaches 0).
        dc_on[s] = before > 0 || *h > 0;
        dc_g[s] = [if before == 0 { 0.0 } else { dc_mix(before) }, dc_mix(*h)];
    }
    let dc_run = dc_on.iter().any(|&on| on);
    if stepped {
        let ctx = StepCtx {
            fm,
            slot,
            sp_mod_bus: c.sp_mod_bus,
            note: c.note,
            pitch: c.pitch,
            pos_off: c.pos_off,
            interp: c.interp,
            sr,
            freq_scale: scale,
            f_mod,
            fb_coef: c.fb_coef,
            master,
        };
        render_interleaved(&ctx, slots, v, d, mods, len, &mut osc_out, &mut ran);
    }
    for s in order {
        if stepped {
            break;
        }
        let sb = &slot[s];
        let is_mod = fm.used[s] || c.sp_mod_needed[s];
        if !sb.on && !is_mod {
            continue;
        }
        ran[s] = true;
        let freq_hz = [
            note_to_hz(c.note + c.pitch[0] + sb.offset_semis[0]),
            note_to_hz(c.note + c.pitch[1] + sb.offset_semis[1]),
        ];
        // Non-phase engines (Sampler, Granular) only accept AM as carriers.
        let kind = slots[s].voice_kind(v);
        let no_phase = !kind.has_phase();
        let mode = fm.has_input(s).then_some(fm.mode[s]).filter(|m| !no_phase || *m == FmMode::Am);
        // Per sample: phase offset in radians (PM, FM) or gain (AM).
        let mut buf = [0.0f32; CONTROL_BLOCK];
        let buf = &mut buf[..len];
        let mut fm_hz = 0.0f32;
        match mode {
            Some(FmMode::Pm) => {
                fm.sum_input(s, mods, buf);
                for b in buf.iter_mut() {
                    *b *= FM_INDEX;
                }
                // Peak deviation, assuming each modulator's energy at its fundamental.
                fm_hz = fm.deviation(s, |src| f_mod[src]);
            }
            Some(FmMode::Fm) => {
                // Linear through-zero FM = PM by the integrated modulator. Frequency
                // deviation at index 1 equals the carrier frequency.
                fm.sum_input(s, mods, buf);
                let w0 = (TAU * freq_hz[0] / sr) as f64;
                let dw = (TAU * (freq_hz[1] - freq_hz[0]) / sr) as f64 / len as f64;
                let mut x = if d.last_mode[s] == Some(FmMode::Fm) { d.last_off[s] } else { 0.0 };
                for (i, b) in buf.iter_mut().enumerate() {
                    x += (FM_INDEX * *b) as f64 * (w0 + dw * i as f64);
                    x -= (x * (1.0 / std::f64::consts::TAU)).round() * std::f64::consts::TAU;
                    *b = x as f32;
                }
                fm_hz = fm.deviation(s, |_| freq_hz[0].max(freq_hz[1]));
            }
            Some(FmMode::Am) => fm.am_gain(s, mods, buf),
            None => {}
        }
        // Modulator-driven warps: PM adds to the phase offset, TZ FM adds its integrated offset,
        // AM / RM multiply the gain. Their modulators are downward (or sub / noise) here.
        let mut gbuf = [1.0f32; CONTROL_BLOCK];
        let gbuf = &mut gbuf[..len];
        if mode == Some(FmMode::Am) {
            gbuf.copy_from_slice(buf);
            buf.fill(0.0);
        }
        let (mut warp_pm, mut warp_tz, mut warp_gain) = (false, false, false);
        let mut tz_in = [0.0f32; CONTROL_BLOCK];
        let n = len as f32;
        for r in fm.warps(s) {
            let (pm, tz, ga, gb) = r.coefs(s);
            let (a0, da) = (r.amt[0], (r.amt[1] - r.amt[0]) / n);
            let m = &mods[r.src][..len];
            let mut a = a0;
            if pm != 0.0 {
                warp_pm = true;
                for (b, x) in buf.iter_mut().zip(m) {
                    *b += a * pm * x;
                    a += da;
                }
            } else if tz != 0.0 {
                warp_tz = true;
                for (t, x) in tz_in[..len].iter_mut().zip(m) {
                    *t += a * tz * x;
                    a += da;
                }
            } else {
                warp_gain = true;
                for (g, x) in gbuf.iter_mut().zip(m) {
                    *g *= 1.0 + a * (ga + gb * x.clamp(-1.0, 1.0));
                    a += da;
                }
            }
        }
        if warp_pm || warp_tz {
            fm_hz += fm.warp_deviation(s, freq_hz[0].max(freq_hz[1]), |src| f_mod[src]);
        }
        let has_off = matches!(mode, Some(FmMode::Pm | FmMode::Fm)) || warp_pm;
        // Phase offset continuity: when the mode changes (route on/off, PM ↔ FM ↔ AM),
        // move the offset difference into the oscillator phase instead of jumping.
        let off = |x: f32| if has_off { x as f64 } else { 0.0 };
        let first = off(buf.first().copied().unwrap_or(0.0));
        if mode != d.last_mode[s] && d.last_off[s] != first {
            slots[s].shift_phase(v, d.last_off[s] - first);
        }
        d.last_off[s] = off(buf.last().copied().unwrap_or(0.0));
        d.last_mode[s] = mode;
        if warp_tz {
            // Linear through-zero FM: PM by the integrated modulator (index 1 = carrier frequency).
            let w0 = (TAU * freq_hz[0] / sr) as f64;
            let dw = (TAU * (freq_hz[1] - freq_hz[0]) / sr) as f64 / len as f64;
            let mut x = d.tz_off[s];
            for (i, (b, t)) in buf.iter_mut().zip(&tz_in[..len]).enumerate() {
                x += *t as f64 * (w0 + dw * i as f64);
                x -= (x * (1.0 / std::f64::consts::TAU)).round() * std::f64::consts::TAU;
                *b += x as f32;
            }
            d.tz_off[s] = x;
        }

        let base_pos = match kind {
            OscKind::Granular => sb.gr_pos,
            OscKind::Spectral => sb.sp_pos,
            OscKind::Stretch => sb.st_pos,
            _ => sb.pos,
        };
        let mf = ModFrame {
            freq_hz,
            level: sb.level,
            pan: sb.pan,
            position: [(base_pos[0] + c.pos_off[0]).clamp(0.0, 1.0), (base_pos[1] + c.pos_off[1]).clamp(0.0, 1.0)],
            unison: sb.unison,
            detune_cents: sb.detune,
            width: sb.width,
            interp: c.interp,
            fm_hz,
        };
        let pm = (has_off || warp_tz).then_some(&buf[..]);
        if kind == OscKind::Spectral {
            if let Some(src_bus) = c.sp_mod_bus[s] {
                slots[s].spectral_mut().push_mod_audio(v, &mods[src_bus][..len]);
            }
        }
        let mono = if is_mod { Some(&mut mods[s][..len]) } else { None };
        if kind == OscKind::Stretch {
            slots[s].stretch_mut().set_rate_scale(c.freq_scale);
        }
        if !dc_run {
            if let Some(buses) = split_out.as_deref_mut() {
                let [ol, or] = &mut buses[s];
                slots[s].process(v, [&mut ol[..len], &mut or[..len]], &mf, pm, mono);
            } else {
                slots[s].process(v, [&mut *vl, &mut *vr], &mf, pm, mono);
            }
            if kind == OscKind::Stretch {
                slots[s].stretch_mut().set_rate_scale(1.0);
            }
            continue;
        }
        let [ol, or] = &mut osc_out[s];
        let (ol, or) = (&mut ol[..len], &mut or[..len]);
        slots[s].process(v, [&mut *ol, &mut *or], &mf, pm, mono);
        if kind == OscKind::Stretch {
            slots[s].stretch_mut().set_rate_scale(1.0);
        }
        if mode == Some(FmMode::Am) || warp_gain {
            for ((l, r), g) in ol.iter_mut().zip(or.iter_mut()).zip(gbuf.iter()) {
                *l *= g;
                *r *= g;
            }
            if is_mod {
                for (m, g) in mods[s][..len].iter_mut().zip(gbuf.iter()) {
                    *m *= g;
                }
            }
        }
    }
    if !stepped {
        // The sync master keeps running, so sync switched on later is in phase.
        let n = len as f64;
        let p = d.sync_phase + master[0] * n + (master[1] - master[0]) / n * (n * (n - 1.0) * 0.5);
        d.sync_phase = p - p.floor();
        d.sync_pend = [[0.0; 3]; 3];
        // Upward routes / feedback switching on next block start from real values.
        for s in 0..3 {
            let last = if ran[s] && fm.used[s] { mods[s][len - 1] } else { 0.0 };
            d.fm_prev[s] = last;
            d.fb_lp[s] = last;
        }
    }
    if dc_run {
        let r = (-TAU * DC_BLOCK_HZ / eff_sr).exp();
        for (s, [ol, or]) in osc_out.iter_mut().enumerate() {
            if !dc_on[s] {
                continue;
            }
            let g = dc_g[s];
            if !ran[s] {
                // A paused osc restarts from silence state.
                d.dc[s] = [[0.0; 2]; 2];
                continue;
            }
            dc_block(&mut ol[..len], &mut d.dc[s][0], r, g);
            dc_block(&mut or[..len], &mut d.dc[s][1], r, g);
        }
    }
    if fm.any || stepped || dc_run {
        if let Some(buses) = split_out {
            for (s, [ol, or]) in osc_out.iter().enumerate() {
                if ran[s] {
                    buses[s][0][..len].copy_from_slice(&ol[..len]);
                    buses[s][1][..len].copy_from_slice(&or[..len]);
                }
            }
        } else {
            for (s, [ol, or]) in osc_out.iter().enumerate() {
                if ran[s] {
                    for ((a, b), (l, r)) in vl.iter_mut().zip(vr.iter_mut()).zip(ol.iter().zip(or.iter())) {
                        *a += l;
                        *b += r;
                    }
                }
            }
        }
    }
}

/// Render osc 1–3 of voice `v` at `n` (2 or 4) times the sample rate (`n` sub-blocks of `len` oversampled
/// samples on the per-sample path) and decimate into `vl`/`vr` (or per-osc `split_out`).
/// `enter`: first 2× block of a voice that was already sounding (decimators start primed).
/// `meter` (summed path only): also receives each osc's 2× output at the 1× sample points, for the meters.
#[allow(clippy::too_many_arguments)]
fn render_oscs_os(
    c: &OscCtx,
    n: usize,
    slots: &mut [OscEngine; 3],
    v: usize,
    d: &mut VoiceDsp,
    mods: &[[f32; CONTROL_BLOCK]; FM_SRCS],
    len: usize,
    vl: &mut [f32],
    vr: &mut [f32],
    enter: bool,
    split_out: Option<&mut [[[f32; CONTROL_BLOCK]; 2]; 3]>,
    mut meter: Option<&mut [[[f32; CONTROL_BLOCK]; 2]; 3]>,
) {
    // Sub, noise and filter outputs as modulators, upsampled (linear interpolation; the odd samples land on
    // the 1× samples, so they lag the direct path by half a 1× sample — harmless).
    let mut up = [[0.0f32; 4 * CONTROL_BLOCK]; 4];
    for (k, src) in SRC_EXT.into_iter().enumerate() {
        if !c.fm.used[src] {
            d.os_ext[k] = mods[src][len - 1];
            continue;
        }
        let mut prev = d.os_ext[k];
        if n == 2 {
            for (pair, x) in up[k][..2 * len].chunks_exact_mut(2).zip(&mods[src][..len]) {
                pair[0] = 0.5 * (prev + x);
                pair[1] = *x;
                prev = *x;
            }
        } else {
            for (quad, x) in up[k][..4 * len].chunks_exact_mut(4).zip(&mods[src][..len]) {
                for (j, q) in quad.iter_mut().enumerate() {
                    *q = prev + (x - prev) * ((j + 1) as f32 * 0.25);
                }
                prev = *x;
            }
        }
        d.os_ext[k] = prev;
    }
    if let Some(buses) = split_out {
        let mut out = [[[0.0f32; 4 * CONTROL_BLOCK]; 2]; 3];
        for h in 0..n {
            let fm = c.fm.sub(h, n);
            let slot = c.slot.map(|sb| sb.sub(h, n));
            let hc = OscCtx {
                fm: &fm,
                slot: &slot,
                pitch: sub(c.pitch, h, n),
                pos_off: sub(c.pos_off, h, n),
                freq_scale: c.freq_scale / n as f32,
                force_step: true,
                fb_coef: if n == 4 { c.fb_coef_4x } else { c.fb_coef_2x },
                ..*c
            };
            let mut m = [[0.0f32; CONTROL_BLOCK]; FM_SRCS];
            let r = h * len..(h + 1) * len;
            for (k, src) in SRC_EXT.into_iter().enumerate() {
                m[src][..len].copy_from_slice(&up[k][r.clone()]);
            }
            let mut half_bus = [[[0.0f32; CONTROL_BLOCK]; 2]; 3];
            let (mut dummy_l, mut dummy_r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
            render_oscs(&hc, slots, v, d, &mut m, len, &mut dummy_l[..len], &mut dummy_r[..len], Some(&mut half_bus));
            for s in 0..3 {
                out[s][0][r.clone()].copy_from_slice(&half_bus[s][0][..len]);
                out[s][1][r.clone()].copy_from_slice(&half_bus[s][1][..len]);
            }
        }
        for s in 0..3 {
            if enter {
                d.dec[s][0].prime(out[s][0][0]);
                d.dec[s][1].prime(out[s][1][0]);
                d.dec4[s][0].prime(out[s][0][0]);
                d.dec4[s][1].prime(out[s][1][0]);
            }
            for ch in 0..2 {
                if n == 4 {
                    let mut mid = [0.0f32; 2 * CONTROL_BLOCK];
                    d.dec4[s][ch].process_into(&out[s][ch][..4 * len], &mut mid[..2 * len]);
                    d.dec[s][ch].process_add(&mid[..2 * len], &mut buses[s][ch][..len]);
                } else {
                    d.dec[s][ch].process_add(&out[s][ch][..2 * len], &mut buses[s][ch][..len]);
                }
            }
        }
        return;
    }

    let mut out = [[0.0f32; 4 * CONTROL_BLOCK]; 2];
    for h in 0..n {
        let fm = c.fm.sub(h, n);
        let slot = c.slot.map(|sb| sb.sub(h, n));
        let hc = OscCtx {
            fm: &fm,
            slot: &slot,
            pitch: sub(c.pitch, h, n),
            pos_off: sub(c.pos_off, h, n),
            freq_scale: c.freq_scale / n as f32,
            force_step: true,
            fb_coef: if n == 4 { c.fb_coef_4x } else { c.fb_coef_2x },
            ..*c
        };
        let mut m = [[0.0f32; CONTROL_BLOCK]; FM_SRCS];
        let r = h * len..(h + 1) * len;
        for (k, src) in SRC_EXT.into_iter().enumerate() {
            m[src][..len].copy_from_slice(&up[k][r.clone()]);
        }
        let [ol, or] = &mut out;
        if let Some(buses) = meter.as_deref_mut() {
            let mut half_bus = [[[0.0f32; CONTROL_BLOCK]; 2]; 3];
            let (mut dummy_l, mut dummy_r) = ([0.0f32; CONTROL_BLOCK], [0.0f32; CONTROL_BLOCK]);
            render_oscs(&hc, slots, v, d, &mut m, len, &mut dummy_l[..len], &mut dummy_r[..len], Some(&mut half_bus));
            for (s, [hl, hr]) in half_bus.iter().enumerate() {
                for i in 0..len {
                    ol[h * len + i] += hl[i];
                    or[h * len + i] += hr[i];
                }
                // The last of every `n` oversampled samples sits on a 1× sample point.
                for i in 0..len {
                    let k = h * len + i;
                    if k % n == n - 1 {
                        buses[s][0][k / n] = hl[i];
                        buses[s][1][k / n] = hr[i];
                    }
                }
            }
        } else {
            render_oscs(&hc, slots, v, d, &mut m, len, &mut ol[r.clone()], &mut or[r], None);
        }
    }
    if enter {
        d.dec[0][0].prime(out[0][0]);
        d.dec[0][1].prime(out[1][0]);
        d.dec4[0][0].prime(out[0][0]);
        d.dec4[0][1].prime(out[1][0]);
    }
    if n == 4 {
        let mut mid = [[0.0f32; 2 * CONTROL_BLOCK]; 2];
        d.dec4[0][0].process_into(&out[0][..4 * len], &mut mid[0][..2 * len]);
        d.dec4[0][1].process_into(&out[1][..4 * len], &mut mid[1][..2 * len]);
        d.dec[0][0].process_add(&mid[0][..2 * len], vl);
        d.dec[0][1].process_add(&mid[1][..2 * len], vr);
    } else {
        d.dec[0][0].process_add(&out[0][..2 * len], vl);
        d.dec[0][1].process_add(&out[1][..2 * len], vr);
    }
}

/// First (`h` = 0) or second half of a linear ramp.
fn sub(r: [f32; 2], h: usize, n: usize) -> [f32; 2] {
    if n == 2 {
        return half(r, h);
    }
    let at = |k: usize| r[0] + (r[1] - r[0]) * (k as f32 / n as f32);
    [at(h), at(h + 1)]
}

/// First (`h` = 0) or second half of a linear ramp.
fn half(r: [f32; 2], h: usize) -> [f32; 2] {
    let mid = 0.5 * (r[0] + r[1]);
    if h == 0 {
        [r[0], mid]
    } else {
        [mid, r[1]]
    }
}

/// Block-constant inputs of the per-sample FM path.
struct StepCtx<'a> {
    fm: &'a FmBlock,
    slot: &'a [SlotBlock; 3],
    sp_mod_bus: [Option<usize>; 3],
    note: f32,
    /// Expression pitch offset (semitones) at block start and end.
    pitch: [f32; 2],
    pos_off: [f32; 2],
    interp: InterpMode,
    sr: f32,
    /// 1, or 0.5 at twice the sample rate.
    freq_scale: f32,
    /// Fundamental of every modulator (band limit estimate, already scaled).
    f_mod: [f32; FM_SRCS],
    fb_coef: f32,
    /// Hard-sync master increment (cycles per sample) at block start and end.
    master: [f64; 2],
}

/// Render osc 1–3 of voice `v` sample by sample (any upward route or self-feedback active):
/// per sample the oscs run 3 → 2 → 1; a modulator later in that order (upward route) and an
/// osc's own output (feedback, lowpassed) are read one sample late. Output goes to `osc_out`
/// (level and pan applied), `ran` marks the oscs that ran.
#[allow(clippy::too_many_arguments)]
fn render_interleaved(
    ctx: &StepCtx,
    slots: &mut [OscEngine; 3],
    v: usize,
    d: &mut VoiceDsp,
    mods: &[[f32; CONTROL_BLOCK]; FM_SRCS],
    len: usize,
    osc_out: &mut [[[f32; CONTROL_BLOCK]; 2]; 3],
    ran: &mut [bool; 3],
) {
    let fm = ctx.fm;
    // Non-phase voices (Sampler, Granular) have no phase to step: they render block-wise up front
    // (output and mono signal); the loop below only applies AM to them and feeds them to carriers.
    let kinds = [0, 1, 2].map(|s| slots[s].voice_kind(v));
    let no_phase = kinds.map(|k| !k.has_phase());
    let [e0, e1, e2] = slots;
    let ((w0, s0, g0, p0, st0), (w1, s1, g1, p1, st1), (w2, s2, g2, p2, st2)) =
        (e0.parts_mut(), e1.parts_mut(), e2.parts_mut());
    let eng: [&mut WavetableEngine; 3] = [w0, w1, w2];
    let smp = [s0, s1, s2];
    let gr = [g0, g1, g2];
    let sp = [p0, p1, p2];
    let st = [st0, st1, st2];
    let mut pre = [[0.0f32; CONTROL_BLOCK]; 3];

    // Block setup per osc: stepper, mode, routes (modulator, amount, change per sample, index),
    // FM integrator and carrier phase increment for FM mode.
    let mut steps = [None, None, None];
    let mut mode = [None; 3];
    // Per route: slot in `vals` below to read, amount, change per sample, index.
    let mut routes = [[(0usize, 0.0f32, 0.0f32, 0.0f32); FM_SRCS]; 3];
    let mut nroutes = [0usize; 3];
    let mut x = [0.0f64; 3];
    let mut w = [(0.0f64, 0.0f64); 3];
    // Modulator-driven warps per carrier: value slot, amount, change per sample, then the
    // coefficients of `WarpRoute::coefs` (PM, TZ FM, gain a, gain b).
    let mut wroutes = [[(0usize, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32); 2]; 3];
    let mut nwarps = [0usize; 3];
    let mut has_off = [false; 3];
    let mut has_tz = [false; 3];
    let mut tz = d.tz_off;
    for s in 0..3 {
        let sb = &ctx.slot[s];
        if !sb.on && !fm.used[s] {
            continue;
        }
        ran[s] = true;
        let freq_hz = [
            note_to_hz(ctx.note + ctx.pitch[0] + sb.offset_semis[0]) * ctx.freq_scale,
            note_to_hz(ctx.note + ctx.pitch[1] + sb.offset_semis[1]) * ctx.freq_scale,
        ];
        mode[s] = fm.has_input(s).then_some(fm.mode[s]).filter(|m| !no_phase[s] || *m == FmMode::Am);
        let mut fm_hz = match mode[s] {
            Some(FmMode::Pm) => fm.deviation(s, |src| ctx.f_mod[src]),
            Some(FmMode::Fm) => fm.deviation(s, |_| freq_hz[0].max(freq_hz[1])),
            _ => 0.0,
        };
        // Which value a route or warp reads, decided once per block (see `vals`).
        let vslot = |src: usize| match src {
            k if k == s => V_FB + s,
            k if k < 3 && k > s => V_CUR + k,
            k if k < 3 => V_PREV + k,
            k => V_EXT + k - 3,
        };
        for (src, a0, da) in fm.routes(s, len) {
            routes[s][nroutes[s]] = (vslot(src), a0, da, route_index(src, s));
            nroutes[s] += 1;
        }
        has_off[s] = matches!(mode[s], Some(FmMode::Pm | FmMode::Fm));
        for r in fm.warps(s) {
            let (pm, tzc, ga, gb) = r.coefs(s);
            has_off[s] |= pm != 0.0;
            has_tz[s] |= tzc != 0.0;
            wroutes[s][nwarps[s]] = (vslot(r.src), r.amt[0], (r.amt[1] - r.amt[0]) / len as f32, pm, tzc, ga, gb);
            nwarps[s] += 1;
        }
        if nwarps[s] > 0 {
            fm_hz += fm.warp_deviation(s, freq_hz[0].max(freq_hz[1]), |src| ctx.f_mod[src]);
        }
        x[s] = if d.last_mode[s] == Some(FmMode::Fm) && mode[s] == Some(FmMode::Fm) { d.last_off[s] } else { 0.0 };
        w[s] = ((TAU * freq_hz[0] / ctx.sr) as f64, (TAU * (freq_hz[1] - freq_hz[0]) / ctx.sr) as f64 / len as f64);
        let base_pos = match kinds[s] {
            OscKind::Granular => sb.gr_pos,
            OscKind::Spectral => sb.sp_pos,
            OscKind::Stretch => sb.st_pos,
            _ => sb.pos,
        };
        let mf = ModFrame {
            freq_hz,
            level: sb.level,
            pan: sb.pan,
            position: [(base_pos[0] + ctx.pos_off[0]).clamp(0.0, 1.0), (base_pos[1] + ctx.pos_off[1]).clamp(0.0, 1.0)],
            unison: sb.unison,
            detune_cents: sb.detune,
            width: sb.width,
            interp: ctx.interp,
            fm_hz,
        };
        match kinds[s] {
            OscKind::Sampler => {
                let [ol, or] = &mut osc_out[s];
                smp[s].process(v, [&mut ol[..len], &mut or[..len]], &mf, None, Some(&mut pre[s][..len]));
            }
            OscKind::Granular => {
                let [ol, or] = &mut osc_out[s];
                gr[s].set_rate_scale(ctx.freq_scale);
                gr[s].process(v, [&mut ol[..len], &mut or[..len]], &mf, None, Some(&mut pre[s][..len]));
                gr[s].set_rate_scale(1.0);
            }
            OscKind::Spectral => {
                let [ol, or] = &mut osc_out[s];
                sp[s].set_rate_scale(ctx.freq_scale);
                if let Some(src_bus) = ctx.sp_mod_bus[s] {
                    if src_bus >= 3 {
                        sp[s].push_mod_audio(v, &mods[src_bus][..len]);
                    } else {
                        sp[s].push_mod_audio(v, &pre[src_bus][..len]);
                    }
                }
                sp[s].process(v, [&mut ol[..len], &mut or[..len]], &mf, None, Some(&mut pre[s][..len]));
                sp[s].set_rate_scale(1.0);
            }
            OscKind::Stretch => {
                let [ol, or] = &mut osc_out[s];
                st[s].set_rate_scale(ctx.freq_scale);
                st[s].process(v, [&mut ol[..len], &mut or[..len]], &mf, None, Some(&mut pre[s][..len]));
                st[s].set_rate_scale(1.0);
            }
            OscKind::Wavetable => {
                steps[s] = Some(eng[s].begin_steps(v, &mf, len));
            }
        }
    }

    // Modulator values of the current sample: this sample's osc outputs (oscs 3 → 2 already
    // rendered), last sample's, the lowpassed feedback per osc, sub and noise.
    let mut vals = [0.0f32; V_LEN];
    vals[V_PREV..V_PREV + 3].copy_from_slice(&d.fm_prev);
    vals[V_FB..V_FB + 3].copy_from_slice(&d.fb_lp);
    let am = mode.map(|m| m == Some(FmMode::Am));
    let mut last_off = [0.0f64; 3];
    let sync = [false, fm.sync[1] && steps[1].is_some(), fm.sync[2] && steps[2].is_some()];
    let dmaster = (ctx.master[1] - ctx.master[0]) / len as f64;
    for j in 0..len {
        for (k, src) in SRC_EXT.into_iter().enumerate() {
            vals[V_EXT + k] = mods[src][j];
        }
        // Master wrap between this sample and the next: `t` samples after this one.
        let inc = ctx.master[0] + dmaster * j as f64;
        let next = d.sync_phase + inc;
        let wrap = if next >= 1.0 {
            d.sync_phase = next - next.floor();
            ((1.0 - (next - inc)) / inc).clamp(0.0, 1.0) as f32
        } else {
            d.sync_phase = next;
            -1.0
        };
        for s in [2, 1, 0] {
            if !ran[s] {
                continue;
            }
            // Σ amount · index · modulator (PM/FM) or Π (1 − d + d·mod) (AM).
            let rs = &routes[s][..nroutes[s]];
            let jf = j as f32;
            let (mut acc, mut gain) = (0.0f32, 1.0f32);
            if am[s] {
                for &(slot, a0, da, _) in rs {
                    let a = a0 + da * jf;
                    gain *= 1.0 - a + a * vals[slot].clamp(-1.0, 1.0);
                }
            } else {
                for &(slot, a0, da, index) in rs {
                    acc += (a0 + da * jf) * index * vals[slot];
                }
            }
            // Modulator-driven warps (branch-free): phase offset, TZ FM input, gain.
            let (mut wpm, mut wtz) = (0.0f32, 0.0f32);
            for &(slot, a0, da, pm, tzc, ga, gb) in &wroutes[s][..nwarps[s]] {
                let (a, m) = (a0 + da * jf, vals[slot]);
                wpm += a * pm * m;
                wtz += a * tzc * m;
                gain *= 1.0 + a * (ga + gb * m.clamp(-1.0, 1.0));
            }
            if no_phase[s] {
                let g = if am[s] { gain } else { 1.0 };
                osc_out[s][0][j] *= g;
                osc_out[s][1][j] *= g;
                vals[V_CUR + s] = pre[s][j] * g;
                continue;
            }
            let Some(st) = steps[s].as_mut() else { continue };
            let pm = match mode[s] {
                Some(FmMode::Pm) => acc as f64,
                Some(FmMode::Fm) => {
                    x[s] += acc as f64 * (w[s].0 + w[s].1 * j as f64);
                    x[s] -= (x[s] * (1.0 / std::f64::consts::TAU)).round() * std::f64::consts::TAU;
                    x[s]
                }
                _ => 0.0,
            } + wpm as f64;
            if j == 0 && mode[s] != d.last_mode[s] && d.last_off[s] != pm {
                // Mode changed (route on/off, PM ↔ FM ↔ AM): keep the phase offset continuous.
                st.shift_phase(d.last_off[s] - pm);
            }
            last_off[s] = pm;
            // TZ FM warp: linear through-zero FM (index 1 = carrier frequency), integrated apart
            // from the route offset; 0 and untouched while no TZ warp runs.
            if has_tz[s] {
                tz[s] += wtz as f64 * (w[s].0 + w[s].1 * j as f64);
                tz[s] -= (tz[s] * (1.0 / std::f64::consts::TAU)).round() * std::f64::consts::TAU;
            }
            let pm = pm + tz[s];
            let [mut l, mut r, mut m] = eng[s].step(st, pm as f32);
            // Band-limited hard sync: 2-point PolyBLEP around the reset. The correction of the
            // sample after the reset is applied when that sample renders (also if sync was just
            // switched off, so it never lingers).
            let p = d.sync_pend[s];
            l += p[0];
            r += p[1];
            m += p[2];
            d.sync_pend[s] = [0.0; 3];
            if sync[s] && wrap >= 0.0 {
                let jump = eng[s].sync_reset(st, wrap, pm as f32);
                let (before, after) = (0.5 * (1.0 - wrap) * (1.0 - wrap), -0.5 * wrap * wrap);
                l += jump[0] * before;
                r += jump[1] * before;
                m += jump[2] * before;
                d.sync_pend[s] = jump.map(|x| x * after);
            }
            l *= gain;
            r *= gain;
            m *= gain;
            osc_out[s][0][j] = l;
            osc_out[s][1][j] = r;
            vals[V_CUR + s] = m;
        }
        for s in 0..3 {
            if ran[s] {
                let fb = vals[V_FB + s];
                vals[V_FB + s] = flush_tiny(fb + ctx.fb_coef * (vals[V_CUR + s] - fb));
            }
        }
        vals.copy_within(V_CUR..V_CUR + 3, V_PREV);
    }
    for s in 0..3 {
        if let Some(st) = steps[s].as_ref() {
            eng[s].end_steps(st);
        }
        d.last_off[s] = if has_off[s] { last_off[s] } else { 0.0 };
        d.last_mode[s] = mode[s];
    }
    d.tz_off = tz;
    d.fm_prev.copy_from_slice(&vals[V_PREV..V_PREV + 3]);
    d.fb_lp.copy_from_slice(&vals[V_FB..V_FB + 3]);
}

/// Layout of the per-sample modulator values in [`render_interleaved`]: osc outputs of this
/// sample, of the last sample, lowpassed feedback per osc, then sub, noise, filter 1 and 2.
const V_CUR: usize = 0;
const V_PREV: usize = 3;
const V_FB: usize = 6;
const V_EXT: usize = 9;
const V_LEN: usize = V_EXT + SRC_EXT.len();

/// What a release needs to turn the note's lift (release velocity) into a release time.
#[derive(Copy, Clone)]
struct ReleaseCtx {
    release_s: f32,
    lift_amt: f32,
    sample_rate: f32,
}

/// Release a voice, or defer the release until its minimum gate has passed. Lift scales the
/// release time by up to 4× shorter (fast lift) or longer (slow lift) at full amount.
fn release(d: &mut VoiceDsp, slots: &mut [OscEngine; 3], v: usize, rel: ReleaseCtx) {
    if d.gate_left > 0 {
        d.release_deferred = true;
        return;
    }
    if rel.lift_amt == 0.0 || d.lift == LIFT_NEUTRAL {
        d.env.note_off();
    } else {
        let scale = fast_exp2(rel.lift_amt * (LIFT_NEUTRAL - d.lift) * 4.0);
        d.env.note_off_with(release_coef(rel.release_s * scale, rel.sample_rate));
    }
    for env in &mut d.mod_envs {
        env.note_off();
    }
    for s in slots.iter_mut() {
        s.note_off(v);
    }
}

/// Response curve: 0 = linear, 1 = exponential (x²), 2 = S-curve (smoothstep).
#[inline]
fn curve(kind: u32, x: f32) -> f32 {
    match kind {
        1 => x * x,
        2 => x * x * (3.0 - 2.0 * x),
        _ => x,
    }
}

/// Stereo spread of a cutoff ramp: left ×2^(−s/2), right ×2^(+s/2) (`s` = spread `-1..1`).
/// Spread 0 returns the input for both channels (one shared coefficient set in the filter).
#[inline]
fn spread_cut(cut: [f32; 2], spread: [f32; 2]) -> ([f32; 2], [f32; 2]) {
    if spread[0] == 0.0 && spread[1] == 0.0 {
        return (cut, cut);
    }
    let f = |c: f32, s: f32, sign: f32| (c * fast_exp2(sign * 0.5 * s)).clamp(20.0, 20_000.0);
    ([f(cut[0], spread[0], -1.0), f(cut[1], spread[1], -1.0)], [f(cut[0], spread[0], 1.0), f(cut[1], spread[1], 1.0)])
}

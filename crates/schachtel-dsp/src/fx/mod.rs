//! 10-slot reorderable stereo FX rack with preallocated modules, click-free reorder crossfade,
//! parallel Splitter lanes, and uniform-partitioned FFT Convolution.

pub mod comp;
pub mod convolve;
pub mod cut;
pub mod delay;
pub mod disperser;
pub mod distortion;
pub mod eq;
pub mod filter_fx;
pub mod filter_table;
pub mod freq_shift;
pub mod hyper_dim;
pub mod modulation;
pub mod multiband;
pub mod resonator;
pub mod reverb;
pub mod shaper_table;
pub mod splitter;
pub mod tape_stop;
pub mod transient_shaper;
pub mod utility;

use crate::math::db_to_gain;
use std::sync::Arc;

use crate::CONTROL_BLOCK;

pub use comp::{CompParams, Compressor, LIMIT_LOOKAHEAD_S};
pub use convolve::{
    minimum_phase, Convolve, ConvolveParams, IrLayout, IrPreset, PreparedIr, MAX_IR_SECONDS,
    PART_SIZE as CONVOLVE_LATENCY,
};
pub use delay::{Delay, DelayMode, DelayParams};
pub use disperser::{Disperser, DisperserParams, MAX_DISPERSER_STAGES};
pub use distortion::{DistFilterPos, DistMode, DistParams, DistShape, Distortion};
pub use eq::{Eq4, EqParams};
pub use filter_fx::{FilterFx, FilterFxParams};
pub use filter_table::{FilterPhaseMode, FilterTable, FilterTableParams, FilterTablePreset};
pub use freq_shift::{FreqShiftParams, FreqShifter};
pub use hyper_dim::{HyperDimParams, HyperDimension};
pub use modulation::{Chorus, ChorusParams, Flanger, FlangerParams, Phaser, PhaserParams};
pub use multiband::{MultibandComp, MultibandParams};
pub use resonator::{Resonator, ResonatorHarmonic, ResonatorParams};
pub use reverb::{Reverb, ReverbParams, ReverbType};
pub use shaper_table::{ShaperEdgeMode, ShaperTable, ShaperTableParams, ShaperTablePreset};
pub use splitter::{SplitMode, Splitter, SplitterParams};
pub use tape_stop::{TapeStop, TapeStopParams};
pub use transient_shaper::{TransientShaper, TransientShaperParams};
pub use utility::{Utility, UtilityParams};

/// Number of active serial/parallel slots in the FX rack.
pub const FX_SLOTS: usize = 10;

/// Identifier of each preallocated FX module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FxModuleId {
    Distortion = 0,
    MultibandComp = 1,
    Eq4 = 2,
    Chorus = 3,
    Flanger = 4,
    Phaser = 5,
    Delay = 6,
    Reverb = 7,
    Convolve = 8,
    FreqShifter = 9,
    Utility = 10,
    Splitter = 11,
    HyperDim = 12,
    Comp = 13,
    Filter = 14,
    // Second instances (#71), same DSP and parameter layout as their first instance.
    Distortion2 = 15,
    Multiband2 = 16,
    Eq2 = 17,
    Chorus2 = 18,
    Flanger2 = 19,
    Phaser2 = 20,
    Delay2 = 21,
    Reverb2 = 22,
    FreqShifter2 = 23,
    Utility2 = 24,
    Filter2 = 25,
    // Signature FX modules
    Disperser = 26,
    Resonator = 27,
    TransientShaper = 28,
    ShaperTable = 29,
    TapeStop = 30,
    FilterTable = 31,
}

impl FxModuleId {
    /// Total number of distinct module types.
    pub const COUNT: usize = 32;

    /// Stable string identifier for patch serialization (`fx_order`).
    pub const fn id(self) -> &'static str {
        match self {
            Self::Distortion => "distortion",
            Self::MultibandComp => "multiband",
            Self::Eq4 => "eq",
            Self::Chorus => "chorus",
            Self::Flanger => "flanger",
            Self::Phaser => "phaser",
            Self::Delay => "delay",
            Self::Reverb => "reverb",
            Self::Convolve => "convolve",
            Self::FreqShifter => "freq_shift",
            Self::Utility => "utility",
            Self::Splitter => "splitter",
            Self::HyperDim => "hyper_dim",
            Self::Comp => "comp",
            Self::Filter => "filter",
            Self::Distortion2 => "distortion2",
            Self::Multiband2 => "multiband2",
            Self::Eq2 => "eq2",
            Self::Chorus2 => "chorus2",
            Self::Flanger2 => "flanger2",
            Self::Phaser2 => "phaser2",
            Self::Delay2 => "delay2",
            Self::Reverb2 => "reverb2",
            Self::FreqShifter2 => "freq_shift2",
            Self::Utility2 => "utility2",
            Self::Filter2 => "filter2",
            Self::Disperser => "disperser",
            Self::Resonator => "resonator",
            Self::TransientShaper => "transient_shaper",
            Self::ShaperTable => "shaper_table",
            Self::TapeStop => "tape_stop",
            Self::FilterTable => "filter_table",
        }
    }

    /// The module type's first instance (`self` for a first instance).
    pub const fn first_instance(self) -> Self {
        match self {
            Self::Distortion2 => Self::Distortion,
            Self::Multiband2 => Self::MultibandComp,
            Self::Eq2 => Self::Eq4,
            Self::Chorus2 => Self::Chorus,
            Self::Flanger2 => Self::Flanger,
            Self::Phaser2 => Self::Phaser,
            Self::Delay2 => Self::Delay,
            Self::Reverb2 => Self::Reverb,
            Self::FreqShifter2 => Self::FreqShifter,
            Self::Utility2 => Self::Utility,
            Self::Filter2 => Self::Filter,
            other => other,
        }
    }

    /// The second instance of this module type, if it has one (#71).
    pub const fn second_instance(self) -> Option<Self> {
        match self {
            Self::Distortion => Some(Self::Distortion2),
            Self::MultibandComp => Some(Self::Multiband2),
            Self::Eq4 => Some(Self::Eq2),
            Self::Chorus => Some(Self::Chorus2),
            Self::Flanger => Some(Self::Flanger2),
            Self::Phaser => Some(Self::Phaser2),
            Self::Delay => Some(Self::Delay2),
            Self::Reverb => Some(Self::Reverb2),
            Self::FreqShifter => Some(Self::FreqShifter2),
            Self::Utility => Some(Self::Utility2),
            Self::Filter => Some(Self::Filter2),
            _ => None,
        }
    }

    /// `true` for a second instance.
    pub const fn is_second(self) -> bool {
        (self as u8) >= Self::Distortion2 as u8 && (self as u8) <= Self::Filter2 as u8
    }

    /// Every second instance (#71), in discriminant order.
    pub const SECOND: [Self; 11] = [
        Self::Distortion2,
        Self::Multiband2,
        Self::Eq2,
        Self::Chorus2,
        Self::Flanger2,
        Self::Phaser2,
        Self::Delay2,
        Self::Reverb2,
        Self::FreqShifter2,
        Self::Utility2,
        Self::Filter2,
    ];

    /// Parse from a patch string identifier.
    pub fn from_id(s: &str) -> Option<Self> {
        match s {
            "distortion" => Some(Self::Distortion),
            "multiband" => Some(Self::MultibandComp),
            "eq" => Some(Self::Eq4),
            "chorus" => Some(Self::Chorus),
            "flanger" => Some(Self::Flanger),
            "phaser" => Some(Self::Phaser),
            "delay" => Some(Self::Delay),
            "reverb" => Some(Self::Reverb),
            "convolve" => Some(Self::Convolve),
            "freq_shift" => Some(Self::FreqShifter),
            "utility" => Some(Self::Utility),
            "splitter" => Some(Self::Splitter),
            "hyper_dim" => Some(Self::HyperDim),
            "comp" => Some(Self::Comp),
            "filter" => Some(Self::Filter),
            "distortion2" => Some(Self::Distortion2),
            "multiband2" => Some(Self::Multiband2),
            "eq2" => Some(Self::Eq2),
            "chorus2" => Some(Self::Chorus2),
            "flanger2" => Some(Self::Flanger2),
            "phaser2" => Some(Self::Phaser2),
            "delay2" => Some(Self::Delay2),
            "reverb2" => Some(Self::Reverb2),
            "freq_shift2" => Some(Self::FreqShifter2),
            "utility2" => Some(Self::Utility2),
            "filter2" => Some(Self::Filter2),
            "disperser" => Some(Self::Disperser),
            "resonator" => Some(Self::Resonator),
            "transient_shaper" => Some(Self::TransientShaper),
            "shaper_table" => Some(Self::ShaperTable),
            "tape_stop" => Some(Self::TapeStop),
            "filter_table" => Some(Self::FilterTable),
            _ => None,
        }
    }
}

// `FxRack::level_ran` keeps one bit per module.
const _: () = assert!(FxModuleId::COUNT <= 32);

/// Every module id, in discriminant order.
const ALL_MODULES: [FxModuleId; FxModuleId::COUNT] = [
    FxModuleId::Distortion,
    FxModuleId::MultibandComp,
    FxModuleId::Eq4,
    FxModuleId::Chorus,
    FxModuleId::Flanger,
    FxModuleId::Phaser,
    FxModuleId::Delay,
    FxModuleId::Reverb,
    FxModuleId::Convolve,
    FxModuleId::FreqShifter,
    FxModuleId::Utility,
    FxModuleId::Splitter,
    FxModuleId::HyperDim,
    FxModuleId::Comp,
    FxModuleId::Filter,
    FxModuleId::Distortion2,
    FxModuleId::Multiband2,
    FxModuleId::Eq2,
    FxModuleId::Chorus2,
    FxModuleId::Flanger2,
    FxModuleId::Phaser2,
    FxModuleId::Delay2,
    FxModuleId::Reverb2,
    FxModuleId::FreqShifter2,
    FxModuleId::Utility2,
    FxModuleId::Filter2,
    FxModuleId::Disperser,
    FxModuleId::Resonator,
    FxModuleId::TransientShaper,
    FxModuleId::ShaperTable,
    FxModuleId::TapeStop,
    FxModuleId::FilterTable,
];

/// Default 10-slot rack order.
pub const DEFAULT_FX_ORDER: [FxModuleId; FX_SLOTS] = [
    FxModuleId::Distortion,
    FxModuleId::MultibandComp,
    FxModuleId::Eq4,
    FxModuleId::Chorus,
    FxModuleId::Flanger,
    FxModuleId::Phaser,
    FxModuleId::Delay,
    FxModuleId::Reverb,
    FxModuleId::Convolve,
    FxModuleId::Utility,
];

/// Parallel routing lane for slots appearing after an active [`Splitter`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FxLane {
    /// Process the main stereo bus (forces any open split to sum back first).
    #[default]
    Main = 0,
    /// Process Splitter Lane A (Low / Left / Mid).
    LaneA = 1,
    /// Process Splitter Lane B (High / Right / Side; Mid in Low/Mid/High).
    LaneB = 2,
    /// Process Splitter Lane C (High in Low/Mid/High; runs on Lane B in every two-lane mode).
    LaneC = 3,
}

impl FxLane {
    /// Decode from a parameter choice index (`Main`, `A`, `B`, `C`; anything else is `Main`).
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::LaneA,
            2 => Self::LaneB,
            3 => Self::LaneC,
            _ => Self::Main,
        }
    }
}

/// Complete per-block parameter snapshot for all FX modules.
#[derive(Clone, Copy, Debug, Default)]
pub struct FxRackParams {
    pub enabled: [bool; FxModuleId::COUNT],
    pub dist: DistParams,
    pub mb: MultibandParams,
    pub eq: EqParams,
    pub chorus: ChorusParams,
    pub flanger: FlangerParams,
    pub phaser: PhaserParams,
    pub delay: DelayParams,
    pub reverb: ReverbParams,
    pub convolve: ConvolveParams,
    pub freq_shift: FreqShiftParams,
    pub utility: UtilityParams,
    pub splitter: SplitterParams,
    /// Splitter lane each module runs on while a split is open (`FxModuleId` order; the
    /// Compressor and Splitter ignore it). `Main` closes the split first.
    pub lanes: [FxLane; FxModuleId::COUNT],
    pub hyper_dim: HyperDimParams,
    pub comp: CompParams,
    pub filter: FilterFxParams,
    pub disperser: DisperserParams,
    pub resonator: ResonatorParams,
    pub transient_shaper: TransientShaperParams,
    pub shaper_table: ShaperTableParams,
    pub tape_stop: TapeStopParams,
    pub filter_table: FilterTableParams,
    /// Output level of each module in dB (`-36..12`, `FxModuleId` order; 0 = unity, no cost).
    pub level_db: [f32; FxModuleId::COUNT],
    /// Parameters of the second instances (#71).
    pub second: FxSecondParams,
}

/// Per-block parameters of the second module instances (#71); `enabled`, `lanes` and
/// `level_db` of [`FxRackParams`] hold their switches at the second-instance ids.
#[derive(Clone, Copy, Debug, Default)]
pub struct FxSecondParams {
    pub dist: DistParams,
    pub mb: MultibandParams,
    pub eq: EqParams,
    pub chorus: ChorusParams,
    pub flanger: FlangerParams,
    pub phaser: PhaserParams,
    pub delay: DelayParams,
    pub reverb: ReverbParams,
    pub freq_shift: FreqShiftParams,
    pub utility: UtilityParams,
    pub filter: FilterFxParams,
}

impl FxRackParams {
    /// Returns `true` if at least one module in `order` (or Hyper/Dimension) is enabled, or the
    /// Compressor sits in `order` (it delays its signal even while off).
    #[inline]
    pub fn any_enabled(&self, order: &[FxModuleId; FX_SLOTS]) -> bool {
        order.iter().any(|&m| self.enabled[m as usize] || m == FxModuleId::Comp)
            || self.enabled[FxModuleId::HyperDim as usize]
    }
}

/// Splitter routing a rack block runs with: mode, the lane of every module and which lanes are
/// bypassed, normalised to what actually changes the audio (so equal values sound equal).
/// A change goes through the reorder fade, never straight into the signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Routing {
    mode: SplitMode,
    lanes: [FxLane; FxModuleId::COUNT],
    bypass: [bool; 3],
}

impl Routing {
    const MAIN: Self = Self { mode: SplitMode::LowHigh, lanes: [FxLane::Main; FxModuleId::COUNT], bypass: [false; 3] };

    /// Routing `p` asks for with `order`: modules after the Splitter get their lane (Lane C runs
    /// on Lane B outside Low/Mid/High), every other module is Main, and a lane's bypass counts
    /// only while a module sits on it.
    fn desired(order: &[FxModuleId; FX_SLOTS], p: &FxRackParams) -> Self {
        let mut r = Self { mode: p.splitter.mode, ..Self::MAIN };
        let Some(pos) = order.iter().position(|&m| m == FxModuleId::Splitter) else {
            return r;
        };
        let mut used = [false; 3];
        for &m in &order[pos + 1..] {
            if m == FxModuleId::Comp || m == FxModuleId::Splitter {
                continue;
            }
            let lane = match (p.lanes[m as usize], p.splitter.mode) {
                (FxLane::LaneC, SplitMode::LowMidHigh) => FxLane::LaneC,
                (FxLane::LaneC, _) => FxLane::LaneB,
                (l, _) => l,
            };
            r.lanes[m as usize] = lane;
            match lane {
                FxLane::LaneA => used[0] = true,
                FxLane::LaneB => used[1] = true,
                FxLane::LaneC => used[2] = true,
                FxLane::Main => {}
            }
        }
        for (k, b) in r.bypass.iter_mut().enumerate() {
            *b = p.splitter.bypass[k] && used[k];
        }
        r
    }

    /// Module `id` sits on a bypassed lane (its band passes through unchanged).
    fn skips(&self, id: FxModuleId) -> bool {
        match self.lanes[id as usize] {
            FxLane::Main => false,
            FxLane::LaneA => self.bypass[0],
            FxLane::LaneB => self.bypass[1],
            FxLane::LaneC => self.bypass[2],
        }
    }
}

/// Reorder crossfade duration per half (2 ms down + 2 ms up = 4 ms total).
const REORDER_HALF_S: f32 = 0.002;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReorderState {
    Idle,
    FadeOut,
    FadeIn,
}

/// 10-slot reorderable stereo FX rack (all modules preallocated, zero allocation in `process`).
pub struct FxRack {
    sr: f32,
    order: [FxModuleId; FX_SLOTS],
    pending_order: [FxModuleId; FX_SLOTS],
    reorder_state: ReorderState,
    reorder_gain: f32,
    reorder_step: f32,
    /// Splitter routing the modules run with right now.
    routing: Routing,
    /// Routing applied when the current fade-out reaches silence.
    pending_routing: Routing,
    /// `routing` follows the params (false after a reset or idle: adopt the next one unfaded).
    routing_valid: bool,
    // Preallocated modules
    dist: Distortion,
    mb: MultibandComp,
    eq: Eq4,
    chorus: Chorus,
    flanger: Flanger,
    phaser: Phaser,
    delay: Delay,
    reverb: Reverb,
    convolve: Convolve,
    freq_shift: FreqShifter,
    utility: Utility,
    splitter: Splitter,
    hyper_dim: HyperDimension,
    comp: Compressor,
    filter: FilterFx,
    // Second instances (#71)
    dist2: Distortion,
    mb2: MultibandComp,
    eq2: Eq4,
    chorus2: Chorus,
    flanger2: Flanger,
    phaser2: Phaser,
    delay2: Delay,
    reverb2: Reverb,
    freq_shift2: FreqShifter,
    utility2: Utility,
    filter2: FilterFx,
    // Signature FX modules (boxed where buffers/states are larger)
    disperser: Box<Disperser>,
    resonator: Resonator,
    transient_shaper: TransientShaper,
    shaper_table: Box<ShaperTable>,
    tape_stop: Box<TapeStop>,
    filter_table: Box<FilterTable>,
    /// The Filter module ran in the last processed block (false → it fades in from a reset).
    filter_ran: bool,
    filter2_ran: bool,
    /// Linear output level each module ended its last block at (start of the next ramp).
    level_gain: [f32; FxModuleId::COUNT],
    /// Bit per module: its level was applied in the current block.
    level_ran: u32,
    /// `level_ran` of the previous block; a module that did not run then starts its ramp at the target.
    level_ran_prev: u32,
}

impl Default for FxRack {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl FxRack {
    /// Create a new FX rack with all modules preallocated at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(1.0);
        Self {
            sr,
            order: DEFAULT_FX_ORDER,
            pending_order: DEFAULT_FX_ORDER,
            reorder_state: ReorderState::Idle,
            reorder_gain: 1.0,
            reorder_step: 1.0 / (REORDER_HALF_S * sr).max(1.0),
            routing: Routing::MAIN,
            pending_routing: Routing::MAIN,
            routing_valid: false,
            dist: Distortion::new(sr),
            mb: MultibandComp::new(sr),
            eq: Eq4::new(sr),
            chorus: Chorus::new(sr),
            flanger: Flanger::new(sr),
            phaser: Phaser::new(sr),
            delay: Delay::new(sr),
            reverb: Reverb::new(sr),
            convolve: Convolve::new(sr),
            freq_shift: FreqShifter::new(sr),
            utility: Utility::new(sr),
            splitter: Splitter::new(sr),
            hyper_dim: HyperDimension::new(sr),
            comp: Compressor::new(sr),
            filter: FilterFx::new(sr),
            dist2: Distortion::new(sr),
            mb2: MultibandComp::new(sr),
            eq2: Eq4::new(sr),
            chorus2: Chorus::new(sr),
            flanger2: Flanger::new(sr),
            phaser2: Phaser::new(sr),
            delay2: Delay::new(sr),
            reverb2: Reverb::new(sr),
            freq_shift2: FreqShifter::new(sr),
            utility2: Utility::new(sr),
            filter2: FilterFx::new(sr),
            disperser: Box::new(Disperser::new(sr)),
            resonator: Resonator::new(sr),
            transient_shaper: TransientShaper::new(sr),
            shaper_table: Box::new(ShaperTable::new(sr)),
            tape_stop: Box::new(TapeStop::new(sr)),
            filter_table: Box::new(FilterTable::new(sr)),
            filter_ran: false,
            filter2_ran: false,
            level_gain: [1.0; FxModuleId::COUNT],
            level_ran: 0,
            level_ran_prev: 0,
        }
    }

    /// Latency this rack adds in samples: the Compressor's lookahead while it sits in the 10
    /// slots (in every state, so the host's latency only changes with the rack order).
    /// During a reorder this already follows the new order (an idle synth may not process the
    /// crossfade until the next note).
    pub fn latency(&self) -> usize {
        if self.pending_order.contains(&FxModuleId::Comp) {
            self.comp.latency()
        } else {
            0
        }
    }

    /// Prepare all modules for a new sample rate (not real-time safe).
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reorder_step = 1.0 / (REORDER_HALF_S * self.sr).max(1.0);
        self.dist.prepare(self.sr);
        self.mb.prepare(self.sr);
        self.eq.prepare(self.sr);
        self.chorus.prepare(self.sr);
        self.flanger.prepare(self.sr);
        self.phaser.prepare(self.sr);
        self.delay.prepare(self.sr);
        self.reverb.prepare(self.sr);
        self.convolve.prepare(self.sr);
        self.freq_shift.prepare(self.sr);
        self.utility.prepare(self.sr);
        self.splitter.prepare(self.sr);
        self.hyper_dim.prepare(self.sr);
        self.comp.prepare(self.sr);
        self.filter.prepare(self.sr);
        self.dist2.prepare(self.sr);
        self.mb2.prepare(self.sr);
        self.eq2.prepare(self.sr);
        self.chorus2.prepare(self.sr);
        self.flanger2.prepare(self.sr);
        self.phaser2.prepare(self.sr);
        self.delay2.prepare(self.sr);
        self.reverb2.prepare(self.sr);
        self.freq_shift2.prepare(self.sr);
        self.utility2.prepare(self.sr);
        self.filter2.prepare(self.sr);
        self.disperser.prepare(self.sr);
        self.resonator.prepare(self.sr);
        self.transient_shaper.prepare(self.sr);
        self.shaper_table.prepare(self.sr);
        self.tape_stop.prepare(self.sr);
        self.filter_table.prepare(self.sr);
        self.reset();
    }

    /// Clear all delay lines, reverb tails, and filter states.
    pub fn reset(&mut self) {
        self.level_gain = [1.0; FxModuleId::COUNT];
        self.level_ran = 0;
        self.level_ran_prev = 0;
        self.dist.reset();
        self.mb.reset();
        self.eq.reset();
        self.chorus.reset();
        self.flanger.reset();
        self.phaser.reset();
        self.delay.reset();
        self.reverb.reset();
        self.convolve.reset();
        self.freq_shift.reset();
        self.utility.reset();
        self.splitter.reset();
        self.hyper_dim.reset();
        self.comp.reset();
        self.filter.reset();
        self.dist2.reset();
        self.mb2.reset();
        self.eq2.reset();
        self.chorus2.reset();
        self.flanger2.reset();
        self.phaser2.reset();
        self.delay2.reset();
        self.reverb2.reset();
        self.freq_shift2.reset();
        self.utility2.reset();
        self.filter2.reset();
        self.disperser.reset();
        self.resonator.reset();
        self.transient_shaper.reset();
        self.shaper_table.reset();
        self.tape_stop.reset();
        self.filter_table.reset();
        // A reorder still fading out takes effect now (otherwise the new order would be lost).
        self.order = self.pending_order;
        self.reorder_state = ReorderState::Idle;
        self.reorder_gain = 1.0;
        self.routing_valid = false;
    }

    /// Current 10-slot execution order.
    pub fn order(&self) -> &[FxModuleId; FX_SLOTS] {
        if self.reorder_state == ReorderState::FadeOut {
            &self.pending_order
        } else {
            &self.order
        }
    }

    /// A second module instance sits in the order (or the one being faded to), so the caller
    /// must fill [`FxRackParams::second`].
    pub fn uses_second(&self) -> bool {
        self.order.iter().chain(&self.pending_order).any(|m| m.is_second())
    }

    /// Reorder the 10 FX slots with a click-free 4 ms crossfade (zero allocation).
    pub fn set_order(&mut self, new_order: [FxModuleId; FX_SLOTS]) {
        if new_order == self.order && self.reorder_state == ReorderState::Idle {
            return;
        }
        self.pending_order = new_order;
        self.reorder_state = ReorderState::FadeOut;
    }

    /// Set the immediate order without crossfade (used during offline init / patch load after reset).
    pub fn set_order_immediate(&mut self, new_order: [FxModuleId; FX_SLOTS]) {
        if !self.order.contains(&FxModuleId::Comp) {
            self.comp.reset();
        }
        self.order = new_order;
        self.pending_order = new_order;
        self.reorder_state = ReorderState::Idle;
        self.reorder_gain = 1.0;
        self.routing_valid = false;
    }

    /// Install a custom pre-FFT'd IR into the Convolution module.
    pub fn set_convolve_ir(&mut self, ir: Option<Arc<PreparedIr>>) -> Option<Arc<PreparedIr>> {
        self.convolve.set_custom_ir(ir)
    }

    /// Process one control block (`len <= CONTROL_BLOCK`) of stereo audio in place.
    /// Zero-cost early-out when all slots are disabled.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: &FxRackParams) {
        let len = l.len().min(r.len());
        if len == 0 {
            return;
        }
        let filter_ran = self.filter_ran;
        self.filter_ran = false;
        let filter2_ran = self.filter2_ran;
        self.filter2_ran = false;
        self.level_ran_prev = self.level_ran;
        self.level_ran = 0;
        if self.reorder_state == ReorderState::Idle && !p.any_enabled(&self.order) {
            self.routing_valid = false;
            return;
        }
        self.update_routing(p);
        let routing = self.routing;
        let mut sp = p.splitter;
        sp.mode = routing.mode;

        let (l, r) = (&mut l[..len], &mut r[..len]);
        let mut split_active = false;
        let mut dry_l = [0.0f32; CONTROL_BLOCK];
        let mut dry_r = [0.0f32; CONTROL_BLOCK];
        let mut al = [0.0f32; CONTROL_BLOCK];
        let mut ar = [0.0f32; CONTROL_BLOCK];
        let mut bl = [0.0f32; CONTROL_BLOCK];
        let mut br = [0.0f32; CONTROL_BLOCK];
        let mut cl = [0.0f32; CONTROL_BLOCK];
        let mut cr = [0.0f32; CONTROL_BLOCK];

        let order = self.order;
        // If Hyper/Dimension is enabled but not explicitly placed in the 10-slot order, run it
        // cleanly at the start of the rack (before Chorus/Delay/Reverb).
        if p.enabled[FxModuleId::HyperDim as usize] && !order.contains(&FxModuleId::HyperDim) {
            self.run_module(FxModuleId::HyperDim, l, r, p);
        }
        for &mod_id in order.iter() {
            // The Compressor runs even while off (its delay keeps the reported latency) and
            // always on the main lane, so a split's lanes and dry copy stay aligned.
            let comp = mod_id == FxModuleId::Comp;
            if !p.enabled[mod_id as usize] && !comp {
                continue;
            }
            // `routing` already maps Lane C onto Lane B outside Low/Mid/High. A bypassed lane
            // skips its modules (its band passes through unchanged).
            let lane = if split_active && !comp && mod_id != FxModuleId::Splitter {
                routing.lanes[mod_id as usize]
            } else {
                FxLane::Main
            };
            if split_active && !comp && routing.skips(mod_id) {
                continue;
            }
            if mod_id == FxModuleId::Filter {
                // Switched on or back in the rack: start clean and fade in, never replay old state.
                if !filter_ran {
                    self.filter.reset();
                }
                self.filter_ran = true;
            }
            if mod_id == FxModuleId::Filter2 {
                if !filter2_ran {
                    self.filter2.reset();
                }
                self.filter2_ran = true;
            }
            if mod_id == FxModuleId::Splitter {
                if split_active {
                    Splitter::sum(
                        (&dry_l[..len], &dry_r[..len]),
                        (&al[..len], &ar[..len]),
                        (&bl[..len], &br[..len]),
                        (&cl[..len], &cr[..len]),
                        (l, r),
                        sp,
                    );
                    self.apply_level(FxModuleId::Splitter, l, r, p);
                }
                dry_l[..len].copy_from_slice(l);
                dry_r[..len].copy_from_slice(r);
                self.splitter.split(
                    (l, r),
                    (&mut al[..len], &mut ar[..len]),
                    (&mut bl[..len], &mut br[..len]),
                    (&mut cl[..len], &mut cr[..len]),
                    sp,
                );
                split_active = true;
                continue;
            }

            match lane {
                FxLane::Main => {
                    if split_active {
                        Splitter::sum(
                            (&dry_l[..len], &dry_r[..len]),
                            (&al[..len], &ar[..len]),
                            (&bl[..len], &br[..len]),
                            (&cl[..len], &cr[..len]),
                            (l, r),
                            sp,
                        );
                        if p.enabled[FxModuleId::Splitter as usize] {
                            self.apply_level(FxModuleId::Splitter, l, r, p);
                        }
                        split_active = false;
                    }
                    self.run_module(mod_id, l, r, p);
                }
                FxLane::LaneA => self.run_module(mod_id, &mut al[..len], &mut ar[..len], p),
                FxLane::LaneB => self.run_module(mod_id, &mut bl[..len], &mut br[..len], p),
                FxLane::LaneC => self.run_module(mod_id, &mut cl[..len], &mut cr[..len], p),
            }
        }

        if split_active {
            Splitter::sum(
                (&dry_l[..len], &dry_r[..len]),
                (&al[..len], &ar[..len]),
                (&bl[..len], &br[..len]),
                (&cl[..len], &cr[..len]),
                (l, r),
                sp,
            );
            self.apply_level(FxModuleId::Splitter, l, r, p);
        }

        // Click-free reorder envelope (2 ms fade-out -> swap order -> 2 ms fade-in).
        if self.reorder_state != ReorderState::Idle {
            let mut hold = false;
            for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
                match self.reorder_state {
                    ReorderState::FadeOut => {
                        self.reorder_gain = (self.reorder_gain - self.reorder_step).max(0.0);
                        *sl *= self.reorder_gain;
                        *sr_s *= self.reorder_gain;
                        if self.reorder_gain <= 0.0 {
                            // A Compressor entering the rack starts with an empty delay line.
                            if !self.order.contains(&FxModuleId::Comp) {
                                self.comp.reset();
                            }
                            self.order = self.pending_order;
                            if self.routing != self.pending_routing {
                                self.rejoin_resets();
                                self.routing = self.pending_routing;
                                // The rest of this block was rendered with the old routing.
                                hold = true;
                            }
                            self.reorder_state = ReorderState::FadeIn;
                        }
                    }
                    ReorderState::FadeIn if hold => {
                        *sl = 0.0;
                        *sr_s = 0.0;
                    }
                    ReorderState::FadeIn => {
                        self.reorder_gain = (self.reorder_gain + self.reorder_step).min(1.0);
                        *sl *= self.reorder_gain;
                        *sr_s *= self.reorder_gain;
                        if self.reorder_gain >= 1.0 {
                            self.reorder_state = ReorderState::Idle;
                        }
                    }
                    ReorderState::Idle => {}
                }
            }
        }
    }

    /// Follow the params' splitter routing: a change fades out, swaps at silence and fades in
    /// (the reorder machinery). With no Splitter running nothing is audible, so it is adopted at once.
    fn update_routing(&mut self, p: &FxRackParams) {
        let order = if self.reorder_state == ReorderState::FadeOut { &self.pending_order } else { &self.order };
        let want = Routing::desired(order, p);
        if !self.routing_valid || !p.enabled[FxModuleId::Splitter as usize] {
            self.routing = want;
            self.pending_routing = want;
            self.routing_valid = true;
            return;
        }
        match self.reorder_state {
            ReorderState::FadeOut => self.pending_routing = want,
            ReorderState::Idle | ReorderState::FadeIn => {
                if want != self.routing {
                    self.pending_routing = want;
                    self.pending_order = self.order;
                    self.reorder_state = ReorderState::FadeOut;
                }
            }
        }
    }

    /// Reset every module that rejoins signal flow under `pending_routing`: it moved to another
    /// lane, or its lane's bypass was released (it did not run before, so its state is stale).
    fn rejoin_resets(&mut self) {
        let (old, new) = (self.routing, self.pending_routing);
        for id in ALL_MODULES {
            let i = id as usize;
            if old.lanes[i] != new.lanes[i] || (old.skips(id) && !new.skips(id)) {
                self.reset_module(id);
            }
        }
    }

    fn reset_module(&mut self, id: FxModuleId) {
        match id {
            FxModuleId::Distortion => self.dist.reset(),
            FxModuleId::MultibandComp => self.mb.reset(),
            FxModuleId::Eq4 => self.eq.reset(),
            FxModuleId::Chorus => self.chorus.reset(),
            FxModuleId::Flanger => self.flanger.reset(),
            FxModuleId::Phaser => self.phaser.reset(),
            FxModuleId::Delay => self.delay.reset(),
            FxModuleId::Reverb => self.reverb.reset(),
            FxModuleId::Convolve => self.convolve.reset(),
            FxModuleId::FreqShifter => self.freq_shift.reset(),
            FxModuleId::Utility => self.utility.reset(),
            FxModuleId::Splitter | FxModuleId::Comp => {}
            FxModuleId::HyperDim => self.hyper_dim.reset(),
            FxModuleId::Filter => self.filter.reset(),
            FxModuleId::Distortion2 => self.dist2.reset(),
            FxModuleId::Multiband2 => self.mb2.reset(),
            FxModuleId::Eq2 => self.eq2.reset(),
            FxModuleId::Chorus2 => self.chorus2.reset(),
            FxModuleId::Flanger2 => self.flanger2.reset(),
            FxModuleId::Phaser2 => self.phaser2.reset(),
            FxModuleId::Delay2 => self.delay2.reset(),
            FxModuleId::Reverb2 => self.reverb2.reset(),
            FxModuleId::FreqShifter2 => self.freq_shift2.reset(),
            FxModuleId::Utility2 => self.utility2.reset(),
            FxModuleId::Filter2 => self.filter2.reset(),
            FxModuleId::Disperser => self.disperser.reset(),
            FxModuleId::Resonator => self.resonator.reset(),
            FxModuleId::TransientShaper => self.transient_shaper.reset(),
            FxModuleId::ShaperTable => self.shaper_table.reset(),
            FxModuleId::TapeStop => self.tape_stop.reset(),
            FxModuleId::FilterTable => self.filter_table.reset(),
        }
    }

    /// Run module `id`, then apply its output level.
    #[inline]
    fn run_module(&mut self, id: FxModuleId, l: &mut [f32], r: &mut [f32], p: &FxRackParams) {
        self.run_module_raw(id, l, r, p);
        if p.enabled[id as usize] {
            self.apply_level(id, l, r, p);
        }
    }

    /// Ramp module `id`'s output level from its last value to `p.level_db` over the block.
    /// Unity at both ends leaves the signal untouched (bit-identical, no cost).
    #[inline]
    fn apply_level(&mut self, id: FxModuleId, l: &mut [f32], r: &mut [f32], p: &FxRackParams) {
        let i = id as usize;
        let db = p.level_db[i];
        // Non-finite or (near) 0 dB → exact unity, so a level automated back to 0 dB costs nothing.
        // The limiter's ceiling holds: in Limit mode the Compressor's level can only cut.
        let max = if id == FxModuleId::Comp && p.comp.limit { 0.0 } else { 12.0 };
        let target = if !db.is_finite() || db.abs() < 1e-3 { 1.0 } else { db_to_gain(db.clamp(-36.0, max)) };
        let bit = 1u32 << i;
        // A module that was off (or the rack idle) last block starts at its target: no ramp
        // from a stale level.
        let start =
            if self.level_ran_prev & bit != 0 || self.level_ran & bit != 0 { self.level_gain[i] } else { target };
        self.level_ran |= bit;
        self.level_gain[i] = target;
        if start == 1.0 && target == 1.0 {
            return;
        }
        let n = l.len().min(r.len());
        let step = (target - start) / n as f32;
        let mut g = start;
        for (a, b) in l.iter_mut().zip(r.iter_mut()) {
            g += step;
            *a *= g;
            *b *= g;
        }
    }

    #[inline]
    fn run_module_raw(&mut self, id: FxModuleId, l: &mut [f32], r: &mut [f32], p: &FxRackParams) {
        match id {
            FxModuleId::Distortion => self.dist.process(l, r, p.dist),
            FxModuleId::MultibandComp => self.mb.process(l, r, p.mb),
            FxModuleId::Eq4 => self.eq.process(l, r, p.eq),
            FxModuleId::Chorus => self.chorus.process(l, r, p.chorus),
            FxModuleId::Flanger => self.flanger.process(l, r, p.flanger),
            FxModuleId::Phaser => self.phaser.process(l, r, p.phaser),
            FxModuleId::Delay => self.delay.process(l, r, p.delay),
            FxModuleId::Reverb => self.reverb.process(l, r, p.reverb),
            FxModuleId::Convolve => self.convolve.process(l, r, p.convolve),
            FxModuleId::FreqShifter => self.freq_shift.process(l, r, p.freq_shift),
            FxModuleId::Utility => self.utility.process(l, r, p.utility),
            FxModuleId::Splitter => {}
            FxModuleId::HyperDim => self.hyper_dim.process(l, r, p.hyper_dim),
            FxModuleId::Comp => self.comp.process(l, r, p.comp, p.enabled[FxModuleId::Comp as usize]),
            FxModuleId::Filter => self.filter.process(l, r, p.filter),
            FxModuleId::Distortion2 => self.dist2.process(l, r, p.second.dist),
            FxModuleId::Multiband2 => self.mb2.process(l, r, p.second.mb),
            FxModuleId::Eq2 => self.eq2.process(l, r, p.second.eq),
            FxModuleId::Chorus2 => self.chorus2.process(l, r, p.second.chorus),
            FxModuleId::Flanger2 => self.flanger2.process(l, r, p.second.flanger),
            FxModuleId::Phaser2 => self.phaser2.process(l, r, p.second.phaser),
            FxModuleId::Delay2 => self.delay2.process(l, r, p.second.delay),
            FxModuleId::Reverb2 => self.reverb2.process(l, r, p.second.reverb),
            FxModuleId::FreqShifter2 => self.freq_shift2.process(l, r, p.second.freq_shift),
            FxModuleId::Utility2 => self.utility2.process(l, r, p.second.utility),
            FxModuleId::Filter2 => self.filter2.process(l, r, p.second.filter),
            FxModuleId::Disperser => self.disperser.process(l, r, p.disperser),
            FxModuleId::Resonator => self.resonator.process(l, r, p.resonator),
            FxModuleId::TransientShaper => self.transient_shaper.process(l, r, p.transient_shaper),
            FxModuleId::ShaperTable => self.shaper_table.process(l, r, p.shaper_table),
            FxModuleId::TapeStop => self.tape_stop.process(l, r, p.tape_stop),
            FxModuleId::FilterTable => self.filter_table.process(l, r, p.filter_table),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_instance_ids_are_consistent() {
        for m in ALL_MODULES {
            assert_eq!(m.is_second(), FxModuleId::SECOND.contains(&m), "{m:?}");
            assert_eq!(FxModuleId::from_id(m.id()), Some(m));
            if let Some(m2) = m.second_instance() {
                assert_eq!(m2.first_instance(), m);
            }
        }
    }

    #[test]
    fn convolve_with_unit_impulse_is_identity_after_latency() {
        let sr = 48_000.0;
        let mut conv = Convolve::new(sr);
        let ir = Arc::new(PreparedIr::from_stereo(&[1.0], &[1.0], sr));
        conv.set_custom_ir(Some(ir));

        let n = 1024;
        let mut src_l = vec![0.0f32; n];
        let mut src_r = vec![0.0f32; n];
        for i in 0..n {
            src_l[i] = (i as f32 * 0.07).sin() * 0.6 + (i as f32 * 0.23).cos() * 0.3;
            src_r[i] = (i as f32 * 0.11).sin() * 0.5 - (i as f32 * 0.19).cos() * 0.25;
        }
        let mut out_l = src_l.clone();
        let mut out_r = src_r.clone();
        let params = ConvolveParams { preset: IrPreset::Room, tone_hz: 18_000.0, mix: 1.0, ..Default::default() };
        for chunk in (0..n).step_by(CONTROL_BLOCK) {
            conv.process(&mut out_l[chunk..chunk + CONTROL_BLOCK], &mut out_r[chunk..chunk + CONTROL_BLOCK], params);
        }

        // After CONVOLVE_LATENCY (256 samples), output must match delayed input to < -90 dB.
        let mut max_err = 0.0f32;
        for i in CONVOLVE_LATENCY..n {
            max_err = max_err.max((out_l[i] - src_l[i - CONVOLVE_LATENCY]).abs());
            max_err = max_err.max((out_r[i] - src_r[i - CONVOLVE_LATENCY]).abs());
        }
        assert!(max_err < 3e-5, "unit impulse convolution error too large: {max_err} (> -90 dB)");
    }

    #[test]
    fn module_level_scales_its_output_and_ramps_without_steps() {
        // Utility at unity (gain 0 dB, width 1, mix 1) passes the signal; its level does the rest.
        let mut rack = FxRack::new(48_000.0);
        let mut p = FxRackParams::default();
        p.enabled[FxModuleId::Utility as usize] = true;
        let run = |rack: &mut FxRack, p: &FxRackParams| {
            let (mut l, mut r) = ([0.5f32; CONTROL_BLOCK], [0.5f32; CONTROL_BLOCK]);
            rack.process(&mut l, &mut r, p);
            (l, r)
        };
        let (unity, _) = run(&mut rack, &p);
        p.level_db[FxModuleId::Utility as usize] = -6.0206;
        let (ramp, _) = run(&mut rack, &p);
        // The first block ramps from unity down; consecutive samples never jump more than a step.
        for w in ramp.windows(2) {
            assert!((w[0] - w[1]).abs() < 0.02, "level ramp steps: {} -> {}", w[0], w[1]);
        }
        let (held, held_r) = run(&mut rack, &p);
        for (a, b) in held.iter().zip(&unity) {
            assert!((a - 0.5 * b).abs() < 1e-4, "{a} vs half of {b}");
        }
        assert_eq!(held, held_r);
        // A disabled module's level does nothing (the rack still runs: Utility stays on at 0 dB).
        let mut rack2 = FxRack::new(48_000.0);
        let mut p2 = FxRackParams::default();
        p2.enabled[FxModuleId::Utility as usize] = true;
        p2.level_db = [-12.0; FxModuleId::COUNT];
        p2.level_db[FxModuleId::Utility as usize] = 0.0;
        let (off, _) = run(&mut rack2, &p2);
        assert_eq!(off, unity);
        // Off → change level → on: the first block sits at the new level, no ramp from the old one.
        p.enabled[FxModuleId::Utility as usize] = false;
        run(&mut rack, &p);
        p.level_db[FxModuleId::Utility as usize] = 0.0;
        run(&mut rack, &p);
        p.enabled[FxModuleId::Utility as usize] = true;
        let (back, _) = run(&mut rack, &p);
        assert_eq!(back, unity);
        // A non-finite level is treated as unity and never sticks.
        p.level_db[FxModuleId::Utility as usize] = f32::NAN;
        let (nan, _) = run(&mut rack, &p);
        assert!(nan.iter().all(|x| x.is_finite()));
        p.level_db[FxModuleId::Utility as usize] = 0.0;
        assert_eq!(run(&mut rack, &p).0, unity);
    }

    #[test]
    fn fx_rack_bypass_is_bit_identical_and_reorder_is_click_free() {
        let mut rack = FxRack::new(48_000.0);
        let p = FxRackParams::default();
        let mut l = [0.25f32; CONTROL_BLOCK];
        let mut r = [-0.5f32; CONTROL_BLOCK];
        let ref_l = l;
        let ref_r = r;
        rack.process(&mut l, &mut r, &p);
        assert_eq!(l, ref_l);
        assert_eq!(r, ref_r);

        // Enable Distortion + Chorus + Delay + Reverb and reorder mid-stream.
        let mut p_on = FxRackParams::default();
        p_on.enabled[FxModuleId::Distortion as usize] = true;
        p_on.enabled[FxModuleId::Chorus as usize] = true;
        p_on.enabled[FxModuleId::Delay as usize] = true;
        p_on.enabled[FxModuleId::Reverb as usize] = true;

        let mut prev = 0.0f32;
        let mut max_jump = 0.0f32;
        for blk in 0..40 {
            if blk == 15 {
                let mut rev = DEFAULT_FX_ORDER;
                rev.reverse();
                rack.set_order(rev);
            }
            let mut bl = [0.0f32; CONTROL_BLOCK];
            let mut br = [0.0f32; CONTROL_BLOCK];
            for i in 0..CONTROL_BLOCK {
                let t = (blk * CONTROL_BLOCK + i) as f32 / 48_000.0;
                let s = (t * std::f32::consts::TAU * 220.0).sin() * 0.4;
                bl[i] = s;
                br[i] = s;
            }
            rack.process(&mut bl, &mut br, &p_on);
            for &x in &bl {
                assert!(x.is_finite());
                if blk >= 14 {
                    max_jump = max_jump.max((x - prev).abs());
                }
                prev = x;
            }
        }
        assert!(max_jump < 0.25, "reorder produced a click (max_jump={max_jump})");
    }

    /// Rack with the Splitter in slot 0 and Distortion (hard-driven) in slot 1.
    fn split_dist_rack() -> (FxRack, FxRackParams) {
        let mut rack = FxRack::new(48_000.0);
        let mut order = DEFAULT_FX_ORDER;
        order[0] = FxModuleId::Splitter;
        order[1] = FxModuleId::Distortion;
        rack.set_order_immediate(order);
        let mut p = FxRackParams::default();
        p.enabled[FxModuleId::Splitter as usize] = true;
        p.enabled[FxModuleId::Distortion as usize] = true;
        p.dist.drive_db = 30.0;
        p.dist.mix = 1.0;
        p.splitter.mode = SplitMode::LowMidHigh;
        (rack, p)
    }

    fn run_blocks(rack: &mut FxRack, p: &FxRackParams) -> Vec<f32> {
        let mut out = Vec::new();
        for b in 0..40 {
            let mut l: Vec<f32> = (0..CONTROL_BLOCK)
                .map(|i| {
                    (((b * CONTROL_BLOCK + i) as f32) * 0.09).sin() * 0.4
                        + (((b * CONTROL_BLOCK + i) as f32) * 1.7).sin() * 0.2
                })
                .collect();
            let mut r: Vec<f32> = l.iter().map(|x| x * -0.6 + 0.1).collect();
            rack.process(&mut l, &mut r, p);
            out.extend(l);
            out.extend(r);
        }
        out
    }

    #[test]
    fn bypassed_band_equals_the_band_without_modules() {
        // Distortion on lane C, lane C bypassed == Distortion not in use at all.
        let (mut a, mut pa) = split_dist_rack();
        pa.lanes[FxModuleId::Distortion as usize] = FxLane::LaneC;
        pa.splitter.bypass[2] = true;
        let (mut b, mut pb) = split_dist_rack();
        pb.enabled[FxModuleId::Distortion as usize] = false;
        assert!(run_blocks(&mut a, &pa) == run_blocks(&mut b, &pb), "bypassed lane C == no module");
        // Without the bypass the module is audible.
        let (mut c, mut pc) = split_dist_rack();
        pc.lanes[FxModuleId::Distortion as usize] = FxLane::LaneC;
        let oc = run_blocks(&mut c, &pc);
        assert!(oc != run_blocks(&mut a, &pa), "module audible without bypass");
        // Bypassing another lane leaves it alone.
        let (mut d, mut pd) = split_dist_rack();
        pd.lanes[FxModuleId::Distortion as usize] = FxLane::LaneC;
        pd.splitter.bypass[0] = true;
        assert!(run_blocks(&mut d, &pd) == oc, "bypassing another lane changes nothing");
    }

    #[test]
    fn lane_c_runs_on_lane_b_in_two_lane_modes_and_follows_its_bypass() {
        // One fresh rack per run (modules keep state).
        let run = |mode: SplitMode, lane: FxLane, bypass: [bool; 3], dist_on: bool| {
            let (mut rack, mut p) = split_dist_rack();
            p.splitter.mode = mode;
            p.lanes[FxModuleId::Distortion as usize] = lane;
            p.splitter.bypass = bypass;
            p.enabled[FxModuleId::Distortion as usize] = dist_on;
            run_blocks(&mut rack, &p)
        };
        for mode in [SplitMode::LowHigh, SplitMode::LeftRight, SplitMode::MidSide] {
            let on_b = run(mode, FxLane::LaneB, [false; 3], true);
            assert!(on_b == run(mode, FxLane::LaneC, [false; 3], true), "{mode:?}: C runs on B");
            // Lane C's own switch does nothing here; lane B's bypass applies to lane C modules.
            assert!(on_b == run(mode, FxLane::LaneC, [false, false, true], true), "{mode:?}: byp C ignored");
            let off = run(mode, FxLane::LaneB, [false; 3], false);
            assert!(off == run(mode, FxLane::LaneC, [false, true, false], true), "{mode:?}: byp B applies");
            assert!(on_b != off, "{mode:?}: distortion audible");
        }
    }

    #[test]
    fn three_band_split_without_modules_is_flat_through_the_rack() {
        let (mut rack, mut p) = split_dist_rack();
        p.enabled[FxModuleId::Distortion as usize] = false;
        let out = run_blocks(&mut rack, &p);
        assert!(out.iter().all(|v| v.is_finite()));
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let (mut dry_rack, mut dry_p) = split_dist_rack();
        dry_p.enabled[FxModuleId::Splitter as usize] = false;
        dry_p.enabled[FxModuleId::Distortion as usize] = false;
        dry_p.enabled[FxModuleId::Utility as usize] = true; // keeps the rack running
        let dry = run_blocks(&mut dry_rack, &dry_p);
        let db = 20.0 * (rms(&out[256..]) / rms(&dry[256..])).log10();
        assert!(db.abs() < 0.1, "{db}");
    }

    /// Max sample jump of a 220 Hz tone through a split rack before and after `change` is applied
    /// (block 15), as (steady-state jump, jump from block 14 on).
    fn switch_jumps(drive_db: f32, change: impl Fn(&mut FxRackParams)) -> (f32, f32, bool) {
        let (mut rack, mut p) = split_dist_rack();
        p.dist.drive_db = drive_db;
        p.lanes[FxModuleId::Distortion as usize] = FxLane::LaneA;
        p.splitter.freq_hz = 800.0;
        let (mut prev, mut steady, mut after) = (0.0f32, 0.0f32, 0.0f32);
        let (mut pre, mut post) = (Vec::new(), Vec::new());
        for blk in 0..60 {
            if blk == 15 {
                change(&mut p);
            }
            let mut bl = [0.0f32; CONTROL_BLOCK];
            let mut br = [0.0f32; CONTROL_BLOCK];
            for i in 0..CONTROL_BLOCK {
                let t = (blk * CONTROL_BLOCK + i) as f32 / 48_000.0;
                let s = (t * std::f32::consts::TAU * 220.0).sin() * 0.4;
                bl[i] = s;
                br[i] = s;
            }
            rack.process(&mut bl, &mut br, &p);
            for &x in &bl {
                assert!(x.is_finite());
                if (5..15).contains(&blk) {
                    steady = steady.max((x - prev).abs());
                    pre.push(x);
                } else if blk >= 15 {
                    after = after.max((x - prev).abs());
                    if blk >= 50 {
                        post.push(x);
                    }
                }
                prev = x;
            }
        }
        (steady, after, pre.iter().zip(&post).any(|(a, b)| (a - b).abs() > 1e-3))
    }

    fn assert_click_free(name: &str, drive_db: f32, change: impl Fn(&mut FxRackParams)) {
        let (steady, after, changed) = switch_jumps(drive_db, change);
        assert!(after < steady * 1.5 + 0.01, "{name}: click (steady {steady}, after {after})");
        assert!(changed, "{name}: the switch changed nothing audible");
    }

    #[test]
    fn module_lane_change_is_click_free() {
        assert_click_free("lane A -> C", 24.0, |p| p.lanes[FxModuleId::Distortion as usize] = FxLane::LaneC);
    }

    #[test]
    fn lane_bypass_toggle_is_click_free() {
        assert_click_free("bypass lane A", 24.0, |p| p.splitter.bypass[0] = true);
    }

    #[test]
    fn split_mode_change_is_click_free() {
        assert_click_free("mode LMH -> M/S", 6.0, |p| p.splitter.mode = SplitMode::MidSide);
    }

    #[test]
    fn irrelevant_routing_changes_do_not_fade() {
        // Bypassing an empty lane, or moving a module that is not in the rack, leaves the output bit-identical.
        let run = |change: &dyn Fn(&mut FxRackParams)| {
            let (mut rack, mut p) = split_dist_rack();
            p.lanes[FxModuleId::Distortion as usize] = FxLane::LaneA;
            let mut out = run_blocks(&mut rack, &p);
            change(&mut p);
            out.extend(run_blocks(&mut rack, &p));
            out
        };
        let base = run(&|_| {});
        assert!(base == run(&|p| p.splitter.bypass[2] = true), "empty lane bypass");
        assert!(base == run(&|p| p.lanes[FxModuleId::FreqShifter as usize] = FxLane::LaneB), "module outside the rack");
    }

    #[test]
    fn module_rejoining_after_bypass_starts_clean() {
        // A delay on lane A, bypassed then released: its old tail must not come back.
        let (mut rack, mut p) = split_dist_rack();
        p.enabled[FxModuleId::Distortion as usize] = false;
        p.enabled[FxModuleId::Delay as usize] = true;
        p.delay.mix = 1.0;
        p.delay.feedback = 0.9;
        p.delay.time_s = 0.01;
        let mut order = DEFAULT_FX_ORDER;
        order[0] = FxModuleId::Splitter;
        order[1] = FxModuleId::Delay;
        rack.set_order_immediate(order);
        p.lanes[FxModuleId::Delay as usize] = FxLane::LaneA;
        let run = |rack: &mut FxRack, p: &FxRackParams, blocks: usize, input: bool| {
            let mut tail = 0.0f32;
            for b in 0..blocks {
                let mut l = [if input { 0.3 } else { 0.0 }; CONTROL_BLOCK];
                let mut r = l;
                rack.process(&mut l, &mut r, p);
                if b + 1 == blocks {
                    tail = l.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                }
            }
            tail
        };
        run(&mut rack, &p, 40, true); // fill the delay line
        p.splitter.bypass[0] = true;
        run(&mut rack, &p, 20, false); // bypassed: the delay is frozen
        p.splitter.bypass[0] = false;
        let tail = run(&mut rack, &p, 20, false); // released: silence in, silence out
        assert!(tail < 1e-4, "stale delay tail came back ({tail})");
    }
}

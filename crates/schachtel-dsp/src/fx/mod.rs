//! 10-slot reorderable stereo FX rack with preallocated modules, click-free reorder crossfade,
//! parallel Splitter lanes, and uniform-partitioned FFT Convolution.

pub mod comp;
pub mod convolve;
pub mod delay;
pub mod distortion;
pub mod eq;
pub mod filter_fx;
pub mod freq_shift;
pub mod hyper_dim;
pub mod modulation;
pub mod multiband;
pub mod reverb;
pub mod splitter;
pub mod utility;

use crate::math::db_to_gain;
use std::sync::Arc;

use crate::CONTROL_BLOCK;

pub use comp::{CompParams, Compressor, LIMIT_LOOKAHEAD_S};
pub use convolve::{Convolve, ConvolveParams, IrPreset, PreparedIr, PART_SIZE as CONVOLVE_LATENCY};
pub use delay::{Delay, DelayMode, DelayParams};
pub use distortion::{DistFilterPos, DistMode, DistParams, DistShape, Distortion};
pub use eq::{Eq4, EqParams};
pub use filter_fx::{FilterFx, FilterFxParams};
pub use freq_shift::{FreqShiftParams, FreqShifter};
pub use hyper_dim::{HyperDimParams, HyperDimension};
pub use modulation::{Chorus, ChorusParams, Flanger, FlangerParams, Phaser, PhaserParams};
pub use multiband::{MultibandComp, MultibandParams};
pub use reverb::{Reverb, ReverbParams};
pub use splitter::{SplitMode, Splitter, SplitterParams};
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
}

impl FxModuleId {
    /// Total number of distinct module types.
    pub const COUNT: usize = 15;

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
        }
    }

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
            _ => None,
        }
    }
}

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
    /// Process Splitter Lane B (High / Right / Side).
    LaneB = 2,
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
    pub hyper_dim: HyperDimParams,
    pub comp: CompParams,
    pub filter: FilterFxParams,
    /// Output level of each module in dB (`-36..12`, `FxModuleId` order; 0 = unity, no cost).
    pub level_db: [f32; FxModuleId::COUNT],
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
    lanes: [FxLane; FX_SLOTS],
    reorder_state: ReorderState,
    reorder_gain: f32,
    reorder_step: f32,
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
    /// The Filter module ran in the last processed block (false → it fades in from a reset).
    filter_ran: bool,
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
            lanes: [FxLane::Main; FX_SLOTS],
            reorder_state: ReorderState::Idle,
            reorder_gain: 1.0,
            reorder_step: 1.0 / (REORDER_HALF_S * sr).max(1.0),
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
            filter_ran: false,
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
        self.reorder_state = ReorderState::Idle;
        self.reorder_gain = 1.0;
    }

    /// Current 10-slot execution order.
    pub fn order(&self) -> &[FxModuleId; FX_SLOTS] {
        if self.reorder_state == ReorderState::FadeOut {
            &self.pending_order
        } else {
            &self.order
        }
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
    }

    /// Assign parallel lane routing (`Main` / `LaneA` / `LaneB`) for each of the 10 slots.
    pub fn set_lanes(&mut self, lanes: [FxLane; FX_SLOTS]) {
        self.lanes = lanes;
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
        self.level_ran_prev = self.level_ran;
        self.level_ran = 0;
        if self.reorder_state == ReorderState::Idle && !p.any_enabled(&self.order) {
            return;
        }

        let (l, r) = (&mut l[..len], &mut r[..len]);
        let mut split_active = false;
        let mut dry_l = [0.0f32; CONTROL_BLOCK];
        let mut dry_r = [0.0f32; CONTROL_BLOCK];
        let mut al = [0.0f32; CONTROL_BLOCK];
        let mut ar = [0.0f32; CONTROL_BLOCK];
        let mut bl = [0.0f32; CONTROL_BLOCK];
        let mut br = [0.0f32; CONTROL_BLOCK];

        let order = self.order;
        // If Hyper/Dimension is enabled but not explicitly placed in the 10-slot order, run it
        // cleanly at the start of the rack (before Chorus/Delay/Reverb).
        if p.enabled[FxModuleId::HyperDim as usize] && !order.contains(&FxModuleId::HyperDim) {
            self.run_module(FxModuleId::HyperDim, l, r, p);
        }
        for (slot_idx, &mod_id) in order.iter().enumerate() {
            // The Compressor runs even while off (its delay keeps the reported latency) and
            // always on the main lane, so a split's lanes and dry copy stay aligned.
            let comp = mod_id == FxModuleId::Comp;
            if !p.enabled[mod_id as usize] && !comp {
                continue;
            }
            if mod_id == FxModuleId::Filter {
                // Switched on or back in the rack: start clean and fade in, never replay old state.
                if !filter_ran {
                    self.filter.reset();
                }
                self.filter_ran = true;
            }
            if mod_id == FxModuleId::Splitter {
                if split_active {
                    Splitter::sum(
                        (&dry_l[..len], &dry_r[..len]),
                        (&al[..len], &ar[..len]),
                        (&bl[..len], &br[..len]),
                        (l, r),
                        p.splitter,
                    );
                    self.apply_level(FxModuleId::Splitter, l, r, p);
                }
                dry_l[..len].copy_from_slice(l);
                dry_r[..len].copy_from_slice(r);
                self.splitter.split(
                    (l, r),
                    (&mut al[..len], &mut ar[..len]),
                    (&mut bl[..len], &mut br[..len]),
                    p.splitter,
                );
                split_active = true;
                continue;
            }

            let lane = if split_active && !comp { self.lanes[slot_idx] } else { FxLane::Main };
            match lane {
                FxLane::Main => {
                    if split_active {
                        Splitter::sum(
                            (&dry_l[..len], &dry_r[..len]),
                            (&al[..len], &ar[..len]),
                            (&bl[..len], &br[..len]),
                            (l, r),
                            p.splitter,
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
            }
        }

        if split_active {
            Splitter::sum(
                (&dry_l[..len], &dry_r[..len]),
                (&al[..len], &ar[..len]),
                (&bl[..len], &br[..len]),
                (l, r),
                p.splitter,
            );
            self.apply_level(FxModuleId::Splitter, l, r, p);
        }

        // Click-free reorder envelope (2 ms fade-out -> swap order -> 2 ms fade-in).
        if self.reorder_state != ReorderState::Idle {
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
                            self.reorder_state = ReorderState::FadeIn;
                        }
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let params = ConvolveParams { preset: IrPreset::Room, tone_hz: 18_000.0, mix: 1.0 };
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
}

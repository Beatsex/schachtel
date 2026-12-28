//! Filter FX module (#63): one [`StereoFilter`] on the summed signal, every voice-filter type.
//!
//! Cutoff, resonance, drive and mix ramp from the last block's values, so knob moves and
//! keytrack jumps (the synth tracks the last note) stay click-free. The filter always runs 2×
//! oversampled (Comb and Phaser excepted, as in the voices).

use crate::filter::{FilterExtType, FilterParams, FilterType, StereoFilter};

/// Control parameters for [`FilterFx`].
#[derive(Clone, Copy, Debug)]
pub struct FilterFxParams {
    /// Filter model (same list as the voice filters).
    pub kind: FilterType,
    /// Cutoff in Hz (`20..22_050`), keytrack already applied.
    pub cutoff_hz: f32,
    /// Resonance (`0..1`).
    pub res: f32,
    /// Pre-filter drive in dB (`0..24`).
    pub drive_db: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
    /// Shelf / bell gain in dB (`-24..24`); other types ignore it.
    pub gain_db: f32,
    /// Dual / Comb2 type: stage-2 cutoff offset in semitones (`-48..48`); other types ignore it.
    pub dual_offset_st: f32,
    /// Extended filter model (`0` = Classic uses `kind`).
    pub ext_type: FilterExtType,
    /// Morph / character (`0..1`).
    pub morph: f32,
    /// Clean mode (-24 dB pre / +24 dB post).
    pub clean: bool,
}

impl Default for FilterFxParams {
    fn default() -> Self {
        Self {
            kind: FilterType::SvfLp12,
            cutoff_hz: 1000.0,
            res: 0.2,
            drive_db: 0.0,
            mix: 1.0,
            gain_db: 0.0,
            dual_offset_st: 0.0,
            ext_type: FilterExtType::Classic,
            morph: 0.5,
            clean: false,
        }
    }
}

/// Cutoff glide time constant in seconds (keytrack jumps on new notes).
const CUTOFF_TAU_S: f32 = 0.006;

/// Rack wrapper around a voice filter.
pub struct FilterFx {
    filt: StereoFilter,
    sr: f32,
    /// Values at the end of the last block (start of the next ramp); `None` after a reset.
    last: Option<FilterFxParams>,
    /// Smoothed cutoff as log2(Hz).
    cut_log2: f32,
}

impl Default for FilterFx {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl FilterFx {
    /// Allocate for `sr` Hz (off the audio thread).
    pub fn new(sr: f32) -> Self {
        Self { filt: StereoFilter::new(sr), sr, last: None, cut_log2: 10.0 }
    }

    /// Update the sample rate and clear the state.
    pub fn prepare(&mut self, sr: f32) {
        self.sr = sr;
        self.filt.prepare(sr);
        self.last = None;
    }

    /// Clear the filter memory; the next block fades the wet signal in from dry.
    pub fn reset(&mut self) {
        self.filt.reset();
        self.last = None;
    }

    /// Process one control block in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: FilterFxParams) {
        let n = l.len().min(r.len());
        if n == 0 {
            return;
        }
        let cut_in = if p.cutoff_hz.is_finite() { p.cutoff_hz.clamp(20.0, 22_050.0) } else { 1000.0 };
        let target_log2 = cut_in.log2();
        let resolved_kind = p.ext_type.resolve(p.kind);
        let a = match self.last {
            Some(a) => a,
            None => {
                // Fresh start (switched on, back in the rack, or prepared): fade in from dry.
                self.cut_log2 = target_log2;
                FilterFxParams { mix: 0.0, ..p }
            }
        };
        let prev_kind = a.ext_type.resolve(a.kind);
        // Keytrack and knob jumps glide in the log domain over a few ms, whatever the block size.
        let coef = 1.0 - (-(n as f32) / (CUTOFF_TAU_S * self.sr)).exp();
        self.cut_log2 += (target_log2 - self.cut_log2) * coef;
        let cut1 = self.cut_log2.exp2();
        // A type or clean-mode change fades the old configuration out over this block; the new one
        // fades in next block from cleared state, so switching never clicks or spikes +24 dB.
        let switching = prev_kind != resolved_kind || a.clean != p.clean;
        let (kind, clean, mix1) = if switching { (prev_kind, a.clean, 0.0) } else { (resolved_kind, p.clean, p.mix) };
        let cut = [a.cutoff_hz, cut1];
        let fp = FilterParams {
            kind,
            cutoff_hz: cut,
            cutoff_r_hz: cut,
            res: [a.res, p.res],
            drive_db: [a.drive_db, p.drive_db],
            mix: [a.mix, mix1],
            fat: [0.0; 2],
            gain_db: [a.gain_db, p.gain_db],
            dual_offset_st: [a.dual_offset_st, p.dual_offset_st],
            morph: [a.morph, p.morph],
            clean,
            level_db: [0.0; 2],
            stage_sat: [0.0; 2],
        };
        // Always 2× (one stereo filter on the sum is cheap): switching oversampling on and off with
        // drive would jump, as the halfband filters start from primed state.
        self.filt.process_os(l, r, &fp, true);
        self.last = Some(FilterFxParams { cutoff_hz: cut1, mix: mix1, clean, ..p });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn gain(kind: FilterType, cutoff: f32, hz: f32) -> f32 {
        gain_db(kind, cutoff, hz, 0.0)
    }

    fn gain_db(kind: FilterType, cutoff: f32, hz: f32, db: f32) -> f32 {
        let sr = 48_000.0;
        let mut f = FilterFx::new(sr);
        let p = FilterFxParams { kind, cutoff_hz: cutoff, res: 0.0, gain_db: db, ..Default::default() };
        let x: Vec<f32> = (0..9600).map(|i| 0.5 * (TAU * hz * i as f32 / sr).sin()).collect();
        let mut out = Vec::new();
        for c in x.chunks(32) {
            let (mut l, mut r) = (c.to_vec(), c.to_vec());
            f.process(&mut l, &mut r, p);
            out.extend_from_slice(&l);
        }
        let tail = &out[4800..];
        // Amplitude gain: peak = RMS · √2, input peak 0.5.
        2.0 * std::f32::consts::SQRT_2 * (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt()
    }

    #[test]
    fn lowpass_and_highpass_shape_the_summed_signal() {
        assert!(gain(FilterType::SvfLp24, 500.0, 100.0) > 0.85);
        assert!(gain(FilterType::SvfLp24, 500.0, 5000.0) < 0.01);
        assert!(gain(FilterType::SvfHp24, 2000.0, 100.0) < 0.01);
        assert!(gain(FilterType::SvfHp24, 2000.0, 10_000.0) > 0.85);
    }

    #[test]
    fn eq_types_use_the_module_gain() {
        // +12 dB = ×3.98 at the bell's centre and in the shelves' pass bands.
        assert!((gain_db(FilterType::Bell, 1000.0, 1000.0, 12.0) - 3.98).abs() < 0.2);
        assert!((gain_db(FilterType::LowShelf, 1000.0, 50.0, 12.0) - 3.98).abs() < 0.2);
        assert!((gain_db(FilterType::HighShelf, 1000.0, 15_000.0, -12.0) - 0.251).abs() < 0.02);
    }

    #[test]
    fn mix_zero_passes_dry_after_the_oversampling_delay() {
        let p = FilterFxParams { kind: FilterType::SvfLp24, cutoff_hz: 100.0, mix: 0.0, ..Default::default() };
        let hz = 1000.0;
        // Mix 0 must keep the 1 kHz level that LP 100 Hz would remove.
        let mut f = FilterFx::new(48_000.0);
        let x: Vec<f32> = (0..9600).map(|i| 0.5 * (TAU * hz * i as f32 / 48_000.0).sin()).collect();
        let mut e = 0.0f32;
        for (k, c) in x.chunks(32).enumerate() {
            let (mut l, mut r) = (c.to_vec(), c.to_vec());
            f.process(&mut l, &mut r, p);
            if k >= 150 {
                e += l.iter().map(|v| v * v).sum::<f32>();
            }
        }
        let gain = (e / (150.0 * 32.0)).sqrt() * std::f32::consts::SQRT_2 * 2.0;
        assert!((gain - 1.0).abs() < 0.02, "mix 0 gain {gain}");
    }

    /// Largest sample-to-sample step of the output for a 200 Hz sine, with `change` applied
    /// to the params from block `at` on.
    fn max_step(at: usize, block: usize, p0: FilterFxParams, p1: FilterFxParams) -> (f32, f32) {
        let sr = 48_000.0;
        let mut f = FilterFx::new(sr);
        let x: Vec<f32> = (0..19_200).map(|i| 0.5 * (TAU * 200.0 * i as f32 / sr).sin()).collect();
        let (mut out, mut i) = (Vec::new(), 0);
        while i < x.len() {
            let n = if out.len() >= at * 32 && out.len() < at * 32 + 64 { block } else { 32 };
            let n = n.min(x.len() - i);
            let (mut l, mut r) = (x[i..i + n].to_vec(), x[i..i + n].to_vec());
            f.process(&mut l, &mut r, if out.len() >= at * 32 { p1 } else { p0 });
            out.extend_from_slice(&l);
            i += n;
        }
        let step = |s: &[f32]| s.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        (step(&out[4800..at * 32]), step(&out[at * 32..]))
    }

    #[test]
    fn type_switch_keytrack_jump_and_drive_crossing_stay_smooth() {
        let base = FilterFxParams { kind: FilterType::SvfLp24, cutoff_hz: 400.0, res: 0.7, ..Default::default() };
        let cases = [
            ("LP → HP", FilterFxParams { kind: FilterType::SvfHp24, ..base }, 32),
            ("cutoff ×8 in a 1-sample block", FilterFxParams { cutoff_hz: 3200.0, ..base }, 1),
            ("drive across 3 dB", FilterFxParams { drive_db: 6.0, ..base }, 32),
        ];
        for (name, p1, block) in cases {
            let (before, after) = max_step(300, block, base, p1);
            // A 200 Hz sine at 0.5 moves ≤ 0.013 per sample; allow some resonance, never a jump.
            assert!(after < before.max(0.013) * 3.0, "{name}: step before {before}, after {after}");
        }
    }

    #[test]
    fn reset_fades_the_wet_signal_in() {
        let mut f = FilterFx::new(48_000.0);
        let p = FilterFxParams { kind: FilterType::SvfHp24, cutoff_hz: 5000.0, ..Default::default() };
        let (mut l, mut r) = (vec![1.0f32; 32], vec![1.0f32; 32]);
        f.process(&mut l, &mut r, p);
        // Starts dry (DC passes), ends filtered (HP removes DC): no instant switch.
        assert!(l[0] > 0.9, "first sample {}", l[0]);
    }

    #[test]
    fn extended_types_morph_and_clean_toggle_stay_smooth() {
        let base = FilterFxParams {
            ext_type: FilterExtType::MgClean,
            cutoff_hz: 500.0,
            res: 0.7,
            morph: 0.4,
            clean: false,
            ..Default::default()
        };
        let p_clean = FilterFxParams { clean: true, ..base };
        let (before, after) = max_step(300, 32, base, p_clean);
        assert!(after < before.max(0.02) * 3.5, "clean switch clicked: before={before}, after={after}");

        let p_morph = FilterFxParams { ext_type: FilterExtType::MorphLBH, morph: 0.85, ..base };
        let (b2, a2) = max_step(300, 32, p_morph, FilterFxParams { morph: 0.15, ..p_morph });
        assert!(a2 < b2.max(0.02) * 3.5, "morph switch clicked: before={b2}, after={a2}");
    }
}

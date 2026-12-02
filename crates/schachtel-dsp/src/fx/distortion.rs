//! Stereo distortion with 6 modes (Tube, SoftClip, HardClip, Diode, Fold, Bitcrush)
//! and 1st-order Antiderivative Antialiasing (ADAA) on continuous waveshapers.

use std::f32::consts::{FRAC_PI_2, TAU};

use crate::oversample::{Decimator2x, Upsampler2x};

/// Distortion waveshaper mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DistMode {
    /// Asymmetric warm tube saturation.
    #[default]
    Tube = 0,
    /// Symmetric `tanh` soft clipping (ADAA).
    SoftClip = 1,
    /// Hard clipping at ±1 (ADAA).
    HardClip = 2,
    /// Asymmetric diode rectifier-bias saturation (ADAA).
    Diode = 3,
    /// Sine wavefolder (ADAA).
    Fold = 4,
    /// Sample-rate & bit-depth reduction.
    Bitcrush = 5,
}

impl DistMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::SoftClip,
            2 => Self::HardClip,
            3 => Self::Diode,
            4 => Self::Fold,
            5 => Self::Bitcrush,
            _ => Self::Tube,
        }
    }
}

/// Control parameters for [`Distortion`].
#[derive(Clone, Copy, Debug)]
pub struct DistParams {
    /// Waveshaper mode.
    pub mode: DistMode,
    /// Input drive in dB (`0..36`).
    pub drive_db: f32,
    /// Post-shaper lowpass cutoff in Hz (`200..16000`).
    pub tone_hz: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for DistParams {
    fn default() -> Self {
        Self { mode: DistMode::Tube, drive_db: 12.0, tone_hz: 12_000.0, mix: 1.0 }
    }
}

/// Stereo distortion module with 2× polyphase halfband oversampling + 1st-order ADAA and
/// post-shaper tone filter.
#[derive(Clone, Copy, Debug)]
pub struct Distortion {
    sr: f32,
    up: [Upsampler2x; 2],
    down: [Decimator2x; 2],
    prev_x: [f32; 2],
    prev_ad: [f32; 2],
    lp_z: [f32; 2],
    dc_x: [f32; 2],
    dc_y: [f32; 2],
    crush_phase: f32,
    crush_hold: [f32; 2],
}

impl Default for Distortion {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Distortion {
    /// Create a new distortion instance at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sr: sample_rate.max(1.0),
            up: [Upsampler2x::default(); 2],
            down: [Decimator2x::default(); 2],
            prev_x: [0.0; 2],
            prev_ad: [0.0; 2],
            lp_z: [0.0; 2],
            dc_x: [0.0; 2],
            dc_y: [0.0; 2],
            crush_phase: 0.0,
            crush_hold: [0.0; 2],
        }
    }

    /// Prepare for a new sample rate.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        self.reset();
    }

    /// Clear filter, oversampler, and ADAA history.
    pub fn reset(&mut self) {
        self.up = [Upsampler2x::default(); 2];
        self.down = [Decimator2x::default(); 2];
        self.prev_x = [0.0; 2];
        self.prev_ad = [0.0; 2];
        self.lp_z = [0.0; 2];
        self.dc_x = [0.0; 2];
        self.dc_y = [0.0; 2];
        self.crush_phase = 0.0;
        self.crush_hold = [0.0; 2];
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: DistParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let drive = 10.0f32.powf(p.drive_db.clamp(0.0, 36.0) / 20.0);
        // Gentle output trim so extreme drive doesn't clip far above unity.
        let trim = 1.0 / (1.0 + 0.12 * (drive - 1.0).max(0.0)).sqrt();
        let fc = p.tone_hz.clamp(200.0, (0.45 * self.sr).min(18_000.0));
        let lp_a = 1.0 - (-TAU * fc / self.sr).exp();
        let dc_r = 1.0 - (TAU * 15.0 / self.sr).min(0.05);

        if p.mode == DistMode::Bitcrush {
            let norm = (p.drive_db / 36.0).clamp(0.0, 1.0);
            let sr_div = 1.0 + norm * norm * 31.0; // 1×..32× sample-rate reduction
            let bits = 16.0 - norm * 12.5; // 16..3.5 bits
            let levels = 2.0f32.powf(bits - 1.0);
            let inv_levels = 1.0 / levels;
            let inc = 1.0 / sr_div;
            for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
                let dry_l = *sl;
                let dry_r = *sr_s;
                self.crush_phase += inc;
                if self.crush_phase >= 1.0 {
                    self.crush_phase -= 1.0;
                    self.crush_hold[0] = (dry_l.clamp(-1.0, 1.0) * levels).round() * inv_levels;
                    self.crush_hold[1] = (dry_r.clamp(-1.0, 1.0) * levels).round() * inv_levels;
                }
                self.lp_z[0] += lp_a * (self.crush_hold[0] - self.lp_z[0]);
                self.lp_z[1] += lp_a * (self.crush_hold[1] - self.lp_z[1]);
                *sl = dry * dry_l + mix * self.lp_z[0];
                *sr_s = dry * dry_r + mix * self.lp_z[1];
            }
            self.flush_denormals();
            return;
        }

        let needs_dc = matches!(p.mode, DistMode::Tube | DistMode::Diode);
        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let dry_s = [*sl, *sr_s];
            let mut out = [0.0f32; 2];
            for ch in 0..2 {
                // 2× polyphase halfband upsample -> 1st-order ADAA waveshaper -> 2× decimate.
                let os_in = self.up[ch].process_sample(dry_s[ch]);
                let mut os_out = [0.0f32; 2];
                for k in 0..2 {
                    let x = (os_in[k] * drive).clamp(-64.0, 64.0);
                    let ad = antideriv(p.mode, x);
                    let dx = x - self.prev_x[ch];
                    os_out[k] = if dx.abs() > 1e-4 {
                        (ad - self.prev_ad[ch]) / dx
                    } else {
                        eval_shaper(p.mode, 0.5 * (x + self.prev_x[ch]))
                    };
                    self.prev_x[ch] = x;
                    self.prev_ad[ch] = ad;
                }
                let y_raw = self.down[ch].process_sample(os_out[0], os_out[1]);

                let mut y = y_raw * trim;
                if needs_dc {
                    let hp = y - self.dc_x[ch] + dc_r * self.dc_y[ch];
                    self.dc_x[ch] = y;
                    self.dc_y[ch] = hp;
                    y = hp;
                }
                self.lp_z[ch] += lp_a * (y - self.lp_z[ch]);
                out[ch] = dry * dry_s[ch] + mix * self.lp_z[ch];
            }
            *sl = out[0];
            *sr_s = out[1];
        }
        self.up[0].flush_denormals();
        self.up[1].flush_denormals();
        self.down[0].flush_denormals();
        self.down[1].flush_denormals();
        self.flush_denormals();
    }

    #[inline]
    fn flush_denormals(&mut self) {
        for v in self.lp_z.iter_mut().chain(self.dc_y.iter_mut()) {
            if v.abs() < 1e-24 {
                *v = 0.0;
            }
        }
    }
}

#[inline]
fn eval_shaper(mode: DistMode, x: f32) -> f32 {
    match mode {
        DistMode::Tube => (x + 0.25).tanh() - 0.25f32.tanh(),
        DistMode::SoftClip => x.tanh(),
        DistMode::HardClip => x.clamp(-1.0, 1.0),
        DistMode::Diode => {
            if x >= 0.0 {
                (1.6 * x).tanh()
            } else {
                0.55 * (0.7 * x).tanh()
            }
        }
        DistMode::Fold => (x * FRAC_PI_2).sin(),
        DistMode::Bitcrush => x.clamp(-1.0, 1.0),
    }
}

/// First antiderivative `F1(x) = ∫ f(t) dt` for 1st-order ADAA.
#[inline]
fn antideriv(mode: DistMode, x: f32) -> f32 {
    match mode {
        DistMode::Tube => ln_cosh(x + 0.25) - 0.25f32.tanh() * x,
        DistMode::SoftClip => ln_cosh(x),
        DistMode::HardClip => {
            if x.abs() <= 1.0 {
                0.5 * x * x
            } else {
                x.abs() - 0.5
            }
        }
        DistMode::Diode => {
            if x >= 0.0 {
                ln_cosh(1.6 * x) / 1.6
            } else {
                (0.55 / 0.7) * ln_cosh(0.7 * x)
            }
        }
        DistMode::Fold => -(x * FRAC_PI_2).cos() / FRAC_PI_2,
        DistMode::Bitcrush => 0.5 * x * x,
    }
}

/// Overflow-safe `ln(cosh(x))`.
#[inline]
fn ln_cosh(x: f32) -> f32 {
    let ax = x.abs();
    ax + (-2.0 * ax).exp().ln_1p() - core::f32::consts::LN_2
}

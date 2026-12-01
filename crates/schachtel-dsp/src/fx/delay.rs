//! Stereo / Ping-Pong / Tape Delay with optional tempo sync, feedback damping, and wow/flutter.

use std::f32::consts::TAU;

use crate::lfo::SYNC_DIV_BEATS;

/// Delay routing and character mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DelayMode {
    /// Independent stereo delay lines.
    #[default]
    Stereo = 0,
    /// Cross-fed ping-pong delay (L → R → L).
    PingPong = 1,
    /// Tape-style delay with gentle wow/flutter and soft feedback saturation.
    Tape = 2,
}

impl DelayMode {
    /// Decode from parameter choice index.
    #[inline]
    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::PingPong,
            2 => Self::Tape,
            _ => Self::Stereo,
        }
    }
}

/// Control parameters for [`Delay`].
#[derive(Clone, Copy, Debug)]
pub struct DelayParams {
    /// Delay topology (`Stereo`, `PingPong`, `Tape`).
    pub mode: DelayMode,
    /// Sync delay time to host tempo when `true`.
    pub sync: bool,
    /// Free delay time in seconds (`0.005..2.0`).
    pub time_s: f32,
    /// Tempo-sync musical division index into [`SYNC_DIV_BEATS`] when `sync` is `true`.
    pub div_idx: usize,
    /// Host tempo in BPM (`20..300`).
    pub bpm: f32,
    /// Feedback amount (`0..0.95`).
    pub feedback: f32,
    /// Feedback lowpass damping cutoff in Hz (`500..18000`).
    pub damp_hz: f32,
    /// Dry/wet mix (`0..1`).
    pub mix: f32,
}

impl Default for DelayParams {
    fn default() -> Self {
        Self {
            mode: DelayMode::Stereo,
            sync: true,
            time_s: 0.375,
            div_idx: 6, // 1/8D
            bpm: 120.0,
            feedback: 0.4,
            damp_hz: 6000.0,
            mix: 0.35,
        }
    }
}

/// Stereo / Ping-Pong / Tape Delay line (preallocated up to 2.5 s).
pub struct Delay {
    sr: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    mask: usize,
    write: usize,
    cur_delay: f32,
    lp_l: f32,
    lp_r: f32,
    wow_phase: f32,
}

impl Default for Delay {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl Delay {
    /// Create a new Delay preallocated for up to 2.5 s at `sample_rate`.
    pub fn new(sample_rate: f32) -> Self {
        let mut s = Self {
            sr: sample_rate.max(1.0),
            buf_l: Vec::new(),
            buf_r: Vec::new(),
            mask: 0,
            write: 0,
            cur_delay: 0.375 * sample_rate.max(1.0),
            lp_l: 0.0,
            lp_r: 0.0,
            wow_phase: 0.0,
        };
        s.prepare(sample_rate);
        s
    }

    /// Preallocate delay memory for `sample_rate`.
    pub fn prepare(&mut self, sample_rate: f32) {
        self.sr = sample_rate.max(1.0);
        let need = ((2.5 * self.sr) as usize).max(1024).next_power_of_two();
        self.buf_l.resize(need, 0.0);
        self.buf_r.resize(need, 0.0);
        self.mask = need - 1;
        self.reset();
    }

    /// Clear delay memory and filter states.
    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
        self.wow_phase = 0.0;
    }

    /// Process stereo buffers in place.
    pub fn process(&mut self, l: &mut [f32], r: &mut [f32], p: DelayParams) {
        let mix = p.mix.clamp(0.0, 1.0);
        if mix <= 1e-6 {
            return;
        }
        let dry = 1.0 - mix;
        let target_s = if p.sync {
            let bpm = p.bpm.clamp(20.0, 300.0);
            let beats = SYNC_DIV_BEATS[p.div_idx.min(SYNC_DIV_BEATS.len() - 1)] as f32;
            (beats * 60.0 / bpm).clamp(0.005, 2.0)
        } else {
            p.time_s.clamp(0.005, 2.0)
        };
        let max_d = (self.buf_l.len().saturating_sub(4)) as f32;
        let target_d = (target_s * self.sr).clamp(1.0, max_d);
        let smooth_c = 1.0 - (-1.0 / (0.04 * self.sr).max(1.0)).exp();
        let fb = p.feedback.clamp(0.0, 0.95);
        let lp_a = 1.0 - (-TAU * p.damp_hz.clamp(500.0, 0.45 * self.sr) / self.sr).exp();
        let mask = self.mask;
        let wow_inc = 0.85 / self.sr;

        for (sl, sr_s) in l.iter_mut().zip(r.iter_mut()) {
            let (in_l, in_r) = (*sl, *sr_s);
            self.cur_delay += smooth_c * (target_d - self.cur_delay);

            let mut d_l = self.cur_delay;
            let mut d_r = self.cur_delay;
            if p.mode == DelayMode::Tape {
                let wow = (self.wow_phase * TAU).sin() * 0.0012 * self.sr;
                d_l = (d_l + wow).clamp(1.0, max_d);
                d_r = (d_r - wow * 0.8).clamp(1.0, max_d);
                self.wow_phase += wow_inc;
                if self.wow_phase >= 1.0 {
                    self.wow_phase -= 1.0;
                }
            }

            let w = self.write;
            let rd_l = read_linear(&self.buf_l, w, mask, d_l);
            let rd_r = read_linear(&self.buf_r, w, mask, d_r);

            self.lp_l += lp_a * (rd_l - self.lp_l);
            self.lp_r += lp_a * (rd_r - self.lp_r);

            let (fb_l, fb_r) = match p.mode {
                DelayMode::Stereo => (in_l + self.lp_l * fb, in_r + self.lp_r * fb),
                DelayMode::PingPong => {
                    let mono = 0.5 * (in_l + in_r);
                    (mono + self.lp_r * fb, self.lp_l * fb)
                }
                DelayMode::Tape => ((in_l + self.lp_l * fb).tanh(), (in_r + self.lp_r * fb).tanh()),
            };
            self.buf_l[w] = fb_l;
            self.buf_r[w] = fb_r;
            self.write = (w + 1) & mask;

            *sl = dry * in_l + mix * rd_l;
            *sr_s = dry * in_r + mix * rd_r;
        }
        if self.lp_l.abs() < 1e-24 {
            self.lp_l = 0.0;
        }
        if self.lp_r.abs() < 1e-24 {
            self.lp_r = 0.0;
        }
    }
}

#[inline]
fn read_linear(buf: &[f32], write_idx: usize, mask: usize, delay_samples: f32) -> f32 {
    let di = delay_samples as usize;
    let frac = delay_samples - di as f32;
    let i0 = write_idx.wrapping_sub(di);
    let a = buf[i0 & mask];
    let b = buf[i0.wrapping_sub(1) & mask];
    a + (b - a) * frac
}

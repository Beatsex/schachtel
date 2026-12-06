//! Sample data for the sampler engine: mono or stereo f32 audio with guard samples, so 4-point
//! interpolation never needs a bounds branch. Built off the audio thread, shared read-only (`Arc`).

/// Leading guard samples (Hermite reads one sample before the position).
const LEAD: usize = 1;
/// Trailing guard samples (Hermite reads two samples after the position).
const TRAIL: usize = 3;
/// Longest sample accepted: 10 minutes at 48 kHz (memory bound: ~230 MB stereo as f32, ~450 MB with the mip levels).
pub const MAX_FRAMES: usize = 48_000 * 600;
/// Most octave mip levels built above level 0 (level k is the sample at 1/2^k of the rate).
pub const MIP_LEVELS: usize = 6;
/// A mip level is only built when it keeps at least this many frames.
const MIN_MIP_FRAMES: usize = 8;
/// Half-length of the decimation filter (63 taps: 2 * 31 + 1).
const HB_HALF: usize = 31;
/// Lowpass cutoff in cycles per input sample (-6 dB point; the new Nyquist is 0.25).
const CUTOFF: f64 = 0.18;

/// One sample: 1 or 2 channels at its own sample rate.
///
/// Besides the original (level 0) it holds up to [`MIP_LEVELS`] octave mip levels for playing the
/// sample far above its root without aliasing: level k is level k-1 lowpassed by a linear-phase
/// FIR (63 taps, Kaiser beta 8, cutoff 0.18 fs, stopband below -70 dB from 0.3 fs) and decimated by 2,
/// aligned so level k frame j is level 0 frame 2^k * j. The levels add 1/2 + 1/4 + ... of the
/// original's memory (< 100 %, ~98 % with all six, so a 10-minute stereo sample takes ~450 MB in all). Edges are extended by odd reflection (level and slope kept). Built at construction, off the audio thread.
#[derive(Clone, Debug, PartialEq)]
pub struct SampleData {
    /// Per channel: `LEAD` zeros, the frames, `TRAIL` zeros.
    chans: Vec<Vec<f32>>,
    /// Mip levels 1..: per level, per channel, same guard layout; frame count `ceil(len / 2^k)`.
    mips: Vec<Vec<Vec<f32>>>,
    len: usize,
    rate: f32,
}

impl SampleData {
    /// From planar channels (1 or 2, equal length, others ignored) at `rate` Hz. Non-finite
    /// samples become 0; empty input gives a 1-frame silent sample. `None` if longer than
    /// [`MAX_FRAMES`] or `rate` is not positive.
    pub fn from_channels(channels: &[&[f32]], rate: f32) -> Option<Self> {
        if !(rate.is_finite() && rate > 0.0) {
            return None;
        }
        let n_ch = channels.len().clamp(1, 2);
        let len = channels.iter().take(n_ch).map(|c| c.len()).min().unwrap_or(0).max(1);
        if len > MAX_FRAMES {
            return None;
        }
        let chans: Vec<Vec<f32>> = (0..n_ch)
            .map(|c| {
                let src = channels.get(c).copied().unwrap_or(&[]);
                let mut v = vec![0.0f32; LEAD + len + TRAIL];
                for (d, s) in v[LEAD..LEAD + len].iter_mut().zip(src) {
                    *d = if s.is_finite() { *s } else { 0.0 };
                }
                v
            })
            .collect();
        let mips = build_mips(&chans, len);
        Some(Self { chans, mips, len, rate })
    }

    /// From interleaved frames with `channels` channels (only the first two are kept).
    pub fn from_interleaved(data: &[f32], channels: usize, rate: f32) -> Option<Self> {
        let channels = channels.max(1);
        let keep = channels.min(2);
        let planar: Vec<Vec<f32>> =
            (0..keep).map(|c| data.iter().skip(c).step_by(channels).copied().collect()).collect();
        let refs: Vec<&[f32]> = planar.iter().map(|v| v.as_slice()).collect();
        Self::from_channels(&refs, rate)
    }

    /// One silent frame (the placeholder before a sample is loaded).
    pub fn silent() -> Self {
        Self { chans: vec![vec![0.0; LEAD + 1 + TRAIL]], mips: Vec::new(), len: 1, rate: 48_000.0 }
    }

    /// Frames (per channel).
    pub fn len(&self) -> usize {
        self.len
    }

    /// Always false: a sample has at least one frame.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// 1 or 2.
    pub fn channels(&self) -> usize {
        self.chans.len()
    }

    /// Native sample rate in Hz.
    pub fn rate(&self) -> f32 {
        self.rate
    }

    /// Channel `c` (clamped to the last channel) including guards: frame `k` is at index `k + 1`.
    #[inline]
    pub fn guarded(&self, c: usize) -> &[f32] {
        &self.chans[c.min(self.chans.len() - 1)]
    }

    /// Mip levels available above level 0 (0..=[`MIP_LEVELS`]).
    pub fn mip_levels(&self) -> usize {
        self.mips.len()
    }

    /// Channel `c` (clamped) at mip `level` (clamped to the available levels), guards included:
    /// frame `k` of that level is at index `k + 1`; level `L` frame `j` is level 0 frame `2^L * j`.
    #[inline]
    pub fn guarded_level(&self, c: usize, level: usize) -> &[f32] {
        let c = c.min(self.chans.len() - 1);
        match level.min(self.mips.len()) {
            0 => &self.chans[c],
            l => &self.mips[l - 1][c],
        }
    }

    /// Peak absolute value over all channels.
    pub fn peak(&self) -> f32 {
        self.chans.iter().flat_map(|c| c.iter()).fold(0.0f32, |m, x| m.max(x.abs()))
    }
}

/// Decimation lowpass taps `h[-HB_HALF..=HB_HALF]` (cutoff 0.18 fs, a little below the new Nyquist
/// so the interpolator never reads content at the band edge; Kaiser window), DC gain 1.
fn decimation_filter() -> [f64; 2 * HB_HALF + 1] {
    fn i0(x: f64) -> f64 {
        let (mut sum, mut term) = (1.0, 1.0);
        for k in 1..40 {
            term *= (x / (2.0 * k as f64)).powi(2);
            sum += term;
        }
        sum
    }
    const BETA: f64 = 8.0;
    let mut h = [0.0; 2 * HB_HALF + 1];
    for (i, t) in h.iter_mut().enumerate() {
        let n = i as f64 - HB_HALF as f64;
        let x = n / HB_HALF as f64;
        let w = i0(BETA * (1.0 - x * x).max(0.0).sqrt()) / i0(BETA);
        let sinc = if i == HB_HALF {
            2.0 * CUTOFF
        } else {
            (std::f64::consts::TAU * CUTOFF * n).sin() / (std::f64::consts::PI * n)
        };
        *t = sinc * w;
    }
    let sum: f64 = h.iter().sum();
    h.iter_mut().for_each(|t| *t /= sum);
    h
}

/// Octave mip levels 1..=MIP_LEVELS from the guarded level-0 channels (see [`SampleData`]).
fn build_mips(chans: &[Vec<f32>], len: usize) -> Vec<Vec<Vec<f32>>> {
    let h = decimation_filter();
    let mut levels: Vec<Vec<Vec<f32>>> = Vec::new();
    let mut cur_len = len;
    while levels.len() < MIP_LEVELS {
        let next_len = cur_len.div_ceil(2);
        if next_len < MIN_MIP_FRAMES {
            break;
        }
        let prev: &[Vec<f32>] = levels.last().map_or(chans, |l| l.as_slice());
        let next: Vec<Vec<f32>> = prev
            .iter()
            .map(|src| {
                let frames = &src[LEAD..LEAD + cur_len];
                let mut out = vec![0.0f32; LEAD + next_len + TRAIL];
                for (j, o) in out[LEAD..LEAD + next_len].iter_mut().enumerate() {
                    // Frame 2j of the lowpassed signal.
                    let c = 2 * j;
                    let mut acc = h[HB_HALF] * frames[c] as f64;
                    if c >= HB_HALF && c + HB_HALF < cur_len {
                        // Interior: no bounds checks, vectorizable.
                        let lo = &frames[c - HB_HALF..c];
                        let hi = &frames[c + 1..=c + HB_HALF];
                        for k in 1..=HB_HALF {
                            acc += h[HB_HALF + k] * (lo[HB_HALF - k] as f64 + hi[k - 1] as f64);
                        }
                    } else {
                        // Edges: odd (point) reflection about the first / last frame, which keeps
                        // the level and the slope there (a zero pad fades the ends; a plain hold
                        // kinks them), so loop seams and ping-pong turns near the sample ends
                        // stay intact. DC stays DC.
                        let last = cur_len - 1;
                        let (f0, fl) = (frames[0] as f64, frames[last] as f64);
                        for k in 1..=HB_HALF {
                            let lo =
                                if c >= k { frames[c - k] as f64 } else { 2.0 * f0 - frames[(k - c).min(last)] as f64 };
                            let hi = if c + k <= last {
                                frames[c + k] as f64
                            } else {
                                2.0 * fl - frames[2 * last - (c + k).min(2 * last)] as f64
                            };
                            acc += h[HB_HALF + k] * (lo + hi);
                        }
                    }
                    *o = acc as f32;
                }
                // Trailing guards continue the same odd reflection (a zero guard would be a step
                // for the interpolator when a loop end sits within a few frames of the end).
                out[0] = 2.0 * out[LEAD] - out[LEAD + 1];
                let last = out[LEAD + next_len - 1];
                for g in 0..TRAIL {
                    out[LEAD + next_len + g] = 2.0 * last - out[LEAD + next_len - 2 - g.min(next_len - 2)];
                }
                out
            })
            .collect();
        levels.push(next);
        cur_len = next_len;
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_and_channels() {
        let s = SampleData::from_interleaved(&[1.0, -1.0, 2.0, -2.0, 3.0, f32::NAN], 2, 44_100.0).unwrap();
        assert_eq!((s.len(), s.channels(), s.rate()), (3, 2, 44_100.0));
        assert_eq!(s.guarded(0), &[0.0, 1.0, 2.0, 3.0, 0.0, 0.0, 0.0]);
        assert_eq!(s.guarded(1)[1..4], [-1.0, -2.0, 0.0]);
        assert_eq!(s.guarded(5), s.guarded(1));
        let mono = SampleData::from_channels(&[&[0.5]], 48_000.0).unwrap();
        assert_eq!(mono.channels(), 1);
        assert_eq!(SampleData::from_channels(&[], 48_000.0).unwrap().len(), 1);
        assert!(SampleData::from_channels(&[&[0.0]], 0.0).is_none());
        assert_eq!(s.peak(), 3.0);
    }

    #[test]
    fn decimation_filter_stopband_and_dc() {
        let h = decimation_filter();
        let resp = |f: f64| -> f64 {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, t) in h.iter().enumerate() {
                let a = std::f64::consts::TAU * f * (i as f64 - HB_HALF as f64);
                re += t * a.cos();
                im += t * a.sin();
            }
            (re * re + im * im).sqrt()
        };
        assert!((resp(0.0) - 1.0).abs() < 1e-9);
        assert!(resp(0.1) > 0.999);
        // Stopband from 0.3 fs.
        let worst = (0..=200).map(|i| 0.30 + 0.20 * i as f64 / 200.0).map(resp).fold(0.0, f64::max);
        assert!(worst < 10f64.powf(-70.0 / 20.0), "stopband {worst}");
    }

    /// A constant sample stays constant at every level, edges included (no zero padding fade).
    #[test]
    fn dc_is_constant_at_every_level_and_edge() {
        let x = vec![0.5f32; 4_000];
        let s = SampleData::from_channels(&[&x], 48_000.0).unwrap();
        for l in 1..=s.mip_levels() {
            let g = s.guarded_level(0, l);
            let n = g.len() - LEAD - TRAIL;
            for (j, v) in g[LEAD..LEAD + n].iter().enumerate() {
                assert!((v - 0.5).abs() < 1e-5, "level {l} frame {j}: {v}");
            }
        }
    }

    #[test]
    fn mips_are_aligned_and_sized() {
        let n: usize = 4_000;
        let x: Vec<f32> = (0..n).map(|i| (std::f32::consts::TAU * 0.002 * i as f32).sin()).collect();
        let s = SampleData::from_channels(&[&x], 48_000.0).unwrap();
        assert_eq!(s.mip_levels(), MIP_LEVELS);
        let mut total = s.guarded_level(0, 0).len();
        for l in 1..=MIP_LEVELS {
            let g = s.guarded_level(0, l);
            assert_eq!(g.len(), LEAD + n.div_ceil(1 << l) + TRAIL);
            total += g.len();
            for j in (50..n / (1 << l) - 50).step_by(37) {
                let want = x[j << l];
                assert!((g[LEAD + j] - want).abs() < 1e-4, "level {l} frame {j}");
            }
        }
        assert!(total < 2 * s.guarded_level(0, 0).len());
        // Tiny samples build no levels; levels clamp.
        let t = SampleData::from_channels(&[&[0.5; 10]], 48_000.0).unwrap();
        assert_eq!(t.mip_levels(), 0);
        assert_eq!(t.guarded_level(0, 3), t.guarded_level(0, 0));
    }
}

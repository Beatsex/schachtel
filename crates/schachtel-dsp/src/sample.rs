//! Sample data for the sampler engine: mono or stereo f32 audio with guard samples, so 4-point
//! interpolation never needs a bounds branch. Built off the audio thread, shared read-only (`Arc`).

/// Leading guard samples (Hermite reads one sample before the position).
const LEAD: usize = 1;
/// Trailing guard samples (Hermite reads two samples after the position).
const TRAIL: usize = 3;
/// Longest sample accepted: 10 minutes at 48 kHz (memory bound, ~115 MB stereo).
pub const MAX_FRAMES: usize = 48_000 * 600;

/// One sample: 1 or 2 channels at its own sample rate.
#[derive(Clone, Debug, PartialEq)]
pub struct SampleData {
    /// Per channel: `LEAD` zeros, the frames, `TRAIL` zeros.
    chans: Vec<Vec<f32>>,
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
        let chans = (0..n_ch)
            .map(|c| {
                let src = channels.get(c).copied().unwrap_or(&[]);
                let mut v = vec![0.0f32; LEAD + len + TRAIL];
                for (d, s) in v[LEAD..LEAD + len].iter_mut().zip(src) {
                    *d = if s.is_finite() { *s } else { 0.0 };
                }
                v
            })
            .collect();
        Some(Self { chans, len, rate })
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
        Self { chans: vec![vec![0.0; LEAD + 1 + TRAIL]], len: 1, rate: 48_000.0 }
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

    /// Peak absolute value over all channels.
    pub fn peak(&self) -> f32 {
        self.chans.iter().flat_map(|c| c.iter()).fold(0.0f32, |m, x| m.max(x.abs()))
    }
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
}

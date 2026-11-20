//! Tempo / beat position. Front ends feed host transport per block; the standalone and offline
//! renders use [`InternalClock`]. Arp, synced LFOs and delays (later milestones) read this.

/// Transport snapshot at the start of a block.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Transport {
    /// Tempo in BPM.
    pub tempo_bpm: f64,
    /// Position in quarter notes, if the host provides it.
    pub beat_position: Option<f64>,
    /// Host transport running.
    pub playing: bool,
    /// Time signature numerator / denominator.
    pub time_sig: (u16, u16),
}

impl Default for Transport {
    fn default() -> Self {
        Self { tempo_bpm: 120.0, beat_position: None, playing: false, time_sig: (4, 4) }
    }
}

/// Something that provides the transport for each block.
pub trait Clock {
    /// Transport at the start of the next block.
    fn transport(&self) -> Transport;
    /// Advance by `samples` at `sample_rate`.
    fn advance(&mut self, samples: usize, sample_rate: f32);
}

/// Free-running clock with a tempo field (standalone / offline render).
#[derive(Copy, Clone, Debug)]
pub struct InternalClock {
    /// Tempo in BPM.
    pub tempo_bpm: f64,
    /// Current position in quarter notes.
    pub beats: f64,
    /// Running.
    pub playing: bool,
}

impl Default for InternalClock {
    fn default() -> Self {
        Self { tempo_bpm: 120.0, beats: 0.0, playing: true }
    }
}

impl Clock for InternalClock {
    fn transport(&self) -> Transport {
        Transport {
            tempo_bpm: self.tempo_bpm,
            beat_position: Some(self.beats),
            playing: self.playing,
            time_sig: (4, 4),
        }
    }

    fn advance(&mut self, samples: usize, sample_rate: f32) {
        if self.playing && sample_rate > 0.0 {
            self.beats += samples as f64 * self.tempo_bpm / 60.0 / sample_rate as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_clock_counts_beats() {
        let mut c = InternalClock::default();
        for _ in 0..375 {
            c.advance(128, 48_000.0);
        }
        // 48000 samples at 120 BPM = 2 beats.
        assert!((c.transport().beat_position.unwrap() - 2.0).abs() < 1e-9);
    }
}

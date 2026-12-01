//! Lock-free visualisation tap: the audio thread writes a decimated snapshot of the output into
//! atomics (only while an editor is open), the editor reads it at ≤ 30 Hz. No allocation, no
//! locks on the audio thread; a closed editor costs one relaxed atomic load per block.

use std::sync::atomic::{AtomicU32, Ordering};

/// Points per snapshot (CLAUDE.md "UI / UX": ≤ 256).
pub const VIZ_POINTS: usize = 128;

/// Shared between the audio thread (writer) and the editor (reader).
pub struct VizTap {
    /// Open editor windows (a host may open a new one before dropping the old handle).
    open: AtomicU32,
    /// Bumped after each snapshot.
    pub seq: AtomicU32,
    points: [AtomicU32; VIZ_POINTS],
    /// Sounding voices after the last block.
    voices: AtomicU32,
    /// Audio-thread load of this instance in percent of real time (f32 bits, smoothed).
    cpu: AtomicU32,
}

impl Default for VizTap {
    fn default() -> Self {
        Self {
            open: AtomicU32::new(0),
            seq: AtomicU32::new(0),
            points: std::array::from_fn(|_| AtomicU32::new(0)),
            voices: AtomicU32::new(0),
            cpu: AtomicU32::new(0),
        }
    }
}

impl VizTap {
    /// Editor: a window opened. Meters restart from zero.
    pub fn open(&self) {
        self.cpu.store(0, Ordering::Relaxed);
        self.open.fetch_add(1, Ordering::Relaxed);
    }

    /// Editor: a window closed.
    pub fn close(&self) {
        let _ = self.open.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
    }

    /// Any editor window open (one relaxed load; the only cost of a closed editor).
    #[inline]
    pub fn enabled(&self) -> bool {
        self.open.load(Ordering::Relaxed) > 0
    }

    /// Audio thread: store `VIZ_POINTS` samples evenly spread over `block` (if enabled).
    #[inline]
    pub fn write(&self, block: &[f32]) {
        if !self.enabled() || block.is_empty() {
            return;
        }
        let n = block.len();
        for (i, p) in self.points.iter().enumerate() {
            let x = block[(i * n / VIZ_POINTS).min(n - 1)];
            p.store(x.to_bits(), Ordering::Relaxed);
        }
        self.seq.fetch_add(1, Ordering::Release);
    }

    /// Editor: the latest snapshot.
    pub fn read(&self, out: &mut [f32; VIZ_POINTS]) {
        for (o, p) in out.iter_mut().zip(&self.points) {
            *o = f32::from_bits(p.load(Ordering::Relaxed));
        }
    }

    /// Audio thread: voices sounding and the time the block took (`busy` of `budget` seconds).
    /// The load is smoothed (one-pole, ~0.5 s at typical block rates) so the readout is calm.
    #[inline]
    pub fn write_meters(&self, voices: usize, busy: f32, budget: f32) {
        if budget <= 0.0 {
            return;
        }
        self.voices.store(voices as u32, Ordering::Relaxed);
        let now = 100.0 * busy / budget;
        let old = f32::from_bits(self.cpu.load(Ordering::Relaxed));
        let k = (budget / 0.5).min(1.0);
        self.cpu.store((old + k * (now - old)).to_bits(), Ordering::Relaxed);
    }

    /// Editor: `(voices, cpu %)`.
    pub fn meters(&self) -> (u32, f32) {
        (self.voices.load(Ordering::Relaxed), f32::from_bits(self.cpu.load(Ordering::Relaxed)))
    }
}

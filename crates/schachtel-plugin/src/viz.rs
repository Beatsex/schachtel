//! Lock-free visualisation tap: the audio thread writes a decimated snapshot of the output into
//! atomics (only while an editor is open), the editor reads it at ≤ 30 Hz. No allocation, no
//! locks on the audio thread; a closed editor costs one relaxed atomic load per block.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Points per snapshot (CLAUDE.md "UI / UX": ≤ 256).
pub const VIZ_POINTS: usize = 128;

/// Shared between the audio thread (writer) and the editor (reader).
pub struct VizTap {
    /// Set by the editor while it is open.
    pub enabled: AtomicBool,
    /// Bumped after each snapshot.
    pub seq: AtomicU32,
    points: [AtomicU32; VIZ_POINTS],
}

impl Default for VizTap {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            seq: AtomicU32::new(0),
            points: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

impl VizTap {
    /// Audio thread: store `VIZ_POINTS` samples evenly spread over `block` (if enabled).
    #[inline]
    pub fn write(&self, block: &[f32]) {
        if !self.enabled.load(Ordering::Relaxed) || block.is_empty() {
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
}

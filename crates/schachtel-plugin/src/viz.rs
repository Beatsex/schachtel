//! Lock-free visualisation tap: the audio thread writes a decimated snapshot of the output into
//! atomics (only while an editor is open), the editor reads it at ≤ 30 Hz. No allocation, no
//! locks on the audio thread; a closed editor costs one relaxed atomic load per block.

use std::sync::atomic::{AtomicU32, Ordering};

/// Points per snapshot (CLAUDE.md "UI / UX": ≤ 256).
pub const VIZ_POINTS: usize = 128;
/// Max grain cloud dots sent per oscillator slot per frame.
pub const CLOUD_POINTS: usize = 32;
/// Packed `u32` words holding 64 `u8` logarithmic spectrum bands per osc slot.
pub const SPEC_WORDS: usize = schachtel_core::SPECTRUM_BANDS / 4;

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
    /// Active granular grains per osc slot (0..3).
    grain_active: [AtomicU32; 3],
    /// Current grain pool cap per osc slot (32 / 96 / 128).
    grain_cap: [AtomicU32; 3],
    /// Number of valid packed points in `cloud[slot]`.
    cloud_len: [AtomicU32; 3],
    /// Packed `(pos, pan, amp)` grain cloud points per osc slot.
    cloud: [[AtomicU32; CLOUD_POINTS]; 3],
    /// Whether osc `slot` has active spectral voices (`0` or `1`, Release/Acquire fence for bands).
    spec_active: [AtomicU32; 3],
    /// Packed 64 logarithmic spectrum bands (4 `u8`s per `u32`) per osc slot.
    spec_bands: [[AtomicU32; SPEC_WORDS]; 3],
    /// Generation counter bumped whenever the editor edits `blobs.mod_routes`.
    routes_gen: AtomicU32,
}

impl Default for VizTap {
    fn default() -> Self {
        Self {
            open: AtomicU32::new(0),
            seq: AtomicU32::new(0),
            points: std::array::from_fn(|_| AtomicU32::new(0)),
            voices: AtomicU32::new(0),
            cpu: AtomicU32::new(0),
            grain_active: std::array::from_fn(|_| AtomicU32::new(0)),
            grain_cap: std::array::from_fn(|_| AtomicU32::new(96)),
            cloud_len: std::array::from_fn(|_| AtomicU32::new(0)),
            cloud: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
            spec_active: std::array::from_fn(|_| AtomicU32::new(0)),
            spec_bands: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU32::new(0))),
            routes_gen: AtomicU32::new(0),
        }
    }
}

impl VizTap {
    /// Editor: notify audio thread that `blobs.mod_routes` changed.
    #[allow(dead_code)]
    pub fn bump_routes(&self) {
        self.routes_gen.fetch_add(1, Ordering::Release);
    }

    /// Audio thread: current `mod_routes` generation counter.
    #[inline]
    pub fn routes_gen(&self) -> u32 {
        self.routes_gen.load(Ordering::Acquire)
    }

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

    /// Audio thread: store granular cloud snapshot for osc `slot` (call before `write`, only when
    /// `enabled()`). Zero allocations, relaxed stores published by `write`'s Release store.
    #[inline]
    pub fn write_grains(&self, slot: usize, active: usize, cap: usize, pts: &[u32]) {
        if slot >= 3 || !self.enabled() {
            return;
        }
        let n = pts.len().min(CLOUD_POINTS);
        for (dst, &src) in self.cloud[slot][..n].iter().zip(&pts[..n]) {
            dst.store(src, Ordering::Relaxed);
        }
        self.grain_active[slot].store(active as u32, Ordering::Relaxed);
        self.grain_cap[slot].store(cap as u32, Ordering::Relaxed);
        self.cloud_len[slot].store(n as u32, Ordering::Release);
    }

    /// Editor: read granular cloud snapshot for osc `slot`. Returns `(active, cap, count)` and
    /// writes `count` packed points into `out[..count]`.
    pub fn read_grains(&self, slot: usize, out: &mut [u32; CLOUD_POINTS]) -> (u32, u32, usize) {
        if slot >= 3 {
            return (0, 0, 0);
        }
        let n = (self.cloud_len[slot].load(Ordering::Acquire) as usize).min(CLOUD_POINTS);
        let active = self.grain_active[slot].load(Ordering::Relaxed);
        let cap = self.grain_cap[slot].load(Ordering::Relaxed);
        for (o, p) in out[..n].iter_mut().zip(&self.cloud[slot][..n]) {
            *o = p.load(Ordering::Relaxed);
        }
        (active, cap, n)
    }

    /// Audio thread: store 64 logarithmic spectrum bands for osc `slot` (only when `enabled()`).
    #[inline]
    pub fn write_spectrum(&self, slot: usize, active: bool, bands: &[u8; schachtel_core::SPECTRUM_BANDS]) {
        if slot >= 3 || !self.enabled() {
            return;
        }
        if active {
            let mut packed = [0u32; SPEC_WORDS];
            schachtel_core::pack_spectrum_bands(bands, &mut packed);
            for (dst, &w) in self.spec_bands[slot].iter().zip(&packed) {
                dst.store(w, Ordering::Relaxed);
            }
            self.spec_active[slot].store(1, Ordering::Release);
        } else {
            self.spec_active[slot].store(0, Ordering::Release);
        }
    }

    /// Editor: read 64 logarithmic spectrum bands for osc `slot`. Returns `true` if active.
    pub fn read_spectrum(&self, slot: usize, out: &mut [u8; schachtel_core::SPECTRUM_BANDS]) -> bool {
        if slot >= 3 || self.spec_active[slot].load(Ordering::Acquire) == 0 {
            out.fill(0);
            return false;
        }
        let mut packed = [0u32; SPEC_WORDS];
        for (dst, src) in packed.iter_mut().zip(&self.spec_bands[slot]) {
            *dst = src.load(Ordering::Relaxed);
        }
        schachtel_core::unpack_spectrum_bands(&packed, out);
        true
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grains_write_only_when_open_and_roundtrip() {
        let tap = VizTap::default();
        let p0 = schachtel_core::pack_grain_point(0.25, -0.5, 0.8);
        let p1 = schachtel_core::pack_grain_point(0.75, 0.5, 0.4);
        // Closed editor: writes are ignored.
        tap.write_grains(0, 5, 96, &[p0, p1]);
        let mut out = [0u32; CLOUD_POINTS];
        assert_eq!(tap.read_grains(0, &mut out), (0, 96, 0));

        tap.open();
        tap.write_grains(1, 12, 128, &[p0, p1]);
        let (active, cap, n) = tap.read_grains(1, &mut out);
        assert_eq!((active, cap, n), (12, 128, 2));
        assert_eq!(out[0], p0);
        assert_eq!(out[1], p1);
        tap.close();
        assert!(!tap.enabled());
    }

    #[test]
    fn spectrum_write_only_when_open_and_roundtrip() {
        let tap = VizTap::default();
        let mut bands = [0u8; schachtel_core::SPECTRUM_BANDS];
        for (i, b) in bands.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(3);
        }
        let mut out = [0u8; schachtel_core::SPECTRUM_BANDS];
        tap.write_spectrum(0, true, &bands);
        assert!(!tap.read_spectrum(0, &mut out));

        tap.open();
        tap.write_spectrum(2, true, &bands);
        assert!(tap.read_spectrum(2, &mut out));
        assert_eq!(out, bands);
        tap.write_spectrum(2, false, &bands);
        assert!(!tap.read_spectrum(2, &mut out));
        tap.close();
    }
}

//! Off-thread wavetable spectral warp cache: rebuilds warped mipmapped [`Wavetable`]s from
//! base harmonics via IFFT on a lightweight worker thread, caches them by 128 quantized steps,
//! and serves lock-free table pairs to the audio thread for click-free crossfading.
//!
//! Real-time rules:
//! - Zero allocations, locks, or `Arc<Wavetable>` drops on the audio thread.
//! - Evicted or stale `Arc<Wavetable>`s are pushed into a lock-free retire ring so the worker
//!   drops them off-thread.
//! - Zero FFT plans are allocated until a non-`Off` warp is actually requested.
//! - Offline mode (`set_offline(true)`) builds missing cache steps synchronously for deterministic
//!   `schachtel-render` and tests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};
use schachtel_dsp::wavetable::{SpectralWarpMode, WarpPlanner, Wavetable};

/// Number of quantized intervals across `amount in [-1.0, 1.0]`.
/// Step `0` = `-1.0`, step `64` = `0.0` (unwarped base table), step `128` = `+1.0`.
pub const WARP_STEPS: usize = 128;
/// Total cache slots (`0..=WARP_STEPS`).
const CACHE_SLOTS: usize = WARP_STEPS + 1;
/// Neutral step (`amount = 0.0`), always equal to the base table.
const NEUTRAL_STEP: usize = WARP_STEPS / 2;

const REQ_RING_CAP: usize = 256;
const RESP_RING_CAP: usize = 256;
const BASE_RING_CAP: usize = 16;
const RETIRE_RING_CAP: usize = 512;

#[derive(Clone, Copy, Debug)]
struct WarpReq {
    gen: u64,
    mode: SpectralWarpMode,
    step: u8,
}

struct WarpResp {
    gen: u64,
    step: u8,
    table: Arc<Wavetable>,
}

struct WarpBaseUpdate {
    gen: u64,
    table: Arc<Wavetable>,
}

/// Convert a quantized step (`0..=128`) back to `amount` in `[-1.0, 1.0]`.
#[inline]
pub fn step_to_amount(step: usize) -> f32 {
    (step as f32 / WARP_STEPS as f32) * 2.0 - 1.0
}

/// Convert `amount` in `[-1.0, 1.0]` to continuous cache coordinate `[0.0, 128.0]`.
#[inline]
pub fn amount_to_step_f(amount: f32) -> f32 {
    ((amount.clamp(-1.0, 1.0) + 1.0) * 0.5 * WARP_STEPS as f32).clamp(0.0, WARP_STEPS as f32)
}

/// Shared per-slot wavetable spectral warp cache + background IFFT worker.
pub struct WtWarpCache {
    base: Arc<Wavetable>,
    mode: SpectralWarpMode,
    gen: u64,
    cache: Box<[Option<Arc<Wavetable>>; CACHE_SLOTS]>,
    in_flight: [bool; CACHE_SLOTS],
    last_ready: usize,
    offline: bool,
    offline_inv: Option<WarpPlanner>,
    req_tx: Producer<WarpReq>,
    resp_rx: Consumer<WarpResp>,
    base_tx: Producer<WarpBaseUpdate>,
    retire_tx: Producer<Arc<Wavetable>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl WtWarpCache {
    /// Create a new cache for `base` and spawn its sleeping background worker thread.
    /// Zero FFT plans are allocated until a non-`Off` warp is requested.
    pub fn new(base: Arc<Wavetable>) -> Self {
        let (req_tx, req_rx) = RingBuffer::<WarpReq>::new(REQ_RING_CAP);
        let (resp_tx, resp_rx) = RingBuffer::<WarpResp>::new(RESP_RING_CAP);
        let (base_tx, base_rx) = RingBuffer::<WarpBaseUpdate>::new(BASE_RING_CAP);
        let (retire_tx, retire_rx) = RingBuffer::<Arc<Wavetable>>::new(RETIRE_RING_CAP);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_w = stop.clone();
        let worker_base = base.clone();

        let worker = thread::Builder::new()
            .name("schachtel-wtwarp".into())
            .spawn(move || worker_loop(worker_base, req_rx, resp_tx, base_rx, retire_rx, stop_w))
            .ok();

        let mut cache: Box<[Option<Arc<Wavetable>>; CACHE_SLOTS]> =
            vec![None; CACHE_SLOTS].into_boxed_slice().try_into().unwrap_or_else(|_| unreachable!());
        cache[NEUTRAL_STEP] = Some(base.clone());

        Self {
            base,
            mode: SpectralWarpMode::Off,
            gen: 1,
            cache,
            in_flight: [false; CACHE_SLOTS],
            last_ready: NEUTRAL_STEP,
            offline: false,
            offline_inv: None,
            req_tx,
            resp_rx,
            base_tx,
            retire_tx,
            stop,
            worker,
        }
    }

    /// Enable or disable synchronous offline mode (for `schachtel-render` and deterministic tests).
    pub fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    /// Current unwarped base wavetable.
    #[inline]
    pub fn base(&self) -> &Arc<Wavetable> {
        &self.base
    }

    /// Current warp mode.
    #[inline]
    pub fn mode(&self) -> SpectralWarpMode {
        self.mode
    }

    /// Replace the base wavetable; invalidates all cached warped tables and returns the old base
    /// table so the caller can drop it off the audio thread.
    pub fn swap_base(&mut self, table: Arc<Wavetable>) -> Arc<Wavetable> {
        let old = std::mem::replace(&mut self.base, table.clone());
        self.gen = self.gen.wrapping_add(1).max(1);
        self.clear_cache_to_retire();
        self.cache[NEUTRAL_STEP] = Some(table.clone());
        self.last_ready = NEUTRAL_STEP;
        let _ = self.base_tx.push(WarpBaseUpdate { gen: self.gen, table });
        old
    }

    /// Update the active warp mode (invalidates cache if changed, zero audio-thread alloc/drop).
    pub fn set_mode(&mut self, mode: SpectralWarpMode) {
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        self.gen = self.gen.wrapping_add(1).max(1);
        self.clear_cache_to_retire();
        self.cache[NEUTRAL_STEP] = Some(self.base.clone());
        self.last_ready = NEUTRAL_STEP;
    }

    /// Drain completed warped tables from the worker (lock-free, zero allocations/drops).
    pub fn poll(&mut self) {
        while let Ok(resp) = self.resp_rx.pop() {
            let idx = resp.step as usize;
            if resp.gen == self.gen && idx < CACHE_SLOTS {
                self.in_flight[idx] = false;
                if let Some(old) = self.cache[idx].replace(resp.table) {
                    let _ = self.retire_tx.push(old);
                }
                self.last_ready = idx;
            } else {
                let _ = self.retire_tx.push(resp.table);
            }
        }
    }

    /// Resolve the nearest cached table(s) for `amount` in `[-1.0, 1.0]`.
    /// Returns `(table_lo, Option<(table_hi, frac)>)`. Never allocates or blocks on the audio
    /// thread (falls back to the nearest already-cached table if the worker hasn't caught up yet).
    pub fn resolve(&mut self, amount: f32) -> (&Wavetable, Option<(&Wavetable, f32)>) {
        let (lo, hi) = self.resolve_indices(amount);
        (self.table_at(lo), hi.map(|(h, f)| (self.table_at(h), f)))
    }

    /// Resolve cache step indices for `amount` in `[-1.0, 1.0]`.
    /// Returns `(lo_idx, Option<(hi_idx, frac)>)`.
    pub fn resolve_indices(&mut self, amount: f32) -> (usize, Option<(usize, f32)>) {
        if self.mode == SpectralWarpMode::Off || amount.abs() < 1e-5 {
            return (NEUTRAL_STEP, None);
        }
        self.poll();

        let s = amount_to_step_f(amount);
        let lo = (s.floor() as usize).min(WARP_STEPS);
        let hi = (lo + 1).min(WARP_STEPS);
        let frac = (s - lo as f32).clamp(0.0, 1.0);
        let want_hi = hi != lo && frac > 1e-4;

        if self.offline {
            self.ensure_offline(lo);
            if want_hi {
                self.ensure_offline(hi);
            }
        } else {
            self.request_step(lo);
            if want_hi {
                self.request_step(hi);
            }
        }

        if want_hi && self.cache[hi].is_some() {
            if self.cache[lo].is_some() {
                return (lo, Some((hi, frac)));
            }
            return (hi, None);
        }
        (self.nearest_cached(lo), None)
    }

    /// Lookup cached table at `idx`, falling back to the unwarped base table if empty.
    #[inline]
    pub fn table_at(&self, idx: usize) -> &Wavetable {
        self.cache.get(idx).and_then(|t| t.as_deref()).unwrap_or(&self.base)
    }

    fn request_step(&mut self, idx: usize) {
        if idx >= CACHE_SLOTS || idx == NEUTRAL_STEP || self.cache[idx].is_some() || self.in_flight[idx] {
            return;
        }
        if self.req_tx.push(WarpReq { gen: self.gen, mode: self.mode, step: idx as u8 }).is_ok() {
            self.in_flight[idx] = true;
        }
    }

    fn ensure_offline(&mut self, idx: usize) {
        if idx >= CACHE_SLOTS || self.cache[idx].is_some() {
            return;
        }
        if idx == NEUTRAL_STEP {
            self.cache[idx] = Some(self.base.clone());
            return;
        }
        let inv = self.offline_inv.get_or_insert_with(WarpPlanner::new);
        let wt = Arc::new(inv.build(&self.base, self.mode, step_to_amount(idx)));
        self.cache[idx] = Some(wt);
        self.last_ready = idx;
    }

    fn nearest_cached(&self, target: usize) -> usize {
        if self.cache[target].is_some() {
            return target;
        }
        // Search outward by small radius first for smooth fallback during fast sweeps.
        for d in 1..=16 {
            if target >= d && self.cache[target - d].is_some() {
                return target - d;
            }
            if target + d < CACHE_SLOTS && self.cache[target + d].is_some() {
                return target + d;
            }
        }
        if self.cache[self.last_ready].is_some() {
            self.last_ready
        } else {
            NEUTRAL_STEP
        }
    }

    fn clear_cache_to_retire(&mut self) {
        for slot in self.cache.iter_mut() {
            if let Some(old) = slot.take() {
                // Only retire if there's space; if the worker is stopped in offline mode it's fine
                // to drop, and in live mode RETIRE_RING_CAP (512) > CACHE_SLOTS (129).
                let _ = self.retire_tx.push(old);
            }
        }
        self.in_flight.fill(false);
    }
}

impl Drop for WtWarpCache {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn worker_loop(
    mut base: Arc<Wavetable>,
    mut req_rx: Consumer<WarpReq>,
    mut resp_tx: Producer<WarpResp>,
    mut base_rx: Consumer<WarpBaseUpdate>,
    mut retire_rx: Consumer<Arc<Wavetable>>,
    stop: Arc<AtomicBool>,
) {
    let mut base_gen: u64 = 1;
    let mut inv: Option<WarpPlanner> = None;

    while !stop.load(Ordering::Relaxed) {
        let mut did_work = false;

        // 1. Drop retired Arc<Wavetable>s off the audio thread.
        while let Ok(old) = retire_rx.pop() {
            drop(old);
            did_work = true;
        }

        // 2. Apply any base-table swaps.
        while let Ok(upd) = base_rx.pop() {
            base = upd.table;
            base_gen = upd.gen;
            did_work = true;
        }

        // 3. Process pending warp build requests.
        while let Ok(req) = req_rx.pop() {
            did_work = true;
            // Drain any newer base updates before building.
            while let Ok(upd) = base_rx.pop() {
                base = upd.table;
                base_gen = upd.gen;
            }
            if req.gen < base_gen || req.mode == SpectralWarpMode::Off {
                continue;
            }
            let plan = inv.get_or_insert_with(WarpPlanner::new);
            let amt = step_to_amount(req.step as usize);
            let warped = Arc::new(plan.build(&base, req.mode, amt));
            let _ = resp_tx.push(WarpResp { gen: req.gen, step: req.step, table: warped });
            if stop.load(Ordering::Relaxed) {
                break;
            }
        }

        if !did_work {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

//! Deterministic, allocation-free random numbers for the audio thread.

/// xorshift32 generator. Never seeded with 0.
#[derive(Clone, Copy, Debug)]
pub struct XorShift32(u32);

impl XorShift32 {
    /// Create a generator; a zero seed is replaced by a fixed non-zero constant.
    pub const fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    /// Next raw 32-bit value.
    #[inline(always)]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform value in [-1, 1).
    #[inline(always)]
    pub fn next_bipolar(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
    }

    /// Uniform value in [0, 1).
    #[inline(always)]
    pub fn next_unipolar(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }
}

/// Mix a few integers into a well-distributed seed (splitmix-style finalizer).
pub const fn hash_seed(a: u32, b: u32) -> u32 {
    let mut x = (a as u64) << 32 | b as u64;
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    let r = x as u32 ^ (x >> 32) as u32;
    if r == 0 {
        1
    } else {
        r
    }
}

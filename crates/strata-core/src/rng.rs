//! Deterministic `Pcg32` PRNG and fast avalanche `DetHasher` for bit-identical replays.

/// Deterministic PCG32 (XSH-RR 64/32) pseudo-random number generator.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Pcg32 {
    state: u64,
    inc: u64,
}

impl Pcg32 {
    pub const DEFAULT_STREAM: u64 = 0xda3e_39cb_94b9_5bdb;

    pub fn new(seed: u64, stream: u64) -> Self {
        let mut rng = Self {
            state: 0,
            inc: (stream << 1) | 1,
        };
        let _ = rng.next_u32();
        rng.state = rng.state.wrapping_add(seed);
        let _ = rng.next_u32();
        rng
    }

    #[inline]
    pub fn from_seed(seed: u64) -> Self {
        Self::new(seed, Self::DEFAULT_STREAM)
    }

    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let oldstate = self.state;
        self.state = oldstate
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(self.inc);
        let xorshifted = (((oldstate >> 18) ^ oldstate) >> 27) as u32;
        let rot = (oldstate >> 59) as u32;
        xorshifted.rotate_right(rot)
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        (hi << 32) | lo
    }

    /// Uniform float in `[0.0, 1.0)`.
    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    /// Uniform float in `[lo, hi)`.
    #[inline]
    pub fn range_f32(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }

    /// Unbiased integer in `[0, bound)`.
    #[inline]
    pub fn range_u32(&mut self, bound: u32) -> u32 {
        if bound <= 1 {
            return 0;
        }
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let r = self.next_u32();
            if r >= threshold {
                return r % bound;
            }
        }
    }

    /// Stateless deterministic hit-sequence PRNG (`pcg32_step(match_seed, tick, entity_id, hit_seq)`).
    pub fn step_hash(match_seed: u64, tick: u32, entity_id: u32, hit_seq: u32) -> u32 {
        let mix = match_seed
            ^ ((tick as u64) << 32)
            ^ (entity_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut rng = Self::new(mix, (hit_seq as u64).wrapping_add(1));
        rng.next_u32()
    }
}

/// Zero-dependency 64-bit deterministic state hasher (SplitMix64 + FNV/XXH avalanche).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DetHasher {
    acc: u64,
}

impl Default for DetHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl DetHasher {
    pub const fn new() -> Self {
        Self {
            acc: 0xCBF2_9CE4_8422_2325,
        }
    }

    #[inline]
    pub fn write_u64(&mut self, v: u64) {
        let mut x = v.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
        self.acc = self.acc.rotate_left(13) ^ x;
        self.acc = self.acc.wrapping_mul(0x1000_0000_01B3);
    }

    #[inline]
    pub fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }

    #[inline]
    pub fn write_f32(&mut self, v: f32) {
        // Canonicalize -0.0 to +0.0 and NaN to a single quiet NaN bit pattern
        let bits = if v == 0.0 {
            0u32
        } else if v.is_nan() {
            0x7FC0_0000
        } else {
            v.to_bits()
        };
        self.write_u32(bits);
    }

    #[inline]
    pub fn finish(self) -> u64 {
        let mut z = self.acc;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcg32_determinism() {
        let mut a = Pcg32::from_seed(1472);
        let mut b = Pcg32::from_seed(1472);
        for _ in 0..64 {
            assert_eq!(a.next_u32(), b.next_u32());
        }
        assert_eq!(
            Pcg32::step_hash(42, 100, 808, 3),
            Pcg32::step_hash(42, 100, 808, 3)
        );
    }
}

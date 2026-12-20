//! Canonical `f32` bit conversion for deterministic hashing and digests.

#[inline]
pub fn canon_f32(x: f32) -> u32 {
    if x.is_nan() {
        0x7FC0_0000
    } else if x == 0.0 {
        0x0000_0000
    } else {
        x.to_bits()
    }
}

#[cfg(test)]
mod tests {
    use super::canon_f32;

    #[test]
    fn canonicalizes_nan_and_signed_zero() {
        assert_eq!(canon_f32(0.0), 0);
        assert_eq!(canon_f32(-0.0), 0);
        assert_eq!(canon_f32(f32::NAN), 0x7FC0_0000);
        assert_eq!(canon_f32(-f32::NAN), 0x7FC0_0000);
        assert_eq!(canon_f32(f32::from_bits(0x7FC0_1234)), 0x7FC0_0000);
        assert_eq!(canon_f32(f32::from_bits(0xFF80_0001)), 0x7FC0_0000);
        assert_eq!(canon_f32(f32::INFINITY), f32::INFINITY.to_bits());
        assert_eq!(canon_f32(f32::NEG_INFINITY), f32::NEG_INFINITY.to_bits());
        assert_eq!(canon_f32(1.0), 1.0_f32.to_bits());
        assert_eq!(canon_f32(-1.5), (-1.5_f32).to_bits());
        assert_eq!(canon_f32(f32::from_bits(1)), 1);
    }
}

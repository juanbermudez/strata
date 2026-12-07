//! Pure-Rust deterministic `f32` math routines for `#![no_std]` targets.
//!
//! Guarantees bit-identical evaluation across native ARM64/x86_64 and
//! `wasm32-unknown-unknown` without linking `libm` or `std`.

use core::f32::consts::{FRAC_PI_2, LN_2, LOG2_E, PI, SQRT_2, TAU};

#[inline]
pub fn abs_f32(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7FFF_FFFF)
}

#[inline]
pub fn min_f32(a: f32, b: f32) -> f32 {
    if a < b {
        a
    } else {
        b
    }
}

#[inline]
pub fn max_f32(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else {
        b
    }
}

#[inline]
pub fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
pub fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
pub fn floor_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return x;
    }
    let i = x as i64;
    let f = i as f32;
    if x < f {
        f - 1.0
    } else {
        f
    }
}

#[inline]
pub fn round_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return x;
    }
    if x >= 0.0 {
        floor_f32(x + 0.5)
    } else {
        -floor_f32(-x + 0.5)
    }
}

#[inline]
pub fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y
}

#[inline]
pub fn ln_f32(x: f32) -> f32 {
    if x <= 0.0 || !x.is_finite() {
        return -88.0;
    }
    let bits = x.to_bits();
    let mut exp = ((bits >> 23) & 0xFF) as i32 - 127;
    let mut m = f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000);
    if m > SQRT_2 {
        m *= 0.5;
        exp += 1;
    }
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let poly = 1.0
        + t2 * (1.0 / 3.0
            + t2 * (1.0 / 5.0 + t2 * (1.0 / 7.0 + t2 * (1.0 / 9.0 + t2 * (1.0 / 11.0)))));
    (exp as f32) * LN_2 + 2.0 * t * poly
}

#[inline]
pub fn exp_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return if x.is_sign_negative() { 0.0 } else { 1.0e30 };
    }
    let xc = clamp_f32(x, -87.0, 88.0);
    let kf = round_f32(xc * LOG2_E);
    let k = kf as i32;
    let r = xc - kf * LN_2;
    let poly = 1.0
        + r * (1.0
            + r * (0.5
                + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0 + r * (1.0 / 720.0))))));
    let pow2 = f32::from_bits(((k + 127) as u32) << 23);
    poly * pow2
}

#[inline]
pub fn pow_f32(base: f32, exp: f32) -> f32 {
    if exp == 0.0 {
        return 1.0;
    }
    if base <= 0.0 {
        return 0.0;
    }
    exp_f32(exp * ln_f32(base))
}

#[inline]
pub fn wrap_angle_f32(rad: f32) -> f32 {
    if !rad.is_finite() {
        return 0.0;
    }
    let mut a = rad - round_f32(rad / TAU) * TAU;
    if a <= -PI {
        a += TAU;
    } else if a > PI {
        a -= TAU;
    }
    a
}

#[inline]
pub fn sin_f32(x: f32) -> f32 {
    let mut r = x - round_f32(x / TAU) * TAU;
    if r > FRAC_PI_2 {
        r = PI - r;
    } else if r < -FRAC_PI_2 {
        r = -PI - r;
    }
    let r2 = r * r;
    r * (1.0 - r2 * (1.0 / 6.0 - r2 * (1.0 / 120.0 - r2 * (1.0 / 5040.0 - r2 * (1.0 / 362_880.0)))))
}

#[inline]
pub fn cos_f32(x: f32) -> f32 {
    sin_f32(x + FRAC_PI_2)
}

#[inline]
pub fn atan2_f32(y: f32, x: f32) -> f32 {
    if x == 0.0 && y == 0.0 {
        return 0.0;
    }
    let ax = abs_f32(x);
    let ay = abs_f32(y);
    let swap = ay > ax;
    let t = if swap { ax / ay } else { ay / ax };
    let t2 = t * t;
    // Minimax polynomial for atan(t) on [0, 1]
    let mut a = t
        * (0.999_866
            + t2 * (-0.330_299_5 + t2 * (0.180_141 + t2 * (-0.085_133_0 + t2 * 0.020_835_1))));
    if swap {
        a = FRAC_PI_2 - a;
    }
    if x < 0.0 {
        a = PI - a;
    }
    if y < 0.0 {
        -a
    } else {
        a
    }
}

/// Deterministic minimax polynomial `asin(x)` on `[-1, 1]` (max error `< 2e-5 rad`).
#[inline]
pub fn asin_f32(x: f32) -> f32 {
    let xc = clamp_f32(x, -1.0, 1.0);
    let ax = abs_f32(xc);
    // Abramowitz & Stegun 4.4.45 minimax: pi/2 - sqrt(1 - ax) * P(ax)
    let p = 1.570_728_8 + ax * (-0.212_114_4 + ax * (0.074_261_0 + ax * (-0.018_729_3)));
    let res = FRAC_PI_2 - sqrt_f32(max_f32(0.0, 1.0 - ax)) * p;
    if xc < 0.0 {
        -res
    } else {
        res
    }
}

/// Deterministic `acos(x)` on `[-1, 1]` (`FRAC_PI_2 - asin_f32(x)`).
#[inline]
pub fn acos_f32(x: f32) -> f32 {
    FRAC_PI_2 - asin_f32(x)
}

/// Hermite smoothstep `3t^2 - 2t^3` clamped to `[0, 1]`.
#[inline]
pub fn smoothstep_f32(t: f32) -> f32 {
    let u = clamp_f32(t, 0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// Quintic Hermite `t^3 * (10 - 15t + 6t^2)` (`C^2`, zero velocity & accel at endpoints).
#[inline]
pub fn smootherstep_f32(t: f32) -> f32 {
    let u = clamp_f32(t, 0.0, 1.0);
    u * u * u * (10.0 + u * (-15.0 + 6.0 * u))
}

/// Shortest-arc angular interpolation in radians.
#[inline]
pub fn lerp_angle_f32(a: f32, b: f32, t: f32) -> f32 {
    wrap_angle_f32(a + wrap_angle_f32(b - a) * clamp_f32(t, 0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_math_accuracy() {
        assert!(abs_f32(sqrt_f32(4.0) - 2.0) < 1e-6);
        assert!(abs_f32(sqrt_f32(2.0) - SQRT_2) < 1e-5);
        // WD-02 KPH formula power check: (0.80 / 1.08)^1.45 ~= 0.647236
        let p = pow_f32(0.80 / 1.08, 1.45);
        assert!(abs_f32(p - 0.647_236) < 1e-4, "pow got {}", p);
        assert!(abs_f32(sin_f32(FRAC_PI_2) - 1.0) < 1e-5);
        assert!(abs_f32(cos_f32(PI) + 1.0) < 1e-5);
        assert!(abs_f32(atan2_f32(1.0, 1.0) - (PI * 0.25)) < 1e-3);
        assert!(abs_f32(wrap_angle_f32(3.0 * PI) - PI) < 1e-4);
        assert!(abs_f32(wrap_angle_f32(-PI) - PI) < 1e-4);
        assert!(abs_f32(wrap_angle_f32(2.0 * PI)) < 1e-4);
        assert!(abs_f32(asin_f32(0.5) - (PI / 6.0)) < 1e-4);
        assert!(abs_f32(acos_f32(0.5) - (PI / 3.0)) < 1e-4);
        assert!(abs_f32(acos_f32(-1.0) - PI) < 1e-4);
        assert!(abs_f32(smootherstep_f32(0.5) - 0.5) < 1e-6);
    }
}

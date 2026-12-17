//! Float operations for the core drawing modules.
//!
//! The `std` feature forwards to the inherent `f32` and `f64`
//! methods. Without it the crate builds for `core` only, where
//! those methods do not exist, and the `no_std` implementations
//! below take over. Rounding and `sqrt` are exact: their results
//! match the inherent methods on every input. `sin_cos`, `acos`,
//! and `hypot` are polynomial approximations used only in `no_std`
//! builds. They stay within a few ulp of the inherent methods for
//! the moderate arguments drawing code passes, which can move a
//! rotated vertex by less than one f32 ulp after the final cast.

/// Operations the core modules call on `f32` and `f64` values.
#[allow(dead_code)]
pub(crate) trait Float: Copy {
    fn floor(self) -> Self;
    fn ceil(self) -> Self;
    fn round(self) -> Self;
    fn sqrt(self) -> Self;
    fn sin_cos(self) -> (Self, Self);
    fn acos(self) -> Self;
    fn hypot(self, other: Self) -> Self;
}

impl Float for f32 {
    fn floor(self) -> Self {
        floor32(self)
    }
    fn ceil(self) -> Self {
        ceil32(self)
    }
    fn round(self) -> Self {
        round32(self)
    }
    fn sqrt(self) -> Self {
        sqrt32(self)
    }
    fn sin_cos(self) -> (Self, Self) {
        let (sin, cos) = sin_cos64_dispatch(f64::from(self));
        (sin as f32, cos as f32)
    }
    fn acos(self) -> Self {
        acos64_dispatch(f64::from(self)) as f32
    }
    fn hypot(self, other: Self) -> Self {
        hypot64_dispatch(f64::from(self), f64::from(other)) as f32
    }
}

impl Float for f64 {
    fn floor(self) -> Self {
        floor64(self)
    }
    fn ceil(self) -> Self {
        ceil64(self)
    }
    fn round(self) -> Self {
        round64(self)
    }
    fn sqrt(self) -> Self {
        sqrt64(self)
    }
    fn sin_cos(self) -> (Self, Self) {
        sin_cos64_dispatch(self)
    }
    fn acos(self) -> Self {
        acos64_dispatch(self)
    }
    fn hypot(self, other: Self) -> Self {
        hypot64_dispatch(self, other)
    }
}

#[cfg(feature = "std")]
#[inline]
fn floor32(x: f32) -> f32 {
    x.floor()
}
#[cfg(not(feature = "std"))]
#[inline]
fn floor32(x: f32) -> f32 {
    floor32_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn ceil32(x: f32) -> f32 {
    x.ceil()
}
#[cfg(not(feature = "std"))]
#[inline]
fn ceil32(x: f32) -> f32 {
    ceil32_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn round32(x: f32) -> f32 {
    x.round()
}
#[cfg(not(feature = "std"))]
#[inline]
fn round32(x: f32) -> f32 {
    round32_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn sqrt32(x: f32) -> f32 {
    x.sqrt()
}
#[cfg(not(feature = "std"))]
#[inline]
fn sqrt32(x: f32) -> f32 {
    sqrt32_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn floor64(x: f64) -> f64 {
    x.floor()
}
#[cfg(not(feature = "std"))]
#[inline]
fn floor64(x: f64) -> f64 {
    floor64_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn ceil64(x: f64) -> f64 {
    x.ceil()
}
#[cfg(not(feature = "std"))]
#[inline]
fn ceil64(x: f64) -> f64 {
    ceil64_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn round64(x: f64) -> f64 {
    x.round()
}
#[cfg(not(feature = "std"))]
#[inline]
fn round64(x: f64) -> f64 {
    round64_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn sqrt64(x: f64) -> f64 {
    x.sqrt()
}
#[cfg(not(feature = "std"))]
#[inline]
fn sqrt64(x: f64) -> f64 {
    sqrt64_soft(x)
}

#[cfg(feature = "std")]
#[inline]
fn sin_cos64_dispatch(x: f64) -> (f64, f64) {
    x.sin_cos()
}
#[cfg(not(feature = "std"))]
#[inline]
fn sin_cos64_dispatch(x: f64) -> (f64, f64) {
    sin_cos64_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn acos64_dispatch(x: f64) -> f64 {
    x.acos()
}
#[cfg(not(feature = "std"))]
#[inline]
fn acos64_dispatch(x: f64) -> f64 {
    acos64_soft(x)
}
#[cfg(feature = "std")]
#[inline]
fn hypot64_dispatch(x: f64, y: f64) -> f64 {
    x.hypot(y)
}
#[cfg(not(feature = "std"))]
#[inline]
fn hypot64_dispatch(x: f64, y: f64) -> f64 {
    hypot64_soft(x, y)
}

#[cfg(any(not(feature = "std"), test))]
fn floor32_soft(x: f32) -> f32 {
    // At 2^23 every finite f32 is already an integer, and below it
    // the truncating cast and its back-conversion are both exact.
    if !x.is_finite() || x == 0. || x.abs() >= 8_388_608. {
        return x;
    }
    let truncated = x as i32 as f32;
    if x < 0. && truncated != x {
        truncated - 1.
    } else {
        truncated
    }
}

#[cfg(any(not(feature = "std"), test))]
fn ceil32_soft(x: f32) -> f32 {
    if !x.is_finite() || x == 0. || x.abs() >= 8_388_608. {
        return x;
    }
    let truncated = x as i32 as f32;
    if x > 0. && truncated != x {
        truncated + 1.
    } else if truncated == 0. && x.is_sign_negative() {
        -0.
    } else {
        truncated
    }
}

#[cfg(any(not(feature = "std"), test))]
fn round32_soft(x: f32) -> f32 {
    if !x.is_finite() || x == 0. || x.abs() >= 8_388_608. {
        return x;
    }
    let truncated = x as i32 as f32;
    let fraction = x - truncated;
    if fraction.abs() >= 0.5 {
        truncated + fraction.signum()
    } else if truncated == 0. && x.is_sign_negative() {
        -0.
    } else {
        truncated
    }
}

#[cfg(any(not(feature = "std"), test))]
fn floor64_soft(x: f64) -> f64 {
    if !x.is_finite() || x == 0. || x.abs() >= 4_503_599_627_370_496. {
        return x;
    }
    let truncated = x as i64 as f64;
    if x < 0. && truncated != x {
        truncated - 1.
    } else {
        truncated
    }
}

#[cfg(any(not(feature = "std"), test))]
fn ceil64_soft(x: f64) -> f64 {
    if !x.is_finite() || x == 0. || x.abs() >= 4_503_599_627_370_496. {
        return x;
    }
    let truncated = x as i64 as f64;
    if x > 0. && truncated != x {
        truncated + 1.
    } else if truncated == 0. && x.is_sign_negative() {
        -0.
    } else {
        truncated
    }
}

#[cfg(any(not(feature = "std"), test))]
fn round64_soft(x: f64) -> f64 {
    if !x.is_finite() || x == 0. || x.abs() >= 4_503_599_627_370_496. {
        return x;
    }
    let truncated = x as i64 as f64;
    let fraction = x - truncated;
    if fraction.abs() >= 0.5 {
        truncated + fraction.signum()
    } else if truncated == 0. && x.is_sign_negative() {
        -0.
    } else {
        truncated
    }
}

/// Integer square root of a `u128`, floor of the exact root.
#[cfg(any(not(feature = "std"), test))]
fn isqrt_u128(n: u128) -> u128 {
    if n == 0 {
        return 0;
    }
    let bitlen = 128 - n.leading_zeros();
    let mut y = 1u128 << bitlen.div_ceil(2);
    loop {
        let next = (y + n / y) / 2;
        if next >= y {
            break;
        }
        y = next;
    }
    while match y.checked_mul(y) {
        Some(square) => square > n,
        None => true,
    } {
        y -= 1;
    }
    while match y.checked_add(1).and_then(|z| z.checked_mul(z)) {
        Some(square) => square <= n,
        None => false,
    } {
        y += 1;
    }
    y
}

/// Correctly rounded square root of `m * 2^e`, where `m` has `p`
/// significant bits. Returns a `p`-bit mantissa and the unbiased
/// exponent of the result.
#[cfg(any(not(feature = "std"), test))]
fn sqrt_mantissa(m_in: u128, e_in: i32, p: i32) -> (u128, i32) {
    let (mut m, mut e) = (m_in, e_in);
    if e & 1 != 0 {
        m <<= 1;
        e -= 1;
    }
    let bitlen = (128 - m.leading_zeros()) as i32;
    let mut shift = 120 - bitlen;
    if shift & 1 != 0 {
        shift -= 1;
    }
    let n = m << shift;
    let root = isqrt_u128(n);
    let root_bits = (128 - root.leading_zeros()) as i32;
    let drop = root_bits - p;
    debug_assert!(drop >= 1);
    let kept = root >> drop;
    let low = root & ((1u128 << drop) - 1);
    let half = 1u128 << (drop - 1);
    let remainder = n - root * root;
    let up = low > half || (low == half && (remainder > 0 || kept & 1 == 1));
    let mut mantissa = kept + u128::from(up);
    let mut unbiased = e / 2 - shift / 2 + drop + (p - 1);
    if mantissa == (1u128 << p) {
        mantissa >>= 1;
        unbiased += 1;
    }
    (mantissa, unbiased)
}

#[cfg(any(not(feature = "std"), test))]
fn sqrt32_soft(x: f32) -> f32 {
    let bits = x.to_bits();
    let exponent = ((bits >> 23) & 0xff) as i32;
    let fraction = bits & 0x7f_ffff;
    if exponent == 0xff || x == 0. {
        return x;
    }
    if bits >> 31 != 0 {
        return f32::NAN;
    }
    let (mantissa, exp) = if exponent == 0 {
        let shift = 24 - (32 - fraction.leading_zeros()) as i32;
        sqrt_mantissa(u128::from(fraction) << shift, -149 - shift, 24)
    } else {
        sqrt_mantissa(u128::from(fraction | 0x80_0000), exponent - 127 - 23, 24)
    };
    let biased = (exp + 127) as u32;
    f32::from_bits((biased << 23) | (mantissa as u32 - 0x80_0000))
}

#[cfg(any(not(feature = "std"), test))]
fn sqrt64_soft(x: f64) -> f64 {
    let bits = x.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1u64 << 52) - 1);
    if exponent == 0x7ff || x == 0. {
        return x;
    }
    if bits >> 63 != 0 {
        return f64::NAN;
    }
    let (mantissa, exp) = if exponent == 0 {
        let shift = 53 - (64 - fraction.leading_zeros()) as i32;
        sqrt_mantissa(u128::from(fraction) << shift, -1074 - shift, 53)
    } else {
        sqrt_mantissa(
            u128::from(fraction | (1u64 << 52)),
            exponent - 1023 - 52,
            53,
        )
    };
    let biased = (exp + 1023) as u64;
    f64::from_bits((biased << 52) | (mantissa as u64 - (1u64 << 52)))
}

// pi/2 in three parts of 32 mantissa bits each, so the product
// with a reduction count stays exact for counts below 2^21.
#[cfg(any(not(feature = "std"), test))]
const PIO2_HI: f64 = f64::from_bits(0x3ff9_21fb_5440_0000);
#[cfg(any(not(feature = "std"), test))]
const PIO2_MID: f64 = f64::from_bits(0x3dd0_b461_1a60_0000);
#[cfg(any(not(feature = "std"), test))]
const PIO2_LO: f64 = f64::from_bits(0x3ba3_198a_2e00_0000);
#[cfg(any(not(feature = "std"), test))]
const TWO_OVER_PI: f64 = f64::from_bits(0x3fe4_5f30_6dc9_c883);

#[cfg(any(not(feature = "std"), test))]
fn sin_cos64_soft(x: f64) -> (f64, f64) {
    if !x.is_finite() {
        return (f64::NAN, f64::NAN);
    }
    let count = round64_soft(x * TWO_OVER_PI);
    let r = ((x - count * PIO2_HI) - count * PIO2_MID) - count * PIO2_LO;
    let r2 = r * r;
    let mut sin_poly = -8.22063524662433e-18;
    sin_poly = 2.8114572543455206e-15 + r2 * sin_poly;
    sin_poly = -7.647163731819816e-13 + r2 * sin_poly;
    sin_poly = 1.6059043836821613e-10 + r2 * sin_poly;
    sin_poly = -2.505210838544172e-08 + r2 * sin_poly;
    sin_poly = 2.7557319223985893e-06 + r2 * sin_poly;
    sin_poly = -0.0001984126984126984 + r2 * sin_poly;
    sin_poly = 0.008333333333333333 + r2 * sin_poly;
    sin_poly = -0.16666666666666666 + r2 * sin_poly;
    let sin_r = r * (1.0 + r2 * sin_poly);
    let mut cos_poly = 4.110317623312165e-19;
    cos_poly = -1.5619206968586225e-16 + r2 * cos_poly;
    cos_poly = 4.779477332387385e-14 + r2 * cos_poly;
    cos_poly = -1.1470745597729725e-11 + r2 * cos_poly;
    cos_poly = 2.08767569878681e-09 + r2 * cos_poly;
    cos_poly = -2.755731922398589e-07 + r2 * cos_poly;
    cos_poly = 2.48015873015873e-05 + r2 * cos_poly;
    cos_poly = -0.001388888888888889 + r2 * cos_poly;
    cos_poly = 0.041666666666666664 + r2 * cos_poly;
    cos_poly = -0.5 + r2 * cos_poly;
    let cos_r = 1.0 + r2 * cos_poly;
    let quadrant = count % 4.;
    let quadrant = if quadrant < 0. {
        quadrant + 4.
    } else {
        quadrant
    };
    match quadrant {
        0. => (sin_r, cos_r),
        1. => (cos_r, -sin_r),
        2. => (-sin_r, -cos_r),
        _ => (-cos_r, sin_r),
    }
}

#[cfg(any(not(feature = "std"), test))]
fn atan_unit(small: f64) -> f64 {
    // atan(small) for small in [0, 1]. Halving twice brings the
    // argument under tan(pi/16), where the Taylor series to the
    // 21st power term is exact to f64 rounding.
    let a = small / (1. + sqrt64_soft(1. + small * small));
    let a = a / (1. + sqrt64_soft(1. + a * a));
    let a2 = a * a;
    4. * a
        * (1.0
            + a2 * (-0.3333333333333333
                + a2 * (0.2
                    + a2 * (-0.14285714285714285
                        + a2 * (0.1111111111111111
                            + a2 * (-0.09090909090909091
                                + a2 * (0.07692307692307693
                                    + a2 * (-0.06666666666666667
                                        + a2 * (0.058823529411764705
                                            + a2 * (-0.05263157894736842
                                                + a2 * 0.047619047619047616))))))))))
}

#[cfg(any(not(feature = "std"), test))]
fn atan2_64_soft(y: f64, x: f64) -> f64 {
    use core::f64::consts::{FRAC_PI_2, PI};
    if x == 0. {
        return if y > 0. {
            FRAC_PI_2
        } else if y < 0. {
            -FRAC_PI_2
        } else if y.is_sign_negative() {
            -PI
        } else {
            PI
        };
    }
    if y == 0. {
        return if x > 0. {
            y
        } else if y.is_sign_negative() {
            -PI
        } else {
            PI
        };
    }
    let (ax, ay) = (x.abs(), y.abs());
    let base = if ay <= ax {
        atan_unit(ay / ax)
    } else {
        FRAC_PI_2 - atan_unit(ax / ay)
    };
    if x > 0. {
        if y > 0. { base } else { -base }
    } else if y > 0. {
        PI - base
    } else {
        base - PI
    }
}

#[cfg(any(not(feature = "std"), test))]
fn acos64_soft(x: f64) -> f64 {
    use core::f64::consts::PI;
    if x.is_nan() || x < -1. || x > 1. {
        return f64::NAN;
    }
    if x == 1. {
        return 0.;
    }
    if x == -1. {
        return PI;
    }
    atan2_64_soft(sqrt64_soft((1. - x) * (1. + x)), x)
}

#[cfg(any(not(feature = "std"), test))]
fn hypot64_soft(x: f64, y: f64) -> f64 {
    if x.is_infinite() || y.is_infinite() {
        return f64::INFINITY;
    }
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    sqrt64_soft(x * x + y * y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TestRng;

    fn bits32(x: f32) -> u32 {
        x.to_bits()
    }

    fn bits64(x: f64) -> u64 {
        x.to_bits()
    }

    #[test]
    fn rounding_matches_inherent_on_random_bit_patterns() {
        let mut rng = TestRng::new(0x000f_10a7);
        // Values are drawn through the soft implementations so the
        // comparison runs in no_std builds too, where the trait
        // forwards to them. The inherent calls are the oracle.
        for _ in 0..20_000 {
            let x32 = f32::from_bits(rng.next() as u32);
            // The soft path returns a NaN input unchanged. The
            // inherent method may canonicalize its payload, and
            // payloads differ across platforms, so NaN compares
            // as NaN here. Every non-NaN result must match bits.
            for (got, want) in [
                (floor32_soft(x32), x32.floor()),
                (ceil32_soft(x32), x32.ceil()),
                (round32_soft(x32), x32.round()),
            ] {
                assert!(
                    bits32(got) == bits32(want) || (got.is_nan() && want.is_nan()),
                    "f32 {x32:?}: got {got:?} want {want:?}"
                );
            }
            let x64 = f64::from_bits(rng.next());
            for (got, want) in [
                (floor64_soft(x64), x64.floor()),
                (ceil64_soft(x64), x64.ceil()),
                (round64_soft(x64), x64.round()),
            ] {
                assert!(
                    bits64(got) == bits64(want) || (got.is_nan() && want.is_nan()),
                    "f64 {x64:?}: got {got:?} want {want:?}"
                );
            }
        }
        for x in [-0.5f32, 0.5, -1.5, 2.5, -0., 0., 8_388_607.5, -8_388_607.5] {
            assert_eq!(bits32(round32_soft(x)), bits32(x.round()), "{x:?}");
            assert_eq!(bits32(floor32_soft(x)), bits32(x.floor()), "{x:?}");
            assert_eq!(bits32(ceil32_soft(x)), bits32(x.ceil()), "{x:?}");
        }
        for x in [-0.5f64, 0.5, -1.5, 2.5, -0., 0., 4_503_599_627_370_495.5] {
            assert_eq!(bits64(round64_soft(x)), bits64(x.round()), "{x:?}");
            assert_eq!(bits64(floor64_soft(x)), bits64(x.floor()), "{x:?}");
            assert_eq!(bits64(ceil64_soft(x)), bits64(x.ceil()), "{x:?}");
        }
    }

    #[test]
    fn sqrt_matches_inherent_on_random_and_edge_values() {
        let mut rng = TestRng::new(0x0005_9a71);
        for _ in 0..20_000 {
            let x32 = f32::from_bits(rng.next() as u32);
            if !x32.is_nan() {
                let (got, want) = (sqrt32_soft(x32), x32.sqrt());
                assert!(
                    got == want || (got.is_nan() && want.is_nan()),
                    "f32 {x32:?}: got {got:?} want {want:?}"
                );
                if !want.is_nan() && want != 0. {
                    assert_eq!(bits32(got), bits32(want), "f32 {x32:?}");
                }
            }
            let x64 = f64::from_bits(rng.next());
            if !x64.is_nan() {
                let (got, want) = (sqrt64_soft(x64), x64.sqrt());
                assert!(
                    got == want || (got.is_nan() && want.is_nan()),
                    "f64 {x64:?}: got {got:?} want {want:?}"
                );
                if !want.is_nan() && want != 0. {
                    assert_eq!(bits64(got), bits64(want), "f64 {x64:?}");
                }
            }
        }
        for x in [
            0f32,
            -0.,
            1.,
            2.,
            4.,
            f32::MIN_POSITIVE,
            f32::from_bits(1),
            f32::MAX,
            f32::INFINITY,
        ] {
            let (got, want) = (sqrt32_soft(x), x.sqrt());
            assert!(
                bits32(got) == bits32(want) || (got.is_nan() && want.is_nan()),
                "f32 {x:?}: got {got:?} want {want:?}"
            );
        }
        for x in [
            0f64,
            -0.,
            1.,
            2.,
            4.,
            f64::MIN_POSITIVE,
            f64::from_bits(1),
            f64::MAX,
            f64::INFINITY,
        ] {
            let (got, want) = (sqrt64_soft(x), x.sqrt());
            assert!(
                bits64(got) == bits64(want) || (got.is_nan() && want.is_nan()),
                "f64 {x:?}: got {got:?} want {want:?}"
            );
        }
        assert!(sqrt32_soft(-1.).is_nan());
        assert!(sqrt64_soft(-1.).is_nan());
    }

    fn ulp32(a: f32, b: f32) -> u32 {
        let (a, b) = (a.to_bits(), b.to_bits());
        let a = if a >> 31 != 0 { !a } else { a | 0x8000_0000 };
        let b = if b >> 31 != 0 { !b } else { b | 0x8000_0000 };
        a.abs_diff(b)
    }

    fn ulp64(a: f64, b: f64) -> u64 {
        let (a, b) = (a.to_bits(), b.to_bits());
        let a = if a >> 63 != 0 {
            !a
        } else {
            a | 0x8000_0000_0000_0000
        };
        let b = if b >> 63 != 0 {
            !b
        } else {
            b | 0x8000_0000_0000_0000
        };
        a.abs_diff(b)
    }

    #[test]
    fn trig_stays_within_a_few_ulp_of_inherent() {
        let mut rng = TestRng::new(0x0007_7161);
        let mut worst32 = 0u32;
        let mut worst64 = 0u64;
        let mut worst_acos = 0u64;
        for _ in 0..20_000 {
            let x32 = (rng.next() % 200_000) as f32 / 1000. - 100.;
            let (s, c) = x32.sin_cos();
            let (gs, gc) = {
                let (s, c) = sin_cos64_soft(f64::from(x32));
                (s as f32, c as f32)
            };
            worst32 = worst32.max(ulp32(gs, s)).max(ulp32(gc, c));
            let x64 = (rng.next() % 200_000) as f64 / 1000. - 100.;
            let (s, c) = x64.sin_cos();
            let (gs, gc) = sin_cos64_soft(x64);
            worst64 = worst64.max(ulp64(gs, s)).max(ulp64(gc, c));
            let arg = (rng.next() % 20_000) as f64 / 10_000. - 1.;
            worst_acos = worst_acos.max(ulp64(acos64_soft(arg), arg.acos()));
            let (hx, hy) = (rng.finite() * 1e10, rng.finite() * 1e10);
            let got = hypot64_soft(f64::from(hx), f64::from(hy));
            worst64 = worst64.max(ulp64(got, f64::from(hx).hypot(f64::from(hy))));
        }
        // Angles in [-4, 4] are what vector shapes pass. Check them
        // against the looser document bound too.
        for step in -4000..=4000i32 {
            let x = f64::from(step) / 1000.;
            let (s, c) = x.sin_cos();
            let (gs, gc) = sin_cos64_soft(x);
            assert!(ulp64(gs, s) <= 4 && ulp64(gc, c) <= 4, "x={x}");
            assert!((gs * gs + gc * gc - 1.).abs() < 1e-14, "x={x}");
        }
        assert!(worst32 <= 4, "f32 sin_cos worst ulp {worst32}");
        assert!(worst64 <= 16, "f64 sin_cos/hypot worst ulp {worst64}");
        assert!(worst_acos <= 16, "acos worst ulp {worst_acos}");
        let (s, c) = sin_cos64_soft(f64::INFINITY);
        assert!(s.is_nan() && c.is_nan());
        assert!(acos64_soft(2.).is_nan() && acos64_soft(-2.).is_nan());
        assert_eq!(bits64(acos64_soft(1.)), bits64(0.));
        assert_eq!(
            bits64(hypot64_soft(f64::INFINITY, f64::NAN)),
            bits64(f64::INFINITY)
        );
        assert!(hypot64_soft(f64::NAN, 1.).is_nan());
    }
}

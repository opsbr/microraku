//! `f64` math for `no_std` (core has no `floor`, `sqrt`, `pow`, ...).
//!
//! `floor`/`ceil`/`trunc`/`round` and `sqrt` are exact (`sqrt` is correctly
//! rounded: an integer square root on the scaled significand). `exp`,
//! `ln`, `log10`, `pow`, the trigonometric functions and their inverses are
//! musl's (vendored in [`crate::musl`]): below 1 ulp, so Nums printed
//! shortest-round-trip match Rakudo (which uses the platform libm).
// The range-reduction constants are deliberately split and exact.
#![allow(clippy::excessive_precision, clippy::approx_constant)]

/// Largest-magnitude integer below which every f64 is integral.
const INTEGRAL: f64 = 4_503_599_627_370_496.0; // 2^52

/// Rounds toward zero.
pub fn trunc(x: f64) -> f64 {
    if !x.is_finite() || x.abs() >= INTEGRAL {
        return x;
    }
    let t = x as i64 as f64;
    if t == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        t
    }
}

/// Rounds toward −∞.
pub fn floor(x: f64) -> f64 {
    let t = trunc(x);
    if t > x {
        t - 1.0
    } else {
        t
    }
}

/// Rounds toward +∞.
pub fn ceil(x: f64) -> f64 {
    let t = trunc(x);
    if t < x {
        t + 1.0
    } else {
        t
    }
}

/// Rounds half away from zero... except Raku's `round` rounds half up
/// (toward +∞): `floor(x + 0.5)`, computed without the classic 0.49999…
/// error.
pub fn round_half_up(x: f64) -> f64 {
    if !x.is_finite() || x.abs() >= INTEGRAL {
        return x;
    }
    let f = floor(x);
    if x - f >= 0.5 {
        f + 1.0
    } else {
        f
    }
}

/// Correctly rounded square root.
pub fn sqrt(x: f64) -> f64 {
    if x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 || x.is_infinite() {
        return x;
    }
    // x = m * 2^exp with m an integer below 2^53.
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (mut m, mut exp) = if e == 0 {
        (frac, -1074)
    } else {
        (frac | 1 << 52, e - 1075)
    };
    // Normalise subnormals so m has 53 bits.
    while m < (1 << 52) {
        m <<= 1;
        exp -= 1;
    }
    if exp & 1 != 0 {
        m <<= 1;
        exp -= 1;
    }
    // n = m * 2^60 lies in [2^112, 2^114), so r = isqrt(n) has 57 bits:
    // 53 for the result, a guard bit and three more below it.
    let n: u128 = (m as u128) << 60;
    let r = isqrt(n);
    let sticky = (r & 0x7) != 0 || r * r != n;
    let guard = (r >> 3) & 1 == 1;
    let mut mant = (r >> 4) as u64;
    if guard && (sticky || mant & 1 == 1) {
        mant += 1;
    }
    ldexp(mant as f64, (exp - 60) / 2 + 4)
}

fn isqrt(n: u128) -> u128 {
    if n == 0 {
        return 0;
    }
    // Newton's method from an over-estimate.
    let bits = 128 - n.leading_zeros();
    let mut x: u128 = 1 << bits.div_ceil(2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// `x * 2^e`, exact unless it overflows or underflows.
pub fn ldexp(mut x: f64, mut e: i32) -> f64 {
    while e > 1000 {
        x *= f64::from_bits(0x7E70_0000_0000_0000); // 2^1000
        e -= 1000;
    }
    while e < -1000 {
        x *= f64::from_bits(0x0170_0000_0000_0000); // 2^-1000
        e += 1000;
    }
    x * f64::from_bits(((e + 1023) as u64) << 52)
}

/// e^x (< 0.52 ulp).
pub fn exp(x: f64) -> f64 {
    crate::musl::exp(x)
}

/// Natural logarithm (< 0.52 ulp).
pub fn ln(x: f64) -> f64 {
    crate::musl::log(x)
}

/// x^y (an extra-precision log and exp, < 0.52 ulp; exact results such as
/// `2 ** 10` are exact).
pub fn pow(x: f64, y: f64) -> f64 {
    crate::musl::pow(x, y)
}

/// Base-10 logarithm, computed as Rakudo does: `ln(x) / ln(10)` (so
/// `1000.log10` is 2.9999999999999996 there and here).
pub fn log10(x: f64) -> f64 {
    ln(x) / core::f64::consts::LN_10
}

/// Sine (musl reduction, double-double kernel: correctly rounded in
/// practice, like glibc).
pub fn sin(x: f64) -> f64 {
    crate::ddmath::sin(x)
}

/// Cosine.
pub fn cos(x: f64) -> f64 {
    crate::ddmath::cos(x)
}

/// Tangent.
pub fn tan(x: f64) -> f64 {
    crate::ddmath::tan(x)
}

/// Arctangent.
pub fn atan(x: f64) -> f64 {
    crate::ddmath::atan(x)
}

/// Two-argument arctangent.
pub fn atan2(y: f64, x: f64) -> f64 {
    crate::ddmath::atan2(y, x)
}

/// Arcsine.
pub fn asin(x: f64) -> f64 {
    crate::ddmath::asin(x)
}

/// Arccosine.
pub fn acos(x: f64) -> f64 {
    crate::ddmath::acos(x)
}

/// Floored modulo (`%` on Nums): `x - y * floor(x / y)`.
pub fn fmod_floor(x: f64, y: f64) -> f64 {
    let r = x - y * floor(x / y);
    // Guard against rounding pushing r to y.
    if r == y {
        0.0
    } else {
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 4.0 * f64::EPSILON * b.abs().max(1e-300)
    }

    #[test]
    fn rounding() {
        assert_eq!(floor(3.5), 3.0);
        assert_eq!(floor(-3.5), -4.0);
        assert_eq!(ceil(3.2), 4.0);
        assert_eq!(ceil(-3.2), -3.0);
        assert_eq!(trunc(-3.7), -3.0);
        assert_eq!(round_half_up(2.5), 3.0);
        assert_eq!(round_half_up(-2.5), -2.0);
        assert_eq!(round_half_up(0.49999999999999994), 0.0);
    }

    #[test]
    fn sqrt_exact() {
        assert_eq!(sqrt(2.0), 1.4142135623730951);
        assert_eq!(sqrt(4.0), 2.0);
        assert_eq!(sqrt(100.0), 10.0);
        assert_eq!(sqrt(0.25), 0.5);
        assert_eq!(sqrt(1e-310), std::primitive::f64::sqrt(1e-310));
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..2000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let f = f64::from_bits(x >> 2); // positive, finite
            if !f.is_finite() || f == 0.0 {
                continue;
            }
            let r = sqrt(f);
            // Correct rounding: r is the closest double to the true root.
            let lo = f64::from_bits(r.to_bits() - 1);
            let hi = f64::from_bits(r.to_bits() + 1);
            assert!(
                (r * r - f).abs() <= (lo * lo - f).abs() || (lo * lo).is_infinite(),
                "{f}"
            );
            assert!(
                (r * r - f).abs() <= (hi * hi - f).abs() || (hi * hi).is_infinite(),
                "{f}"
            );
        }
    }

    #[test]
    fn transcendental() {
        assert!(close(exp(1.0), core::f64::consts::E));
        assert!(close(ln(10.0), core::f64::consts::LN_10));
        assert!(close(pow(2.0, 0.5), core::f64::consts::SQRT_2));
        assert_eq!(pow(10.0, -3.0), 0.001);
        assert_eq!(pow(2.0, 10.0), 1024.0);
        assert!(close(sin(core::f64::consts::FRAC_PI_6), 0.5));
        assert!(close(cos(core::f64::consts::FRAC_PI_3), 0.5000000000000001));
        assert!(close(atan(1.0), core::f64::consts::FRAC_PI_4));
        assert!(close(log10(1000.0), 3.0));
    }

    #[test]
    fn exact_like_glibc() {
        // Printed by Rakudo (glibc libm); shortest round-trip output makes
        // any 1-ulp difference visible, so these must be bit-identical.
        let cases: &[(f64, f64)] = &[
            (exp(1.0), 2.718281828459045),
            (exp(10.0), 22026.465794806718),
            (exp(0.5), 1.6487212707001282),
            (exp(-1.5), 0.22313016014842982),
            (ln(100.0), 4.605170185988092),
            (ln(2.0), 0.6931471805599453),
            (ln(0.1), -2.3025850929940455),
            (pow(2.0, 0.5), 1.4142135623730951),
            (pow(3.0, 0.5), 1.7320508075688772),
            (pow(11.878, 2.96), 1517.8897559770787),
            (pow(1.5, -2.25), 0.40160089049326436),
            (pow(7.0, 100.0), 3.234476509624758e84),
            // Rakudo's log10 is ln(x) / ln(10).
            (log10(1000.0), 2.9999999999999996),
            (log10(100.0), 2.0),
            (log10(1e15), 14.999999999999998),
        ];
        for (i, &(got, want)) in cases.iter().enumerate() {
            assert_eq!(got.to_bits(), want.to_bits(), "case {i}: {got} != {want}");
        }
        assert!(exp(f64::NEG_INFINITY) == 0.0 && exp(f64::INFINITY).is_infinite());
        assert!(ln(-1.0).is_nan() && ln(0.0) == f64::NEG_INFINITY);
        assert_eq!(pow(-8.0, 3.0), -512.0);
        assert!(pow(-8.0, 1.0 / 3.0).is_nan());
        assert_eq!(pow(0.0, 0.0), 1.0);
        assert_eq!(pow(2.0, -1074.0), 5e-324);
        assert!(pow(2.0, 1024.0).is_infinite());
        assert_eq!(ln(5e-324), -744.4400719213812);
    }
}

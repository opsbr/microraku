//! Correctly rounded (in practice) `sin`, `cos` and `atan`: the argument
//! reduction of musl/fdlibm (`rem_pio2`, accurate to ~2^-100) followed by
//! series evaluated in double-double arithmetic (~2^-104 relative error),
//! rounded once at the end.
//!
//! fdlibm's own kernels are below 1 ulp but not correctly rounded, while
//! glibc's (which Rakudo uses) are; since Nums print shortest-round-trip, a
//! 1-ulp difference shows in the output. Double-double needs no FMA, so
//! this runs unchanged on the board (where `f64` is soft-float anyway and
//! these functions are rare).

/// An unevaluated sum `hi + lo` with `|lo| <= ulp(hi)/2`.
#[derive(Clone, Copy)]
struct Dd {
    hi: f64,
    lo: f64,
}

#[inline]
fn fast_two_sum(a: f64, b: f64) -> Dd {
    let s = a + b;
    Dd {
        hi: s,
        lo: b - (s - a),
    }
}

#[inline]
fn two_sum(a: f64, b: f64) -> Dd {
    let s = a + b;
    let bb = s - a;
    Dd {
        hi: s,
        lo: (a - (s - bb)) + (b - bb),
    }
}

/// Veltkamp split of `a` (|a| well below 2^996) into two 26-bit halves.
#[inline]
fn split(a: f64) -> (f64, f64) {
    let c = 134_217_729.0 * a; // 2^27 + 1
    let hi = c - (c - a);
    (hi, a - hi)
}

#[inline]
fn two_prod(a: f64, b: f64) -> Dd {
    let p = a * b;
    let (ah, al) = split(a);
    let (bh, bl) = split(b);
    Dd {
        hi: p,
        lo: ((ah * bh - p) + ah * bl + al * bh) + al * bl,
    }
}

#[inline]
fn add(x: Dd, y: Dd) -> Dd {
    let s = two_sum(x.hi, y.hi);
    let t = two_sum(x.lo, y.lo);
    let s = fast_two_sum(s.hi, s.lo + t.hi);
    fast_two_sum(s.hi, s.lo + t.lo)
}

#[inline]
fn mul(x: Dd, y: Dd) -> Dd {
    let p = two_prod(x.hi, y.hi);
    fast_two_sum(p.hi, p.lo + (x.hi * y.lo + x.lo * y.hi))
}

#[inline]
fn div_f(x: Dd, d: f64) -> Dd {
    let q1 = x.hi / d;
    let p = two_prod(q1, d);
    let r = ((x.hi - p.hi) - p.lo) + x.lo;
    fast_two_sum(q1, r / d)
}

fn div(x: Dd, y: Dd) -> Dd {
    let q1 = x.hi / y.hi;
    let r = add(x, neg(mul(y, dd(q1))));
    let q2 = r.hi / y.hi;
    let r = add(r, neg(mul(y, dd(q2))));
    let q3 = r.hi / y.hi;
    let q = fast_two_sum(q1, q2);
    add(q, dd(q3))
}

#[inline]
fn dd(x: f64) -> Dd {
    Dd { hi: x, lo: 0.0 }
}

#[inline]
fn neg(x: Dd) -> Dd {
    Dd {
        hi: -x.hi,
        lo: -x.lo,
    }
}

/// `sin(r)` for `|r| <= ~pi/4` (13 terms: error below 2^-104).
fn sin_dd(r: Dd) -> Dd {
    let s = mul(r, r);
    // Horner from the highest term: c_k = (-1)^k / (2k+1)!.
    let mut coef = [dd(1.0); 15];
    for k in 1..15 {
        coef[k] = div_f(coef[k - 1], ((2 * k) * (2 * k + 1)) as f64);
    }
    let mut p = coef[14]; // k = 14: positive
    for k in (0..14).rev() {
        let c = if k % 2 == 1 { neg(coef[k]) } else { coef[k] };
        p = add(c, mul(s, p));
    }
    mul(r, p)
}

/// `cos(r)` for `|r| <= ~pi/4`.
fn cos_dd(r: Dd) -> Dd {
    let s = mul(r, r);
    let mut coef = [dd(1.0); 15];
    for k in 1..15 {
        coef[k] = div_f(coef[k - 1], ((2 * k - 1) * (2 * k)) as f64);
    }
    let mut p = coef[14];
    for k in (0..14).rev() {
        let c = if k % 2 == 1 { neg(coef[k]) } else { coef[k] };
        p = add(c, mul(s, p));
    }
    p
}

/// The reduced argument `x = n*pi/2 + r` (`r` as a double-double).
fn reduce(x: f64) -> (i32, Dd) {
    if x.abs() <= core::f64::consts::FRAC_PI_4 {
        return (0, dd(x));
    }
    let (n, y0, y1) = crate::musl::rem_pio2(x);
    (n, fast_two_sum(y0, y1))
}

/// Sine.
pub fn sin(x: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    if x.abs() < 1e-8 {
        return x; // sin(x) = x - x^3/6 rounds to x
    }
    let (n, r) = reduce(x);
    let v = match n & 3 {
        0 => sin_dd(r),
        1 => cos_dd(r),
        2 => neg(sin_dd(r)),
        _ => neg(cos_dd(r)),
    };
    v.hi + v.lo
}

/// Cosine.
pub fn cos(x: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    if x.abs() < 1e-8 {
        return 1.0;
    }
    let (n, r) = reduce(x);
    let v = match n & 3 {
        0 => cos_dd(r),
        1 => neg(sin_dd(r)),
        2 => neg(cos_dd(r)),
        _ => sin_dd(r),
    };
    v.hi + v.lo
}

/// `atan(k/8)` for k = 1..8 as double-doubles (computed with exact
/// rational arithmetic).
const ATAN_K8: [[u64; 2]; 8] = [
    [0x3fbfd5ba9aac2f6e, 0xbc4cd37686760c17],
    [0x3fcf5b75f92c80dd, 0x3c68ab6e3cf7afbd],
    [0x3fd6f61941e4def1, 0xbc7c63aae6f6e918],
    [0x3fddac670561bb4f, 0x3c7a2b7f222f65e2],
    [0x3fe1e00babdefeb4, 0xbc5928df287a668f],
    [0x3fe4978fa3269ee1, 0x3c72419a87f2a458],
    [0x3fe700a7c5784634, 0xbc78c34d25aadef6],
    [0x3fe921fb54442d18, 0x3c81a62633145c07],
];

/// pi/2 as a double-double.
const PI_2: Dd = Dd {
    hi: f64::from_bits(0x3ff921fb54442d18),
    lo: f64::from_bits(0x3c91a62633145c07),
};

/// `atan(u)` for `|u| <= ~1/16` (15 terms of the Taylor series).
fn atan_small(u: Dd) -> Dd {
    let s = mul(u, u);
    let mut p = dd(0.0);
    for k in (0..15).rev() {
        let mut c = div_f(dd(1.0), (2 * k + 1) as f64);
        if k % 2 == 1 {
            c = neg(c);
        }
        p = add(c, mul(s, p));
    }
    mul(u, p)
}

/// `atan(t)` for `0 <= t <= 1`.
fn atan01(t: Dd) -> Dd {
    // atan(t) = atan(c) + atan((t - c) / (1 + t c)), c = k/8 nearest t.
    let k = (t.hi * 8.0 + 0.5) as usize;
    if k == 0 {
        atan_small(t)
    } else {
        let c = k as f64 / 8.0;
        let num = add(t, dd(-c));
        let den = add(dd(1.0), mul(t, dd(c)));
        let u = div(num, den);
        let base = Dd {
            hi: f64::from_bits(ATAN_K8[k - 1][0]),
            lo: f64::from_bits(ATAN_K8[k - 1][1]),
        };
        add(base, atan_small(u))
    }
}

/// `atan2(y, x)` of finite double-doubles, not both zero.
fn atan2_dd(y: Dd, x: Dd) -> Dd {
    let (ay, ax) = (abs(y), abs(x));
    // The angle of (|x|, |y|) in [0, pi/2].
    let v = if ay.hi <= ax.hi {
        if ay.hi == 0.0 {
            dd(0.0)
        } else {
            atan01(div(ay, ax))
        }
    } else if ax.hi == 0.0 {
        PI_2
    } else {
        add(PI_2, neg(atan01(div(ax, ay))))
    };
    let v = if x.hi < 0.0 {
        add(mul(PI_2, dd(2.0)), neg(v))
    } else {
        v
    };
    if y.hi < 0.0 || (y.hi == 0.0 && y.hi.is_sign_negative()) {
        neg(v)
    } else {
        v
    }
}

#[inline]
fn abs(x: Dd) -> Dd {
    if x.hi < 0.0 {
        neg(x)
    } else {
        x
    }
}

/// Square root of a non-negative double-double (one Newton step).
fn sqrt_dd(a: Dd) -> Dd {
    if a.hi <= 0.0 {
        return dd(0.0);
    }
    let s = crate::fmath::sqrt(a.hi);
    let e = add(a, neg(two_prod(s, s)));
    fast_two_sum(s, e.hi / (2.0 * s))
}

/// Arctangent.
pub fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    let a = x.abs();
    if a < 1e-8 {
        return x;
    }
    if a > 1e17 {
        return if x < 0.0 { -PI_2.hi } else { PI_2.hi };
    }
    let v = if a > 1.0 {
        // atan(a) = pi/2 - atan(1/a).
        add(PI_2, neg(atan01(div(dd(1.0), dd(a)))))
    } else {
        atan01(dd(a))
    };
    let r = v.hi + v.lo;
    if x < 0.0 {
        -r
    } else {
        r
    }
}

/// Two-argument arctangent.
pub fn atan2(y: f64, x: f64) -> f64 {
    use core::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    if y.is_nan() || x.is_nan() {
        return f64::NAN;
    }
    // C99 special cases (signed zeros and infinities).
    let sign = |v: f64| if y.is_sign_negative() { -v } else { v };
    if y == 0.0 {
        return sign(if x > 0.0 || (x == 0.0 && x.is_sign_positive()) {
            0.0
        } else {
            PI
        });
    }
    if x == 0.0 {
        return sign(FRAC_PI_2);
    }
    if y.is_infinite() {
        return sign(match (x.is_infinite(), x > 0.0) {
            (true, true) => FRAC_PI_4,
            (true, false) => 3.0 * FRAC_PI_4,
            _ => FRAC_PI_2,
        });
    }
    if x.is_infinite() {
        return sign(if x > 0.0 { 0.0 } else { PI });
    }
    if x == 1.0 {
        return atan(y);
    }
    let v = atan2_dd(dd(y), dd(x));
    v.hi + v.lo
}

/// Tangent.
pub fn tan(x: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    if x.abs() < 1e-8 {
        return x;
    }
    let (n, r) = reduce(x);
    let (s, c) = (sin_dd(r), cos_dd(r));
    let v = if n & 1 == 0 {
        div(s, c)
    } else {
        neg(div(c, s))
    };
    v.hi + v.lo
}

/// `sqrt(1 - x^2)` for `|x| <= 1`.
fn cosine_side(x: f64) -> Dd {
    let x2 = two_prod(x, x);
    sqrt_dd(add(dd(1.0), neg(x2)))
}

/// Arcsine.
pub fn asin(x: f64) -> f64 {
    if x.is_nan() || x.abs() > 1.0 {
        return f64::NAN;
    }
    if x.abs() < 1e-8 {
        return x;
    }
    let v = atan2_dd(dd(x), cosine_side(x));
    v.hi + v.lo
}

/// Arccosine.
pub fn acos(x: f64) -> f64 {
    if x.is_nan() || x.abs() > 1.0 {
        return f64::NAN;
    }
    let v = atan2_dd(cosine_side(x), dd(x));
    v.hi + v.lo
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_glibc() {
        // Values printed by Rakudo (glibc) where fdlibm is 1 ulp off.
        assert_eq!(sin(-0.48), -0.4617791755414829);
        assert_eq!(cos(-0.65), 0.7960837985490559);
        assert_eq!(cos(2.35), -0.702713076773554);
        assert_eq!(sin(2.29), 0.7523305763941707);
        assert_eq!(atan(-0.87), -0.7159911144163001);
        assert_eq!(atan(3.0), 1.2490457723982544);
        assert_eq!(sin(1e22), -0.8522008497671888);
        assert_eq!(cos(1e22), 0.523214785395139);
        assert_eq!(cos(1e-5), 0.99999999995);
        assert_eq!(atan(2.4), 1.176005207095135);
        assert_eq!(atan(0.36), 0.34555558058171215);
        // Raku's pi/6 is fl(fl(pi)/6), one ulp below FRAC_PI_6.
        assert_eq!(sin(core::f64::consts::PI / 6.0), 0.49999999999999994);
        assert_eq!(sin(core::f64::consts::FRAC_PI_6), 0.5);
        // Correctly rounded (glibc gives the neighbour 0.9788293525791396).
        assert_eq!(tan(0.7747), 0.9788293525791395);
        assert_eq!(acos(0.9768), 0.21582523404345952);
        assert_eq!(asin(1.0), core::f64::consts::FRAC_PI_2);
        assert_eq!(acos(-1.0), core::f64::consts::PI);
        assert_eq!(atan2(-0.0, -1.0), -core::f64::consts::PI);
        assert_eq!(atan2(1.0, 0.0), core::f64::consts::FRAC_PI_2);
        assert_eq!(cos(0.0), 1.0);
        assert_eq!(atan(1.0), core::f64::consts::FRAC_PI_4);
        assert_eq!(atan(f64::INFINITY), core::f64::consts::FRAC_PI_2);
        assert!(sin(f64::INFINITY).is_nan());
    }
}

//! Vendored double-precision math from musl (private to [`crate::fmath`]
//! and [`crate::ddmath`]).
//!
//! * `exp`, `log`, `pow` ([`explogpow`]): musl's ARM optimized-routines
//!   code (Copyright (c) 2018, Arm Limited, MIT), the same algorithms glibc
//!   uses, so results match Rakudo's (glibc) bit for bit in practice.
//! * `rem_pio2` (the argument reduction of the trigonometric functions in
//!   [`crate::ddmath`]): FreeBSD msun / Sun fdlibm, through the Rust `libm`
//!   crate 0.2.16 (MIT licence; the original code is © Sun Microsystems,
//!   "Permission to use, copy, modify, and distribute this software is
//!   freely granted, provided that this notice is preserved", see the
//!   headers of each file).
//!
//! Changes from the sources, to fit the core-crate rules (`no_std`, no
//! `unsafe`, no target-specific `cfg`):
//!
//! * the `i!` indexing macro is bounds checked (no `get_unchecked`);
//! * the x87, `assert_no_panic` and architecture-dispatch attributes and
//!   the test modules are removed;
//! * `rem_pio2_large` keeps the 66-entry 2/π table (enough for `f64`) on
//!   every target.
#![allow(
    clippy::all,
    unused_assignments,
    unused_mut,
    unused_parens,
    non_upper_case_globals,
    dead_code,
    unused_macros
)]

macro_rules! i {
    ($array:expr, $index:expr) => {
        $array[$index]
    };
    ($array:expr, $index:expr, = , $rhs:expr) => {
        $array[$index] = $rhs;
    };
    ($array:expr, $index:expr, += , $rhs:expr) => {
        $array[$index] += $rhs;
    };
    ($array:expr, $index:expr, -= , $rhs:expr) => {
        $array[$index] -= $rhs;
    };
    ($array:expr, $index:expr, &= , $rhs:expr) => {
        $array[$index] &= $rhs;
    };
    ($array:expr, $index:expr, == , $rhs:expr) => {
        $array[$index] == $rhs
    };
}

macro_rules! div {
    ($a:expr, $b:expr) => {
        $a / $b
    };
}

mod explogpow;
mod rem_pio2;
mod rem_pio2_large;

pub(crate) use explogpow::{exp, log, pow};
pub(crate) use rem_pio2::rem_pio2;
use rem_pio2_large::rem_pio2_large;

#[inline]
fn floor(x: f64) -> f64 {
    crate::fmath::floor(x)
}

/// `x * 2^n` (musl's `scalbn`: correctly rounded, also for subnormal
/// results).
fn scalbn(x: f64, mut n: i32) -> f64 {
    let x1p1023 = f64::from_bits(0x7fe0000000000000); // 2^1023
    let x1p53 = f64::from_bits(0x4340000000000000); // 2^53
    let x1p_1022 = f64::from_bits(0x0010000000000000); // 2^-1022
    let mut y = x;
    if n > 1023 {
        y *= x1p1023;
        n -= 1023;
        if n > 1023 {
            y *= x1p1023;
            n -= 1023;
            if n > 1023 {
                n = 1023;
            }
        }
    } else if n < -1022 {
        // Scale by 2^-1022 * 2^53 in steps so the final rounding happens
        // once (no double rounding for subnormal results).
        y *= x1p_1022 * x1p53;
        n += 1022 - 53;
        if n < -1022 {
            y *= x1p_1022 * x1p53;
            n += 1022 - 53;
            if n < -1022 {
                n = -1022;
            }
        }
    }
    y * f64::from_bits(((0x3ff + n) as u64) << 52)
}

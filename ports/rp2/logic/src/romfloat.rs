//! When the RP2040's boot ROM may do a double-precision operation (ADR
//! 0014 D4).
//!
//! The RP2040's boot ROM (v2, B1 silicon and later) has `_dadd`, `_dsub`,
//! `_dmul` and `_ddiv` at 91, 155 and 183 cycles where compiler-builtins'
//! soft-float takes 301, 877 and 1,948 (`+`, `*`, `/`; datasheet
//! §2.8.3.2). But the ROM is not IEEE where it matters to Raku: it treats
//! input NaNs as infinities, flushes subnormals to zero, and its division
//! by zero is not `±Inf` in every case (embassy-rp's `ddiv` wrapper
//! returns NaN for `±Inf / 0`). So the firmware's own `__aeabi_d*` shims
//! (`src/chip/rp2040.rs`) call the ROM only for the operands decided here,
//! and compiler-builtins (`__adddf3`, `__subdf3`, `__muldf3`, `__divdf3`,
//! IEEE-exact) for everything else:
//!
//! - add, subtract, multiply: both operands zero or normal ([`rom_may_add`],
//!   [`rom_may_mul`]);
//! - divide: the dividend zero or normal and the divisor a normal number
//!   ([`rom_may_div`]). ADR 0014 asks for finite operands and a non-zero
//!   divisor; subnormal operands are sent away too, since the ROM reads
//!   them as zero: a subnormal divisor would give `±Inf` where the
//!   quotient is finite, and `1e-310 / 1e-10` or `1e-310 * 1e10` would give
//!   0 where the exact result (about 1e-300) is normal. The test costs
//!   nothing on the common path: the exponent is tested anyway, and the
//!   mantissa only when the exponent is zero.
//!
//! Subnormal *results* are flushed to zero by the ROM: a documented RP2040
//! divergence (PROFILE.md, docs/board.md), not checked per operation.
//!
//! Conversions (`f64 as i64`, `i64 as f64`, ...) and comparisons never go
//! to the ROM: its conversions round towards −∞ where Rust truncates.
//!
//! The tests take the operands as bits, as the shims must: an `f64`
//! comparison inside `__aeabi_dadd` would call itself.

/// The boot ROM version that has the double-precision table (v2: RP2040
/// B1 silicon and later).
pub const ROM_DOUBLES_FROM: u8 = 2;

/// What the firmware says, instead of starting a VM, on a boot ROM
/// without doubles (ADR 0014 D4).
pub const ROM_V1_MESSAGE: &str =
    "this RP2040 has boot ROM v1 (B0 silicon); MicroRaku needs B1 or later";

/// Whether a boot ROM of `version` has the double-precision routines.
pub const fn rom_has_doubles(version: u8) -> bool {
    version >= ROM_DOUBLES_FROM
}

/// Byte offsets of the routines in the ROM's soft-double table (`SD`,
/// RP2040 datasheet table 182): each entry is a Thumb function pointer
/// with the AAPCS soft-float signature `fn(f64, f64) -> f64`.
pub mod table {
    /// `_dadd`.
    pub const DADD: usize = 0x00;
    /// `_dsub`.
    pub const DSUB: usize = 0x04;
    /// `_dmul`.
    pub const DMUL: usize = 0x08;
    /// `_ddiv`.
    pub const DDIV: usize = 0x0C;
}

/// The exponent field of an IEEE 754 double.
const fn exponent(bits: u64) -> u64 {
    (bits >> 52) & 0x7FF
}

/// `bits` is a finite double (zero, subnormal or normal): not NaN or ±Inf.
pub const fn finite(bits: u64) -> bool {
    exponent(bits) != 0x7FF
}

/// `bits` is a normal double: finite and neither zero nor subnormal.
pub const fn normal(bits: u64) -> bool {
    let e = exponent(bits);
    e != 0 && e != 0x7FF
}

/// `bits` is a double the ROM reads as it is: ±0 or a normal number (not
/// subnormal, which it flushes to zero, nor NaN or ±Inf).
pub const fn zero_or_normal(bits: u64) -> bool {
    let e = exponent(bits);
    if e == 0 {
        bits << 1 == 0
    } else {
        e != 0x7FF
    }
}

/// The ROM may add or subtract `a` and `b` (as bits): both zero or normal.
pub const fn rom_may_add(a: u64, b: u64) -> bool {
    zero_or_normal(a) && zero_or_normal(b)
}

/// The ROM may multiply `a` and `b`: both zero or normal.
pub const fn rom_may_mul(a: u64, b: u64) -> bool {
    zero_or_normal(a) && zero_or_normal(b)
}

/// The ROM may divide `a` by `b`: `a` zero or normal, `b` normal (not
/// zero, not subnormal, not NaN or ±Inf).
pub const fn rom_may_div(a: u64, b: u64) -> bool {
    zero_or_normal(a) && normal(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(x: f64) -> u64 {
        x.to_bits()
    }

    const SUB: f64 = 4.9e-324; // the smallest subnormal
    const MIN_NORMAL: f64 = f64::MIN_POSITIVE;

    #[test]
    fn classification() {
        for x in [
            0.0,
            -0.0,
            1.0,
            -3.7,
            f64::MAX,
            f64::MIN,
            SUB,
            -SUB,
            MIN_NORMAL,
        ] {
            assert!(finite(b(x)), "{x}");
        }
        for x in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -f64::NAN] {
            assert!(!finite(b(x)), "{x}");
            assert!(!normal(b(x)), "{x}");
        }
        // Signalling NaN and a NaN with payload.
        assert!(!finite(0x7FF0_0000_0000_0001));
        assert!(!finite(0xFFF8_0000_DEAD_BEEF));
        for x in [0.0, -0.0, SUB, -SUB] {
            assert!(!normal(b(x)), "{x}");
        }
        for x in [1.0, -2.5, MIN_NORMAL, -MIN_NORMAL, f64::MAX] {
            assert!(normal(b(x)), "{x}");
            assert!(zero_or_normal(b(x)), "{x}");
        }
        for x in [0.0, -0.0] {
            assert!(zero_or_normal(b(x)), "{x}");
        }
        for x in [SUB, -SUB, MIN_NORMAL / 2.0, f64::INFINITY, f64::NAN] {
            assert!(!zero_or_normal(b(x)), "{x}");
        }
        // The largest subnormal, with the sign bit and without.
        assert!(!zero_or_normal(0x000F_FFFF_FFFF_FFFF));
        assert!(!zero_or_normal(0x800F_FFFF_FFFF_FFFF));
    }

    #[test]
    fn add_sub_mul_need_zero_or_normal_operands() {
        assert!(rom_may_add(b(1.5), b(-2.25)));
        assert!(rom_may_add(b(-0.0), b(MIN_NORMAL)));
        // MIN_NORMAL + SUB is a normal number the ROM would round down to
        // MIN_NORMAL; 1e-310 * 1e10 is ~1e-300, not the ROM's 0.
        assert!(!rom_may_add(b(0.0), b(SUB)));
        assert!(!rom_may_add(b(MIN_NORMAL), b(SUB)));
        assert!(!rom_may_mul(b(1e-310), b(1e10)));
        assert!(!rom_may_mul(b(1e10), b(-SUB)));
        assert!(!rom_may_add(b(f64::INFINITY), b(1.0)));
        assert!(!rom_may_add(b(1.0), b(f64::NEG_INFINITY)));
        assert!(!rom_may_add(b(f64::NAN), b(1.0)));
        assert!(!rom_may_add(b(1.0), b(f64::NAN)));
        assert!(rom_may_mul(b(3.0), b(-0.0)));
        assert!(!rom_may_mul(b(0.0), b(f64::INFINITY)));
        assert!(!rom_may_mul(b(f64::NAN), b(f64::NAN)));
    }

    #[test]
    fn division_needs_a_normal_divisor() {
        assert!(rom_may_div(b(1.0), b(3.0)));
        assert!(rom_may_div(b(0.0), b(-7.0)));
        // A subnormal dividend whose quotient is normal: 1e-310 / 1e-10.
        assert!(!rom_may_div(b(SUB), b(2.0)));
        assert!(!rom_may_div(b(1e-310), b(1e-10)));
        assert!(rom_may_div(b(-0.0), b(MIN_NORMAL)));
        // x / 0, 0 / 0, Inf / 0, -Inf / 0: compiler-builtins.
        assert!(!rom_may_div(b(1.0), b(0.0)));
        assert!(!rom_may_div(b(1.0), b(-0.0)));
        assert!(!rom_may_div(b(0.0), b(0.0)));
        assert!(!rom_may_div(b(f64::INFINITY), b(0.0)));
        assert!(!rom_may_div(b(f64::NEG_INFINITY), b(0.0)));
        // A subnormal divisor would read as zero in the ROM.
        assert!(!rom_may_div(b(1.0), b(SUB)));
        assert!(!rom_may_div(b(1.0), b(f64::INFINITY)));
        assert!(!rom_may_div(b(1.0), b(f64::NAN)));
        assert!(!rom_may_div(b(f64::NAN), b(1.0)));
    }

    #[test]
    fn rom_versions() {
        assert!(!rom_has_doubles(1));
        assert!(rom_has_doubles(2));
        assert!(rom_has_doubles(3));
        assert!(ROM_V1_MESSAGE.contains("B1 or later"));
    }

    #[test]
    fn table_offsets_are_consecutive_words() {
        assert_eq!(
            [table::DADD, table::DSUB, table::DMUL, table::DDIV],
            [0, 4, 8, 12]
        );
    }
}

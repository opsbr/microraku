//! The stack backstop of the RISC-V ESP chips (ADR 0018 D9), behind ADR
//! 0012's software floor: a precise debug trigger over the carved guard
//! ([`crate::boards::Carve::guard`]) and the ASSIST_DEBUG SP monitor.
//!
//! * **Trigger [`TRIGGER`]** (an `mcontrol` match trigger: machine mode,
//!   stores, NAPOT match, action 0 = breakpoint exception): trigger 0 is
//!   esp-hal's stack watchpoint slot and 1 its `write-vec-table-monitoring`
//!   slot (both off here, kept free). A store into the guard traps before
//!   it happens. The trap clears `tcontrol.mte`, so the handler's own
//!   frames in the guard do not trigger again. The firmware writes
//!   `tselect`, `tdata1`, `tdata2` and `tcontrol` with stable `asm!`, as
//!   esp-hal 1.2.3's `debugger::set_watchpoint` (crate-private) does.
//! * **The SP monitor**: an interrupt when SP leaves
//!   [`sp_bounds`]: the stack's bottom (the guard's top) to its top.
//!
//! Upstream QEMU forces `mcontrol.match` to 0 and Espressif's QEMU has no
//! ASSIST_DEBUG: both are tier 2's (UNVERIFIED), as is the trigger count
//! (`tselect` reads back what was written only for a trigger that exists;
//! the firmware refuses to start without trigger 2).

use crate::chip::Span;

/// The trigger the guard uses.
pub const TRIGGER: u32 = 2;

/// `tdata1` (`mcontrol`): `m` (bit 6), `store` (bit 1), `match` = 1, NAPOT
/// (bits 7-10), `action` = 0 (breakpoint exception); the `type` bits are
/// WARL and left as the hart sets them, as esp-hal writes them.
pub const TDATA1_STORE_NAPOT: u32 = (1 << 6) | (1 << 1) | (1 << 7);

/// `tdata1.hit` (bit 20): the trigger fired.
pub const TDATA1_HIT: u32 = 1 << 20;

/// `tcontrol.mte` (bit 3): triggers enabled in machine mode.
pub const TCONTROL_MTE: u32 = 1 << 3;

/// `tdata2` for a NAPOT range: `base | (len / 2 - 1)`, for a power-of-two
/// `len` of at least 8 bytes and a `base` aligned to it; `None` otherwise.
pub const fn napot(base: u32, len: u32) -> Option<u32> {
    if !len.is_power_of_two() || len < 8 || !base.is_multiple_of(len) {
        return None;
    }
    Some(base | (len / 2 - 1))
}

/// The range a NAPOT `tdata2` covers (the inverse of [`napot`]).
pub const fn napot_range(tdata2: u32) -> Span {
    // The lowest clear bit marks the size: trailing ones t, size 2^(t+1).
    let t = tdata2.trailing_ones();
    let size = 1u32 << (t + 1);
    Span {
        base: tdata2 & !(size - 1),
        size,
    }
}

/// The SP monitor's bounds for a stack `stack`: `(lower, upper)`, SP below
/// `lower` (into the guard) or above `upper` interrupts.
pub const fn sp_bounds(stack: Span) -> (u32, u32) {
    (stack.base, stack.end())
}

/// Whether a trap or panic is a stack overflow the backstop caught: the
/// trigger fired, or the faulting address (`mtval`) or the stack pointer
/// lies in the guard.
pub const fn is_overflow(guard: Span, hit: bool, mtval: u32, sp: u32) -> bool {
    hit || guard.contains(mtval) || guard.contains(sp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boards::{ESP32C3_RUST, ESP32C6_DEVKITC};

    #[test]
    fn napot_encoding() {
        // esp-hal's encoding: an 8 KiB range at 0x4084_6000 sets the low
        // 12 bits.
        assert_eq!(napot(0x4084_6000, 8192), Some(0x4084_6FFF));
        assert_eq!(napot(0x1000, 8), Some(0x1003));
        assert_eq!(napot(0x4084_6000, 6000), None);
        assert_eq!(napot(0x4084_7000, 8192), None);
        assert_eq!(napot(0x1000, 4), None);
        for (base, len) in [(0x4084_6000, 8192), (0x3FCB_0000, 65536), (0x40, 8)] {
            let r = napot_range(napot(base, len).unwrap());
            assert_eq!((r.base, r.size), (base, len));
        }
    }

    /// Every RISC-V board's guard, as carved with the statics allowance,
    /// is one NAPOT range.
    #[test]
    fn the_boards_guards_are_napot() {
        for b in [ESP32C6_DEVKITC, ESP32C3_RUST] {
            for statics in [6_000, 31_240, 40 * 1024] {
                let c = b.carve(statics).unwrap();
                let t = napot(c.guard.base, c.guard.size).expect(b.name);
                assert_eq!(napot_range(t), c.guard);
                let (lo, hi) = sp_bounds(c.stack);
                assert_eq!(lo, c.guard.end());
                assert_eq!(hi, b.chip.stack_top());
            }
        }
    }

    #[test]
    fn overflow_signals() {
        let g = Span {
            base: 0x4084_6000,
            size: 8192,
        };
        assert!(is_overflow(g, true, 0, 0x4086_0000));
        assert!(is_overflow(g, false, 0x4084_7FFC, 0x4086_0000));
        assert!(is_overflow(g, false, 0, 0x4084_6010));
        assert!(!is_overflow(g, false, 0x4084_8000, 0x4084_8000));
        assert!(!is_overflow(g, false, 0, 0x4086_0000));
    }

    #[test]
    fn tdata1_bits() {
        assert_eq!(TDATA1_STORE_NAPOT, 0xC2);
        assert_eq!(TDATA1_STORE_NAPOT & TDATA1_HIT, 0);
    }
}

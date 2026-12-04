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
//!   esp-hal 1.2.3's `debugger::set_watchpoint` (crate-private) does, and
//!   reads `tdata1` and `tdata2` back ([`trigger_took`]).
//! * **Not inside interrupt handlers.** Every trap saves `tcontrol.mte`
//!   in `mpte` and clears it, and `mret` restores it, so the trigger never
//!   fires in a handler (the Embassy executor, the USJ, GPIO and esp-rtos
//!   run on the main stack, on top of the main task's depth): there only
//!   the SP monitor (asynchronous) and the software floor's margin cover
//!   the stack. `mpte` is one level deep, and esp-hal nests interrupts
//!   saving only `mstatus` and `mepc`, so a nested trap that returns would
//!   leave `mte` cleared for good; the firmware sets it again every time it
//!   feeds the watchdog ([`TCONTROL_MTE`]), which bounds such a gap to one
//!   slice. Today every handler is priority 1 and the only higher one, the
//!   SP monitor, never returns.
//! * **The SP monitor**: an interrupt when SP leaves
//!   [`sp_bounds`]: the stack's bottom (the guard's top) to its top.
//!
//! Upstream QEMU forces `mcontrol.match` to 0, and Espressif's QEMU
//! `esp32c3` machine has two triggers (`RV_MAX_TRIGGERS`, so `tselect = 2`
//! reads back 0) and no ASSIST_DEBUG: the `esp32c3-qemu` board arms
//! neither (`BoardDef::debug_backstop`), and on the real boards both are
//! tier 2's (UNVERIFIED), as is the trigger count (`tselect` reads back
//! what was written only for a trigger that exists; the firmware refuses
//! to start without trigger 2).
//!
//! **The S3** (Xtensa, ADR 0018 D9) has no trigger CSRs. Its backstop:
//!
//! * **DBREAK0 on the guard's top word** ([`dbreak_word`]), through
//!   esp-hal's public `debugger::set_stack_watchpoint` (4 bytes, stores,
//!   precise: a debug exception before the store), free because D9's
//!   esp-config keys keep esp-hal and esp-rtos off it. The debug exception
//!   arrives at interrupt level 6 (the S3's debug level), which the
//!   firmware's `level6_interrupt` takes. Being the CPU's, it is armed on
//!   every S3 board, QEMU's included. Only a store into the guard's top
//!   word fires it: a frame that steps over that word is left to the
//!   region monitor.
//! * **The ASSIST_DEBUG region-write monitor** over the whole guard
//!   ([`region_bounds`]): an interrupt after the store, not precise, but
//!   the guard is unused memory (`BoardDef::debug_backstop`: the boards,
//!   not QEMU).
//! * **The SP monitor** (`CORE_0_SP_MIN`/`SP_MAX`): esp-hal's metadata says
//!   the S3 has none and its TRM does not document it, while its register
//!   crate has the registers; the firmware arms it only in a probe build
//!   (`sp-monitor-probe`, ADR 0018 step 10), with [`sp_bounds`].

use crate::chip::Span;

/// The trigger the guard uses.
pub const TRIGGER: u32 = 2;

/// `tdata1` (`mcontrol`): `type` = 2 (bits 28-31), `dmode` = 0 (bit 27:
/// machine mode may write it), `m` (bit 6), `store` (bit 1), `match` = 1,
/// NAPOT (bits 7-10), `action` = 0 (breakpoint exception). The `type` is
/// written as 2, not 0 as esp-hal writes it: the field is WARL, and ESP-IDF
/// keeps the hart's 2 (`RV_SET_CSR`); a hart that does not hold it shows
/// in the read-back ([`trigger_took`]).
pub const TDATA1_STORE_NAPOT: u32 = (2 << 28) | (1 << 6) | (1 << 1) | (1 << 7);

/// The `tdata1` bits the read-back compares: `type`, `dmode`, `action`,
/// `chain`, `match`, `m`, `s`, `u`, `execute`, `store`, `load`. Not
/// `maskmax` (bits 21-26, read-only), `hit`, `select`, `timing` or
/// `sizelo`.
pub const TDATA1_CHECKED: u32 = 0xF800_FFDF;

/// Whether trigger [`TRIGGER`] holds what the firmware wrote: `tdata1`
/// in the [`TDATA1_CHECKED`] bits and `tdata2` exactly. A trigger left in
/// debug mode (`dmode` = 1, after OpenOCD) ignores machine-mode writes,
/// and a hart whose trigger cannot match a NAPOT store range keeps other
/// values: either reads back differently, and the firmware then refuses to
/// start rather than run without the backstop it reports.
pub const fn trigger_took(tdata1: u32, tdata2: u32, want_tdata2: u32) -> bool {
    tdata1 & TDATA1_CHECKED == TDATA1_STORE_NAPOT & TDATA1_CHECKED && tdata2 == want_tdata2
}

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

/// The S3's DBREAK0 address: the guard's top word (the first one an
/// overflowing stack stores into; the guard is 16-byte aligned on the S3).
pub const fn dbreak_word(guard: Span) -> u32 {
    guard.end() - 4
}

/// The S3's region monitor over the guard: `(lowest, highest)` address,
/// both inside (ASSIST_DEBUG's `AREA_DRAM0_0_MIN`/`MAX`; whether the
/// maximum is inclusive is UNVERIFIED, and with the highest byte given
/// either reading covers all but at most the top byte, whose word DBREAK0
/// watches).
pub const fn region_bounds(guard: Span) -> (u32, u32) {
    (guard.base, guard.end() - 1)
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

    /// The S3's guard: DBREAK0 on its top word, the region monitor over
    /// all of it, both inside main RAM and below the stack.
    #[test]
    fn the_s3_guard() {
        for b in crate::boards::BOARDS
            .iter()
            .filter(|b| b.chip == crate::chip::Chip::Esp32s3)
        {
            for statics in [6_000, 31_240, 40 * 1024] {
                let c = b.carve(statics).unwrap();
                let w = dbreak_word(c.guard);
                assert_eq!(w % 4, 0, "{}", b.name);
                assert_eq!(w + 4, c.stack.base);
                assert!(c.guard.contains(w));
                let (lo, hi) = region_bounds(c.guard);
                assert_eq!(lo, c.guard.base);
                assert_eq!(hi, c.stack.base - 1);
                assert!(c.guard.contains(hi));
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
        // esp-hal's 0xC2, with type 2.
        assert_eq!(TDATA1_STORE_NAPOT, (2 << 28) | 0xC2);
        assert_eq!(TDATA1_STORE_NAPOT & TDATA1_HIT, 0);
        assert_eq!(TDATA1_STORE_NAPOT & !TDATA1_CHECKED, 0);
    }

    #[test]
    fn the_read_back() {
        let t2 = 0x4084_6FFF;
        assert!(trigger_took(TDATA1_STORE_NAPOT, t2, t2));
        // maskmax and hit are not compared.
        assert!(trigger_took(TDATA1_STORE_NAPOT | (31 << 21) | TDATA1_HIT, t2, t2));
        // dmode set (a debugger owns it), type 0, nothing written, or
        // another address: refused.
        assert!(!trigger_took(TDATA1_STORE_NAPOT | (1 << 27), t2, t2));
        assert!(!trigger_took(0xC2, t2, t2));
        assert!(!trigger_took(2 << 28, t2, t2));
        assert!(!trigger_took(TDATA1_STORE_NAPOT, 0, t2));
    }
}

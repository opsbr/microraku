//! Telling a stack overflow from a hang after the fact (ADR 0014 D1).
//!
//! As designed, an overflowing stack on the RP2040's Cortex-M0+ never
//! reached a fault handler: a large frame moves SP into the MPU guard
//! before its first store, the store faults, and the HardFault entry's own
//! stacking at that SP faults again, which was to lock the core up
//! (ARMv6-M). On silicon (a Nano RP2040 Connect, 2026-12-04) the handler
//! runs instead, and it records the overflow itself
//! (`crate::safeboot::fault_cause`). The paint stays as the fallback for
//! an overflow that does lock the core up: nothing is recorded then; the
//! watchdog resets the chip, and the next boot sees a watchdog reset like
//! any hang.
//!
//! So the firmware paints the lowest [`THREAD_BYTES`] of the thread stack
//! and the lowest [`HANDLER_BYTES`] of the handler stack with [`PAINT`] at
//! every boot. SRAM keeps its contents through a watchdog reset, so on
//! the next boot, before anything repaints them, a disturbed paint says
//! the stack reached its bottom: safe boot reports "restarted after a
//! stack overflow (likely)" instead of "a hang". Only a stack that came
//! within those bytes of its end disturbs them: the stack check's floor
//! sits [`THREAD_BYTES`] and more above the thread stack's bottom (the
//! board's stack margin, 2 KiB on the Pico), and the handler stack peaks
//! far above its lowest bytes (about 1,000 of 4,096 B on rp2040js).
//! An overflow whose frame jumps the painted bytes and faults before
//! writing any of them reads as a hang; the safe-boot policy is the same
//! either way ("likely").
//!
//! That the boot ROM leaves those addresses alone across a watchdog
//! reset is UNVERIFIED (no RP2040 was at hand); a ROM that wrote there
//! would make every watchdog reset read as an overflow.

/// The paint word.
pub const PAINT: u32 = 0x5AC3_5AC3;

/// Painted bytes at the bottom of the thread stack.
pub const THREAD_BYTES: usize = 1024;

/// Painted bytes at the bottom of the handler stack that the next boot
/// reads: more than its largest frame (embassy-executor's
/// `TaskStorage::poll`, 784 B in the Pico's ELF), so an overflow inside
/// that frame has disturbed them before it faults, and far below its
/// peak (about 1,000 of 4,096 B on rp2040js, 336 B on the v6m lane).
pub const HANDLER_BYTES: usize = 1024;

/// Whether every word still holds [`PAINT`].
pub fn intact(words: impl IntoIterator<Item = u32>) -> bool {
    words.into_iter().all(|w| w == PAINT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intact_only_when_every_word_is_paint() {
        assert!(intact([PAINT; THREAD_BYTES / 4]));
        assert!(intact(core::iter::empty()));
        let mut words = [PAINT; HANDLER_BYTES / 4];
        words[HANDLER_BYTES / 4 - 1] = 0;
        assert!(!intact(words));
        words = [PAINT; HANDLER_BYTES / 4];
        words[0] = PAINT ^ 1;
        assert!(!intact(words));
        // Cold SRAM (any pattern but the paint) reads as disturbed; safe
        // boot only asks after a watchdog reset.
        assert!(!intact([0u32; 4]));
    }

    #[test]
    fn the_paint_is_not_a_likely_stack_word() {
        // Not zero, not all ones, not a flash, SRAM or peripheral address
        // (so not a saved pointer or return address).
        assert_ne!(PAINT, 0);
        assert_ne!(PAINT, u32::MAX);
        assert!(!(0x1000_0000..0x2100_0000).contains(&PAINT));
        assert!(!(0x4000_0000..0x5100_0000).contains(&PAINT));
        assert!(!(0xD000_0000..0xE010_0000).contains(&PAINT));
        assert_eq!(THREAD_BYTES % 4, 0);
        assert_eq!(HANDLER_BYTES % 4, 0);
    }
}

//! Stack-limit arithmetic for the Armv8-M `MSPLIM` register.
//!
//! Both Cortex-M33 ports guard the main stack with `MSPLIM` set to the lowest
//! address of the stack region (cortex-m-rt's `_stack_end`, the top of the
//! heap in `.uninit`). The register ignores bits [2:0], so a limit that is
//! only 4-byte aligned (all cortex-m-rt guarantees) would be rounded *down*
//! by the hardware, letting an overflowing stack write up to 4 bytes of the
//! heap before the fault. [`msplim_for`] rounds up instead.

/// `MSPLIM` ignores the low three bits of the limit.
pub const MSPLIM_ALIGN: u32 = 8;

/// The value to write to `MSPLIM` so the stack never goes below `stack_end`:
/// `stack_end` rounded up to [`MSPLIM_ALIGN`]. The stack loses at most 4
/// bytes; the region below `stack_end` (the heap) stays untouched.
///
/// ```
/// assert_eq!(port_common::stack::msplim_for(0x2006_4b2c), 0x2006_4b30);
/// assert_eq!(port_common::stack::msplim_for(0x3806_4040), 0x3806_4040);
/// ```
pub const fn msplim_for(stack_end: u32) -> u32 {
    (stack_end + (MSPLIM_ALIGN - 1)) & !(MSPLIM_ALIGN - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_limit_is_unchanged() {
        assert_eq!(msplim_for(0x2000_0000), 0x2000_0000);
        assert_eq!(msplim_for(0x3806_4040), 0x3806_4040);
    }

    #[test]
    fn word_aligned_limit_rounds_up_not_down() {
        // The rp2350 build's `_stack_end` at the time of writing.
        let end = 0x2006_4b2c;
        let limit = msplim_for(end);
        assert_eq!(limit, 0x2006_4b30);
        assert!(limit >= end);
        assert_eq!(limit % MSPLIM_ALIGN, 0);
    }

    #[test]
    fn every_residue_rounds_up_by_less_than_the_alignment() {
        for end in 0x2000_0000..0x2000_0010u32 {
            let limit = msplim_for(end);
            assert_eq!(limit % MSPLIM_ALIGN, 0);
            assert!(limit >= end && limit - end < MSPLIM_ALIGN);
        }
    }
}

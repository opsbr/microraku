//! The RP2040's stack guards as PMSAv6 MPU regions (ADR 0014 D1).
//!
//! The Cortex-M0+ has no stack limit register (`MSPLIM`), so the firmware
//! guards its two stacks with no-access regions of the core's 8-region
//! MPU: below SRAM (the thread stack grows down to the start of SRAM) and
//! below the handler stack. This module computes the two register values
//! of such a region; the firmware writes them (`src/chip/rp2040.rs`).
//!
//! PMSAv6 (ARMv6-M Architecture Reference Manual, B3.5): a region is a
//! power of two from 256 B up, at an address aligned to its size.
//! `MPU_RBAR` holds the base, `VALID` (bit 4) and the region number
//! (bits 3:0); `MPU_RASR` holds `XN` (bit 28), `AP` (bits 26:24, `000`:
//! no access, privileged or not), `SIZE` (bits 5:1, the region is
//! `2^(SIZE+1)` bytes) and `ENABLE` (bit 0). `MPU_CTRL` gets `ENABLE` and
//! `PRIVDEFENA` (the default memory map elsewhere), not `HFNMIENA`.

/// `MPU_CTRL` (`0xE000_ED94`): enabled, with the default memory map as
/// background for privileged code (the firmware runs privileged).
pub const CTRL_ENABLE_PRIVDEFENA: u32 = 1 | 1 << 2;

/// `MPU_RBAR.VALID`: the write also selects the region in bits 3:0.
const RBAR_VALID: u32 = 1 << 4;
/// `MPU_RASR.XN`: no instruction fetches.
const RASR_XN: u32 = 1 << 28;
/// `MPU_RASR.ENABLE`.
const RASR_ENABLE: u32 = 1;

/// The PMSAv6 regions the core has.
pub const REGIONS: u8 = 8;

/// The two register values of one MPU region.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Region {
    /// `MPU_RBAR` (with `VALID` and the region number).
    pub rbar: u32,
    /// `MPU_RASR`.
    pub rasr: u32,
}

/// Region `number`, `size` bytes at `base`, no access and no execution;
/// `None` if PMSAv6 cannot express it (a size that is not a power of two
/// of at least 256 B, a base not aligned to it, a region number the core
/// does not have).
pub const fn no_access(number: u8, base: u32, size: u32) -> Option<Region> {
    if number >= REGIONS || size < 256 || !size.is_power_of_two() || !base.is_multiple_of(size) {
        return None;
    }
    // A region of 2^(SIZE+1) bytes.
    let size_field = size.trailing_zeros() - 1;
    Some(Region {
        rbar: base | RBAR_VALID | number as u32,
        // AP = 000 (no access), TEX/S/C/B = 0, no subregions disabled.
        rasr: RASR_XN | size_field << 1 | RASR_ENABLE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picos_guards() {
        // 8 KiB below SRAM: SIZE = 12 (2^13).
        let low = no_access(0, 0x1FFF_E000, 8 * 1024).unwrap();
        assert_eq!(low.rbar, 0x1FFF_E010);
        assert_eq!(low.rasr, 0x1000_0019);
        // 1 KiB below the handler stack in SRAM5: SIZE = 9 (2^10).
        let high = no_access(1, 0x2004_0C00, 1024).unwrap();
        assert_eq!(high.rbar, 0x2004_0C11);
        assert_eq!(high.rasr, 0x1000_0013);
    }

    #[test]
    fn what_pmsav6_cannot_express() {
        assert!(no_access(0, 0x2000_0000, 128).is_none());
        assert!(no_access(0, 0x2000_0000, 3 * 1024).is_none());
        assert!(no_access(0, 0x2000_0200, 1024).is_none());
        assert!(no_access(8, 0x2000_0000, 1024).is_none());
        assert_eq!(
            no_access(7, 0x2000_0000, 256).map(|r| r.rasr),
            Some(0x1000_000F)
        );
        // 4 GiB would need SIZE = 31; the largest u32 power of two is 2 GiB.
        assert_eq!(
            no_access(0, 0x8000_0000, 0x8000_0000).map(|r| r.rasr),
            Some(0x1000_003D)
        );
    }

    #[test]
    fn ctrl_value() {
        assert_eq!(CTRL_ENABLE_PRIVDEFENA, 0b101);
    }
}

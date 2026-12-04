//! Flash partition plans, shared by the board ports, the program store
//! ([`crate::store`]) and the host-side tests.
//!
//! A plan is built by [`FlashPlan::new`] from a handful of sizes, in a
//! `const` context, so a port can derive a scaled-down plan (QEMU's
//! "flash" is 4 MiB of SSRAM; the host simulator uses 1 MiB) with the same
//! shape and the same compile-time checks as the Pico 2's.
//!
//! ```text
//! offset 0  +---------------------+
//!           | firmware            |  the firmware ELF (vectors, code)
//!           +---------------------+  -- program partition -------------
//!           | slot A              |  bytecode image (XIP, read-only)
//!           +---------------------+
//!           | slot B              |  bytecode image
//!           +---------------------+
//!           | header copy 0       |  one sector
//!           | header copy 1       |  one sector
//!           +---------------------+
//!           | prelude             |  the prelude blob, written with the firmware
//!           +---------------------+  -- end of program partition ------
//!           | littlefs            |  files and modules (later)
//! flash end +---------------------+
//! ```
//!
//! Slots are aligned to the large erase block, every region to a sector.
//! The install scheme that uses the slots and header copies is described in
//! [`crate::store`]; the prelude blob format in [`crate::prelude`].

/// A contiguous flash region, as an offset from the start of flash.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct Region {
    /// Byte offset from the start of flash.
    pub offset: u32,
    /// Length in bytes.
    pub size: u32,
}

impl Region {
    /// One past the last offset of the region.
    pub const fn end(&self) -> u32 {
        self.offset + self.size
    }

    /// The memory-mapped (XIP) address of the first byte, for a flash
    /// mapped at `base`.
    pub const fn xip_addr(&self, base: u32) -> u32 {
        base + self.offset
    }

    /// True when the regions share at least one byte.
    pub const fn overlaps(&self, other: &Region) -> bool {
        self.offset < other.end() && other.offset < self.end()
    }

    /// True when both ends are multiples of `align`.
    pub const fn aligned_to(&self, align: u32) -> bool {
        self.offset.is_multiple_of(align) && self.size.is_multiple_of(align)
    }

    /// True when `offset..offset + len` lies inside the region.
    pub const fn contains(&self, offset: u32, len: u32) -> bool {
        offset >= self.offset && len <= self.size && offset - self.offset <= self.size - len
    }
}

/// A flash partition plan (see the module docs for the picture).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct FlashPlan {
    /// Total flash size.
    pub flash_size: u32,
    /// Smallest erasable unit.
    pub sector: u32,
    /// Large erase block; slots are aligned to it.
    pub block: u32,
    /// Program (write) page.
    pub page: u32,
    /// The firmware.
    pub firmware: Region,
    /// The two image slots (A, B).
    pub slots: [Region; 2],
    /// The two header copies, one sector each.
    pub headers: [Region; 2],
    /// The prelude blob.
    pub prelude: Region,
    /// The rest of flash: littlefs.
    pub littlefs: Region,
}

impl FlashPlan {
    /// Lays out `flash_size` bytes: `firmware` bytes of firmware, two
    /// slots of `slot` bytes, two header sectors, `prelude` bytes for the
    /// prelude, and the rest for littlefs. Call [`validate`](Self::validate)
    /// in a `const` item to check the plan at compile time.
    pub const fn new(
        flash_size: u32,
        firmware: u32,
        slot: u32,
        prelude: u32,
        sector: u32,
        block: u32,
        page: u32,
    ) -> FlashPlan {
        let fw = Region {
            offset: 0,
            size: firmware,
        };
        let a = Region {
            offset: fw.end(),
            size: slot,
        };
        let b = Region {
            offset: a.end(),
            size: slot,
        };
        let h0 = Region {
            offset: b.end(),
            size: sector,
        };
        let h1 = Region {
            offset: h0.end(),
            size: sector,
        };
        let pre = Region {
            offset: h1.end(),
            size: prelude,
        };
        let lfs = Region {
            offset: pre.end(),
            size: flash_size.saturating_sub(pre.end()),
        };
        FlashPlan {
            flash_size,
            sector,
            block,
            page,
            firmware: fw,
            slots: [a, b],
            headers: [h0, h1],
            prelude: pre,
            littlefs: lfs,
        }
    }

    /// The program partition: both slots, the header copies and the
    /// prelude.
    pub const fn program_partition(&self) -> Region {
        Region {
            offset: self.slots[0].offset,
            size: self.prelude.end() - self.slots[0].offset,
        }
    }

    /// Every region, in flash order.
    pub const fn regions(&self) -> [Region; 7] {
        [
            self.firmware,
            self.slots[0],
            self.slots[1],
            self.headers[0],
            self.headers[1],
            self.prelude,
            self.littlefs,
        ]
    }

    /// Checks the plan; panics (at compile time in a `const` item) with
    /// the first problem found.
    pub const fn validate(&self) {
        assert!(
            self.page > 0 && self.sector.is_multiple_of(self.page),
            "sector not a multiple of the page"
        );
        assert!(
            self.block.is_multiple_of(self.sector),
            "block not a multiple of the sector"
        );
        assert!(
            self.prelude.end() <= self.flash_size,
            "program partition past the end of flash"
        );
        let r = self.regions();
        let mut i = 0;
        while i < r.len() {
            assert!(r[i].aligned_to(self.sector), "region not sector aligned");
            assert!(
                r[i].end() <= self.flash_size,
                "region past the end of flash"
            );
            if i > 0 {
                assert!(r[i - 1].end() == r[i].offset, "regions must be contiguous");
            }
            if i < r.len() - 1 {
                assert!(r[i].size > 0, "empty region");
            }
            i += 1;
        }
        assert!(
            self.slots[0].aligned_to(self.block),
            "slot A not block aligned"
        );
        assert!(
            self.slots[1].aligned_to(self.block),
            "slot B not block aligned"
        );
        assert!(
            r[r.len() - 1].end() == self.flash_size,
            "plan must cover the whole flash"
        );
    }
}

/// The Raspberry Pi Pico 2: 4 MiB QSPI flash, 4 KiB sectors, 64 KiB
/// blocks, 256-byte pages. 1 MiB firmware, two 512 KiB slots at
/// `0x100000` and `0x180000`, headers at `0x200000`, a 128 KiB prelude at
/// `0x202000` and 1912 KiB of littlefs from `0x222000`.
pub const RP2350: FlashPlan = FlashPlan::new(
    4 * 1024 * 1024,
    1024 * 1024,
    512 * 1024,
    128 * 1024,
    4 * 1024,
    64 * 1024,
    256,
);
const _: () = RP2350.validate();

/// The Raspberry Pi Pico (RP2040): 2 MiB QSPI flash (W25Q16), with the
/// Pico 2's geometry (ADR 0014 D5). 768 KiB firmware (boot2 in its first
/// 256 bytes), two 256 KiB slots at `0xC0000` and `0x100000`, headers at
/// `0x140000`, a 128 KiB prelude at `0x142000` (the prelude images are
/// chip-neutral: the same blob as the Pico 2's) and 632 KiB of littlefs
/// from `0x162000`.
pub const PICO: FlashPlan = FlashPlan::new(
    2 * 1024 * 1024,
    768 * 1024,
    256 * 1024,
    128 * 1024,
    4 * 1024,
    64 * 1024,
    256,
);
const _: () = PICO.validate();

/// Every ESP board (ADR 0018 D6): the RP2350's 4 MiB plan unchanged. The
/// ESP boot chain (the ESP-IDF 2nd-stage bootloader at `0x0`, the
/// partition table at `0x8000`, the factory app at `0x10000`, at most 960
/// KiB) lies inside "firmware"; the other regions are partitions of an
/// application-defined type (`esp_logic::partitions`). The C6 and C3
/// boards with 8 MB of flash use it too: the rest stays unused in M9.
pub const ESP_4MB: FlashPlan = RP2350;

/// The ESP32-S3 boards (ADR 0018 D6's fallback, taken in step 6: the S3
/// firmware's app image, about 1,060 KB with its prelude, outgrew
/// `ESP_4MB`'s 960 KiB app partition): 8 MiB of flash (every S3 board
/// here has at least 8 MB), a 2 MiB firmware region (an app partition of
/// 1,984 KiB), two 512 KiB slots at `0x200000` and `0x280000`, headers at
/// `0x300000`, a 128 KiB prelude at `0x302000` and 4,984 KiB of littlefs
/// from `0x322000`. The program partition maps from MMU entry 32.
pub const ESP_S3_8MB: FlashPlan = FlashPlan::new(
    8 * 1024 * 1024,
    2 * 1024 * 1024,
    512 * 1024,
    128 * 1024,
    4 * 1024,
    64 * 1024,
    256,
);
const _: () = ESP_S3_8MB.validate();

/// The host simulator and the end-to-end tests: 1 MiB of simulated NOR
/// flash with the Pico 2's geometry and small slots.
pub const SIM: FlashPlan = FlashPlan::new(
    1024 * 1024,
    64 * 1024,
    128 * 1024,
    128 * 1024,
    4 * 1024,
    64 * 1024,
    256,
);
const _: () = SIM.validate();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rp2350_matches_the_documented_plan() {
        let p = RP2350;
        assert_eq!(p.slots[0].offset, 0x10_0000);
        assert_eq!(p.slots[1].offset, 0x18_0000);
        assert_eq!(p.headers[0].offset, 0x20_0000);
        assert_eq!(p.headers[1].offset, 0x20_1000);
        assert_eq!(p.prelude.offset, 0x20_2000);
        assert_eq!(p.littlefs.offset, 0x22_2000);
        assert_eq!(p.littlefs.end(), 0x40_0000);
        assert_eq!(p.program_partition().size, 0x12_2000);
        assert_eq!(p.slots[0].xip_addr(0x1000_0000), 0x1010_0000);
    }

    #[test]
    fn esp_s3_8mb_matches_the_documented_plan() {
        let p = ESP_S3_8MB;
        assert_eq!(p.firmware.size, 0x20_0000);
        assert_eq!(p.slots[0].offset, 0x20_0000);
        assert_eq!(p.slots[1].offset, 0x28_0000);
        assert_eq!(p.headers[0].offset, 0x30_0000);
        assert_eq!(p.prelude.offset, 0x30_2000);
        assert_eq!(p.littlefs.offset, 0x32_2000);
        assert_eq!(p.littlefs.size, 4_984 * 1024);
        assert_eq!(p.littlefs.end(), 0x80_0000);
        // The same slots and prelude as ESP_4MB, 1 MiB further on.
        assert_eq!(p.program_partition().size, ESP_4MB.program_partition().size);
    }

    #[test]
    fn pico_matches_the_documented_plan() {
        let p = PICO;
        assert_eq!(p.firmware.offset, 0);
        assert_eq!(p.firmware.size, 768 * 1024);
        assert_eq!(p.slots[0].offset, 0x0C_0000);
        assert_eq!(p.slots[0].size, 256 * 1024);
        assert_eq!(p.slots[1].offset, 0x10_0000);
        assert_eq!(p.headers[0].offset, 0x14_0000);
        assert_eq!(p.headers[1].offset, 0x14_1000);
        assert_eq!(p.prelude.offset, 0x14_2000);
        assert_eq!(p.prelude.size, 128 * 1024);
        assert_eq!(p.littlefs.offset, 0x16_2000);
        assert_eq!(p.littlefs.size, 632 * 1024);
        assert_eq!(p.littlefs.end(), 0x20_0000);
        // The same prelude region size as the Pico 2's: one blob for both.
        assert_eq!(p.prelude.size, RP2350.prelude.size);
    }

    #[test]
    fn contains_is_overflow_safe() {
        let r = Region {
            offset: 0x1000,
            size: 0x1000,
        };
        assert!(r.contains(0x1000, 0x1000));
        assert!(r.contains(0x1FFF, 1));
        assert!(!r.contains(0x1FFF, 2));
        assert!(!r.contains(0xFFF, 1));
        assert!(!r.contains(u32::MAX, 2));
        assert!(!r.contains(0x1800, u32::MAX));
    }
}

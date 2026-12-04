//! The flash MMU map of the program partition (ADR 0018 D6).
//!
//! At boot the firmware maps the program partition (slot A to the end of
//! the prelude) once, one 64 KiB page per MMU entry, with **entry = flash
//! offset / 64 KiB** and **vaddr = the chip's data window + flash offset**,
//! so `Region::xip_addr(window)` works unchanged. With the 4 MiB plan that
//! is entries 16-34 (19 entries, `0x10_0000`-`0x22_2000`). The app (at
//! most the firmware region less the bootloader and the table: 960 KiB)
//! is mapped by the bootloader from entry 0 and stays below entry 16, so
//! the two never collide. On the S3, PSRAM is mapped after the program
//! partition (esp-hal's `Psram::new` takes the first page after the last
//! valid one), so the map runs first.

use port_common::layout::{FlashPlan, Region};

use crate::chip::{Chip, MMU_PAGE};

/// Where the app partition starts: after the 2nd-stage bootloader
/// (`0x0`) and the partition table (`0x8000`), 64 KiB aligned.
pub const APP_OFFSET: u32 = 0x1_0000;

/// The program partition's MMU map.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct ProgramMap {
    /// First MMU entry.
    pub first: u32,
    /// Number of entries.
    pub count: u32,
    /// Flash offset of the first page.
    pub flash_offset: u32,
    /// Virtual address of the first page (the data window + its offset).
    pub vaddr: u32,
}

impl ProgramMap {
    /// The last entry used.
    pub const fn last(&self) -> u32 {
        self.first + self.count - 1
    }

    /// The virtual address of a region of the plan (inside the map).
    pub const fn xip_addr(&self, chip: Chip, r: Region) -> u32 {
        r.xip_addr(chip.flash_window())
    }
}

/// The app partition of a plan: from [`APP_OFFSET`] to the end of the
/// firmware region.
pub const fn app(plan: &FlashPlan) -> Region {
    Region {
        offset: APP_OFFSET,
        size: plan.firmware.end() - APP_OFFSET,
    }
}

/// The map of `plan`'s program partition on `chip`.
pub const fn program_map(chip: Chip, plan: &FlashPlan) -> ProgramMap {
    let p = plan.program_partition();
    let first = p.offset / MMU_PAGE;
    let end = p.end().div_ceil(MMU_PAGE);
    ProgramMap {
        first,
        count: end - first,
        flash_offset: first * MMU_PAGE,
        vaddr: chip.flash_window() + first * MMU_PAGE,
    }
}

/// The highest MMU entry the app can use. The bootloader maps its
/// segments from entry 0 (each segment at `paddr % 64 KiB == vaddr % 64
/// KiB`, the 0x20 offset of esp-hal's scripts), and esp-hal rounds
/// `.rodata`'s end up to a 64 KiB page before `.text` (the C3's
/// `.rotext_dummy`, the C6's `.text_gap`): the two segments can take one
/// page more than the partition holds, so entries 0 to
/// `ceil(size / 64 KiB)`.
pub const fn app_last_entry(plan: &FlashPlan) -> u32 {
    app(plan).size.div_ceil(MMU_PAGE)
}

/// The last MMU entry PSRAM of `bytes` takes when it is mapped right after
/// the program partition (the S3).
pub const fn psram_last_entry(chip: Chip, plan: &FlashPlan, bytes: u32) -> u32 {
    program_map(chip, plan).last() + bytes.div_ceil(MMU_PAGE)
}

/// The compile-time checks of a plan on a chip (call in a `const`): the
/// app partition is 64 KiB aligned and below the program partition's
/// entries (a 2 MiB firmware region, ADR 0018 D6's `ESP_S3_8MB` fallback,
/// moves the map to entry 32); the program partition is page
/// aligned at its start and fits the chip's MMU.
pub const fn check(chip: Chip, plan: &FlashPlan) {
    let a = app(plan);
    assert!(
        a.offset.is_multiple_of(MMU_PAGE) && a.size.is_multiple_of(4096),
        "the app partition is not 64 KiB aligned with a 4 KiB size"
    );
    let m = program_map(chip, plan);
    assert!(
        plan.program_partition().offset.is_multiple_of(MMU_PAGE),
        "the program partition does not start on an MMU page"
    );
    assert!(
        app_last_entry(plan) < m.first,
        "the app's entries reach the program partition's"
    );
    assert!(
        m.last() < chip.mmu_entries(),
        "the program partition does not fit the MMU"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use port_common::layout;

    /// ADR 0018 D6: entries 16-34, 1,187,840 B from `0x10_0000`.
    #[test]
    fn the_adr_map() {
        let plan = layout::ESP_4MB;
        assert_eq!(plan.program_partition().offset, 0x10_0000);
        assert_eq!(plan.program_partition().size, 1_187_840);
        for c in Chip::ALL {
            let m = program_map(c, &plan);
            assert_eq!((m.first, m.last(), m.count), (16, 34, 19), "{c:?}");
            assert_eq!(m.flash_offset, 0x10_0000);
            assert_eq!(m.vaddr, c.flash_window() + 0x10_0000);
            check(c, &plan);
        }
        assert_eq!(program_map(Chip::Esp32c6, &plan).vaddr, 0x4210_0000);
        assert_eq!(program_map(Chip::Esp32c3, &plan).vaddr, 0x3C10_0000);
        // The slots and the prelude through the window, as
        // `Region::xip_addr` gives them.
        let m = program_map(Chip::Esp32s3, &plan);
        assert_eq!(m.xip_addr(Chip::Esp32s3, plan.slots[1]), 0x3C18_0000);
        assert_eq!(m.xip_addr(Chip::Esp32s3, plan.prelude), 0x3C20_2000);
    }

    #[test]
    fn the_app_stays_below_entry_16() {
        let plan = layout::ESP_4MB;
        assert!(
            app(&plan)
                == Region {
                    offset: 0x1_0000,
                    size: 0xF_0000
                }
        );
        assert_eq!(app(&plan).size, 960 * 1024);
        // 15 pages of rodata and text, plus the page the rounding between
        // them can add.
        assert_eq!(app_last_entry(&plan), 15);
    }

    /// PSRAM after entry 34: 8 MB takes entries 35-162 (`0x3C23_0000`).
    #[test]
    fn psram_after_the_program_partition() {
        let plan = layout::ESP_4MB;
        assert_eq!(psram_last_entry(Chip::Esp32s3, &plan, 8 << 20), 162);
        assert_eq!(
            Chip::Esp32s3.flash_window()
                + (program_map(Chip::Esp32s3, &plan).last() + 1) * MMU_PAGE,
            0x3C23_0000
        );
        assert!(psram_last_entry(Chip::Esp32s3, &plan, 8 << 20) < Chip::Esp32s3.mmu_entries());
    }

    /// The S3 boards' 8 MiB plan (step 6): the map from entry 32 (the app
    /// may take entries 0-31), PSRAM after it on entries 51-178
    /// (`0x3C33_0000`).
    #[test]
    fn the_s3_plan() {
        let plan = layout::ESP_S3_8MB;
        check(Chip::Esp32s3, &plan);
        let m = program_map(Chip::Esp32s3, &plan);
        assert_eq!((m.first, m.last(), m.count), (32, 50, 19));
        assert_eq!(m.vaddr, 0x3C20_0000);
        assert_eq!(app(&plan).size, 1_984 * 1024);
        assert_eq!(app_last_entry(&plan), 31);
        assert_eq!(psram_last_entry(Chip::Esp32s3, &plan, 8 << 20), 178);
        assert_eq!(
            Chip::Esp32s3.flash_window() + (m.last() + 1) * MMU_PAGE,
            0x3C33_0000
        );
    }

    #[test]
    fn other_plans() {
        // ADR 0018 D6's S3 fallback: a 2 MiB firmware region; the app ends
        // at entry 31 at most, the map starts at 32.
        let big = layout::FlashPlan::new(8 << 20, 2 << 20, 512 << 10, 128 << 10, 4096, 65536, 256);
        check(Chip::Esp32s3, &big);
        assert_eq!(app_last_entry(&big), 31);
        assert_eq!(program_map(Chip::Esp32s3, &big).first, 32);
        // The C3's 128 entries cannot hold a program partition past 8 MiB.
        let far = layout::FlashPlan::new(16 << 20, 1 << 20, 4 << 20, 128 << 10, 4096, 65536, 256);
        let r = std::panic::catch_unwind(|| check(Chip::Esp32c3, &far));
        assert!(r.is_err());
    }
}

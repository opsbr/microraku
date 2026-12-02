// Memory layout of the Pico 2 (RP2350A, 4 MiB QSPI flash, 520 KiB SRAM).
//
// This file is the single source of truth for the flash partition plan: the
// firmware includes it as `mod layout`, and `build.rs` includes it too and
// generates `memory.x` from it, so the linker's FLASH region and the runtime
// partition constants cannot drift apart. It must therefore stay plain
// `const`/`struct` items with no inner attributes, `use` of crate items, or
// `core::fmt`.
//
// Flash (offsets from the start of flash; XIP address = XIP_BASE + offset):
//
//   0x000000 +-------------------------+
//            | FIRMWARE        1 MiB   |  this ELF: vectors, IMAGE_DEF, code
//   0x100000 +-------------------------+  -- program partition --------------
//            | PROGRAM_SLOTS[0] 512 KiB|  bytecode image A (XIP, read-only)
//   0x180000 +-------------------------+
//            | PROGRAM_SLOTS[1] 512 KiB|  bytecode image B
//   0x200000 +-------------------------+
//            | PROGRAM_HEADER   8 KiB  |  two header copies, one per sector
//   0x202000 +-------------------------+  -- end of program partition -------
//            | LITTLEFS      2040 KiB  |  files and modules
//   0x400000 +-------------------------+
//
// Power-loss-safe install (docs/design.md, "Flash layout"): a new image is
// written to the slot the current header does not name, verified, and only
// then made current by writing a header with a higher sequence number into the
// header sector that holds the *older* copy. At boot the valid header copy
// (checksum OK) with the highest sequence wins. An interrupted install leaves
// the old header copy, and so the old image, current. The header format
// itself belongs to the `bytecode` crate.
//
// Image slots start on 64 KiB boundaries, so erasing one uses fast block
// erases; every region is at least sector (4 KiB) aligned.

/// Start of the XIP-mapped flash window (cached, Secure alias).
pub const XIP_BASE: u32 = 0x1000_0000;
/// Total flash on the Pico 2.
pub const FLASH_SIZE: u32 = 4 * 1024 * 1024;
/// Smallest erasable unit of the QSPI flash.
pub const SECTOR_SIZE: u32 = 4 * 1024;
/// Large erase block; image slots are aligned to it.
pub const BLOCK_SIZE: u32 = 64 * 1024;

/// Start of the main SRAM (SRAM0-7, striped).
pub const RAM_BASE: u32 = 0x2000_0000;
/// Main SRAM: stack, statics, heap and RAM-placed code.
pub const RAM_SIZE: u32 = 512 * 1024;
/// SRAM8 (4 KiB scratch bank, a.k.a. SRAM4 in the RP2040 naming used by
/// embassy's examples); reserved for core 1's stack.
pub const SCRATCH_X_BASE: u32 = 0x2008_0000;
/// SRAM9 (4 KiB scratch bank); reserved.
pub const SCRATCH_Y_BASE: u32 = 0x2008_1000;
/// Size of each scratch bank.
pub const SCRATCH_SIZE: u32 = 4 * 1024;

/// A contiguous flash region, as an offset from the start of flash.
#[derive(Clone, Copy, PartialEq, Eq)]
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

    /// XIP (memory-mapped, read-only) address of the first byte.
    pub const fn xip_addr(&self) -> u32 {
        XIP_BASE + self.offset
    }

    /// True when the regions share at least one byte.
    pub const fn overlaps(&self, other: &Region) -> bool {
        self.offset < other.end() && other.offset < self.end()
    }

    /// True when both ends are multiples of `align`.
    pub const fn aligned_to(&self, align: u32) -> bool {
        self.offset.is_multiple_of(align) && self.size.is_multiple_of(align)
    }
}

/// The firmware image (this ELF). The linker's FLASH region is exactly this.
pub const FIRMWARE: Region = Region {
    offset: 0,
    size: 1024 * 1024,
};

/// The two bytecode image slots of the program partition (A, B).
pub const PROGRAM_SLOTS: [Region; 2] = [
    Region {
        offset: FIRMWARE.end(),
        size: 512 * 1024,
    },
    Region {
        offset: FIRMWARE.end() + 512 * 1024,
        size: 512 * 1024,
    },
];

/// Two copies of the program header, one per sector (see the install scheme
/// above).
pub const PROGRAM_HEADER: Region = Region {
    offset: PROGRAM_SLOTS[1].end(),
    size: 2 * SECTOR_SIZE,
};

/// The whole program partition: both slots plus the header.
pub const PROGRAM_PARTITION: Region = Region {
    offset: PROGRAM_SLOTS[0].offset,
    size: PROGRAM_HEADER.end() - PROGRAM_SLOTS[0].offset,
};

/// littlefs: files and modules, loaded into RAM (or installed into a program
/// slot) before they run. Block size = `SECTOR_SIZE`.
pub const LITTLEFS: Region = Region {
    offset: PROGRAM_PARTITION.end(),
    size: FLASH_SIZE - PROGRAM_PARTITION.end(),
};

/// Every partition, in flash order.
pub const PARTITIONS: [Region; 5] = [
    FIRMWARE,
    PROGRAM_SLOTS[0],
    PROGRAM_SLOTS[1],
    PROGRAM_HEADER,
    LITTLEFS,
];

// Compile-time checks: the plan tiles the flash exactly, without gaps or
// overlaps, and every region is erasable on its own.
const _: () = {
    let mut i = 0;
    while i < PARTITIONS.len() {
        let r = PARTITIONS[i];
        assert!(r.size > 0, "empty partition");
        assert!(r.aligned_to(SECTOR_SIZE), "partition not sector aligned");
        assert!(r.end() <= FLASH_SIZE, "partition past the end of flash");
        if i > 0 {
            assert!(
                PARTITIONS[i - 1].end() == r.offset,
                "partitions must be contiguous and in order"
            );
            assert!(!PARTITIONS[i - 1].overlaps(&r), "partitions overlap");
        }
        i += 1;
    }
    assert!(PARTITIONS[0].offset == 0, "flash plan must start at 0");
    assert!(
        PARTITIONS[PARTITIONS.len() - 1].end() == FLASH_SIZE,
        "flash plan must cover the whole flash"
    );
    assert!(PROGRAM_SLOTS[0].aligned_to(BLOCK_SIZE));
    assert!(PROGRAM_SLOTS[1].aligned_to(BLOCK_SIZE));
    assert!(PROGRAM_SLOTS[0].size == PROGRAM_SLOTS[1].size);
    assert!(PROGRAM_HEADER.size == 2 * SECTOR_SIZE);
};

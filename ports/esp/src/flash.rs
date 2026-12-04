//! [`EspFlash`]: the `port_common::flash::Flash` the program store writes
//! through, over esp-storage (ADR 0018 D6).
//!
//! - **The MMU map** ([`EspFlash::map_program_partition`], once at boot):
//!   the program partition (slot A to the end of the prelude region,
//!   `esp_logic::mmu::program_map`: entries 16-34 with the 4 MiB plan, 32-50
//!   with the S3's 8 MiB one) is
//!   mapped into the chip's data window with **vaddr = window + flash
//!   offset**, so `Region::xip_addr(window)` works unchanged. The entries
//!   are written and their range invalidated from RAM in a critical
//!   section, as every invalidation is (no flash code may run while a chip
//!   turns its cache off to invalidate). The C6 writes
//!   its MMU through SPI0's `MMU_ITEM_INDEX`/`MMU_ITEM_CONTENT`, the C3
//!   and the S3 through the `MMU_TABLE` block (esp-storage 0.10's own
//!   routine, which is crate-private; the S3's entries have a 14-bit page
//!   and an `ACCESS_SPIRAM` bit, cleared for flash). An entry already in
//!   use, or an MMU page size other than 64 KiB, refuses to start. On the
//!   S3 (its 8 MiB plan: entries 32-50) the map runs before PSRAM is set
//!   up: esp-hal maps PSRAM after the last valid entry, so it lands on
//!   entries 51-178 (ADR 0018 D6).
//! - **Erase and program** run esp-storage's ROM `esp_rom_spiflash_*` calls
//!   from RAM inside a critical section (its default `critical-section`
//!   feature). esp-storage does not touch the cache, so after every write
//!   to a mapped range the firmware **refreshes** exactly the pages it
//!   touched ([`refresh`]): each page's MMU entry is written invalid and
//!   then valid again, and the range is invalidated (`Cache_Invalidate_Addr`,
//!   the mask ROM's; never a whole-cache invalidate, which on the S3 would
//!   throw away PSRAM heap lines). The invalidation is what the chips need
//!   (ADR 0018 D6); the rewrite of the entries is what Espressif's QEMU
//!   needs: its cache model copies a 64 KiB page from the flash image when
//!   an MMU entry changes and treats the cache-sync registers as no-ops
//!   (`hw/misc/esp32s3_cache.c`, `esp32s3_write_mmu_value`), so without it
//!   an install on the `esp32c3-qemu` and `esp32s3-qemu` lanes read the
//!   erased slot through the view and was refused (measured in step 6).
//!   On a chip it is ESP-IDF's own way to change a mapping (with the
//!   cache invalidated after), from RAM with interrupts off.
//! - **A stale cache is made loud** ([`Flash::mapped_shows`]): before the
//!   store commits an install it computes the slot's CRC-32 through the
//!   mapped view; a mismatch refuses the program ("the flash cache still
//!   shows the old program: reset the board") instead of running the old
//!   one. On Espressif's QEMU it caught the stale copy above; on the chips
//!   only tier 2's re-install test exercises it (UNVERIFIED).
//! - **Writes are confined to the program slots and header copies** of
//!   the flash plan. Write buffers are on the stack, in internal RAM: a
//!   program's bytes are copied there before the ROM routine runs, so no
//!   flash operation reads PSRAM. Reads into a buffer in PSRAM (a
//!   `gc-psram` build) go through a stack buffer too ([`set_psram`]):
//!   while SPI1 drives the flash, a PSRAM line fill on SPI0 would contend
//!   for the shared MSPI bus, whose arbitration is UNVERIFIED (ADR 0018
//!   D6: ESP-IDF turns the cache off during flash operations).
//! - **The prelude** is the app's own copy (`crate::prelude`): `mapped` of
//!   the plan's prelude region returns it. The `mr_prelude` partition stays
//!   reserved.
//! - **The partition table** ([`EspFlash::partition_table_is_ours`]): the
//!   table at `0x8000` must be the plan's (`esp_logic::partitions::matches`).

use esp_hal::peripherals::FLASH;
use esp_logic::mmu::{self, ProgramMap};
use esp_logic::partitions;
use esp_storage::FlashStorage;
use port_common::flash::{Flash, FlashError};
use port_common::layout::FlashPlan;

use crate::CHIP;

/// The chip's data window (`vaddr = WINDOW + flash offset`).
const WINDOW: u32 = CHIP.flash_window();

/// The flash MMU's page.
const PAGE: u32 = esp_logic::chip::MMU_PAGE;

/// PSRAM's mapped range (base, length), once `crate::chip::psram_heap`
/// set it up (`gc-psram`); empty otherwise.
#[cfg(feature = "gc-psram")]
static PSRAM: [core::sync::atomic::AtomicU32; 2] = [
    core::sync::atomic::AtomicU32::new(0),
    core::sync::atomic::AtomicU32::new(0),
];

/// Records PSRAM's mapped range, so flash reads into it bounce through
/// internal RAM.
#[cfg(feature = "gc-psram")]
pub fn set_psram(base: u32, len: u32) {
    use core::sync::atomic::Ordering;
    PSRAM[0].store(base, Ordering::Relaxed);
    PSRAM[1].store(len, Ordering::Relaxed);
}

/// Whether any byte of `buf` lies in PSRAM.
#[cfg(feature = "gc-psram")]
fn in_psram(buf: &[u8]) -> bool {
    use core::sync::atomic::Ordering;
    let base = PSRAM[0].load(Ordering::Relaxed) as usize;
    let len = PSRAM[1].load(Ordering::Relaxed) as usize;
    let start = buf.as_ptr() as usize;
    len > 0 && start < base + len && start + buf.len() > base
}

unsafe extern "C" {
    /// The mask ROM's cache invalidation of a virtual address range
    /// (`esp32c6.rom.ld`, `esp32c3.rom.ld`, `esp32s3.rom.ld`; kept by `ld/rom-functions-*.x`).
    fn Cache_Invalidate_Addr(addr: u32, size: u32);
}

/// Refreshes the view of `len` bytes at flash `offset` after a write (see
/// the module docs): rewrites the MMU entries of the pages they touch
/// (invalid, then the same page again: the map is identity, entry =
/// offset / 64 KiB) and invalidates their cache lines, in a critical
/// section, from RAM: some chips turn the cache off to invalidate it
/// (esp-storage 0.10 calls the routine the same way), and no code in
/// flash, an interrupt handler's included, may run meanwhile, nor may
/// anything read the pages while their entries are invalid.
fn refresh(offset: u32, len: u32) {
    let first = offset / PAGE;
    let count = (offset + len).div_ceil(PAGE) - first;
    critical_section::with(|_| refresh_in_ram(first, count, WINDOW + offset, len));
}

/// [`refresh`]'s body, in `.rwtext`.
#[esp_hal::ram]
fn refresh_in_ram(first: u32, count: u32, vaddr: u32, len: u32) {
    for i in first..first + count {
        chip_mmu::set_invalid(i);
        chip_mmu::set_entry(i, i);
    }
    // SAFETY: a ROM routine that drops cache lines of a virtual range; the
    // range lies in the mapped program partition (the callers check).
    unsafe { Cache_Invalidate_Addr(vaddr, len) }
}

/// Writes MMU entries `first..first + count` to flash pages `page..` and
/// invalidates their virtual range, from RAM, inside the caller's
/// critical section (as ESP-IDF maps with caches and interrupts off).
#[esp_hal::ram]
fn map_in_ram(first: u32, page: u32, count: u32, vaddr: u32) {
    for i in 0..count {
        chip_mmu::set_entry(first + i, page + i);
    }
    // SAFETY: as in `invalidate_in_ram`, over the entries just written.
    unsafe { Cache_Invalidate_Addr(vaddr, count * PAGE) }
}

/// The board's flash.
pub struct EspFlash {
    storage: FlashStorage<'static>,
    plan: FlashPlan,
    map: ProgramMap,
}

impl EspFlash {
    /// The flash, writable only inside `plan`'s slots and header copies.
    pub fn new(flash: FLASH<'static>, plan: FlashPlan) -> EspFlash {
        EspFlash {
            storage: FlashStorage::new(flash),
            plan,
            map: mmu::program_map(CHIP, &plan),
        }
    }

    /// Maps the program partition (see the module docs); `Err` is the
    /// refusal's sentence.
    pub fn map_program_partition(&mut self) -> Result<(), &'static str> {
        let m = self.map;
        if chip_mmu::page_size() != PAGE {
            return Err("the flash MMU does not use 64 KiB pages: flash the release image");
        }
        for i in 0..m.count {
            let entry = m.first + i;
            let page = m.flash_offset / PAGE + i;
            match chip_mmu::entry(entry) {
                None => {}
                Some(p) if p == page => {}
                Some(_) => return Err("the flash cache map is taken: flash the release image"),
            }
        }
        critical_section::with(|_| {
            map_in_ram(m.first, m.flash_offset / PAGE, m.count, WINDOW + m.flash_offset)
        });
        Ok(())
    }

    /// Whether the partition table on flash is the plan's.
    pub fn partition_table_is_ours(&mut self) -> bool {
        let mut table = alloc::vec![0u8; partitions::TABLE_LEN];
        self.storage
            .read(partitions::TABLE_OFFSET, &mut table)
            .is_ok()
            && partitions::matches(&table, &self.plan)
    }

    /// Writes must stay inside the program slots and header copies.
    fn writable(&self, offset: u32, len: u32) -> Result<(), FlashError> {
        let p = &self.plan;
        let ok = [p.slots[0], p.slots[1], p.headers[0], p.headers[1]]
            .iter()
            .any(|r| r.contains(offset, len));
        if ok {
            Ok(())
        } else {
            Err(FlashError::OutOfRange)
        }
    }

    /// Whether `len` bytes at `offset` lie in the mapped program partition.
    fn in_map(&self, offset: u32, len: u32) -> bool {
        let start = self.map.flash_offset;
        let end = start + self.map.count * PAGE;
        offset >= start && offset.checked_add(len).is_some_and(|e| e <= end)
    }
}

/// A program buffer: one flash page plus the word alignment's slack, word
/// aligned (esp-storage then writes straight from it, without its 4 KiB
/// stack buffer).
#[repr(C, align(4))]
struct PageBuf([u8; 264]);

impl Flash for EspFlash {
    fn sector_size(&self) -> u32 {
        self.plan.sector
    }

    fn page_size(&self) -> u32 {
        self.plan.page
    }

    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), FlashError> {
        let len = u32::try_from(buf.len()).map_err(|_| FlashError::OutOfRange)?;
        if offset
            .checked_add(len)
            .is_none_or(|e| e > self.plan.flash_size)
        {
            return Err(FlashError::OutOfRange);
        }
        #[cfg(feature = "gc-psram")]
        if in_psram(buf) {
            // Through a stack buffer (see the module docs).
            let mut bounce = PageBuf([0; 264]);
            let mut at = 0;
            while at < buf.len() {
                let n = (buf.len() - at).min(256);
                self.storage
                    .read(offset + at as u32, &mut bounce.0[..n])
                    .map_err(|_| FlashError::Device)?;
                buf[at..at + n].copy_from_slice(&bounce.0[..n]);
                at += n;
            }
            return Ok(());
        }
        self.storage
            .read(offset, buf)
            .map_err(|_| FlashError::Device)
    }

    fn erase(&mut self, offset: u32, len: u32) -> Result<(), FlashError> {
        if !offset.is_multiple_of(self.plan.sector) || !len.is_multiple_of(self.plan.sector) {
            return Err(FlashError::Misaligned);
        }
        self.writable(offset, len)?;
        let end = offset.checked_add(len).ok_or(FlashError::OutOfRange)?;
        let r = self
            .storage
            .erase(offset, end)
            .map_err(|_| FlashError::Device);
        if self.in_map(offset, len) {
            refresh(offset, len);
        }
        r
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError> {
        let len = u32::try_from(data.len()).map_err(|_| FlashError::OutOfRange)?;
        if len == 0 {
            return Ok(());
        }
        let page = self.plan.page;
        if offset / page != (offset + len - 1) / page || page as usize + 8 > 264 {
            return Err(FlashError::Misaligned);
        }
        self.writable(offset, len)?;
        // Word-aligned start and length, padded with 0xFF, which leaves
        // those NOR bytes unchanged.
        let start = offset & !3;
        let end = (offset + len + 3) & !3;
        let mut buf = PageBuf([0xFF; 264]);
        let at = (offset - start) as usize;
        buf.0[at..at + data.len()].copy_from_slice(data);
        let r = self
            .storage
            .write_nor(start, &buf.0[..(end - start) as usize])
            .map_err(|_| FlashError::Device);
        if self.in_map(start, end - start) {
            refresh(start, end - start);
        }
        r
    }

    fn mapped(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
        let prelude = crate::prelude::blob();
        if offset == self.plan.prelude.offset && !prelude.is_empty() {
            return (len as usize >= prelude.len() && len <= self.plan.prelude.size)
                .then_some(prelude);
        }
        if !self.in_map(offset, len) {
            return None;
        }
        // SAFETY: the program partition is mapped read-only at
        // WINDOW + offset for the program's life, and the range is inside
        // it. Its contents change only through `erase`/`program`, and the
        // board runtime drops every slice of a range (and the VM holding
        // it) before writing it (the `Flash::mapped` contract).
        Some(unsafe { core::slice::from_raw_parts((WINDOW + offset) as *const u8, len as usize) })
    }

    fn mapped_shows(&self, offset: u32, len: u32, crc: u32) -> bool {
        self.mapped(offset, len)
            .is_some_and(|b| port_common::crc32::crc32(b) == crc)
    }
}

/// The C6's flash MMU: SPI0's `MMU_ITEM_INDEX` selects an entry,
/// `MMU_ITEM_CONTENT` holds its page (`PADDR`) and `VALID`; the page size
/// is `MMU_POWER_CTRL.SPI_MMU_PAGE_SIZE` (0: 64 KiB).
#[cfg(feature = "esp32c6")]
mod chip_mmu {
    use esp_hal::peripherals::SPI0;

    /// The MMU page size, bytes.
    pub fn page_size() -> u32 {
        0x1_0000
            >> SPI0::regs()
                .mmu_power_ctrl()
                .read()
                .spi_mmu_page_size()
                .bits()
    }

    /// The flash page an entry maps, if it is valid.
    pub fn entry(i: u32) -> Option<u32> {
        let spi0 = SPI0::regs();
        // SAFETY: selects an entry below the chip's count.
        spi0.mmu_item_index()
            .write(|w| unsafe { w.mmu_item_index().bits(i) });
        let e = spi0.mmu_item_content().read();
        e.valid().bit_is_set().then(|| u32::from(e.paddr().bits()))
    }

    /// Marks entry `i` invalid.
    #[inline(always)]
    pub fn set_invalid(i: u32) {
        let spi0 = SPI0::regs();
        // SAFETY: as in `entry`; an all-zero content is an invalid entry.
        spi0.mmu_item_index()
            .write(|w| unsafe { w.mmu_item_index().bits(i) });
        spi0.mmu_item_content().write(|w| unsafe { w.bits(0) });
    }

    /// Maps entry `i` to flash page `page` (not encrypted: the boards do
    /// not use flash encryption).
    #[inline(always)]
    pub fn set_entry(i: u32, page: u32) {
        let spi0 = SPI0::regs();
        // SAFETY: as in `entry`; the content is a page number and the valid
        // bit.
        spi0.mmu_item_index()
            .write(|w| unsafe { w.mmu_item_index().bits(i) });
        spi0.mmu_item_content().write(|w| {
            unsafe { w.paddr().bits(page as u16) };
            w.valid().set_bit()
        });
    }
}

/// The S3's flash MMU: the `MMU_TABLE` block, one word per entry (`PADDR`
/// in bits 0-13, `INVALID` bit 14, `ACCESS_SPIRAM` bit 15: a PSRAM page);
/// the page size is fixed at 64 KiB. I and D share one entry space
/// (`esp32s3` 0.36.0, esp-storage 0.10's `table` routine).
#[cfg(feature = "esp32s3")]
mod chip_mmu {
    use esp_hal::peripherals::MMU_TABLE;

    /// The MMU page size, bytes.
    pub fn page_size() -> u32 {
        0x1_0000
    }

    /// The flash page an entry maps, if it is a valid flash entry (a PSRAM
    /// entry counts as taken: `Some` of a page no flash map wants).
    pub fn entry(i: u32) -> Option<u32> {
        let e = MMU_TABLE::regs().entry(i as usize).read();
        if e.invalid().bit_is_set() {
            None
        } else if e.access_spiram().bit_is_set() {
            Some(u32::MAX)
        } else {
            Some(u32::from(e.paddr().bits()))
        }
    }

    /// Marks entry `i` invalid.
    #[inline(always)]
    pub fn set_invalid(i: u32) {
        MMU_TABLE::regs()
            .entry(i as usize)
            .write(|w| w.invalid().set_bit());
    }

    /// Maps entry `i` to flash page `page`.
    #[inline(always)]
    pub fn set_entry(i: u32, page: u32) {
        MMU_TABLE::regs().entry(i as usize).write(|w| {
            // SAFETY: a page number of the 8 MiB plan (< 2^14).
            unsafe { w.paddr().bits(page as u16) };
            w.invalid().clear_bit();
            w.access_spiram().clear_bit()
        });
    }
}

/// The C3's flash MMU: the `MMU_TABLE` block, one word per entry (`PADDR`,
/// `INVALID`); the page size is fixed at 64 KiB.
#[cfg(feature = "esp32c3")]

mod chip_mmu {
    use esp_hal::peripherals::MMU_TABLE;

    /// The MMU page size, bytes.
    pub fn page_size() -> u32 {
        0x1_0000
    }

    /// The flash page an entry maps, if it is valid.
    pub fn entry(i: u32) -> Option<u32> {
        let e = MMU_TABLE::regs().entry(i as usize).read();
        (!e.invalid().bit_is_set()).then(|| u32::from(e.paddr().bits()))
    }

    /// Marks entry `i` invalid.
    #[inline(always)]
    pub fn set_invalid(i: u32) {
        MMU_TABLE::regs()
            .entry(i as usize)
            .write(|w| w.invalid().set_bit());
    }

    /// Maps entry `i` to flash page `page`.
    #[inline(always)]
    pub fn set_entry(i: u32, page: u32) {
        MMU_TABLE::regs().entry(i as usize).write(|w| {
            // SAFETY: a page number of the 4 MiB plan (< 256).
            unsafe { w.paddr().bits(page as u8) };
            w.invalid().clear_bit()
        });
    }
}

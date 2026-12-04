//! [`MemFlash`]: NOR flash over a memory region (ADR 0017 D5), with the
//! geometry of `port_common::layout::SIM` (1 MiB, 4 KiB sectors, 256-byte
//! pages). In the wasm module the region is a zero-initialised static
//! (no file size, not on the Rust heap: D7), set to the given flash image
//! or erased with the prelude written at boot.
//!
//! The page keeps a mirror of the flash, so a power cycle keeps the
//! installed program, as a real board's flash does: every sector an erase
//! or a program touched is marked dirty, and [`MemFlash::take_log`] hands
//! out the dirty sectors' current contents (`mr_flash_log`). A sector's
//! contents after its operations are what the operations amount to, so
//! the log needs no allocation and never grows past the flash's size.

use port_common::flash::{Flash, FlashError};
use port_common::layout::SIM;

/// The flash's size: [`SIM`]'s.
pub const FLASH_SIZE: usize = SIM.flash_size as usize;
/// Erase granularity: [`SIM`]'s.
pub const SECTOR: usize = SIM.sector as usize;
/// Program page: [`SIM`]'s.
pub const PAGE: usize = SIM.page as usize;
const SECTORS: usize = FLASH_SIZE / SECTOR;
/// Bytes of one [`MemFlash::take_log`] record's header (offset, length).
pub const LOG_HEADER: usize = 8;

/// NOR flash over a `'static` region.
pub struct MemFlash {
    mem: *mut u8,
    /// Sectors erased or programmed since the last [`take_log`](Self::take_log).
    dirty: [u64; SECTORS / 64],
}

// SAFETY: `mem` is a region handed over for the program's life; only this
// value writes it (through `&mut self`), so moving it moves that ownership.
unsafe impl Send for MemFlash {}

impl MemFlash {
    /// The flash over `mem` (exactly [`FLASH_SIZE`] bytes), as it is: the
    /// caller fills it (an image of a flash, or [`erased`](Self::erased)).
    ///
    /// # Panics
    ///
    /// If `mem` is not [`FLASH_SIZE`] bytes.
    pub fn new(mem: &'static mut [u8]) -> MemFlash {
        assert_eq!(
            mem.len(),
            FLASH_SIZE,
            "a flash region of {FLASH_SIZE} bytes"
        );
        MemFlash {
            mem: mem.as_mut_ptr(),
            dirty: [0; SECTORS / 64],
        }
    }

    /// The flash over `mem`, erased, with `prelude` (may be empty) written
    /// at [`SIM`]'s prelude region, as a firmware's image carries it.
    ///
    /// # Panics
    ///
    /// If `mem` is not [`FLASH_SIZE`] bytes, or the prelude does not fit
    /// its region (`build.rs` checks it).
    pub fn erased(mem: &'static mut [u8], prelude: &[u8]) -> MemFlash {
        assert!(
            prelude.len() <= SIM.prelude.size as usize,
            "prelude too large"
        );
        mem.fill(0xFF);
        let o = SIM.prelude.offset as usize;
        mem[o..o + prelude.len()].copy_from_slice(prelude);
        MemFlash::new(mem)
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `mem` points to FLASH_SIZE bytes owned by this flash for
        // the program's life; writes happen only through `&mut self`.
        unsafe { core::slice::from_raw_parts(self.mem, FLASH_SIZE) }
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in `bytes`; `&mut self` makes this the only access.
        unsafe { core::slice::from_raw_parts_mut(self.mem, FLASH_SIZE) }
    }

    /// The whole flash.
    pub fn contents(&self) -> &[u8] {
        self.bytes()
    }

    fn mark(&mut self, offset: usize, len: usize) {
        if len == 0 {
            return;
        }
        for s in offset / SECTOR..=(offset + len - 1) / SECTOR {
            self.dirty[s / 64] |= 1 << (s % 64);
        }
    }

    /// Writes the dirty sectors into `out` as records (offset `u32` LE,
    /// length `u32` LE, then the sector's bytes), as many whole records as
    /// fit, and forgets those; returns the bytes written (0: nothing
    /// dirty, or `out` smaller than one record). Applying the records in
    /// order to a copy of the flash makes it equal to this one.
    pub fn take_log(&mut self, out: &mut [u8]) -> usize {
        let mut n = 0;
        for s in 0..SECTORS {
            if self.dirty[s / 64] & (1 << (s % 64)) == 0 {
                continue;
            }
            if out.len() - n < LOG_HEADER + SECTOR {
                break;
            }
            let off = s * SECTOR;
            out[n..n + 4].copy_from_slice(&(off as u32).to_le_bytes());
            out[n + 4..n + 8].copy_from_slice(&(SECTOR as u32).to_le_bytes());
            out[n + 8..n + 8 + SECTOR].copy_from_slice(&self.bytes()[off..off + SECTOR]);
            n += LOG_HEADER + SECTOR;
            self.dirty[s / 64] &= !(1 << (s % 64));
        }
        n
    }

    /// Marks `len` bytes from `offset` as written, so the next
    /// [`take_log`](Self::take_log) hands them out although no operation
    /// touched them: `mr_boot` marks the prelude of an erased flash, so
    /// the page's mirror (which starts erased, all 0xFF) receives it and a
    /// power cycle can boot from the mirror alone.
    pub fn mark_written(&mut self, offset: usize, len: usize) {
        let len = len.min(FLASH_SIZE.saturating_sub(offset));
        self.mark(offset, len);
    }

    /// Dirty sectors not yet taken.
    pub fn dirty_sectors(&self) -> usize {
        self.dirty.iter().map(|w| w.count_ones() as usize).sum()
    }

    fn range(offset: u32, len: usize) -> Result<usize, FlashError> {
        let o = offset as usize;
        match o.checked_add(len) {
            Some(end) if end <= FLASH_SIZE => Ok(o),
            _ => Err(FlashError::OutOfRange),
        }
    }
}

impl Flash for MemFlash {
    fn sector_size(&self) -> u32 {
        SECTOR as u32
    }

    fn page_size(&self) -> u32 {
        PAGE as u32
    }

    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), FlashError> {
        let o = Self::range(offset, buf.len())?;
        buf.copy_from_slice(&self.bytes()[o..o + buf.len()]);
        Ok(())
    }

    fn erase(&mut self, offset: u32, len: u32) -> Result<(), FlashError> {
        let len = len as usize;
        let o = Self::range(offset, len)?;
        if !o.is_multiple_of(SECTOR) || !len.is_multiple_of(SECTOR) {
            return Err(FlashError::Misaligned);
        }
        self.bytes_mut()[o..o + len].fill(0xFF);
        self.mark(o, len);
        Ok(())
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError> {
        let o = Self::range(offset, data.len())?;
        if !data.is_empty() && o / PAGE != (o + data.len() - 1) / PAGE {
            return Err(FlashError::Misaligned);
        }
        for (b, d) in self.bytes_mut()[o..o + data.len()].iter_mut().zip(data) {
            *b &= *d;
        }
        self.mark(o, data.len());
        Ok(())
    }

    fn mapped(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
        let o = Self::range(offset, len as usize).ok()?;
        // SAFETY: the region lives for the program's life; the `Flash`
        // contract makes callers drop mapped slices before writing the
        // range.
        Some(unsafe { core::slice::from_raw_parts(self.mem.add(o), len as usize) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region() -> &'static mut [u8] {
        Box::leak(vec![0u8; FLASH_SIZE].into_boxed_slice())
    }

    #[test]
    fn nor_rules() {
        let mut f = MemFlash::erased(region(), b"PRELUDE");
        let p = SIM.prelude.offset;
        let mut b = [0u8; 7];
        f.read(p, &mut b).unwrap();
        assert_eq!(&b, b"PRELUDE");
        assert_eq!(f.dirty_sectors(), 0, "the boot image is not an operation");
        // Programming clears bits only.
        f.program(0, &[0x0F, 0xF0]).unwrap();
        f.program(0, &[0xFF, 0x3C]).unwrap();
        let mut b = [0u8; 3];
        f.read(0, &mut b).unwrap();
        assert_eq!(b, [0x0F, 0x30, 0xFF]);
        // An erase sets a whole sector to 0xFF.
        f.erase(0, SECTOR as u32).unwrap();
        f.read(0, &mut b).unwrap();
        assert_eq!(b, [0xFF; 3]);
        // Alignment and range.
        assert_eq!(f.erase(1, SECTOR as u32), Err(FlashError::Misaligned));
        assert_eq!(f.erase(0, 100), Err(FlashError::Misaligned));
        assert_eq!(
            f.program(PAGE as u32 - 1, &[0, 0]),
            Err(FlashError::Misaligned)
        );
        assert_eq!(
            f.program(FLASH_SIZE as u32 - 1, &[0, 0]),
            Err(FlashError::OutOfRange)
        );
        assert_eq!(f.read(u32::MAX, &mut b), Err(FlashError::OutOfRange));
        assert!(f.mapped(FLASH_SIZE as u32 - 2, 4).is_none());
        assert_eq!(f.mapped(p, 7), Some(&b"PRELUDE"[..]));
    }

    #[test]
    fn the_log_rebuilds_a_mirror() {
        let mut f = MemFlash::erased(region(), b"P");
        let mut mirror = f.contents().to_vec();
        f.erase(SECTOR as u32 * 3, SECTOR as u32 * 2).unwrap();
        f.program(SECTOR as u32 * 3 + 10, &[1, 2, 3]).unwrap();
        f.program(SECTOR as u32 * 200, &[0]).unwrap();
        assert_eq!(f.dirty_sectors(), 3);
        // Too small for one record: nothing.
        let mut small = vec![0u8; SECTOR];
        assert_eq!(f.take_log(&mut small), 0);
        // Room for two records: two, then the third.
        let mut buf = vec![0u8; 2 * (LOG_HEADER + SECTOR) + 5];
        let apply = |buf: &[u8], n: usize, mirror: &mut Vec<u8>| {
            let mut i = 0;
            while i < n {
                let off = u32::from_le_bytes(buf[i..i + 4].try_into().unwrap()) as usize;
                let len = u32::from_le_bytes(buf[i + 4..i + 8].try_into().unwrap()) as usize;
                mirror[off..off + len].copy_from_slice(&buf[i + 8..i + 8 + len]);
                i += 8 + len;
            }
            assert_eq!(i, n);
        };
        let n = f.take_log(&mut buf);
        assert_eq!(n, 2 * (LOG_HEADER + SECTOR));
        apply(&buf, n, &mut mirror);
        let n = f.take_log(&mut buf);
        assert_eq!(n, LOG_HEADER + SECTOR);
        apply(&buf, n, &mut mirror);
        assert_eq!(f.take_log(&mut buf), 0);
        assert!(mirror == f.contents(), "the mirror equals the flash");
    }

    #[test]
    fn a_marked_prelude_reaches_an_erased_mirror() {
        let prelude = vec![0x5A; SECTOR + 3];
        let mut f = MemFlash::erased(region(), &prelude);
        f.mark_written(SIM.prelude.offset as usize, prelude.len());
        assert_eq!(f.dirty_sectors(), 2);
        let mut mirror = vec![0xFF; FLASH_SIZE];
        let mut buf = vec![0u8; 4 * (LOG_HEADER + SECTOR)];
        let n = f.take_log(&mut buf);
        let mut i = 0;
        while i < n {
            let off = u32::from_le_bytes(buf[i..i + 4].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(buf[i + 4..i + 8].try_into().unwrap()) as usize;
            mirror[off..off + len].copy_from_slice(&buf[i + 8..i + 8 + len]);
            i += LOG_HEADER + len;
        }
        assert!(
            mirror == f.contents(),
            "an erased mirror plus the log equals the flash"
        );
        f.mark_written(FLASH_SIZE - 1, 100);
        assert_eq!(f.dirty_sectors(), 1, "clamped to the flash");
    }
}

//! The tether firmware's flash: a NOR flash emulated over QEMU's PSRAM.
//!
//! QEMU's AN505 has no flash controller, but its 16 MiB PSRAM at
//! `0x8000_0000` is the machine's main RAM, which QEMU can back with a host
//! file (`-object memory-backend-file,share=on` plus
//! `-machine memory-backend=`): every store lands in the file at once, so
//! the contents survive a QEMU restart, and killing QEMU in the middle of
//! an install is a power cut at an instruction boundary.
//! `tools/test-qemu-tether` does both. The first 4 MiB (`QFLASH` in
//! `memory.x`) hold the Pico 2's flash plan ([`PLAN`]), so slots, headers
//! and the prelude sit at the board's offsets.
//!
//! [`QemuFlash`] gives it NOR semantics in software, as
//! `port_common::flash::SimFlash` does on the host: erase sets whole
//! sectors to `0xFF`, programming only clears bits (`old & new`), a
//! program never crosses a page. A program that would set a cleared bit
//! (the store programming without erasing) is reported on the debug
//! channel as `# flash overprogram`, which the test treats as a failure.
//! The image is memory-mapped like the Pico 2's XIP window
//! ([`Flash::mapped`]): the runtime runs the prelude and installed
//! programs in place, read as data (PSRAM is Non-secure memory; the Secure
//! core never executes from it).
//!
//! For tests, from the semihosting command line ([`crate::semi::Args`]):
//! `trace-flash` prints every operation, `cut=N[:K]` cuts the power in
//! operation `N` after `K` bytes (the rest of that operation is torn as in
//! `SimFlash`, then QEMU exits), and `flash-timing=typ|max` makes erases
//! and programs take as long as on the Pico 2's flash chip, so the host's
//! link timeouts are exercised against realistic delays.

use crate::arch::semihosting::debug;
use port_common::flash::{Flash, FlashError};
use port_common::layout::{self, FlashPlan};

use crate::cycles::{self, COUNTS_PER_US};
use crate::semi::{Line, Timing};

/// The flash plan: the Pico 2's (identical offsets rehearse the board's
/// layout; nothing here needs it scaled down).
pub const PLAN: FlashPlan = layout::RP2350;

extern "C" {
    /// First byte of `QFLASH` (`memory.x`).
    static __qflash_start: u8;
    /// One past its last byte.
    static __qflash_end: u8;
}

/// The address the flash is mapped at (`QFLASH` in `memory.x`).
pub fn base() -> u32 {
    // A linker symbol: only its address is meaningful.
    core::ptr::addr_of!(__qflash_start) as u32
}

/// Erase and program times in microseconds: (sector erase, page program).
fn times(t: Timing) -> (u64, u64) {
    match t {
        Timing::Off => (0, 0),
        Timing::Typical => (45_000, 700),
        Timing::Max => (400_000, 3_000),
    }
}

/// The emulated NOR flash (see the module docs).
pub struct QemuFlash {
    base: *mut u8,
    size: u32,
    /// Operations (erases and programs) since boot.
    ops: u32,
    cut: Option<(u32, u32)>,
    timing: Timing,
    trace: bool,
}

impl QemuFlash {
    /// The flash at `QFLASH`, with the test settings.
    ///
    /// Panics when `QFLASH` (`memory.x`) and [`PLAN`] disagree on the size.
    pub fn new(cut: Option<(u32, u32)>, timing: Timing, trace: bool) -> QemuFlash {
        // Linker symbols: only their addresses are meaningful.
        let start = core::ptr::addr_of!(__qflash_start) as usize;
        let end = core::ptr::addr_of!(__qflash_end) as usize;
        assert!(
            end - start == PLAN.flash_size as usize,
            "QFLASH in memory.x must be the flash plan's size"
        );
        QemuFlash {
            base: start as *mut u8,
            size: PLAN.flash_size,
            ops: 0,
            cut,
            timing,
            trace,
        }
    }

    fn check(&self, offset: u32, len: u32) -> Result<(), FlashError> {
        if offset > self.size || len > self.size - offset {
            return Err(FlashError::OutOfRange);
        }
        Ok(())
    }

    /// Counts an operation and traces it; returns how many bytes of it
    /// complete before a power cut (`None`: all of it).
    fn begin(&mut self, what: &str, offset: u32, len: u32) -> Option<u32> {
        let n = self.ops;
        self.ops += 1;
        if self.trace {
            Line::new()
                .str("# flash op ")
                .dec(u64::from(n))
                .str(": ")
                .str(what)
                .str(" ")
                .hex(offset)
                .str(" ")
                .dec(u64::from(len))
                .send();
        }
        match self.cut {
            Some((at, keep)) if at == n => Some(keep),
            _ => None,
        }
    }

    /// The power fails: nothing runs any more. QEMU exits (status 1) after
    /// the debug line, as close to a real power cut as the emulator gets
    /// (the emulated flash keeps whatever was stored).
    fn power_cut(&self, what: &str, offset: u32, keep: u32) -> ! {
        self.power_cut_noting(what, offset, keep, false)
    }

    /// [`power_cut`](Self::power_cut); `complete` adds ", complete" to the
    /// line when the torn operation left nothing to change.
    fn power_cut_noting(&self, what: &str, offset: u32, keep: u32, complete: bool) -> ! {
        Line::new()
            .str("# power cut in flash op ")
            .dec(u64::from(self.ops - 1))
            .str(": ")
            .str(what)
            .str(" ")
            .hex(offset)
            .str(" after ")
            .dec(u64::from(keep))
            .str(if complete {
                " bytes, complete"
            } else {
                " bytes"
            })
            .send();
        debug::exit(debug::EXIT_FAILURE);
        loop {
            crate::arch::wfi();
        }
    }

    /// Busy-waits `us` microseconds of emulated chip time (the Pico 2 runs
    /// from RAM, with XIP off, while its flash is busy).
    fn busy(&self, us: u64) {
        if us == 0 {
            return;
        }
        let end = cycles::now() + us * COUNTS_PER_US;
        while cycles::now() < end {}
    }

    fn byte(&self, offset: u32) -> *mut u8 {
        // In range: every caller checked `offset` with `check`.
        self.base.wrapping_add(offset as usize)
    }
}

impl Flash for QemuFlash {
    fn sector_size(&self) -> u32 {
        PLAN.sector
    }

    fn page_size(&self) -> u32 {
        PLAN.page
    }

    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), FlashError> {
        self.check(offset, buf.len() as u32)?;
        for (i, b) in buf.iter_mut().enumerate() {
            // SAFETY: `offset + i` is inside the flash (checked above), which
            // is mapped RAM for the program's life.
            *b = unsafe { self.byte(offset + i as u32).read_volatile() };
        }
        Ok(())
    }

    fn erase(&mut self, offset: u32, len: u32) -> Result<(), FlashError> {
        self.check(offset, len)?;
        if !offset.is_multiple_of(PLAN.sector) || !len.is_multiple_of(PLAN.sector) {
            return Err(FlashError::Misaligned);
        }
        let torn = self.begin("erase", offset, len);
        self.busy(times(self.timing).0 * u64::from(len / PLAN.sector));
        let done = torn.map_or(len, |k| k.min(len));
        for i in 0..done {
            // SAFETY: inside the checked range.
            unsafe { self.byte(offset + i).write_volatile(0xFF) };
        }
        if let Some(keep) = torn {
            if done < len {
                // Half erased: some bits of the next byte went up.
                let p = self.byte(offset + done);
                // SAFETY: inside the checked range (`done < len`).
                unsafe { p.write_volatile(p.read_volatile() | 0x5A) };
            }
            self.power_cut("erase", offset, keep);
        }
        Ok(())
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError> {
        let len = data.len() as u32;
        self.check(offset, len)?;
        if len > 0 && offset / PLAN.page != (offset + len - 1) / PLAN.page {
            return Err(FlashError::Misaligned);
        }
        let torn = self.begin("program", offset, len);
        self.busy(times(self.timing).1);
        let done = torn.map_or(len, |k| k.min(len));
        let mut over = 0u32;
        for (i, &d) in data.iter().enumerate().take(done as usize) {
            let p = self.byte(offset + i as u32);
            // SAFETY: inside the checked range.
            unsafe {
                let old = p.read_volatile();
                if d & !old != 0 {
                    over += 1;
                }
                p.write_volatile(old & d);
            }
        }
        if over > 0 {
            Line::new()
                .str("# flash overprogram: ")
                .dec(u64::from(over))
                .str(" bytes at ")
                .hex(offset)
                .str(" needed an erase first")
                .send();
        }
        if let Some(keep) = torn {
            if let Some(&d) = data.get(done as usize) {
                // Half programmed: only one nibble's bits cleared, the low
                // one unless that already gives the programmed value (a
                // torn byte must differ from a complete one whenever it
                // can).
                let p = self.byte(offset + done);
                // SAFETY: inside the checked range (`done < len`).
                unsafe {
                    let old = p.read_volatile();
                    let low = old & (d | 0xF0);
                    p.write_volatile(if low == old & d {
                        old & (d | 0x0F)
                    } else {
                        low
                    });
                }
            }
            // A cut can still leave nothing to change: the bytes not
            // written already held their values (the last byte of a header
            // CRC that happens to be 0xFF). Then the operation is complete,
            // and the test must accept its effect.
            let complete = data.iter().enumerate().skip(done as usize).all(|(i, &d)| {
                // SAFETY: inside the checked range.
                let b = unsafe { self.byte(offset + i as u32).read_volatile() };
                b & d == b
            });
            self.power_cut_noting("program", offset, keep, complete);
        }
        Ok(())
    }

    fn mapped(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
        self.check(offset, len).ok()?;
        // SAFETY: the range is inside the flash, which is mapped for the
        // program's life. The `Flash` contract makes callers drop mapped
        // slices before the range is erased or programmed, as with a real
        // XIP window.
        Some(unsafe { core::slice::from_raw_parts(self.byte(offset), len as usize) })
    }
}

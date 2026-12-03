//! [`PicoFlash`]: the `port_common::flash::Flash` the program store writes
//! through, over embassy-rp's blocking flash driver.
//!
//! - **Erase and program** run embassy-rp's `blocking_erase` /
//!   `blocking_write`, which execute from RAM with interrupts disabled
//!   (core 1 is never started, so nothing else touches flash), call the
//!   boot ROM's flash routines, then `flash_flush_cache` (invalidating the
//!   XIP cache) and re-enter XIP: the RP2350 with the boot ROM's saved
//!   setup (which
//!   [`crate::chip::speed_up_flash`] then makes fast again), the RP2040 by
//!   re-running the boot2 copied from the start of flash. So the
//!   XIP view ([`Flash::mapped`]) shows the new bytes right after a write.
//!   A sector erase takes tens of milliseconds, during which USB is NAKed
//!   and interrupts wait; the tether protocol's 1 s timeout covers it.
//! - **Writes are confined to the program slots and header copies** of the
//!   flash plan: the firmware and the prelude can never be overwritten by
//!   a bug in the store, whatever offset it computes.
//! - **Mapped** returns the XIP alias (`0x1000_0000 + offset`), from which
//!   the installed program and the prelude run in place.

use embassy_rp::flash::{Blocking, Flash as RpFlash};
use embassy_rp::peripherals::FLASH;
use embassy_rp::Peri;
use port_common::flash::{Flash, FlashError};
use port_common::layout::FlashPlan;

use crate::{BOARD, CHIP};

/// The board's flash: 4 MiB on the Pico 2, 2 MiB on the Pico.
pub const FLASH_SIZE: usize = BOARD.link.flash.flash_size as usize;
/// Start of the XIP-mapped window (cached; the Secure alias on the RP2350).
pub const XIP_BASE: u32 = CHIP.xip_base();

/// The board's flash.
pub struct PicoFlash {
    flash: RpFlash<'static, FLASH, Blocking, FLASH_SIZE>,
    plan: FlashPlan,
}

impl PicoFlash {
    /// The flash, writable only inside `plan`'s slots and header copies.
    pub fn new(flash: Peri<'static, FLASH>, plan: FlashPlan) -> PicoFlash {
        PicoFlash {
            flash: RpFlash::new_blocking(flash),
            plan,
        }
    }

    /// The flash chip's 64-bit unique ID (the RP2040's USB serial number),
    /// read with interrupts off, from RAM, outside XIP (embassy-rp; the
    /// RP2350's serial is its chip ID instead).
    #[cfg(feature = "rp2040")]
    pub fn unique_id(&mut self) -> Option<[u8; 8]> {
        let mut id = [0u8; 8];
        self.flash.blocking_unique_id(&mut id).ok()?;
        Some(id)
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
}

fn in_range(offset: u32, len: usize) -> Result<(), FlashError> {
    let end = (offset as usize)
        .checked_add(len)
        .ok_or(FlashError::OutOfRange)?;
    if end <= FLASH_SIZE {
        Ok(())
    } else {
        Err(FlashError::OutOfRange)
    }
}

impl Flash for PicoFlash {
    fn sector_size(&self) -> u32 {
        self.plan.sector
    }

    fn page_size(&self) -> u32 {
        self.plan.page
    }

    fn read(&mut self, offset: u32, buf: &mut [u8]) -> Result<(), FlashError> {
        in_range(offset, buf.len())?;
        self.flash
            .blocking_read(offset, buf)
            .map_err(|_| FlashError::Device)
    }

    fn erase(&mut self, offset: u32, len: u32) -> Result<(), FlashError> {
        if !offset.is_multiple_of(self.plan.sector) || !len.is_multiple_of(self.plan.sector) {
            return Err(FlashError::Misaligned);
        }
        self.writable(offset, len)?;
        let end = offset.checked_add(len).ok_or(FlashError::OutOfRange)?;
        let r = self
            .flash
            .blocking_erase(offset, end)
            .map_err(|_| FlashError::Device);
        crate::chip::speed_up_flash();
        r
    }

    fn program(&mut self, offset: u32, data: &[u8]) -> Result<(), FlashError> {
        let len = u32::try_from(data.len()).map_err(|_| FlashError::OutOfRange)?;
        if len == 0 {
            return Ok(());
        }
        // Within one page: embassy-rp pads the rest of the page with 0xFF,
        // which leaves those NOR bytes unchanged.
        let page = self.plan.page;
        if offset / page != (offset + len - 1) / page {
            return Err(FlashError::Misaligned);
        }
        self.writable(offset, len)?;
        let r = self
            .flash
            .blocking_write(offset, data)
            .map_err(|_| FlashError::Device);
        crate::chip::speed_up_flash();
        r
    }

    fn mapped(&self, offset: u32, len: u32) -> Option<&'static [u8]> {
        in_range(offset, len as usize).ok()?;
        // SAFETY: the XIP window maps all FLASH_SIZE bytes read-only at
        // XIP_BASE for the program's life, and the range is inside it. The
        // contents change only through `erase`/`program`, and the board
        // runtime drops every slice of a range (and the VM holding it)
        // before writing it (the `Flash::mapped` contract).
        Some(unsafe { core::slice::from_raw_parts((XIP_BASE + offset) as *const u8, len as usize) })
    }
}

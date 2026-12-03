//! Faster XIP flash reads: the boot ROM's own read mode at a faster QMI
//! clock (`rp2350_logic::xip` decides; see there for the measurements).
//!
//! [`speed_up`] runs once at boot, after the clocks are up, and again after
//! every flash erase or program: embassy-rp's flash driver ends each with
//! the ROM's saved XIP setup, which brings back the slow clock.

use embassy_rp::{clocks, pac, rom_data};
use rp2350_logic::xip;

/// Reconfigures XIP reads if `rp2350_logic::xip::speed_up` says so.
pub fn speed_up() {
    let m0 = pac::QMI.mem(0);
    let read_cmd = m0.rcmd().read().prefix();
    let clkdiv = m0.timing().read().clkdiv();
    if let Some((mode, div)) = xip::speed_up(read_cmd, clkdiv, clocks::clk_sys_freq()) {
        // With interrupts masked nothing else runs, so nothing fetches from
        // flash while the ROM (which runs from ROM) reprograms the QMI. Core
        // 1 is never started.
        cortex_m::interrupt::free(|_| {
            // SAFETY: the ROM function reprograms the QMI's XIP read format
            // and clock for the mode the ROM itself chose at boot; flash
            // contents and the address map are unchanged.
            unsafe { rom_data::flash_select_xip_read_mode(mode, div) }
        });
    }
}

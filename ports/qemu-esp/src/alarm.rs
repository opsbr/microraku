//! The wake-up alarm: the CLINT's `mtimecmp` for hart 0, the machine timer
//! interrupt.
//!
//! The same contract as ports/qemu's (`ports/qemu/src/alarm.rs`, TIMER1 on
//! the AN505), which the shared `board.rs` uses: [`arm`] raises the
//! interrupt a number of [`crate::cycles`] counts from now, [`disarm`]
//! stops it. The firmware's `microraku_interrupt` sends machine timer
//! interrupts to `crate::board::on_alarm`, which disarms first: the
//! interrupt is level-triggered (pending while `mtime >= mtimecmp`).
//!
//! Under `-icount shift=8,sleep=off` (runners.toml `[qemu.rv32]`) QEMU's
//! virtual clock jumps straight to the alarm when the hart sleeps in WFI,
//! so sleeping costs neither instructions nor wall-clock time and stays
//! deterministic.

use crate::arch;
use crate::cycles;

/// The CLINT's `mtimecmp` of hart 0 (`virt`: CLINT at `0x0200_0000`).
const MTIMECMP_LO: *mut u32 = 0x0200_4000 as *mut u32;
const MTIMECMP_HI: *mut u32 = 0x0200_4004 as *mut u32;

/// The longest single wait in timer counts, as on the AN505 lane (there,
/// half its 32-bit clock's wrap period; `mtime` never wraps, but a longer
/// wait just wakes early and sleeps again).
pub const MAX_COUNTS: u64 = 1 << 31;

/// Sets `mtimecmp` without a moment where its 64-bit value is below both
/// the old and the new one (the low word first set to all ones).
fn set_compare(at: u64) {
    // SAFETY: the CLINT's mtimecmp registers of hart 0, always mapped on
    // `virt`; this module alone writes them.
    unsafe {
        MTIMECMP_LO.write_volatile(u32::MAX);
        MTIMECMP_HI.write_volatile((at >> 32) as u32);
        MTIMECMP_LO.write_volatile(at as u32);
    }
}

/// Stops the alarm and enables the machine timer interrupt, then
/// interrupts as a whole (the trap vector is installed at start-up).
pub fn init() {
    disarm();
    arch::enable_irq(arch::irq::MACHINE_TIMER);
    arch::enable_interrupts();
}

/// Raises the interrupt `counts` timer counts from now (at least 1, at most
/// [`MAX_COUNTS`]), replacing any earlier arming.
pub fn arm(counts: u64) {
    let counts = counts.clamp(1, MAX_COUNTS);
    set_compare(cycles::mtime() + counts);
}

/// Stops the alarm; no interrupt follows.
pub fn disarm() {
    set_compare(u64::MAX);
}

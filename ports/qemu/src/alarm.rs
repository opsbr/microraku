//! The wake-up alarm: CMSDK APB TIMER1 of the SSE-200, one interrupt.
//!
//! TIMER0 is the free-running clock ([`crate::cycles`]); TIMER1, its twin
//! (same 20 MHz main clock, so one count is the same 50 ns), counts down
//! from the delay to the next thing the board must do and raises interrupt
//! 4 when it reaches zero. [`crate::board`] arms it for the next HAL timer
//! firing or scripted stimulus, and `wait_for_event` arms it for the
//! scheduler's deadline before it sleeps in WFI. Its handler,
//! [`crate::board::on_alarm`], pushes the due events into the event ring:
//! the same ISR -> `EventRing` -> scheduler path a board's GPIO and timer
//! interrupts take.
//!
//! Under `-icount shift=7,sleep=off` (runners.toml) QEMU's virtual clock
//! jumps straight to the alarm when the CPU sleeps in WFI, so sleeping costs
//! neither instructions nor wall-clock time and stays deterministic.
//!
//! The vector table's device part ([`__INTERRUPTS`], cortex-m-rt's `device`
//! feature) has entries up to this interrupt only: no other interrupt is
//! ever enabled.

use core::ptr::write_volatile;

use cortex_m::interrupt::InterruptNumber;
use cortex_m::peripheral::NVIC;

/// CMSDK APB TIMER1, Secure alias (the core runs Secure; `memory.x`).
const TIMER1: usize = 0x5000_1000;
const CTRL: usize = TIMER1;
const VALUE: usize = TIMER1 + 0x04;
const RELOAD: usize = TIMER1 + 0x08;
const INTCLEAR: usize = TIMER1 + 0x0C;
/// CTRL: count (bit 0) and raise the interrupt at zero (bit 3).
const CTRL_ENABLE_IRQ: u32 = 1 | 1 << 3;

/// The longest single wait in timer counts: half the 32-bit clock's wrap
/// period (107 s), so the polled clock ([`crate::cycles`]) is read at least
/// once per wrap however long a program sleeps. A longer wait wakes early
/// and sleeps again.
pub const MAX_COUNTS: u64 = 1 << 31;

/// The SSE-200's external interrupt lines this firmware uses.
#[derive(Clone, Copy)]
#[repr(u16)]
pub enum Irq {
    /// CMSDK TIMER1.
    Timer1 = 4,
}

// SAFETY: `number` returns a valid interrupt line of the AN505 (QEMU's
// `armsse` wires TIMER1 to external interrupt 4), and the table below has an
// entry for it.
unsafe impl InterruptNumber for Irq {
    fn number(self) -> u16 {
        self as u16
    }
}

extern "C" {
    /// cortex-m-rt's default handler (an infinite loop): lines that are
    /// never enabled.
    fn DefaultHandler();
}

/// The device-specific part of the vector table (cortex-m-rt's `device`
/// feature; `build.rs` provides the `device.x` it includes): interrupt 4 is
/// the alarm, every line below it the default handler.
#[link_section = ".vector_table.interrupts"]
#[no_mangle]
#[used]
pub static __INTERRUPTS: [unsafe extern "C" fn(); 5] = [
    DefaultHandler,
    DefaultHandler,
    DefaultHandler,
    DefaultHandler,
    alarm_handler,
];

/// Interrupt 4.
unsafe extern "C" fn alarm_handler() {
    crate::board::on_alarm();
}

fn write(reg: usize, value: u32) {
    // SAFETY: `reg` is one of TIMER1's word-aligned registers, always mapped
    // on the AN505; TIMER1 belongs to this module alone.
    unsafe { write_volatile(reg as *mut u32, value) }
}

/// Stops the timer and enables its interrupt line in the NVIC.
pub fn init() {
    disarm();
    // SAFETY: the handler only touches state behind `critical_section`, so
    // unmasking cannot break a critical section of the main code.
    unsafe { NVIC::unmask(Irq::Timer1) };
}

/// Raises the interrupt `counts` timer counts from now (at least 1, at most
/// [`MAX_COUNTS`]), replacing any earlier arming.
pub fn arm(counts: u64) {
    let counts = counts.clamp(1, MAX_COUNTS) as u32;
    write(CTRL, 0);
    write(INTCLEAR, 1);
    // On the CMSDK timer a RELOAD write also loads VALUE in QEMU; write
    // VALUE too, as the hardware needs.
    write(RELOAD, counts);
    write(VALUE, counts);
    write(CTRL, CTRL_ENABLE_IRQ);
}

/// Stops the timer; no interrupt follows (a pending one still runs, and
/// finds nothing due).
pub fn disarm() {
    write(CTRL, 0);
    write(INTCLEAR, 1);
}

//! The RP2350 (Raspberry Pi Pico 2, package A): the chip-specific part of
//! the firmware (ADR 0014 D1). The boot block (`IMAGE_DEF`) is emitted by
//! embassy-rp (`rp235xa`) and placed by `build.rs`; core 1 and `POWMAN`
//! are left as the boot ROM sets them (safe boot reads the watchdog's
//! `REASON`, not `POWMAN.CHIP_RESET`: `crate::safeboot::boot`).
//!
//! - **Stack guard**: one main stack (MSP), from the top of RAM down to
//!   cortex-m-rt's `_stack_end` (the top of the heaps in `.uninit`),
//!   guarded by the Armv8-M stack limit `MSPLIM`, so an overflow faults
//!   instead of overwriting a heap. The stack check's software floor
//!   ([`stack_floor`], ADR 0012 R3) is the same linker symbol.
//! - **HardFault entry**: lifts the limit and moves SP to the top of RAM
//!   before any Rust code runs.
//! - **Faster XIP flash reads** ([`speed_up_flash`]): the boot ROM's own
//!   read mode at a faster QMI clock (`rp2_logic::xip` decides; see there
//!   for the measurements). It runs once at boot, after the clocks are
//!   up, and again after every flash erase or program: embassy-rp's flash
//!   driver ends each with the ROM's saved XIP setup, which brings back
//!   the slow clock.
//! - **USB serial number**: the chip ID from OTP.

use core::arch::global_asm;

use embassy_rp::{clocks, otp, pac, rom_data};
use rp2_logic::xip;
use static_cell::StaticCell;

use crate::flash::PicoFlash;

extern "C" {
    /// Lowest address of the stack region (top of `.uninit`), from
    /// cortex-m-rt.
    static _stack_end: u32;
}

/// The lowest address the stack may reach: `_stack_end`, which is also
/// what [`init_stack_guard`] gives `MSPLIM` (rounded up to 8 bytes).
pub fn stack_floor() -> usize {
    // A linker symbol: only its address is meaningful.
    core::ptr::addr_of!(_stack_end) as usize
}

/// The top of the stack: cortex-m-rt's `_stack_start`, the end of RAM.
pub fn stack_top() -> usize {
    extern "C" {
        static _stack_start: u32;
    }
    // A linker symbol: only its address is meaningful.
    core::ptr::addr_of!(_stack_start) as usize
}

/// Debug Halting Control and Status Register.
const DHCSR: *const u32 = 0xE000_EDF0 as *const u32;
/// DHCSR.C_DEBUGEN: a debugger is attached.
const C_DEBUGEN: u32 = 1;

/// Whether a debugger is attached, for a crash to halt for it. The
/// Cortex-M33 lets software read `DHCSR` (Armv8-M).
#[inline(always)]
pub fn debugger_attached() -> bool {
    // SAFETY: DHCSR is readable by privileged software on Armv8-M.
    let dhcsr = unsafe { DHCSR.read_volatile() };
    dhcsr & C_DEBUGEN != 0
}

/// Whether the last reset went through the PSM, not only the core: always
/// assumed on the RP2350, whose debugger warm resets clear the watchdog's
/// `REASON` (`crate::safeboot::boot`).
#[inline(always)]
pub fn reset_reached_the_peripherals() -> bool {
    true
}

/// The current stack pointer (thread mode runs on MSP).
#[inline(always)]
pub fn stack_pointer() -> usize {
    cortex_m::register::msp::read() as usize
}

/// Starts the firmware: arms the stack guard and runs `firmware` on the
/// one stack. Called first in `main`.
#[inline(always)]
pub fn start(firmware: extern "C" fn() -> !) -> ! {
    init_stack_guard();
    firmware()
}

/// The handler stack's peak: none, as the RP2350 runs handlers on its one
/// stack.
pub fn handler_stack_peak() -> Option<usize> {
    None
}

/// Nothing to set up: the M33 has a single-precision FPU only, and
/// doubles are compiler-builtins' soft-float (ADR 0014 D4 is the RP2040's).
#[inline(always)]
pub fn init_float() -> Result<(), &'static str> {
    Ok(())
}

/// Arms the Armv8-M stack limit (`MSPLIM`) at the bottom of the stack.
///
/// Not `embassy_rp::install_core0_stack_guard`: it writes `_stack_end` as
/// is, and `MSPLIM` ignores bits [2:0], so a 4-byte-aligned `_stack_end`
/// would let the stack overwrite the heap's last word before faulting.
fn init_stack_guard() {
    let limit = port_common::stack::msplim_for(stack_floor() as u32);
    // SAFETY: this runs first in `main`, with the stack pointer far above
    // the bottom of the stack region, so setting the limit cannot fault now.
    unsafe { cortex_m::register::msplim::write(limit) };
}

/// Reconfigures XIP reads if `rp2_logic::xip::speed_up` says so.
pub fn speed_up_flash() {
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

/// The USB serial number: the RP2350's 64-bit chip ID in hex, so
/// `/dev/serial/by-id/` names each board stably and `runners.toml` can pin
/// one. All zeros if OTP cannot be read. (The flash is the RP2040's
/// source; unused here.)
pub fn serial_number(_flash: &mut PicoFlash) -> &'static str {
    static SERIAL: StaticCell<[u8; 16]> = StaticCell::new();
    let id = otp::get_chipid().unwrap_or(0);
    let buf = SERIAL.init([0; 16]);
    for (i, b) in buf.iter_mut().enumerate() {
        // The nibble for this digit, most significant first.
        let nibble = ((id >> (60 - 4 * i)) & 0xF) as u8;
        *b = match nibble {
            0..=9 => b'0' + nibble,
            _ => b'A' + nibble - 10,
        };
    }
    // Only ASCII hex digits were written.
    core::str::from_utf8(buf).unwrap_or("0000000000000000")
}

// The HardFault vector. A stack overflow enters here with SP at the limit,
// so before running any Rust code the handler lifts the limit and resets SP
// to the top of RAM (it never returns, so the old stack is dead anyway).
// Defining the global `HardFault` symbol overrides cortex-m-rt's weak
// default (as on tier 1, ports/qemu/src/fault.rs).
global_asm!(
    ".section .HardFault.microraku, \"ax\"",
    ".global HardFault",
    ".type HardFault, %function",
    ".thumb_func",
    "HardFault:",
    "    movs r0, #0",
    "    msr MSPLIM, r0",
    "    ldr r0, =_stack_start",
    "    mov sp, r0",
    "    b {handler}",
    handler = sym crate::safeboot::hard_fault,
);

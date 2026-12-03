//! Crash handling and safe boot: the stack guard, the watchdog, the panic
//! and HardFault handlers, and the boot decision
//! (`rp2350_logic::safeboot`, host-tested, has the policy and the scratch
//! register format).
//!
//! - **Stack guard**: `MSPLIM` at the bottom of the stack (the top of the
//!   heaps), rounded up as on tier 1, so an overflow faults instead of
//!   overwriting a heap.
//! - **Watchdog**: started at boot with [`WATCHDOG_US`]; [`feed`] reloads
//!   it from thread mode only: before every interpreter slice and at least
//!   every second while the board sleeps (`crate::timers::sleep`). A hang
//!   below Raku (a native that never returns, a lock-up) resets the chip.
//!   Raku code cannot starve it: the runtime runs programs in bounded
//!   slices, and the interrupt-level work a program can cause is bounded
//!   too (timers are its own schedule; pin edge tasks share a re-arm
//!   budget, `rp2350_logic::edgebudget`, so a listened pin driven at MHz
//!   rates cannot keep the CPU in interrupts). It pauses while a debugger
//!   halts the core.
//! - **Crashes**: a panic or HardFault records its cause in watchdog
//!   scratch 0 and resets the chip through the watchdog. With a debugger
//!   attached it halts on a breakpoint instead, so probe-rs shows where.
//! - **Safe boot**: [`boot`] reads the record and the reset reason; after
//!   three crash resets in a row (each within 30 s of boot) the installed
//!   program does not autorun once, and the banner says so. Uninstall it
//!   from the host (`microraku --board PORT --uninstall`).

use core::arch::global_asm;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use board_runtime::BoardInfo;
use embassy_rp::pac;
use rp2350_logic::safeboot::{self, Cause, Decision, LastReset, CRASH_LIMIT, STABLE_US};

use crate::clock;

/// Watchdog period: generous next to the longest thing thread mode does
/// without feeding it (a slice, a collection, a flash sector erase).
pub const WATCHDOG_US: u32 = 8_000_000;

extern "C" {
    /// Lowest address of the stack region (top of `.uninit`), from
    /// cortex-m-rt.
    static _stack_end: u32;
}

/// Debug Halting Control and Status Register.
const DHCSR: *const u32 = 0xE000_EDF0 as *const u32;
/// DHCSR.C_DEBUGEN: a debugger is attached.
const C_DEBUGEN: u32 = 1;

/// The stack's size in bytes (`_stack_start − _stack_end`).
pub fn stack_size() -> usize {
    extern "C" {
        static _stack_start: u32;
    }
    // Linker symbols: only their addresses are meaningful.
    (core::ptr::addr_of!(_stack_start) as usize)
        .saturating_sub(core::ptr::addr_of!(_stack_end) as usize)
}

/// Arms the Armv8-M stack limit (`MSPLIM`) at the bottom of the stack.

///
/// Not `embassy_rp::install_core0_stack_guard`: it writes `_stack_end` as
/// is, and `MSPLIM` ignores bits [2:0], so a 4-byte-aligned `_stack_end`
/// would let the stack overwrite the heap's last word before faulting.
pub fn init_stack_limit() {
    // A linker symbol: only its address is meaningful.
    let limit = port_common::stack::msplim_for(core::ptr::addr_of!(_stack_end) as u32);
    // SAFETY: this runs first in `main`, with the stack pointer far above
    // the bottom of the stack region, so setting the limit cannot fault now.
    unsafe { cortex_m::register::msplim::write(limit) };
}

/// Decides this boot (autorun or safe boot), records it, and starts the
/// watchdog.
pub fn boot() -> Decision {
    let wd = pac::WATCHDOG;
    // REASON.TIMER alone, as the Pico SDK's `watchdog_caused_reboot`:
    // hardware resets (and, on the RP2350, debugger warm resets) clear
    // REASON, and `decide` also requires our magic in scratch 0, which a
    // power-on or RUN-pin reset clears. POWMAN.CHIP_RESET's
    // HAD_WATCHDOG_RESET_* bits are not used: they describe watchdog resets
    // routed through POWMAN_WDSEL, and ours goes through PSM_WDSEL
    // ([`select_watchdog_resets`]), so they may never be set.
    let reason = wd.reason().read();
    let d = safeboot::decide(wd.scratch0().read(), reason.timer());
    wd.scratch0().write_value(d.scratch);
    start_watchdog();
    d
}

/// The board's name for the banner and `HELLO`: says when this boot
/// follows a crash or skips autorun.
pub fn board_name(d: &Decision) -> &'static str {
    const _: () = assert!(CRASH_LIMIT == 3, "update the safe-boot banner");
    match (d.autorun, d.last) {
        (false, _) => {
            "pico2 (safe boot: autorun skipped after 3 crash resets; \
             `microraku --board PORT --uninstall` removes the program)"
        }
        (true, LastReset::Panic) => "pico2 (restarted after a panic)",
        (true, LastReset::Fault) => "pico2 (restarted after a fault)",
        (true, LastReset::Watchdog) => "pico2 (restarted after a hang: watchdog)",
        (true, LastReset::Clean) => "pico2",
    }
}

/// The board info for [`board_name`].
pub fn board_info(d: &Decision) -> BoardInfo {
    BoardInfo {
        name: board_name(d),
        firmware: env!("CARGO_PKG_VERSION"),
    }
}

/// Starts the watchdog: on timeout reset everything but the oscillators
/// ([`select_watchdog_resets`]); paused while a debugger halts the core.
fn start_watchdog() {
    let wd = pac::WATCHDOG;
    wd.ctrl().modify(|w| w.set_enable(false));
    select_watchdog_resets();
    wd.load()
        .write_value(pac::watchdog::regs::Load(WATCHDOG_US));
    wd.ctrl().modify(|w| {
        w.set_pause_dbg0(true);
        w.set_pause_dbg1(true);
        w.set_pause_jtag(true);
        w.set_enable(true);
    });
}

/// What a watchdog reset resets: every PSM stage except the ring and
/// crystal oscillators, as the Pico SDK's `watchdog_reboot` selects on the
/// RP2350 (`PSM_WDSEL_BITS & ~(ROSC | XOSC)`).
///
/// Not embassy-rp 0.10's `Watchdog`: it writes the RP2040 layout
/// (`0x0001_ffff & !0b11`), which on the RP2350 (25 stages: PROC_COLD, OTP,
/// ROSC, XOSC, ..., SIO, ACCESSCTRL, PROC0, PROC1) selects both
/// oscillators and leaves the processors, SIO and XIP out.
fn select_watchdog_resets() {
    /// PSM_WDSEL_BITS: stages 0..=24.
    const ALL: u32 = 0x01FF_FFFF;
    const ROSC: u32 = 1 << 2;
    const XOSC: u32 = 1 << 3;
    pac::PSM
        .wdsel()
        .write_value(pac::psm::regs::Wdsel(ALL & !(ROSC | XOSC)));
}

/// Reloads the watchdog; once the board has been up for
/// `rp2350_logic::safeboot::STABLE_US`, also clears the crash count.
/// Thread mode only.
pub fn feed() {
    pac::WATCHDOG
        .load()
        .write_value(pac::watchdog::regs::Load(WATCHDOG_US));
    // Plain loads and stores (no compare-and-swap): only thread mode
    // calls `feed`.
    static STABLE: AtomicBool = AtomicBool::new(false);
    if !STABLE.load(Ordering::Relaxed) && clock::raw_us() >= STABLE_US {
        STABLE.store(true, Ordering::Relaxed);
        pac::WATCHDOG.scratch0().write_value(safeboot::stable());
    }
}

/// Resets the chip on request (console `reset`, the host's `RESET`): not a
/// crash, so the crash count is cleared.
pub fn requested_reset() -> ! {
    reset_with(Cause::Requested)
}

/// Reboots into the boot ROM's USB bootloader (BOOTSEL: the RP2350 drive
/// and PICOBOOT for picotool), on request (console `bootsel`): not a crash,
/// so the crash count is cleared first.
pub fn reboot_to_bootsel() -> ! {
    pac::WATCHDOG
        .scratch0()
        .write_value(safeboot::record(Cause::Requested, 0));
    // Both interfaces, no activity LED.
    embassy_rp::rom_data::reset_to_usb_boot(0, 0);
    // The ROM call does not return on success.
    reset_with(Cause::Requested)
}

/// Records `cause` (keeping the crash count) and resets through the
/// watchdog.
fn reset_with(cause: Cause) -> ! {
    let wd = pac::WATCHDOG;
    let (_, crashes) = safeboot::parse(wd.scratch0().read());
    let keep = if cause == Cause::Requested {
        0
    } else {
        crashes
    };
    wd.scratch0().write_value(safeboot::record(cause, keep));
    select_watchdog_resets();
    wd.ctrl().modify(|w| w.set_trigger(true));
    // The trigger resets the chip within a few cycles; if it somehow does
    // not, the core's own reset request does.
    cortex_m::peripheral::SCB::sys_reset()
}

/// A crash: halt for an attached debugger, else record and reset.
fn crash(cause: Cause) -> ! {
    // SAFETY: DHCSR is an always-readable System Control Block register.
    if unsafe { DHCSR.read_volatile() } & C_DEBUGEN != 0 {
        loop {
            cortex_m::asm::bkpt();
        }
    }
    reset_with(cause)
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
    handler = sym hard_fault,
);

extern "C" fn hard_fault() -> ! {
    #[cfg(feature = "defmt")]
    defmt::error!("HardFault");
    crash(Cause::Fault)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    #[cfg(feature = "defmt")]
    defmt::error!("panic: {}", defmt::Display2Format(info));
    #[cfg(not(feature = "defmt"))]
    let _ = info;
    crash(Cause::Panic)
}

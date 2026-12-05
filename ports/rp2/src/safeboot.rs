//! Crash handling and safe boot: the watchdog, the panic and HardFault
//! handlers, and the boot decision (`rp2_logic::safeboot`, host-tested,
//! has the policy and the scratch register format; `rp2_logic::chip` the
//! chips' watchdog tables).
//!
//! - **Stack guard**: the chip's (`crate::chip::start`; on the RP2350
//!   `MSPLIM` at the bottom of the stack, on the RP2040 MPU no-access
//!   regions below both stacks), so an overflow faults instead of
//!   overwriting a heap; the chip's `HardFault` entry moves to a safe
//!   stack and calls [`crash_on_fault`]. The RP2350's records every
//!   HardFault, an `MSPLIM` overflow included, as a fault; the RP2040's
//!   records a fault with SP at a stack's guard as a stack overflow
//!   (`rp2_logic::safeboot::fault_cause`). Should an RP2040 overflow lock
//!   the core up instead (the fault's own stacking faulting, as ADR 0014
//!   expected), the watchdog resets it and the next boot tells it from a
//!   hang by the stack paint ([`board_name`]: "restarted after a stack
//!   overflow (likely)").
//! - **Watchdog LOAD**: the chip's (`rp2_logic::chip::Chip::watchdog_load`:
//!   twice the period on the RP2040, erratum RP2040-E1).
//! - **Watchdog**: started at boot with [`WATCHDOG_US`]; [`feed`] reloads
//!   it from thread mode only: before every interpreter slice and at least
//!   every second while the board sleeps (`crate::timers::sleep`). A hang
//!   below Raku (a native that never returns, a lock-up) resets the chip.
//!   Raku code cannot starve it: the runtime runs programs in bounded
//!   slices, and the interrupt-level work a program can cause is bounded
//!   too (timers are its own schedule; pin edge tasks share a re-arm
//!   budget, `rp2_logic::edgebudget`, so a listened pin driven at MHz
//!   rates cannot keep the CPU in interrupts). It pauses while a debugger
//!   halts the core.
//! - **Crashes**: a panic or HardFault records its cause in watchdog
//!   scratch 0 and resets the chip through the watchdog. On the RP2350,
//!   with a debugger attached it halts on a breakpoint instead, so probe-rs
//!   shows where; the RP2040's M0+ cannot tell (software cannot read
//!   `DHCSR` there, `crate::chip::debugger_attached`), so it always resets.
//! - **Safe boot**: [`boot`] reads the record and the reset reason; after
//!   three crash resets in a row (each within 30 s of boot) the installed
//!   program does not autorun once, and the banner says so. Uninstall it
//!   from the host (`microraku --board PORT --uninstall`).

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use board_runtime::BoardInfo;
use embassy_rp::pac;
use rp2_logic::safeboot::{self, Cause, Decision, LastReset, CRASH_LIMIT, STABLE_US};

use crate::board::CHIP;
use crate::chip;
use crate::clock;

/// Watchdog period: generous next to the longest thing thread mode does
/// without feeding it (a slice, a collection, a flash sector erase); the
/// port-neutral one (`xtask board`'s `watchdog_ms`).
pub const WATCHDOG_US: u32 = safeboot::WATCHDOG_US;

/// The watchdog's `LOAD` for [`WATCHDOG_US`] on this chip (RP2040-E1
/// doubles it there).
const WATCHDOG_LOAD: u32 = match CHIP.watchdog_load(WATCHDOG_US) {
    Some(l) => l,
    None => panic!("WATCHDOG_US is longer than this chip's watchdog"),
};

/// The runtime's stack size in bytes (from its top down to
/// [`chip::stack_floor`]).
pub fn stack_size() -> usize {
    chip::stack_top().saturating_sub(chip::stack_floor())
}

/// Decides this boot (autorun or safe boot), records it, and starts the
/// watchdog. `psm_reset` is `chip::reset_reached_the_peripherals()`, read
/// before `embassy_rp::init`.
pub fn boot(psm_reset: bool) -> Decision {
    let wd = pac::WATCHDOG;
    // REASON.TIMER alone, as the Pico SDK's `watchdog_caused_reboot`:
    // hardware resets (and, on the RP2350, debugger warm resets) clear
    // REASON, and `decide` also requires our magic in scratch 0, which a
    // power-on or RUN-pin reset clears. POWMAN.CHIP_RESET's
    // HAD_WATCHDOG_RESET_* bits are not used: they describe watchdog resets
    // routed through POWMAN_WDSEL, and ours goes through PSM_WDSEL
    // ([`select_watchdog_resets`]), so they may never be set. On the
    // RP2040 a core-only reset (probe-rs, `SYSRESETREQ`) clears neither
    // REASON nor scratch 0, so the watchdog counts only when the reset
    // also reached the peripherals (`psm_reset`);
    // `rp2_logic::safeboot::watchdog_fired` has the rule.
    let reason = wd.reason().read();
    let timer = safeboot::watchdog_fired(reason.timer(), psm_reset);
    let d = safeboot::decide(wd.scratch0().read(), timer);
    wd.scratch0().write_value(d.record);
    start_watchdog();
    d
}

/// The board's name for the banner and `HELLO`: says when this boot
/// follows a crash or skips autorun.
pub fn board_name(d: &Decision) -> &'static str {
    const _: () = assert!(CRASH_LIMIT == 3, "update the safe-boot banner");
    // An RP2040 overflow that locks the core up (not the recorded one,
    // `LastReset::Overflow` below) ends only by the watchdog: a disturbed
    // stack paint tells it from a hang (the RP2350's MSPLIM makes an
    // overflow a recorded fault).
    #[cfg(feature = "rp2040")]
    if d.autorun && safeboot::likely_stack_overflow(d, chip::stack_paint_disturbed()) {
        return concat!(
            board_name!(),
            " (restarted after a stack overflow (likely))"
        );
    }
    match (d.autorun, d.last) {
        (false, _) => concat!(
            board_name!(),
            " (safe boot: autorun skipped after 3 crash resets; \
             `microraku --board PORT --uninstall` removes the program)"
        ),
        (true, LastReset::Panic) => concat!(board_name!(), " (restarted after a panic)"),
        (true, LastReset::Fault) => concat!(board_name!(), " (restarted after a fault)"),
        (true, LastReset::Watchdog) => {
            concat!(board_name!(), " (restarted after a hang: watchdog)")
        }
        // The RP2040's HardFault records an overflow at a stack's guard
        // (the RP2350's MSPLIM overflow is a fault).
        (true, LastReset::Overflow) => {
            concat!(board_name!(), " (restarted after a stack overflow)")
        }
        // `rp2_logic::safeboot::reset_kind` never says brown-out.
        (true, LastReset::Clean | LastReset::BrownOut) => board_name!(),
    }
}

/// The board info for [`board_name`].
pub fn board_info(d: &Decision) -> BoardInfo {
    BoardInfo {
        name: board_name(d),
        firmware: env!("CARGO_PKG_VERSION"),
        identity: &crate::board::IDENTITY,
        bootsel: crate::BOARD.run.bootsel,
    }
}

/// Starts the watchdog: on timeout reset everything but the oscillators
/// ([`select_watchdog_resets`]); paused while a debugger halts the core.
fn start_watchdog() {
    let wd = pac::WATCHDOG;
    wd.ctrl().modify(|w| w.set_enable(false));
    select_watchdog_resets();
    wd.load()
        .write_value(pac::watchdog::regs::Load(WATCHDOG_LOAD));
    wd.ctrl().modify(|w| {
        w.set_pause_dbg0(true);
        w.set_pause_dbg1(true);
        w.set_pause_jtag(true);
        w.set_enable(true);
    });
}

/// What a watchdog reset resets: every PSM stage except the ring and
/// crystal oscillators, as the Pico SDK's `watchdog_reboot` selects
/// (`PSM_WDSEL_BITS & ~(ROSC | XOSC)`; the chip's mask is
/// `rp2_logic::chip::Chip::psm_wdsel`).
///
/// Not embassy-rp 0.10's `Watchdog`: it writes the RP2040 layout
/// (`0x0001_ffff & !0b11`), which on the RP2350 (25 stages: PROC_COLD, OTP,
/// ROSC, XOSC, ..., SIO, ACCESSCTRL, PROC0, PROC1) selects both
/// oscillators and leaves the processors, SIO and XIP out.
fn select_watchdog_resets() {
    pac::PSM
        .wdsel()
        .write_value(pac::psm::regs::Wdsel(CHIP.psm_wdsel()));
}

/// Reloads the watchdog; once the board has been up for
/// `rp2_logic::safeboot::STABLE_US`, also clears the crash count.
/// Thread mode only.
pub fn feed() {
    pac::WATCHDOG
        .load()
        .write_value(pac::watchdog::regs::Load(WATCHDOG_LOAD));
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

/// Reboots into the boot ROM's USB bootloader (BOOTSEL: the USB drive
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

/// A crash: halt for an attached debugger (where the chip can tell),
/// else record and reset.
fn crash(cause: Cause) -> ! {
    if chip::debugger_attached() {
        loop {
            cortex_m::asm::bkpt();
        }
    }
    reset_with(cause)
}

/// The HardFault handler proper on the RP2350, entered from the chip's
/// `HardFault` (`crate::chip`) on a safe stack.
#[cfg(feature = "rp235xa")]
pub extern "C" fn hard_fault() -> ! {
    crash_on_fault(Cause::Fault)
}

/// A HardFault, recorded as `cause` (a fault, or on the RP2040 a stack
/// overflow), on a safe stack.
pub fn crash_on_fault(cause: Cause) -> ! {
    #[cfg(feature = "defmt")]
    defmt::error!("HardFault");
    crash(cause)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    #[cfg(feature = "defmt")]
    defmt::error!("panic: {}", defmt::Display2Format(info));
    #[cfg(not(feature = "defmt"))]
    let _ = info;
    crash(Cause::Panic)
}

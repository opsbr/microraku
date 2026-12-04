//! The RISC-V chips' pieces (the C6 and C3, ADR 0018 D3's `chip/riscv.rs`):
//! the stack pointer, WFI, the exception handler, and the stack backstop
//! (ADR 0018 D9), behind ADR 0012's software floor (the runtime's stack
//! check against the carve's stack bottom, `Platform::stack_free`):
//!
//! * **Debug trigger 2** over the carved guard: a NAPOT store match whose
//!   action is a breakpoint exception, precise (the store does not
//!   happen). Written with stable `asm!` (`tselect`, `tcontrol`, `tdata1`,
//!   `tdata2`), the sequence of esp-hal 1.2.3's crate-private
//!   `debugger::set_watchpoint`, then read back (`esp_logic::guard::trigger_took`).
//!   `crate::safeboot`'s exception handler records "stack overflow" when
//!   the trigger's `hit` bit is set (or the fault address or SP lies in
//!   the guard). The values are `esp_logic::guard`'s. A trap clears
//!   `tcontrol.mte` for its handler, so the trigger covers the main task
//!   only, and [`reassert`] (from every watchdog feed) sets `mte` again in
//!   case a nested interrupt lost it (`esp_logic::guard`'s docs).
//! * **The SP monitor** (ASSIST_DEBUG): an interrupt when SP leaves the
//!   carved stack, a second signal; its handler records the overflow and
//!   resets.
//!
//! Triggers belong to the debugger while probe-rs is attached, so the
//! firmware arms trigger 2 only without one. Whether the chips have a
//! third trigger is read back through `tselect` (D9: UNVERIFIED until tier
//! 2); without one, or when the trigger does not hold what was written,
//! the firmware refuses to start, with one sentence. Boards without the
//! hardware backstop (`esp_logic::boards::BoardDef::debug_backstop`:
//! `esp32c3-qemu`, as Espressif QEMU has two triggers and no ASSIST_DEBUG)
//! arm neither and keep the software floor.

#[cfg(debug_backstop)]
use core::sync::atomic::{AtomicBool, Ordering};

use esp_hal::peripherals::ASSIST_DEBUG;
use esp_logic::boards::Carve;
#[cfg(debug_backstop)]
use esp_logic::guard::{self, TCONTROL_MTE, TDATA1_HIT, TDATA1_STORE_NAPOT, TRIGGER};
use port_common::safeboot::Cause;

use crate::safeboot::crash;

/// The stack pointer.
#[inline(always)]
pub fn stack_pointer() -> u32 {
    let sp: u32;
    // SAFETY: reads a register.
    unsafe { core::arch::asm!("mv {0}, sp", out(reg) sp, options(nomem, nostack)) };
    sp
}

/// Waits for an interrupt (`wfi`), inside the caller's critical section: a
/// pending interrupt ends it even with `mstatus.MIE` clear, and its handler
/// runs when the critical section ends (`crate::timers::sleep`).
#[inline(always)]
pub fn wait_for_interrupt() {
    // SAFETY: `wfi` only waits for an interrupt.
    unsafe { core::arch::asm!("wfi", options(nomem, nostack)) };
}

/// The exception handler (esp-hal's trap entry calls it for every
/// exception; its own, which formats the trap frame, is off): a store
/// into the stack guard (trigger 2's breakpoint, or a fault address or SP
/// inside the guard) is a stack overflow, anything else a fault.
#[unsafe(no_mangle)]
extern "C" fn ExceptionHandler(_trap_frame: *const u8) -> ! {
    let mtval: u32;
    // SAFETY: reads a CSR.
    unsafe { core::arch::asm!("csrr {0}, mtval", out(reg) mtval, options(nomem, nostack)) };
    let sp = stack_pointer();
    let hit = trigger_hit();
    if esp_logic::guard::is_overflow(crate::heap::guard(), hit, mtval, sp) {
        crash(Cause::Overflow, "stack overflow")
    } else {
        crash(Cause::Fault, "fault")
    }
}

/// Set once trigger 2 is armed: [`reassert`] keeps `tcontrol.mte` on.
#[cfg(debug_backstop)]
static ARMED: AtomicBool = AtomicBool::new(false);

/// Arms trigger 2 over `carve`'s guard and the SP monitor over its stack.
/// `Err` (the refusal's sentence) when the hart has no trigger 2 or it does
/// not take the values.
#[cfg(debug_backstop)]
pub fn arm(carve: &Carve, assist: ASSIST_DEBUG<'static>) -> Result<(), &'static str> {
    use esp_hal::assist_debug::DebugAssist;
    use esp_hal::interrupt::Priority;

    if !esp_hal::debugger::debugger_connected() {
        let Some(tdata2) = guard::napot(carve.guard.base, carve.guard.size) else {
            return Err("the stack guard is not one NAPOT range: a firmware bug");
        };
        let selected: u32;
        // SAFETY: selects trigger 2, reads `tselect` back (a hart without
        // that trigger reads another value), and only if it exists writes
        // its match control, address and the machine-mode enable. Trigger
        // 2 is ours alone: esp-hal uses 0 and 1, and both are off.
        unsafe {
            core::arch::asm!(
                "csrw 0x7a0, {id}",   // tselect
                "csrr {sel}, 0x7a0",
                id = in(reg) TRIGGER,
                sel = out(reg) selected,
            );
        }
        if selected != TRIGGER {
            return Err("this chip has no third debug trigger for the stack guard");
        }
        let (t1, t2): (u32, u32);
        // SAFETY: as above, with trigger 2 selected; then reads both back.
        unsafe {
            core::arch::asm!(
                "csrw 0x7a5, {tcontrol}", // tcontrol: mte
                "csrw 0x7a1, {tdata1}",   // tdata1: type 2, store, NAPOT, m
                "csrw 0x7a2, {tdata2}",   // tdata2: the guard
                "csrr {t1}, 0x7a1",
                "csrr {t2}, 0x7a2",
                tcontrol = in(reg) TCONTROL_MTE,
                tdata1 = in(reg) TDATA1_STORE_NAPOT,
                tdata2 = in(reg) tdata2,
                t1 = out(reg) t1,
                t2 = out(reg) t2,
            );
        }
        if !guard::trigger_took(t1, t2, tdata2) {
            return Err(
                "debug trigger 2 does not hold the stack guard (a debugger may own it): \
                        power-cycle the board",
            );
        }
        ARMED.store(true, Ordering::Relaxed);
    }
    let mut monitor = DebugAssist::new(assist);
    monitor.set_interrupt_handler(esp_hal::interrupt::InterruptHandler::new(
        sp_monitor,
        Priority::max(),
    ));
    let (lo, hi) = guard::sp_bounds(carve.stack);
    monitor.enable_sp_monitor(lo, hi);
    // The driver has no `Drop`: the monitor and its handler stay enabled.
    Ok(())
}

/// The board has no hardware backstop (`esp32c3-qemu`): nothing to arm.
#[cfg(not(debug_backstop))]
pub fn arm(_carve: &Carve, _assist: ASSIST_DEBUG<'static>) -> Result<(), &'static str> {
    Ok(())
}

/// Sets `tcontrol.mte` again (the main task, from every watchdog feed): a
/// nested interrupt that returned may have left it cleared, as `mpte` is
/// one level deep (`esp_logic::guard`'s docs).
pub fn reassert() {
    #[cfg(debug_backstop)]
    if ARMED.load(Ordering::Relaxed) {
        // SAFETY: sets the machine-mode trigger enable; the triggers' own
        // settings are unchanged.
        unsafe {
            core::arch::asm!("csrs 0x7a5, {mte}", mte = in(reg) TCONTROL_MTE, options(nostack));
        }
    }
}

/// Whether trigger 2 fired (read in the exception handler; the trap
/// cleared `tcontrol.mte`, so reading it cannot fire it again).
pub fn trigger_hit() -> bool {
    #[cfg(debug_backstop)]
    {
        if !ARMED.load(Ordering::Relaxed) {
            return false;
        }
        let tdata1: u32;
        // SAFETY: selects trigger 2 and reads its `tdata1`.
        unsafe {
            core::arch::asm!(
                "csrw 0x7a0, {id}",
                "csrr {t}, 0x7a1",
                id = in(reg) TRIGGER,
                t = out(reg) tdata1,
            );
        }
        tdata1 & TDATA1_HIT != 0
    }
    #[cfg(not(debug_backstop))]
    false
}

/// The SP monitor's interrupt: SP left the carved stack.
#[cfg(debug_backstop)]
extern "C" fn sp_monitor() {
    crash(Cause::Overflow, "stack overflow (SP monitor)")
}

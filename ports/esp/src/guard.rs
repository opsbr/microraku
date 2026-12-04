//! The stack backstop of the C6 and C3 (ADR 0018 D9), behind ADR 0012's
//! software floor (the runtime's stack check against the carve's stack
//! bottom, `Platform::stack_free`):
//!
//! * **Debug trigger 2** over the carved guard: a NAPOT store match whose
//!   action is a breakpoint exception, precise (the store does not
//!   happen). Written with stable `asm!` (`tselect`, `tcontrol`, `tdata1`,
//!   `tdata2`), the sequence of esp-hal 1.2.3's crate-private
//!   `debugger::set_watchpoint`. `crate::safeboot`'s exception handler
//!   records "stack overflow" when the trigger's `hit` bit is set (or the
//!   fault address or SP lies in the guard). The values are
//!   `esp_logic::guard`'s.
//! * **The SP monitor** (ASSIST_DEBUG): an interrupt when SP leaves the
//!   carved stack, a second signal; its handler records the overflow and
//!   resets.
//!
//! Triggers belong to the debugger while probe-rs is attached, so the
//! firmware arms trigger 2 only without one. Whether the chips have a
//! third trigger is read back through `tselect` (D9: UNVERIFIED until tier
//! 2); without one the firmware refuses to start, with one sentence.

use esp_hal::assist_debug::DebugAssist;
use esp_hal::interrupt::Priority;
use esp_hal::peripherals::ASSIST_DEBUG;
use esp_logic::boards::Carve;
use esp_logic::guard::{self, TCONTROL_MTE, TDATA1_HIT, TDATA1_STORE_NAPOT, TRIGGER};
use port_common::safeboot::Cause;

/// Arms trigger 2 over `carve`'s guard and the SP monitor over its stack.
/// `Err` (the refusal's sentence) when the hart has no trigger 2.
pub fn arm(carve: &Carve, assist: ASSIST_DEBUG<'static>) -> Result<(), &'static str> {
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
        // SAFETY: as above, with trigger 2 selected.
        unsafe {
            core::arch::asm!(
                "csrw 0x7a5, {tcontrol}", // tcontrol: mte
                "csrw 0x7a1, {tdata1}",   // tdata1: store, NAPOT, m
                "csrw 0x7a2, {tdata2}",   // tdata2: the guard
                tcontrol = in(reg) TCONTROL_MTE,
                tdata1 = in(reg) TDATA1_STORE_NAPOT,
                tdata2 = in(reg) tdata2,
            );
        }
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

/// Whether trigger 2 fired (read in the exception handler; the trap
/// cleared `tcontrol.mte`, so reading it cannot fire it again).
pub fn trigger_hit() -> bool {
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

/// The SP monitor's interrupt: SP left the carved stack.
extern "C" fn sp_monitor() {
    crate::safeboot::crash(Cause::Overflow, "stack overflow (SP monitor)")
}

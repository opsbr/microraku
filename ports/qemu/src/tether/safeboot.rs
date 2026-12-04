//! Safe boot on the QEMU tether board: the boards' policy
//! (`port_common::safeboot`) over a scratch word in RAM.
//!
//! The Pico keeps its crash record in a watchdog scratch register, which
//! survives every reset but power-on. Here the record is a word in
//! `.uninit`: QEMU keeps RAM through the system reset `SYSRESETREQ`
//! asks for (it reloads only the ELFs' loaded segments), and a new QEMU
//! (a power-on, or a power cut by the tests) starts with zeroed RAM, which
//! reads as "no record". A HardFault ([`crate::crashed`]) records
//! [`Cause::Fault`] and resets; a reset on request (`RESET`, the console's
//! `reset`) records [`Cause::Requested`]. A panic still ends QEMU, so a
//! test sees it at once. The stable-uptime clearing of the Pico
//! (`STABLE_US`) is left out: test runs are short.

use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use port_common::safeboot::{self, Cause, Decision, LastReset, ResetKind};

use crate::arch::machine_name;

/// The scratch word (see the module docs).
#[link_section = ".uninit.microraku.safeboot"]
static mut SCRATCH: MaybeUninit<u32> = MaybeUninit::uninit();

fn read() -> u32 {
    // SAFETY: a word of RAM only this module accesses, from thread mode
    // or the HardFault handler (which never returns); any bit pattern is
    // a valid u32, and `decide` treats a foreign one as no record.
    unsafe { addr_of_mut!(SCRATCH).cast::<u32>().read_volatile() }
}

fn write(v: u32) {
    // SAFETY: as in `read`.
    unsafe { addr_of_mut!(SCRATCH).cast::<u32>().write_volatile(v) }
}

/// Decides this boot (autorun or safe boot) and records it.
pub fn boot() -> Decision {
    // No watchdog here, and no reset reason to read: the record decides.
    let d = safeboot::decide(read(), ResetKind::Software);
    write(d.record);
    d
}

/// The board's name for the banner, `HELLO` and `INFO`: says when this
/// boot follows a crash or skips autorun, as the Pico's does.
pub fn board_name(d: &Decision) -> &'static str {
    match (d.autorun, d.last) {
        (false, _) => machine_name!(
            " (safe boot: autorun skipped after 3 crash resets; \
             `microraku --board PORT --uninstall` removes the program)"
        ),
        (true, LastReset::Panic) => machine_name!(" (restarted after a panic)"),
        (true, LastReset::Fault) => machine_name!(" (restarted after a fault)"),
        (true, LastReset::Watchdog) => machine_name!(" (restarted after a hang: watchdog)"),
        (true, LastReset::Overflow) => machine_name!(" (restarted after a stack overflow)"),
        (true, LastReset::Clean | LastReset::BrownOut) => crate::platform::BOARD_NAME,
    }
}

/// Records `cause`, keeping the crash count unless the reset was asked
/// for, and resets the machine.
pub fn reset_with(cause: Cause) -> ! {
    let (_, crashes) = safeboot::parse(read());
    let keep = if cause == Cause::Requested { 0 } else { crashes };
    write(safeboot::record(cause, keep));
    crate::arch::sys_reset()
}

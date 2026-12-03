//! Turning crashes into TAP: stack limit, HardFault and panic handlers.
//!
//! Any fault or panic prints `Bail out! <reason>` (on a line of its own, even
//! if a program was mid-line) and ends the firmware through
//! `crate::crashed`: the suite firmware exits QEMU with status 1, so
//! `tools/run-qemu` reports the failure instead of waiting for its timeout;
//! the tether firmware records the crash for safe boot and resets, as the
//! Pico does.
//!
//! **The thumbv6m lane** (`cfg(v6m)`, ADR 0014 D8): ARMv6-M has no
//! `MSPLIM`/`PSPLIM`, but the AN505's Cortex-M33 that runs the code does,
//! so the limits stand in for the RP2040's MPU guards. The v6-M assembler
//! rejects the registers' names, so their `msr` instructions are written
//! as `.inst.w` encodings. The lane also sets CCR.UNALIGN_TRP, so an
//! unaligned access faults as it would on a Cortex-M0+.

use core::arch::global_asm;
use core::panic::PanicInfo;

use port_common::stack::msplim_for;
use port_common::tap::{write_u32, Sink};

use crate::console::Console;

extern "C" {
    /// Lowest address of the main stack (MSP) region, from cortex-m-rt (or,
    /// on the v6m tether firmware, `tether-v6m.x`: the handler stack).
    static _stack_end: u32;
}

/// What ended the firmware, for `crate::crashed` (each firmware's
/// `main.rs` defines it).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Crash {
    /// A HardFault (including a stack overflow).
    Fault,
    /// A panic.
    Panic,
}

/// Configurable Fault Status Register.
const CFSR: *const u32 = 0xE000_ED28 as *const u32;
/// CFSR.UFSR.STKOF: a stack-limit check failed.
const CFSR_STKOF: u32 = 1 << 20;

/// Arms the Armv8-M stack limit (`MSPLIM`) so the main stack cannot grow into
/// the heap. The limit is `_stack_end` rounded up to the 8 bytes `MSPLIM`
/// resolves (see [`port_common::stack`]), so no heap byte is ever writable by
/// an overflowing stack. On the v6m lane also traps unaligned accesses.
pub fn init_stack_limit() {
    // A linker symbol: only its address is meaningful.
    let limit = msplim_for(core::ptr::addr_of!(_stack_end) as u32);
    // SAFETY: the current stack pointer is far above the bottom of the stack
    // region this early in `main`, so setting the limit cannot fault now.
    #[cfg(not(v6m))]
    unsafe {
        cortex_m::register::msplim::write(limit)
    };
    #[cfg(v6m)]
    // SAFETY: as above; `msr MSPLIM, r0` only changes the limit. CCR is the
    // System Control Block's configuration register; setting UNALIGN_TRP
    // only makes unaligned accesses fault (the code makes none: the lane
    // checks that).
    unsafe {
        core::arch::asm!(".inst.w 0xf380880a", in("r0") limit, options(nomem, nostack));
        const CCR: *mut u32 = 0xE000_ED14 as *mut u32;
        const UNALIGN_TRP: u32 = 1 << 3;
        CCR.write_volatile(CCR.read_volatile() | UNALIGN_TRP);
    }
}

// The HardFault vector. A stack overflow enters here with SP at the limit, so
// before running any Rust code the handler lifts the limit and resets SP to the
// top of the main stack (it never returns, so the old stack is dead anyway).
// Defining the global `HardFault` symbol overrides cortex-m-rt's weak default.
#[cfg(not(v6m))]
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
    "    b {report}",
    report = sym hard_fault_report,
);

// The same in ARMv6-M: `msr MSPLIM, r0` as its encoding, and a `bx` (a
// Thumb-1 `b` reaches only 2 KB).
#[cfg(v6m)]
global_asm!(
    ".section .HardFault.microraku, \"ax\"",
    ".global HardFault",
    ".type HardFault, %function",
    ".thumb_func",
    "HardFault:",
    "    movs r0, #0",
    "    .inst.w 0xf380880a",
    "    ldr r0, =_stack_start",
    "    mov sp, r0",
    "    ldr r0, ={report}",
    "    bx r0",
    "    .ltorg",
    report = sym hard_fault_report,
);

extern "C" fn hard_fault_report() -> ! {
    // SAFETY: CFSR is an always-readable System Control Block register.
    let cfsr = unsafe { CFSR.read_volatile() };
    let mut out = Console::open();
    if cfsr & CFSR_STKOF != 0 {
        out.write_str("\nBail out! HardFault: stack overflow\n");
    } else {
        out.write_str("\nBail out! HardFault, CFSR=");
        write_u32(&mut out, cfsr);
        out.write_str("\n");
    }
    crate::crashed(Crash::Fault)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let mut out = Console::open();
    out.write_str("\nBail out! panic: ");
    // Formatted messages ("memory allocation of N bytes failed", "index out
    // of bounds: ...") need `core::fmt`, which the firmware links anyway
    // (core's own panics use it); this path runs at most once.
    let _ = core::fmt::Write::write_fmt(&mut out, format_args!("{}", info.message()));
    if let Some(loc) = info.location() {
        out.write_str(" at ");
        out.write_str(loc.file());
        out.write_str(":");
        write_u32(&mut out, loc.line());
    }
    out.write_str("\n");
    crate::crashed(Crash::Panic)
}

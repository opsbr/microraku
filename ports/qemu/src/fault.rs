//! Turning crashes into TAP: stack limit, HardFault and panic handlers.
//!
//! Any fault or panic prints `Bail out! <reason>` (on a line of its own, even
//! if a program was mid-line) and exits QEMU with status 1, so
//! `tools/run-qemu` reports the failure instead of waiting for its timeout.

use core::arch::global_asm;
use core::panic::PanicInfo;

use port_common::stack::msplim_for;
use port_common::tap::{write_u32, Sink};

use crate::console::{self, Console};

extern "C" {
    /// Lowest address of the stack region (top of `.uninit`), from cortex-m-rt.
    static _stack_end: u32;
}

/// Configurable Fault Status Register.
const CFSR: *const u32 = 0xE000_ED28 as *const u32;
/// CFSR.UFSR.STKOF: a stack-limit check failed.
const CFSR_STKOF: u32 = 1 << 20;

/// Arms the Armv8-M stack limit (`MSPLIM`) so the main stack cannot grow into
/// the heap. The limit is `_stack_end` rounded up to the 8 bytes `MSPLIM`
/// resolves (see [`port_common::stack`]), so no heap byte is ever writable by
/// an overflowing stack.
pub fn init_stack_limit() {
    // A linker symbol: only its address is meaningful.
    let limit = msplim_for(core::ptr::addr_of!(_stack_end) as u32);
    // SAFETY: the current stack pointer is far above the bottom of the stack
    // region this early in `main`, so setting the limit cannot fault now.
    unsafe { cortex_m::register::msplim::write(limit) };
}

// The HardFault vector. A stack overflow enters here with SP at the limit, so
// before running any Rust code the handler lifts the limit and resets SP to the
// top of RAM (it never returns, so the old stack is dead anyway). Defining the
// global `HardFault` symbol overrides cortex-m-rt's weak default.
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
    console::exit(false)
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
    console::exit(false)
}

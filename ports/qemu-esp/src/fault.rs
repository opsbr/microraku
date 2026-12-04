//! Turning crashes into TAP: the stack guard, the exception report and the
//! panic handler.
//!
//! Any exception or panic prints `Bail out! <reason>` (on a line of its
//! own) and ends the firmware through `crate::crashed`: the suite firmware
//! exits QEMU with status 1; the tether firmware records the crash for
//! safe boot and resets, as the boards do.
//!
//! **The guard** (ADR 0018 D9's backstop, as `virt` can show it): the
//! 8 KiB below the stack, 8 KiB-aligned (the layout scripts of build.rs:
//! `__microraku_guard`), is a PMP region with no permissions and the lock
//! bit, so machine-mode code that touches it takes a precise access fault
//! before the store happens. That stands in for the boards' NAPOT debug
//! trigger on the same range, which upstream QEMU does not model (it
//! forces `mcontrol.match` to 0). The exception entry (`crate::arch`) has
//! already moved the stack pointer to the top of the stack, and the lock
//! holds until the machine resets, so the report never touches the guard.
//! The software floor (ADR 0012, the standalone REPL's) is the primary
//! check, as on every board; this catches what passes it.

use core::arch::asm;
use core::panic::PanicInfo;

use port_common::tap::{write_u32, Sink};

use crate::console::Console;

extern "C" {
    /// The guard's base (8 KiB-aligned; the layout scripts).
    static __microraku_guard: u8;
}

/// The guard's size: esp-logic's, the boards'.
pub const GUARD: usize = esp_logic::boards::GUARD as usize;

/// What ended the firmware, for `crate::crashed` (each firmware's
/// `main.rs` defines it).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Crash {
    /// An exception (including a stack overflow).
    Fault,
    /// A panic.
    Panic,
}

/// `mcause` exception codes the report names.
const LOAD_ACCESS_FAULT: usize = 5;
const STORE_ACCESS_FAULT: usize = 7;

/// The guard's range.
fn guard() -> (usize, usize) {
    // A linker symbol: only its address is meaningful.
    let base = core::ptr::addr_of!(__microraku_guard) as usize;
    (base, base + GUARD)
}

/// Locks the guard (PMP entry 0: NAPOT over [`GUARD`] bytes, no access,
/// locked so machine mode obeys it). Call first thing in `main`.
pub fn init_stack_limit() {
    let (base, _) = guard();
    // NAPOT: the base with the low bits set to half the size, minus one.
    let addr = (base | (GUARD / 2 - 1)) >> 2;
    // pmpcfg0's entry 0: L (0x80) | A = NAPOT (0x18), R = W = X = 0.
    let cfg: usize = 0x98;
    // SAFETY: the guard is RAM no code uses (the layout scripts reserve
    // it), and the current stack is above it, so locking it cannot fault
    // anything now. Entries 1..15 stay off; machine-mode accesses they do
    // not match succeed.
    unsafe {
        asm!(
            "csrw pmpaddr0, {addr}",
            "csrw pmpcfg0, {cfg}",
            addr = in(reg) addr,
            cfg = in(reg) cfg,
            options(nostack),
        );
    }
}

/// The exception report: `_start_trap` jumps here (never a call: nothing
/// to return to) with the stack pointer at the top of the stack.
#[no_mangle]
extern "C" fn microraku_exception() -> ! {
    let (mcause, mepc, mtval): (usize, usize, usize);
    // SAFETY: reads the trap CSRs; no memory access.
    unsafe {
        asm!(
            "csrr {0}, mcause",
            "csrr {1}, mepc",
            "csrr {2}, mtval",
            out(reg) mcause,
            out(reg) mepc,
            out(reg) mtval,
            options(nomem, nostack),
        );
    }
    let (lo, hi) = guard();
    let mut out = Console::open();
    if matches!(mcause, LOAD_ACCESS_FAULT | STORE_ACCESS_FAULT) && (lo..hi).contains(&mtval) {
        out.write_str("\nBail out! trap: stack overflow\n");
    } else {
        out.write_str("\nBail out! trap: mcause=");
        write_u32(&mut out, mcause as u32);
        out.write_str(" mepc=");
        write_hex(&mut out, mepc as u32);
        out.write_str(" mtval=");
        write_hex(&mut out, mtval as u32);
        out.write_str("\n");
    }
    crate::crashed(Crash::Fault)
}

fn write_hex(out: &mut Console, n: u32) {
    let mut digits = [0u8; 10];
    digits[0] = b'0';
    digits[1] = b'x';
    for (i, d) in digits[2..].iter_mut().enumerate() {
        *d = b"0123456789abcdef"[(n >> (28 - 4 * i)) as usize & 0xF];
    }
    out.write_str(core::str::from_utf8(&digits).unwrap_or("0x?"));
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let mut out = Console::open();
    out.write_str("\nBail out! panic: ");
    // Formatted messages need `core::fmt`, which the firmware links anyway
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

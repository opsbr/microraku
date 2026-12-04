//! What the port's machine-neutral modules need from the core and the
//! machine, in one place: here the Cortex-M33 of QEMU's `mps2-an505`.
//!
//! `board.rs`, `hal.rs`, `mmio.rs`, `suite.rs`, `vm.rs`, `console.rs`,
//! `stackmeter.rs` and the tether firmware's `platform.rs`, `flash.rs`,
//! `safeboot.rs` and `semi.rs` name the machine only through this module,
//! so `ports/qemu-esp` (the RISC-V stand-ins for the ESP32-C6 and -C3 on
//! QEMU's `virt`, ADR 0018 D12) compiles the same files against its own
//! `arch.rs`. Everything here is a re-export or an `#[inline(always)]`
//! wrapper, so the generated code is what the modules had before.

/// Waits for an interrupt (`wfi`). Inside a critical section it still
/// wakes on a pending interrupt, which runs once the section ends.
pub use cortex_m::asm::wfi;

/// Arm semihosting (`hio`, `debug`, `nr`, `syscall1`): the test console,
/// QEMU's exit status and the tether firmware's command line.
pub use cortex_m_semihosting as semihosting;

/// The machine's name in `HELLO`, the banner and `INFO` of the tether
/// board, alone or with a note: `machine_name!()`, `machine_name!(" (…)")`.
#[allow(unused_macros)] // the tether firmware's
macro_rules! machine_name {
    () => {
        "qemu-an505"
    };
    ($note:literal) => {
        concat!("qemu-an505", $note)
    };
}
#[allow(unused_imports)] // the tether firmware's
pub(crate) use machine_name;

/// The stack pointer of the code running now (thread mode: PSP on the
/// split layout, else MSP).
#[inline(always)]
pub fn sp() -> usize {
    let sp: usize;
    // SAFETY: reads the stack pointer register; no memory access.
    unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack)) };
    sp
}

/// Resets the machine (`SYSRESETREQ`): QEMU resets the CPU and reloads the
/// ELFs' segments; RAM outside them keeps its contents.
#[allow(dead_code)] // the tether firmware's
#[inline(always)]
pub fn sys_reset() -> ! {
    cortex_m::peripheral::SCB::sys_reset()
}

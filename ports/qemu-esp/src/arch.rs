//! The machine under both firmwares: a RISC-V hart in machine mode on
//! QEMU's `virt` (ADR 0018 D12). Start-up, the trap entry, the critical
//! section, semihosting and the few instructions the shared modules of
//! `ports/qemu` need (`wfi`, the stack pointer, a reset), under the names
//! `ports/qemu/src/arch.rs` gives them on the Cortex-M33.
//!
//! **Start-up** (`_start`, the ELF entry QEMU's reset vector jumps to):
//! global and stack pointers, interrupts off, the trap vector, `.data`
//! copied from its load image (with the RAM-placed interpreter loop, so a
//! `fence.i` follows), `.bss` zeroed, then the firmware's
//! `microraku_main`. `.uninit` (the static heaps, the safe-boot word) is
//! left as it is.
//!
//! **Traps** (`_start_trap`, direct mode): an interrupt saves the
//! caller-saved registers on the current stack (one stack, as on the ESP
//! chips, whose interrupts run on the main stack too) and calls the
//! firmware's `microraku_interrupt(mcause)`; an exception never returns:
//! the stack pointer moves to the top of the stack first (it may be inside
//! the guard after an overflow), then `crate::fault`'s report runs. QEMU
//! handles semihosting's `ebreak` itself, so it never traps.
//!
//! **Semihosting** is the Arm-compatible interface QEMU's RISC-V targets
//! implement (`slli x0, x0, 0x1f; ebreak; srai x0, x0, 7`, uncompressed,
//! in one page; `-semihosting-config enable=on`), behind the subset of
//! `cortex-m-semihosting`'s API the shared modules use, so they need no
//! change and the port no crate (ADR 0018 D4: "about 20 lines of `asm!`").

use core::arch::{asm, global_asm};

global_asm!(
    ".section .text.microraku_start, \"ax\"",
    ".global _start",
    "_start:",
    ".option push",
    ".option norelax",
    "    la gp, __global_pointer$",
    ".option pop",
    "    la sp, _stack_start",
    "    csrw mie, zero",
    "    csrci mstatus, 8",
    "    la t0, _start_trap",
    "    csrw mtvec, t0",
    // .data from its load image.
    "    la t0, __sdata",
    "    la t1, __edata",
    "    la t2, __sidata",
    "1:  bgeu t0, t1, 2f",
    "    lw t3, 0(t2)",
    "    sw t3, 0(t0)",
    "    addi t0, t0, 4",
    "    addi t2, t2, 4",
    "    j 1b",
    // .bss zeroed.
    "2:  la t0, __sbss",
    "    la t1, __ebss",
    "3:  bgeu t0, t1, 4f",
    "    sw zero, 0(t0)",
    "    addi t0, t0, 4",
    "    j 3b",
    // `fence.i` (Zifencei; written as its encoding): the loop copied into
    // `.data` is code.
    "4:  .insn i 0x0F, 1, x0, x0, 0",
    "    call microraku_main",
    "5:  wfi",
    "    j 5b",
    "",
    ".section .text.microraku_trap, \"ax\"",
    ".balign 4",
    ".global _start_trap",
    "_start_trap:",
    "    csrw mscratch, t0",
    "    csrr t0, mcause",
    "    bltz t0, 6f",
    // An exception: report on the top of the stack, never return.
    "    la sp, _stack_start",
    "    tail microraku_exception",
    "6:  csrr t0, mscratch",
    "    addi sp, sp, -64",
    "    sw ra, 0(sp)",
    "    sw t0, 4(sp)",
    "    sw t1, 8(sp)",
    "    sw t2, 12(sp)",
    "    sw a0, 16(sp)",
    "    sw a1, 20(sp)",
    "    sw a2, 24(sp)",
    "    sw a3, 28(sp)",
    "    sw a4, 32(sp)",
    "    sw a5, 36(sp)",
    "    sw a6, 40(sp)",
    "    sw a7, 44(sp)",
    "    sw t3, 48(sp)",
    "    sw t4, 52(sp)",
    "    sw t5, 56(sp)",
    "    sw t6, 60(sp)",
    "    csrr a0, mcause",
    "    call microraku_interrupt",
    "    lw ra, 0(sp)",
    "    lw t0, 4(sp)",
    "    lw t1, 8(sp)",
    "    lw t2, 12(sp)",
    "    lw a0, 16(sp)",
    "    lw a1, 20(sp)",
    "    lw a2, 24(sp)",
    "    lw a3, 28(sp)",
    "    lw a4, 32(sp)",
    "    lw a5, 36(sp)",
    "    lw a6, 40(sp)",
    "    lw a7, 44(sp)",
    "    lw t3, 48(sp)",
    "    lw t4, 52(sp)",
    "    lw t5, 56(sp)",
    "    lw t6, 60(sp)",
    "    addi sp, sp, 64",
    "    mret",
);

/// `mcause`'s interrupt codes the firmwares enable.
pub mod irq {
    /// The machine timer (CLINT `mtimecmp`, `crate::alarm`).
    pub const MACHINE_TIMER: usize = 7;
    /// Machine external interrupts (the PLIC: the tether's UART).
    #[allow(dead_code)] // the tether firmware's
    pub const MACHINE_EXTERNAL: usize = 11;
}

/// The interrupt code of an interrupt's `mcause`.
pub fn irq_code(mcause: usize) -> usize {
    mcause & !(1 << (usize::BITS - 1))
}

/// Waits for an interrupt. With `mstatus.MIE` clear (inside a critical
/// section) it still wakes on an enabled pending interrupt, which runs
/// once the section ends (the RISC-V privileged spec, WFI).
#[inline(always)]
pub fn wfi() {
    // SAFETY: `wfi` only stalls the hart until an interrupt is pending.
    unsafe { asm!("wfi", options(nomem, nostack)) };
}

/// The stack pointer of the code running now.
#[inline(always)]
pub fn sp() -> usize {
    let sp: usize;
    // SAFETY: reads the stack pointer register; no memory access.
    unsafe { asm!("mv {}, sp", out(reg) sp, options(nomem, nostack)) };
    sp
}

/// `virt`'s test device (SiFive's "test finisher"): writing `0x7777`
/// resets the machine.
const VIRT_TEST: *mut u32 = 0x0010_0000 as *mut u32;

/// Resets the machine: QEMU resets the hart and the devices and reloads
/// the ELFs' segments; RAM outside them keeps its contents.
#[allow(dead_code)] // the tether firmware's
pub fn sys_reset() -> ! {
    // SAFETY: the test device's one register; a write of 0x7777 asks QEMU
    // for a system reset.
    unsafe { VIRT_TEST.write_volatile(0x7777) };
    loop {
        wfi();
    }
}

/// Enables interrupts (`mstatus.MIE`), after the sources are set up. A
/// compiler barrier (no `nomem`), as the critical section's release is:
/// memory written before it is written before a handler can run.
pub fn enable_interrupts() {
    // SAFETY: the handlers only touch state behind `critical_section`.
    unsafe { asm!("csrsi mstatus, 8", options(nostack)) };
}

/// Enables machine interrupt `code` in `mie` (7: the timer, 11: external).
pub fn enable_irq(code: usize) {
    // SAFETY: `mie` only gates interrupts; their handlers are installed
    // (`_start_trap`).
    unsafe { asm!("csrs mie, {}", in(reg) 1usize << code, options(nomem, nostack)) };
}

/// The machine's name in `HELLO`, the banner and `INFO` of the tether
/// board, alone or with a note: `machine_name!()`, `machine_name!(" (…)")`.
#[allow(unused_macros)] // the tether firmware's
macro_rules! machine_name {
    () => {
        "qemu-virt"
    };
    ($note:literal) => {
        concat!("qemu-virt", $note)
    };
}
#[allow(unused_imports)] // the tether firmware's
pub(crate) use machine_name;

/// The single-hart critical section: `mstatus.MIE` cleared, and restored
/// to what it was.
struct CriticalSection;
critical_section::set_impl!(CriticalSection);

// SAFETY: one hart; with MIE clear no interrupt handler runs, so nothing
// else can enter a critical section until `release` restores MIE.
unsafe impl critical_section::Impl for CriticalSection {
    unsafe fn acquire() -> bool {
        let mstatus: usize;
        // SAFETY: clears MIE and returns the old mstatus; the compiler must
        // not move memory accesses across it (no `nomem`).
        unsafe { asm!("csrrci {}, mstatus, 8", out(reg) mstatus, options(nostack)) };
        mstatus & 8 != 0
    }

    unsafe fn release(was_enabled: bool) {
        if was_enabled {
            // SAFETY: sets MIE again, as it was before `acquire`.
            unsafe { asm!("csrsi mstatus, 8", options(nostack)) };
        }
    }
}

/// Arm-compatible semihosting on RISC-V, with `cortex-m-semihosting`'s
/// names for what the shared modules use.
pub mod semihosting {
    use core::arch::asm;

    /// Operation numbers.
    pub mod nr {
        /// `SYS_OPEN`.
        pub const OPEN: usize = 0x01;
        /// `SYS_WRITE`.
        pub const WRITE: usize = 0x05;
        /// `SYS_GET_CMDLINE`.
        #[allow(dead_code)] // the tether firmware's
        pub const GET_CMDLINE: usize = 0x15;
        /// `SYS_EXIT` (`angel_SWIreason_ReportException`).
        pub const EXIT: usize = 0x18;
    }

    /// One semihosting call: operation `nr`, parameter `arg` (a value or
    /// the address of a parameter block); returns the host's answer.
    ///
    /// # Safety
    ///
    /// `arg` must be what operation `nr` expects; memory it points to must
    /// stay valid (and writable where the host writes) during the call.
    #[inline(never)]
    pub unsafe fn syscall1(nr: usize, arg: usize) -> usize {
        let mut r = nr;
        // SAFETY: the caller's contract; the sequence is QEMU's
        // semihosting trap (16-byte aligned, so it never crosses a page),
        // which it handles without a trap reaching the hart.
        unsafe {
            asm!(
                ".balign 16",
                ".option push",
                ".option norvc",
                "slli x0, x0, 0x1f",
                "ebreak",
                "srai x0, x0, 7",
                ".option pop",
                inout("a0") r,
                in("a1") arg,
                options(nostack),
            );
        }
        r
    }

    /// Host streams.
    pub mod hio {
        use super::{nr, syscall1};

        /// An open host file handle.
        #[derive(Clone, Copy)]
        pub struct HostStream {
            fd: usize,
        }

        /// The host's stdout (`:tt`, opened for writing).
        pub fn hstdout() -> Result<HostStream, ()> {
            const NAME: &[u8] = b":tt\0";
            // mode 4: "w"; the name's length without the NUL.
            let block = [NAME.as_ptr() as usize, 4, NAME.len() - 1];
            // SAFETY: SYS_OPEN's three-word block, naming a NUL-terminated
            // static string.
            let fd = unsafe { syscall1(nr::OPEN, block.as_ptr() as usize) };
            if fd == usize::MAX {
                Err(())
            } else {
                Ok(HostStream { fd })
            }
        }

        impl HostStream {
            /// Writes all of `buf`.
            pub fn write_all(&mut self, mut buf: &[u8]) -> Result<(), ()> {
                while !buf.is_empty() {
                    let block = [self.fd, buf.as_ptr() as usize, buf.len()];
                    // SAFETY: SYS_WRITE's block: the handle, and `buf`,
                    // which outlives the call. It returns the bytes it did
                    // not write.
                    let left = unsafe { syscall1(nr::WRITE, block.as_ptr() as usize) };
                    if left >= buf.len() {
                        return Err(());
                    }
                    buf = &buf[buf.len() - left..];
                }
                Ok(())
            }
        }
    }

    /// QEMU's exit status.
    pub mod debug {
        use super::{nr, syscall1};

        /// Ok: exit status 0; Err: 1.
        pub type ExitStatus = Result<(), ()>;
        /// Exit status 0.
        pub const EXIT_SUCCESS: ExitStatus = Ok(());
        /// Exit status 1.
        pub const EXIT_FAILURE: ExitStatus = Err(());

        /// Ends QEMU with `status` (on 32-bit targets `SYS_EXIT` takes the
        /// reason itself: `ADP_Stopped_ApplicationExit` is status 0,
        /// anything else 1).
        pub fn exit(status: ExitStatus) {
            let reason = match status {
                Ok(()) => 0x2_0026,
                Err(()) => 0x2_0023,
            };
            // SAFETY: SYS_EXIT with its reason code.
            unsafe { syscall1(nr::EXIT, reason) };
        }
    }
}

//! The RP2040 (Raspberry Pi Pico): the chip-specific part of the firmware
//! (ADR 0014 D1, D4). The boot block is boot2 (embassy-rp's
//! `boot2-w25q080`, placed at the start of flash by `build.rs`). None of
//! this has run on an RP2040 yet (no Pico 1 was at hand when it was
//! written): every behaviour below is as designed and UNVERIFIED on
//! silicon; what is decidable on the host is tested in `rp2-logic`.
//!
//! - **Two stacks** ([`start`]). cortex-m-rt boots on the main stack
//!   (MSP), 4 KiB at the top of SRAM5 (`_stack_start`/`_stack_end`, from
//!   the board definition through `build.rs`). [`start`] arms the MPU
//!   guards, paints the thread stack's bottom and the handler stack (whose
//!   peak `INFO` reports, [`handler_stack_peak`]), and moves thread mode to the
//!   process stack (PSP) at the bottom of SRAM
//!   (`__microraku_thread_stack_bottom` .. `_top`) through a
//!   `global_asm!` trampoline; the runtime, the VM and the compiler run
//!   there, and every handler (the Embassy executor in `SWI_IRQ_0`, USB,
//!   timers, GPIO) runs on MSP. The handlers' own frames and any nested
//!   exception's frame never land on the compile stack; but an exception
//!   taken from thread mode stacks its 8-word hardware frame on PSP (32 B,
//!   plus 4 B of alignment: ARMv6-M pushes on the stack in use). So the
//!   stack check's margin covers the gap between two polls plus 36 B, and
//!   an interrupt that arrives with PSP within 36 B of the bottom faults
//!   while stacking (and locks up, like any overflow).
//! - **Guards**: the Cortex-M0+ has no `MSPLIM`; two PMSAv6 MPU no-access,
//!   execute-never regions (`rp2_logic::mpu`): 8 KiB below SRAM (under the
//!   thread stack) and 1 KiB below the handler stack. Each is larger than
//!   any frame of its stack.
//! - **What an overflow does**: the store into a guard faults, and the
//!   HardFault entry stacks its frame below that SP, in the guard too. ADR
//!   0014 expected that second fault to lock the M0+ up; on silicon (a
//!   Nano RP2040 Connect) the handler runs. So the `HardFault` entry below
//!   passes `EXC_RETURN` and both stack pointers on, and a stack pointer at
//!   its stack's guard is recorded as an overflow
//!   (`rp2_logic::safeboot::fault_cause`): "restarted after a stack
//!   overflow". Should an overflow lock the core up after all, the
//!   watchdog ends it, the next boot reads the stack paint
//!   ([`stack_paint_disturbed`], `rp2_logic::stackpaint`) before
//!   repainting it, and safe boot reports "restarted after a stack
//!   overflow (likely)". Every HardFault reaches [`crate::safeboot`] on a
//!   fresh MSP.
//! - **The stack check's floor** ([`stack_floor`]): the linker symbol
//!   `__microraku_thread_stack_bottom` (ADR 0012 R3).
//! - **Doubles through the boot ROM** ([`init_float`] and the
//!   `__aeabi_d*` shims below, ADR 0014 D4): add, subtract, multiply and
//!   divide call the ROM's `_dadd`/`_dsub`/`_dmul`/`_ddiv` when
//!   `rp2_logic::romfloat` allows it (zero or normal operands, a normal
//!   divisor),
//!   compiler-builtins' IEEE-exact soft-float otherwise. The ROM pointers
//!   are read once at boot; before that (and on ROM v1, which has no
//!   doubles) every operation is soft-float. Conversions and comparisons
//!   never use the ROM. embassy-rp's `intrinsics`, `rom-v2-intrinsics`
//!   and `rom-func-cache` stay off.
//! - **XIP**: nothing to speed up; boot2 sets the QSPI clock, and
//!   embassy-rp's flash driver re-runs boot2 after every write.
//! - **USB serial number**: the flash's 64-bit unique ID, which
//!   `picotool --ser` matches in BOOTSEL too (ADR 0014 D6).

use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use embassy_rp::{pac, rom_data};
use rp2_logic::boards::{SplitMap, LOW_GUARD};
use rp2_logic::mpu::{self, Region};
use rp2_logic::romfloat::{self, table};
use rp2_logic::stackpaint::{self, PAINT};
use static_cell::StaticCell;

use crate::flash::PicoFlash;
use crate::{BOARD, PROFILE};

extern "C" {
    /// Lowest address of the thread stack (from `build.rs`'s `memory.x`).
    static __microraku_thread_stack_bottom: u32;
    /// Top of the thread stack (the initial PSP).
    static __microraku_thread_stack_top: u32;
    /// Lowest address of the handler stack (MSP), from `memory.x`.
    static _stack_end: u32;
    /// Top of the handler stack (the initial MSP), from `memory.x`.
    static _stack_start: u32;
}

/// The board's split stacks (`rp2_logic::boards::SplitMap`).
const MAP: SplitMap = match BOARD.split_map(PROFILE) {
    Some(m) => m,
    None => panic!("an RP2040 board has split stacks"),
};

/// MPU region 0: below SRAM, under the thread stack.
const LOW: Region = match mpu::no_access(0, MAP.low_guard, LOW_GUARD) {
    Some(r) => r,
    None => panic!("the guard below SRAM is not an MPU region"),
};

/// MPU region 1: below the handler stack.
const HIGH: Region = match mpu::no_access(1, MAP.guard, MAP.handler_bottom - MAP.guard) {
    Some(r) => r,
    None => panic!("the handler stack's guard is not an MPU region"),
};

/// The lowest address the runtime's stack may reach: the thread stack's
/// bottom, the stack check's floor.
pub fn stack_floor() -> usize {
    // A linker symbol: only its address is meaningful.
    core::ptr::addr_of!(__microraku_thread_stack_bottom) as usize
}

/// The top of the runtime's stack (the thread stack).
pub fn stack_top() -> usize {
    // A linker symbol: only its address is meaningful.
    core::ptr::addr_of!(__microraku_thread_stack_top) as usize
}

/// Whether a debugger is attached, for a crash to halt for it: never
/// known on the RP2040. Its Cortex-M0+ does not let software read the
/// debug registers (`DHCSR`; ARMv6-M makes it implementation defined, the
/// M0+ TRM says software cannot access them, pico-sdk's `core_cm0plus.h`
/// says they are only accessible over the DAP), and a read that faulted
/// inside HardFault would lock the core up. So a crash always records
/// itself and resets; probe-rs sees it by a breakpoint of its own.
#[inline(always)]
pub fn debugger_attached() -> bool {
    false
}

/// Whether the last reset went through the PSM (a watchdog, power-on or
/// RUN-pin reset), not only the core: `USBCTRL` is still held in reset.
///
/// On the RP2040 a core-only reset (`AIRCR.SYSRESETREQ`: a probe-rs
/// reset or flash, `SCB::sys_reset`) resets the Cortex-M0+ alone
/// (datasheet §2.4, "The NVIC only resets the Cortex-M0+ processor core");
/// the watchdog's `REASON` and scratch registers keep their values
/// (§2.13.1), so after one watchdog reset every later core-only reset
/// would read as another. The RESETS block is a PSM stage our watchdog
/// resets (`PSM_WDSEL`), and the boot ROM takes `USBCTRL` out of reset only
/// for the USB bootloader, which never jumps to the firmware; embassy-rp's
/// `init` takes it out, so it is still in reset here only when the PSM
/// reset the RESETS block since the firmware last ran. Read before
/// `embassy_rp::init`. UNVERIFIED on silicon (no Pico 1 at hand).
pub fn reset_reached_the_peripherals() -> bool {
    pac::RESETS.reset().read().usbctrl()
}

/// The current stack pointer (PSP in thread mode, after [`start`]).
#[inline(always)]
pub fn stack_pointer() -> usize {
    let sp: usize;
    // SAFETY: reads the stack pointer register; no memory access.
    unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack)) };
    sp
}

/// Whether the previous boot left a stack's painted bottom disturbed
/// (read by [`start`] before it repaints them).
static PAINT_DISTURBED: AtomicBool = AtomicBool::new(false);

/// Starts the firmware: reads the previous boot's stack paint, arms the
/// MPU guards, paints the stack bottoms, and runs `firmware` in thread
/// mode on the thread stack (PSP). Called first in `main`, on MSP.
pub fn start(firmware: extern "C" fn() -> !) -> ! {
    let thread = stack_floor() as *mut u32;
    let handler = core::ptr::addr_of!(_stack_end) as *mut u32;
    // SAFETY: both ranges are the lowest bytes of their stacks: RAM that
    // nothing uses yet (thread mode has not switched to PSP, and `main`'s
    // frames on MSP are at its top, far above the lowest 1 KiB).
    let intact = unsafe {
        words_intact(thread, stackpaint::THREAD_BYTES)
            && words_intact(handler, stackpaint::HANDLER_BYTES)
    };
    PAINT_DISTURBED.store(!intact, Ordering::Relaxed);
    init_mpu();
    // The whole handler stack up to 256 bytes below this frame is
    // painted, not only its lowest bytes, so its peak can be read later
    // ([`handler_stack_peak`]); the 256 bytes cover the frames of the
    // calls below. No interrupt is enabled yet.
    let handler_paint = (stack_pointer() & !3)
        .saturating_sub(256)
        .saturating_sub(handler as usize)
        .max(stackpaint::HANDLER_BYTES);
    // SAFETY: as above; the handler range ends 256 bytes below the live
    // frames on MSP.
    unsafe {
        paint(thread, stackpaint::THREAD_BYTES);
        paint(handler, handler_paint);
    }
    // SAFETY: the thread stack is RAM nothing else uses (`memory.x`);
    // `firmware` never returns, so nothing on MSP below this frame is
    // needed again, and handlers keep running on MSP.
    unsafe { microraku_enter_thread_stack(firmware) }
}

/// Whether the previous boot's stack paint was disturbed: on a watchdog
/// boot, a likely stack overflow (`rp2_logic::safeboot::likely_stack_overflow`).
pub fn stack_paint_disturbed() -> bool {
    PAINT_DISTURBED.load(Ordering::Relaxed)
}

/// The deepest the handler stack (MSP) has reached since boot: its top
/// less the lowest word whose paint [`start`] laid down is gone (`INFO`
/// `handler-stack-peak`, ADR 0014 D8). Interrupts may push frames while it
/// reads, so it can miss a frame that comes and goes meanwhile.
pub fn handler_stack_peak() -> Option<usize> {
    let bottom = core::ptr::addr_of!(_stack_end) as usize;
    let top = core::ptr::addr_of!(_stack_start) as usize;
    let mut p = bottom;
    // SAFETY: word-aligned RAM of the handler stack; volatile reads only.
    while p < top && unsafe { (p as *const u32).read_volatile() } == PAINT {
        p += 4;
    }
    Some(top - p)
}

/// Whether `bytes / 4` words from `p` all hold the paint.
///
/// # Safety
/// `[p, p + bytes)` is word-aligned RAM no live frame uses.
unsafe fn words_intact(p: *const u32, bytes: usize) -> bool {
    // SAFETY: the caller's range; volatile, as nothing in Rust wrote it.
    stackpaint::intact((0..bytes / 4).map(|i| unsafe { p.add(i).read_volatile() }))
}

/// Writes the paint over `bytes / 4` words from `p`.
///
/// # Safety
/// As [`words_intact`].
unsafe fn paint(p: *mut u32, bytes: usize) {
    for i in 0..bytes / 4 {
        // SAFETY: the caller's range.
        unsafe { p.add(i).write_volatile(PAINT) };
    }
}

/// PMSAv6 registers (System Control Space).
const MPU_CTRL: *mut u32 = 0xE000_ED94 as *mut u32;
const MPU_RBAR: *mut u32 = 0xE000_ED9C as *mut u32;
const MPU_RASR: *mut u32 = 0xE000_EDA0 as *mut u32;

/// Arms the two guard regions; the default memory map stays in force
/// elsewhere (`PRIVDEFENA`; the firmware runs privileged).
fn init_mpu() {
    // SAFETY: the MPU registers of this core. The regions cover only the
    // unmapped range below SRAM and the guard below the handler stack,
    // which nothing uses; the stack pointer (MSP, near the top of SRAM5)
    // is outside both.
    unsafe {
        MPU_CTRL.write_volatile(0);
        for r in [LOW, HIGH] {
            // RBAR.VALID selects the region named in its low bits.
            MPU_RBAR.write_volatile(r.rbar);
            MPU_RASR.write_volatile(r.rasr);
        }
        MPU_CTRL.write_volatile(mpu::CTRL_ENABLE_PRIVDEFENA);
    }
    cortex_m::asm::dsb();
    cortex_m::asm::isb();
}

// Thread mode moves to the process stack: PSP at the thread stack's top,
// CONTROL.SPSEL = 1, then a jump (never a return) to the firmware.
global_asm!(
    ".section .text.microraku_enter_thread_stack, \"ax\"",
    ".global microraku_enter_thread_stack",
    ".type microraku_enter_thread_stack, %function",
    ".thumb_func",
    "microraku_enter_thread_stack:",
    "    ldr r1, =__microraku_thread_stack_top",
    "    msr PSP, r1",
    "    movs r1, #2",
    "    msr CONTROL, r1",
    "    isb",
    "    bx r0",
    "    .ltorg",
);

extern "C" {
    /// Switches thread mode to the thread stack and calls `f` there.
    fn microraku_enter_thread_stack(f: extern "C" fn() -> !) -> !;
}

// The HardFault vector. Handlers run on MSP; a fault that reaches here
// may have come from a handler deep in its stack, or from a stack that
// overflowed into its guard, so SP is reset to the top of MSP first (the
// handler never returns). Before that, `EXC_RETURN` (LR) and both stack
// pointers go to [`hard_fault`] in r0-r2, to tell an overflow from any
// other fault. ARMv6-M: a Thumb-1 `b` reaches only 2 KB, hence `ldr`/`bx`.
// Defining the global `HardFault` symbol overrides cortex-m-rt's default.
global_asm!(
    ".section .HardFault.microraku, \"ax\"",
    ".global HardFault",
    ".type HardFault, %function",
    ".thumb_func",
    "HardFault:",
    "    mov r0, lr",
    "    mrs r1, MSP",
    "    mrs r2, PSP",
    "    ldr r3, =_stack_start",
    "    mov sp, r3",
    "    ldr r3, ={handler}",
    "    bx r3",
    "    .ltorg",
    handler = sym hard_fault,
);

/// The HardFault handler on a fresh MSP: `exc_return`, `msp` and `psp` as
/// they were on entry. A stack pointer at its stack's guard is a stack
/// overflow (`rp2_logic::safeboot::fault_cause`), recorded as one; any
/// other fault as a fault.
extern "C" fn hard_fault(exc_return: u32, msp: u32, psp: u32) -> ! {
    let cause = rp2_logic::safeboot::fault_cause(
        exc_return,
        msp,
        psp,
        stack_floor() as u32,
        core::ptr::addr_of!(_stack_end) as u32,
    );
    crate::safeboot::crash_on_fault(cause)
}

/// Nothing to do: boot2 set the QSPI clock, and embassy-rp's flash driver
/// re-runs boot2 after each write.
pub fn speed_up_flash() {}

/// The USB serial number: the flash's 64-bit unique ID in hex, as
/// `picotool` prints it (ADR 0014 D6), so one serial names the board in
/// BOOTSEL and as a console. All zeros if the flash cannot be read.
pub fn serial_number(flash: &mut PicoFlash) -> &'static str {
    static SERIAL: StaticCell<[u8; 16]> = StaticCell::new();
    let id = flash.unique_id().unwrap_or([0; 8]);
    let buf = SERIAL.init([0; 16]);
    for (i, b) in buf.iter_mut().enumerate() {
        // The nibble for this digit, byte by byte, high nibble first.
        let nibble = (id[i / 2] >> (4 * (1 - i % 2))) & 0xF;
        *b = match nibble {
            0..=9 => b'0' + nibble,
            _ => b'A' + nibble - 10,
        };
    }
    // Only ASCII hex digits were written.
    core::str::from_utf8(buf).unwrap_or("0000000000000000")
}

// ---- doubles through the boot ROM (ADR 0014 D4) ---------------------------

/// A ROM double routine: AAPCS soft-float, `fn(f64, f64) -> f64`.
type DoubleOp = extern "aapcs" fn(f64, f64) -> f64;

/// The ROM's `_dadd`, `_dsub`, `_dmul`, `_ddiv` (0 until [`init_float`]).
static DADD: AtomicUsize = AtomicUsize::new(0);
static DSUB: AtomicUsize = AtomicUsize::new(0);
static DMUL: AtomicUsize = AtomicUsize::new(0);
static DDIV: AtomicUsize = AtomicUsize::new(0);

/// Reads the boot ROM's double routines once (no per-call table lookup),
/// or says why it cannot: ROM v1 (B0 silicon) has none, and the firmware
/// then starts no VM.
pub fn init_float() -> Result<(), &'static str> {
    if !romfloat::rom_has_doubles(rom_data::rom_version_number()) {
        return Err(romfloat::ROM_V1_MESSAGE);
    }
    let t = rom_data::soft_double_table();
    for (slot, offset) in [
        (&DADD, table::DADD),
        (&DSUB, table::DSUB),
        (&DMUL, table::DMUL),
        (&DDIV, table::DDIV),
    ] {
        // SAFETY: ROM v2's soft-double table (datasheet table 182) has
        // these entries: word-aligned function pointers in ROM.
        let f = unsafe { t.add(offset / 4).read() };
        slot.store(f, Ordering::Relaxed);
    }
    Ok(())
}

/// The ROM routine in `slot`, once [`init_float`] has read it.
#[inline(always)]
fn rom(slot: &AtomicUsize) -> Option<DoubleOp> {
    match slot.load(Ordering::Relaxed) {
        0 => None,
        // SAFETY: only `init_float` stores non-zero values: ROM function
        // pointers of this signature.
        p => Some(unsafe { core::mem::transmute::<usize, DoubleOp>(p) }),
    }
}

// compiler-builtins' IEEE-exact soft-float, for every operand the ROM may
// not take.
extern "aapcs" {
    fn __adddf3(a: f64, b: f64) -> f64;
    fn __subdf3(a: f64, b: f64) -> f64;
    fn __muldf3(a: f64, b: f64) -> f64;
    fn __divdf3(a: f64, b: f64) -> f64;
}

// The shims compare operands only as bits: an `f64` operation in here
// would call the shim itself.

/// `a + b` (the libcall rustc emits for `f64` addition on ARMv6-M).
#[no_mangle]
pub extern "aapcs" fn __aeabi_dadd(a: f64, b: f64) -> f64 {
    if romfloat::rom_may_add(a.to_bits(), b.to_bits()) {
        if let Some(f) = rom(&DADD) {
            return f(a, b);
        }
    }
    // SAFETY: a plain compiler-builtins function.
    unsafe { __adddf3(a, b) }
}

/// `a - b`.
#[no_mangle]
pub extern "aapcs" fn __aeabi_dsub(a: f64, b: f64) -> f64 {
    if romfloat::rom_may_add(a.to_bits(), b.to_bits()) {
        if let Some(f) = rom(&DSUB) {
            return f(a, b);
        }
    }
    // SAFETY: a plain compiler-builtins function.
    unsafe { __subdf3(a, b) }
}

/// `b - a` (reverse subtraction).
#[no_mangle]
pub extern "aapcs" fn __aeabi_drsub(a: f64, b: f64) -> f64 {
    __aeabi_dsub(b, a)
}

/// `a * b`.
#[no_mangle]
pub extern "aapcs" fn __aeabi_dmul(a: f64, b: f64) -> f64 {
    if romfloat::rom_may_mul(a.to_bits(), b.to_bits()) {
        if let Some(f) = rom(&DMUL) {
            return f(a, b);
        }
    }
    // SAFETY: a plain compiler-builtins function.
    unsafe { __muldf3(a, b) }
}

/// `a / b`. The ROM's `_ddiv` uses the SIO hardware divider, whose state
/// an interrupted division elsewhere may need: it is saved and restored
/// around the call when dirty, as embassy-rp's own wrapper does.
#[no_mangle]
pub extern "aapcs" fn __aeabi_ddiv(a: f64, b: f64) -> f64 {
    if romfloat::rom_may_div(a.to_bits(), b.to_bits()) {
        if let Some(f) = rom(&DDIV) {
            return if pac::SIO.div().csr().read().dirty() {
                with_divider_saved(f, a, b)
            } else {
                f(a, b)
            };
        }
    }
    // SAFETY: a plain compiler-builtins function.
    unsafe { __divdf3(a, b) }
}

/// Runs `f(a, b)` with the SIO divider's state saved and restored
/// (embassy-rp `float/div.rs`, `save_divider_and_call`): out of line, so
/// the common path does not pay for the saves.
#[inline(never)]
#[cold]
fn with_divider_saved(f: DoubleOp, a: f64, b: f64) -> f64 {
    let div = pac::SIO.div();
    // At least 8 cycles must pass before the result may be read.
    while !div.csr().read().ready() {}
    // The quotient last: reading it clears DIRTY.
    let dividend = div.udividend().read();
    let divisor = div.udivisor().read();
    let remainder = div.remainder().read();
    let quotient = div.quotient().read();
    let r = f(a, b);
    // Each write sets DIRTY, so whatever interrupts from here on saves
    // the state in turn; the quotient write restores READY too.
    div.udividend().write_value(dividend);
    div.udivisor().write_value(divisor);
    div.remainder().write_value(remainder);
    div.quotient().write_value(quotient);
    r
}

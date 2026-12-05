//! The ESP32-S3's pieces (ADR 0018 D3's `chip/esp32s3.rs`): Xtensa LX7,
//! built with Espressif's esp toolchain 1.97.0.0 and `-Zbuild-std`, at
//! `opt-level = "s"` (D1; step 1's probe and this firmware link there).
//! Our crate has no inline assembly and no `#![feature]` (D1): what needs
//! a special register goes through esp-hal (`debugger`, `interrupt`) or
//! xtensa-lx (re-exported by esp-hal).
//!
//! **The stack backstop** (D9), behind ADR 0012's software floor:
//!
//! * **DBREAK0 on the guard's top word** (`esp_logic::guard::dbreak_word`),
//!   through esp-hal's public `debugger::set_stack_watchpoint` (4 bytes,
//!   stores): precise, a debug exception before the store. D9's esp-config
//!   keys keep esp-hal's own stack guard and esp-rtos's re-armed
//!   watchpoint off DBREAK0, so it stays ours. The debug exception arrives
//!   at interrupt level 6 (the S3's debug level): xtensa-lx-rt's vector,
//!   esp-hal's `__level_6_interrupt` (with its `exception-handler` feature
//!   off), then [`level6_interrupt`] here, which records a stack overflow
//!   and resets. Level-6 code runs with every lower interrupt masked, so
//!   the handler's own frames in the guard cannot fire it again. It is the
//!   CPU's, so it is armed on every S3 board; whether Espressif's QEMU
//!   models it is the S3 firmware lane's question (step 7). Only a store
//!   to that word fires it: a frame that steps over the word is the
//!   region monitor's.
//! * **The ASSIST_DEBUG region-write monitor** over the whole guard
//!   (`esp_logic::guard::region_bounds`, `cfg(debug_backstop)`: not on
//!   QEMU, which has no ASSIST_DEBUG): an interrupt after the store, at the
//!   highest priority, whose handler records the overflow and resets. Not
//!   precise, but the guard holds nothing live. Whether it fires before
//!   damage is UNVERIFIED (tier 2).
//! * **The SP-monitor probe** (`sp-monitor-probe`, D9's tier-2 probe):
//!   `CORE_0_SP_MIN`/`SP_MAX` set to the carved stack, the spill-min/max
//!   interrupts enabled. esp-hal's metadata says the S3 has no SP monitor
//!   and the S3 TRM does not document ASSIST_DEBUG; its register crate
//!   has the registers. Off in every other build: a monitor that misfired
//!   would reset the board at every boot.
//!
//! **Exceptions**: xtensa-lx-rt saves the frame and calls
//! [`__user_exception`] (esp-hal's, which panics with a formatted frame,
//! is off with its `exception-handler` feature): a fault address
//! (`EXCVADDR`) or SP (`A1`) inside the guard is a stack overflow,
//! anything else a fault; either is recorded and the chip resets.
//!
//! **PSRAM** (D7, `gc-psram`): [`psram_heap`] initialises the board's
//! Octal PSRAM at esp-hal's default 40 MHz (the mode fixed, never `Auto`)
//! after the program partition's MMU map (`crate::flash`, D6: esp-hal maps
//! PSRAM after the last valid page, so entries 51-178 (0x3C33_0000) with
//! the S3 boards' 8 MiB plan), and hands all of
//! it, zeroed, to the GC heap. No flash write reads from it
//! (`crate::flash` refuses a PSRAM buffer).

use esp_hal::peripherals::ASSIST_DEBUG;
use esp_hal::trapframe::TrapFrame;
use esp_logic::boards::Carve;
use port_common::safeboot::Cause;

use crate::safeboot::crash;

/// The stack pointer (A1).
#[inline(always)]
pub fn stack_pointer() -> u32 {
    esp_hal::xtensa_lx::get_stack_pointer() as u32
}

/// Waits for an interrupt: esp-hal's `waiti 0`, which lowers the interrupt
/// level to 0 and waits in one instruction, so an interrupt that became
/// pending inside the caller's critical section (`rsil 5`) is taken at once
/// rather than missed. Its handler runs inside that critical section
/// (esp-sync lets the same core re-enter it) and the section's rest runs at
/// level 0 until the section ends; `crate::timers::sleep` holds no borrow
/// across the call.
#[inline(always)]
pub fn wait_for_interrupt() {
    esp_hal::interrupt::wait_for_interrupt();
}

/// Arms DBREAK0 over `carve`'s guard and, on a board with the hardware
/// backstop, the region-write monitor (and with `sp-monitor-probe` the SP
/// monitor). Never refuses: the S3's DBREAK0 always exists.
pub fn arm(carve: &Carve, assist: ASSIST_DEBUG<'static>) -> Result<(), &'static str> {
    let word = esp_logic::guard::dbreak_word(carve.guard);
    // SAFETY: the word is aligned (the guard is 16-byte aligned on the S3)
    // and inside the guard, which nothing uses; DBREAK0 is ours (ADR 0018
    // D9's esp-config keys keep esp-hal and esp-rtos off it). esp-hal does
    // nothing while a debugger is attached.
    unsafe { esp_hal::debugger::set_stack_watchpoint(word as usize) };
    #[cfg(debug_backstop)]
    {
        use esp_hal::assist_debug::DebugAssist;
        use esp_hal::interrupt::{InterruptHandler, Priority};

        let mut monitor = DebugAssist::new(assist);
        monitor.set_interrupt_handler(InterruptHandler::new(assist_debug, Priority::max()));
        let (lo, hi) = esp_logic::guard::region_bounds(carve.guard);
        monitor.enable_region0_monitor(lo, hi, false, true);
        #[cfg(feature = "sp-monitor-probe")]
        sp_monitor_probe(carve);
        // The driver has no `Drop`: the monitor and its handler stay on.
    }
    #[cfg(not(debug_backstop))]
    let _ = assist;
    Ok(())
}

/// Nothing to re-arm on the S3 (DBREAK0 has no enable a trap clears).
pub fn reassert() {}

/// The SP monitor's registers, as the S3's register crate names them
/// (D9's probe: undocumented, UNVERIFIED that the chip implements them).
#[cfg(all(debug_backstop, feature = "sp-monitor-probe"))]
fn sp_monitor_probe(carve: &Carve) {
    let (lo, hi) = esp_logic::guard::sp_bounds(carve.stack);
    let cpu = ASSIST_DEBUG::regs().cpu(0);
    // SAFETY: plain bounds of the monitor.
    cpu.sp_min().write(|w| unsafe { w.bits(lo) });
    cpu.sp_max().write(|w| unsafe { w.bits(hi) });
    cpu.intr_clr().write(|w| {
        w.sp_spill_min_clr().set_bit();
        w.sp_spill_max_clr().set_bit()
    });
    cpu.montr_ena().modify(|_, w| {
        w.sp_spill_min_ena().set_bit();
        w.sp_spill_max_ena().set_bit()
    });
    cpu.intr_ena().modify(|_, w| {
        w.sp_spill_min_intr_ena().set_bit();
        w.sp_spill_max_intr_ena().set_bit()
    });
}

/// The ASSIST_DEBUG interrupt: the region monitor saw a store into the
/// guard (or, in the probe build, SP left the carved stack).
#[cfg(debug_backstop)]
extern "C" fn assist_debug() {
    #[cfg(feature = "sp-monitor-probe")]
    {
        let raw = ASSIST_DEBUG::regs().cpu(0).intr_raw().read();
        if raw.sp_spill_min_raw().bit_is_set() || raw.sp_spill_max_raw().bit_is_set() {
            crash(Cause::Overflow, "stack overflow (SP monitor)")
        }
    }
    crash(Cause::Overflow, "stack overflow (region monitor)")
}

/// The debug exception (interrupt level 6): DBREAK0 fired, a store into the
/// guard's top word (no other debug cause is armed: no breakpoint
/// instruction, ICOUNT or IBREAK is used, and with a debugger attached the
/// debugger takes them). Replaces esp-hal's `DefaultHandler`
/// (`PROVIDE(level6_interrupt = DefaultHandler)`).
#[unsafe(no_mangle)]
#[unsafe(link_section = ".rwtext")]
extern "C" fn level6_interrupt(_frame: &mut TrapFrame) {
    crash(Cause::Overflow, "stack overflow (DBREAK0)")
}

/// The exception handler xtensa-lx-rt calls for every exception it does
/// not handle itself (window spills, alloca): a fault address or SP in the
/// guard is a stack overflow, anything else a fault. `cause` is EXCCAUSE,
/// taken as a number (xtensa-lx-rt's `ExceptionCause` has no variant for
/// every value the register can hold).
#[unsafe(no_mangle)]
#[unsafe(link_section = ".rwtext")]
extern "C" fn __user_exception(_cause: u32, frame: &TrapFrame) {
    if esp_logic::guard::is_overflow(crate::heap::guard(), false, frame.EXCVADDR, frame.A1) {
        crash(Cause::Overflow, "stack overflow")
    } else {
        crash(Cause::Fault, "fault")
    }
}

/// The board's PSRAM, initialised and mapped after the program partition,
/// zeroed, as the GC heap (`gc-psram`); `None` when the chip has no
/// working PSRAM (the board then refuses to start, D7).
#[cfg(feature = "gc-psram")]
pub fn psram_heap(peri: esp_hal::peripherals::PSRAM<'static>) -> Option<&'static mut [u8]> {
    use esp_hal::psram::{Psram, PsramConfig, PsramMode, PsramSize, SpiRamFreq};
    let board = crate::BOARD.link.psram?;
    let config = PsramConfig {
        mode: match board.kind {
            esp_logic::boards::PsramKind::Octal => PsramMode::OctalSpi,
        },
        size: PsramSize::Size(board.bytes as usize),
        ram_frequency: SpiRamFreq::Freq40m,
        ..PsramConfig::default()
    };
    const _: () = assert!(matches!(crate::BOARD.link.psram, Some(p) if p.mhz == 40));
    let psram = Psram::new(peri, config);
    let (ptr, len) = psram.raw_parts();
    // The mapping stays for the program's life.
    core::mem::forget(psram);
    if ptr.is_null() || len == 0 {
        return None;
    }
    crate::flash::set_psram(ptr as u32, len as u32);
    // SAFETY: esp-hal mapped `len` bytes of PSRAM at `ptr` for the
    // program's life, and nothing else references them (the firmware has no
    // other PSRAM user); after `write_bytes` every byte is initialised.
    Some(unsafe {
        ptr.write_bytes(0, len);
        core::slice::from_raw_parts_mut(ptr, len)
    })
}

//! The chip-specific part of the firmware (ADR 0014 D1): one module per
//! chip, selected by the chip feature the board implies. Everything else
//! in `src/` is shared; the chips' tables (MMIO allow-list, watchdog reset
//! selection and load, RAM) are values in `rp2_logic::chip`.
//!
//! Each module provides:
//!
//! | Item | Does |
//! | --- | --- |
//! | `start(firmware)` | first thing in `main`: arms the stack guards and runs the firmware on the runtime's stack (the RP2040 switches thread mode to its own stack) |
//! | `stack_top()` | the top of the runtime's stack |
//! | `stack_floor()` | the lowest address the runtime's stack may reach: a linker symbol, the stack check's floor (ADR 0012 R3) |
//! | `stack_pointer()` | the current stack pointer |
//! | `init_float()` | the boot ROM's double routines, or why the firmware cannot run (RP2040 ROM v1) |
//! | `speed_up_flash()` | faster XIP reads where the chip needs it (at boot, after flash writes) |
//! | `serial_number(flash)` | the USB serial number (`rp2_logic::boards::Serial`) |
//! | `debugger_attached()` | whether a crash should halt for a debugger (always false on the RP2040, whose M0+ software cannot read `DHCSR`) |
//! | `reset_reached_the_peripherals()` | whether the last reset went through the PSM, not only the core (on the RP2040 a core-only reset keeps the watchdog's `REASON`) |
//! | `handler_stack_peak()` | the deepest the handler stack has reached, where handlers have a stack of their own (the RP2040; `INFO` `handler-stack-peak`) |
//! | `HardFault` | the fault handler's entry, which moves to a safe stack first |
//!
//! The RP2040's module also has `stack_paint_disturbed()` (whether the
//! previous boot left a stack's painted bottom disturbed: its lockup
//! classification, which the RP2350 does not need since `MSPLIM` makes an
//! overflow a recorded fault) and defines the `__aeabi_d*` libcalls
//! (doubles through the boot ROM, ADR 0014 D4).

#[cfg(feature = "rp235xa")]
mod rp235x;
#[cfg(feature = "rp235xa")]
pub use rp235x::*;

#[cfg(feature = "rp2040")]
mod rp2040;
#[cfg(feature = "rp2040")]
pub use rp2040::*;

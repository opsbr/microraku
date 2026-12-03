//! The chip-specific part of the firmware (ADR 0014 D1): one module per
//! chip, selected by the chip feature the board implies. Everything else
//! in `src/` is shared; the chips' tables (MMIO allow-list, watchdog reset
//! selection and load, RAM) are values in `rp2_logic::chip`.
//!
//! Each module provides:
//!
//! | Item | Does |
//! | --- | --- |
//! | `init_stack_guard()` | arms the hardware stack guard (first thing in `main`) |
//! | `stack_top()` | the top of the runtime's stack |
//! | `stack_floor()` | the lowest address the runtime's stack may reach: a linker symbol, the stack check's floor (ADR 0012 R3) |
//! | `stack_pointer()` | the current stack pointer |
//! | `speed_up_flash()` | faster XIP reads where the chip needs it (at boot, after flash writes) |
//! | `serial_number()` | the USB serial number (`rp2_logic::boards::Serial`) |
//! | `HardFault` | the fault handler's entry, which moves to a safe stack first |

#[cfg(feature = "rp235xa")]
mod rp235x;
#[cfg(feature = "rp235xa")]
pub use rp235x::*;

#[cfg(feature = "rp2040")]
mod rp2040;
#[cfg(feature = "rp2040")]
pub use rp2040::*;

//! What differs by CPU architecture (ADR 0018 D3's `src/chip/`): the stack
//! pointer, the wait for an interrupt, the exception and debug handlers
//! and the hardware stack backstop (D9), and on the S3 its PSRAM (D7).
//! The RISC-V chips (the C6 and C3, built with the repo's stable Rust)
//! share [`riscv`]; the S3 (Xtensa LX7, Espressif's esp toolchain) has
//! [`esp32s3`]. Each provides:
//!
//! | Item | RISC-V | S3 |
//! | --- | --- | --- |
//! | `stack_pointer()` | `mv {}, sp` | xtensa-lx's `get_stack_pointer` |
//! | `wait_for_interrupt()` | `wfi` | esp-hal's `waiti 0` |
//! | `arm(carve, ASSIST_DEBUG)` | debug trigger 2 (NAPOT) and the SP monitor | DBREAK0 on the guard's top word, the region-write monitor, the SP-monitor probe |
//! | `reassert()` | `tcontrol.mte` again | nothing |
//! | exceptions | `ExceptionHandler` (`mtval`) | `__user_exception` (`EXCVADDR`), `level6_interrupt` (DBREAK) |
//!
//! The flash MMU, which differs per chip rather than per architecture,
//! is in `crate::flash`. Our code has no Xtensa inline assembly and no
//! `#![feature]` (ADR 0018 D1): the S3's registers are reached through
//! esp-hal and xtensa-lx.

#[cfg(feature = "esp32s3")]
mod esp32s3;
#[cfg(feature = "esp32s3")]
pub use esp32s3::*;

#[cfg(not(feature = "esp32s3"))]
mod riscv;
#[cfg(not(feature = "esp32s3"))]
pub use riscv::*;

//! The host-tested logic of the MicroRaku ESP firmware (ADR 0018): the
//! ESP32-C6, the ESP32-C3 and the ESP32-S3.
//!
//! Everything the firmware decides, as opposed to how it touches the chip,
//! lives here, so it is tested on the host (`cargo test -p esp-logic
//! --target <host>` in `ports/esp`) instead of only on a board. All three
//! chips' tables are `const` values, tested in one run; only the firmware
//! picks one, by its board:
//!
//! - [`chip`]: what differs between the chips (target, architecture, RAM
//!   and the reclaimed region, the mask-ROM window, the flash MMU window,
//!   GPIOs, USB, strapping and BOOT pins, clock, reset reasons for the
//!   shared safe-boot policy).
//! - [`boards`]: the board definitions (five boards and `esp32c3-qemu`):
//!   flash plan, the board's flash chip and mode, RAM split and PSRAM,
//!   console, reserved pins, and the run-time half shared with the other
//!   ports (`port_common::board`); the boot-time RAM carve; and which
//!   board a firmware build's features select.
//! - [`mmu`]: the program partition's MMU map and its checks.
//! - [`partitions`]: the ESP-IDF partition table of the flash plan (CSV
//!   and binary, with a parser for both).
//! - [`config`]: the esp-config keys `ports/esp/.cargo/config.toml` sets.
//!
//! The MMIO allow-lists (ADR 0018 D11) come with the firmware that uses
//! them (step 5).
//!
//! No allocation, no `unsafe`.
#![no_std]
#![warn(missing_docs)]

#[cfg(test)]
extern crate std;

pub mod boards;
pub mod chip;
pub mod config;
mod md5;
pub mod mmu;
pub mod partitions;

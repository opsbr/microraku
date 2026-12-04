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
//! - [`boards`]: the board definitions (six boards, `esp32c3-qemu` and `esp32s3-qemu`):
//!   flash plan, the board's flash chip and mode, RAM split and PSRAM,
//!   console, reserved pins, and the run-time half shared with the other
//!   ports (`port_common::board`); the boot-time RAM carve; and which
//!   board a firmware build's features select.
//! - [`mmu`]: the program partition's MMU map and its checks.
//! - [`partitions`]: the ESP-IDF partition table of the flash plan (CSV
//!   and binary, with a parser for both).
//! - [`config`]: the esp-config keys `ports/esp/.cargo/config.toml` sets.
//! - [`pins`]: the HAL pin semantics over a [`pins::PinIo`], the boards'
//!   refused pins and the `LED` capability (a WS2812 or an active-low
//!   GPIO), and how an edge interrupt becomes events.
//! - [`mmio`]: the allow-lists `Mmio::mmio_read32`/`mmio_write32` check,
//!   one table per chip (`FUNCy_IN_SEL_CFG` by input signal).
//! - [`guard`]: the stack backstop's debug trigger and SP monitor values.
//! - [`crash`]: the crash record's check word.
//! - [`usj`]: how the USB-Serial-JTAG's packets are filled (always short)
//!   and when the crash path's last line has left the chip.
//!
//! No allocation, no `unsafe`.
#![no_std]
#![warn(missing_docs)]

#[cfg(test)]
extern crate std;

pub mod boards;
pub mod chip;
pub mod config;
pub mod crash;
pub mod guard;
mod md5;
pub mod mmio;
pub mod mmu;
pub mod partitions;
pub mod pins;
pub mod usj;

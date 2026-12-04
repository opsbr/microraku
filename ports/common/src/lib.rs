//! Target-neutral support code shared by the microraku firmware ports.
//!
//! Every port (tier 1 QEMU, tier 2 Pico 2, later ESP32) reports its results as
//! plain-text [TAP](https://testanything.org/) over whatever transport its
//! runner reads (semihosting, USB CDC, UART). This crate holds the parts that
//! do not depend on the transport or the chip:
//!
//! - [`tap`]: a tiny TAP writer over a [`tap::Sink`] that formats numbers
//!   without `core::fmt` (code size matters on a 520 KB SRAM part).
//! - [`line`]: a byte-at-a-time line editor for serial consoles (the plain
//!   console of the board runtime).
//! - [`smoke`]: smoke-test cases that prove the global allocator works, plus a
//!   runner that turns a list of [`smoke::Case`]s into a TAP stream.
//! - [`stack`]: the Armv8-M stack-limit (`MSPLIM`) value both Cortex-M33
//!   ports program at boot.
//! - [`suite`]: the program-suite bundle (bytecode images plus the output
//!   the host produced from them) that a port runs from its program
//!   partition, with a bounds-checked reader and the host-side writer.
//! - [`expect`]: a streaming comparison of a program's output with the
//!   expected output, so nothing is buffered on the device.
//! - [`timeline`]: the stimulus and pin-write tables of a program (its
//!   event script, the host's pin writes) and [`timeline::PinCheck`], the
//!   streaming check of a board's pin writes against the host's.
//!
//! The tethered board (M2; `docs/adr/0010-tethered-protocol-and-install.md`):
//!
//! - [`crc32`], [`cobs`]: checksums and byte stuffing.
//! - [`proto`]: the tether protocol's frames, commands and payloads, shared
//!   by the board runtime (`ports/common/runtime`) and the host client
//!   (`crates/tether`).
//! - [`layout`]: flash partition plans (the Pico 2's, scaled-down ones).
//! - [`flash`]: the NOR [`flash::Flash`] trait and, with the `sim` feature,
//!   a simulator with power-cut injection.
//! - [`store`]: the power-loss-safe program store (two slots, two headers).
//! - [`prelude`]: the prelude blob baked into the program partition.
//!
//! Board definitions and boot policy shared by the firmware ports (ADR
//! 0018 D3):
//!
//! - [`board`]: the run-time half of a board definition (REPL and image
//!   limits, the LED, named pins with `TEST0`/`TEST1`, the clock, the
//!   `:bootsel` sentence) and the Rust-heap contract check.
//! - [`safeboot`]: the crash record and the safe-boot decision over a
//!   port-neutral [`safeboot::ResetKind`].
//!
//! Ports bridge the `hal` crate's `Console` to [`tap::Sink`] with a small
//! adapter. This crate has no dependencies, so its host unit tests run with
//! a plain `cargo test` and the suite crate's build script can use it.
#![no_std]
#![warn(missing_docs)]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod board;
pub mod cobs;
pub mod crc32;
pub mod expect;
pub mod flash;
pub mod layout;
pub mod line;
pub mod prelude;
pub mod proto;
pub mod safeboot;
pub mod smoke;
pub mod stack;
pub mod store;
pub mod suite;
pub mod tap;
pub mod timeline;

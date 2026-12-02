//! Target-neutral support code shared by the microraku firmware ports.
//!
//! Every port (tier 1 QEMU, tier 2 Pico 2, later ESP32) reports its results as
//! plain-text [TAP](https://testanything.org/) over whatever transport its
//! runner reads (semihosting, USB CDC, UART). This crate holds the parts that
//! do not depend on the transport or the chip:
//!
//! - [`tap`]: a tiny TAP writer over a [`tap::Sink`] that formats numbers
//!   without `core::fmt` (code size matters on a 520 KB SRAM part).
//! - [`line`]: a byte-at-a-time line editor for serial consoles (the input
//!   half of the future tethered REPL).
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
//! Ports bridge the `hal` crate's `Console` to [`tap::Sink`] with a small
//! adapter. This crate has no dependencies, so its host unit tests run with
//! a plain `cargo test` and the suite crate's build script can use it.
#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod expect;
pub mod line;
pub mod smoke;
pub mod stack;
pub mod suite;
pub mod tap;
pub mod timeline;

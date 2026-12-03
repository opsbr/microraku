//! The chip-independent logic of the microraku Pico 2 firmware.
//!
//! Everything the firmware decides, as opposed to how it touches the chip,
//! lives here, so it is tested on the host (`cargo test -p rp2350-logic
//! --target <host>` in `ports/rp2350`) instead of only on a board:
//!
//! - [`timers`]: the HAL timers' absolute schedule (`hal::Timers`
//!   semantics, as `hal-fake` and the QEMU port implement them).
//! - [`pins`]: the HAL pin semantics over a [`pins::PinIo`] (the chip's
//!   SIO and pad registers on the board), and how a GPIO interrupt's
//!   latched edges become events.
//! - [`edgebudget`]: how often the pin edge tasks may re-arm, so a fast
//!   signal on a listened pin cannot starve the VM.
//! - [`mmio`]: the allow-list `Mmio::mmio_read32`/`mmio_write32` check.
//! - [`safeboot`]: the crash counter in a watchdog scratch register that
//!   skips autorun after repeated crashes.
//! - [`xip`]: the flash read speed the firmware asks the boot ROM for.
//! - [`bytering`]: the fixed-size byte queues between the USB tasks and
//!   the board runtime.
//!
//! No allocation, no `unsafe`, no `core::fmt`.
#![no_std]
#![warn(missing_docs)]

#[cfg(test)]
extern crate std;

pub mod bytering;
pub mod edgebudget;
pub mod mmio;
pub mod pins;
pub mod safeboot;
pub mod timers;
pub mod xip;

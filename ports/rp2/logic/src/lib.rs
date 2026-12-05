//! The host-tested logic of the microraku rp2 firmware (the Pico and the
//! Pico 2, ADR 0014).
//!
//! Everything the firmware decides, as opposed to how it touches the chip,
//! lives here, so it is tested on the host (`cargo test -p rp2-logic
//! --target <host>` in `ports/rp2`) instead of only on a board. Both chips'
//! tables are `const` values, tested in one run; only the firmware picks
//! one, by its board:
//!
//! - [`boards`]: the board definitions ([`boards::PICO`],
//!   [`boards::PICO2`], [`boards::NANO_RP2040`]): flash plan, boot block, RAM split per size
//!   profile, USB identity, and the run-time half shared with the other
//!   ports (`port_common::board`: the REPL's and the images' limits, pins);
//!   and which board a firmware build's features select.
//! - [`chip`]: what differs between the RP2040 and the RP2350 (target,
//!   RAM, UF2 family, watchdog reset selection and load, pads).
//! - [`timers`]: the HAL timers' absolute schedule (`hal::Timers`
//!   semantics, as `hal-fake` and the QEMU port implement them).
//! - [`pins`]: the HAL pin semantics over a [`pins::PinIo`] (the chip's
//!   SIO and pad registers on the board), and how a GPIO interrupt's
//!   latched edges become events.
//! - [`edgebudget`]: how often the pin edge tasks may re-arm, so a fast
//!   signal on a listened pin cannot starve the VM.
//! - [`mmio`]: the allow-lists `Mmio::mmio_read32`/`mmio_write32` check,
//!   one table per chip.
//! - [`safeboot`]: the RP2's reset reasons for the shared safe-boot
//!   policy (`port_common::safeboot`), whose crash record lives in a
//!   watchdog scratch register.
//! - [`stackpaint`]: the painted stack bottoms that tell an RP2040 stack
//!   overflow (a lockup the watchdog ends) from a hang.
//! - [`mpu`]: the RP2040's stack guards as PMSAv6 MPU regions.
//! - [`romfloat`]: which double operations the RP2040's boot ROM may do
//!   (finite operands, a normal divisor) and its version check.
//! - [`xip`]: the flash read speed the firmware asks the RP2350's boot ROM
//!   for.
//! - [`bytering`]: the fixed-size byte queues between the USB tasks and
//!   the board runtime.
//!
//! No allocation, no `unsafe`, no `core::fmt`.
#![no_std]
#![warn(missing_docs)]

#[cfg(test)]
extern crate std;

pub mod boards;
pub mod bytering;
pub mod chip;
pub mod edgebudget;
pub mod mmio;
pub mod mpu;
pub mod pins;
pub mod romfloat;
pub mod safeboot;
pub mod stackpaint;
pub mod timers;
pub mod xip;

//! microraku firmware for the Raspberry Pi Pico 2 (RP2350A) on Embassy.
//!
//! The board runtime (`board-runtime`, shared with tier 1 and the host
//! simulator) does everything that is not about this chip: it boots the VM
//! with the prelude baked into flash, autoruns the installed program,
//! serves the plain console and the tether protocol (`microraku --board`),
//! runs programs and REPL lines, and installs programs power-loss safely.
//! This crate plugs in the chip (ADR 0010, "What a port implements"):
//!
//! | Module | Provides |
//! | --- | --- |
//! | [`board`] | `Platform`: sleep, clock, reset, info |
//! | [`picohal`] | the VM's HAL: GPIO, timers, events, MMIO |
//! | [`pins`], [`timers`], [`events`], [`clock`] | GPIO registers and edge tasks, HAL timers, the event ring, time |
//! | [`usb`] | the host link: USB CDC-ACM |
//! | [`flash`] | the program partition (embassy-rp's flash driver, XIP) |
//! | [`xip`] | flash reads at 75 MHz instead of the boot ROM's 50 MHz |
//! | [`vm`] | the RAM-placed interpreter loop |
//! | [`heap`] | GC heap (320 KiB) and Rust heap (128 KiB) |
//! | [`safeboot`] | stack guard, watchdog, panic/fault handlers, safe boot |
//! | [`prelude`] | the prelude blob in its flash region |
//!
//! **Execution model.** Thread mode runs the runtime's synchronous main
//! loop ([`board_runtime::Runtime::run`]). Embassy runs in an
//! `InterruptExecutor` on the `SWI_IRQ_0` software interrupt: the USB
//! device and CDC tasks, the HAL timer task and one edge task per claimed
//! pin. Interrupt-level code only moves bytes and pushes events into
//! fixed-size rings; it never allocates and never runs Raku. The runtime
//! sleeps in WFI when there is nothing to run (`timers::sleep`). Core 1 is
//! not started.
//!
//! The chip-independent decisions (HAL semantics, the timer schedule, the
//! MMIO allow-list, the safe-boot policy, the byte rings) are in
//! `rp2350-logic`, tested on the host. See docs/adr/0006-ports-and-runners.md
//! and docs/board.md.
#![no_std]
#![no_main]

extern crate alloc;

mod board;
mod clock;
mod events;
mod flash;
mod heap;
mod picohal;
mod pins;
mod prelude;
mod safeboot;
mod timers;
mod usb;
mod vm;
mod xip;

use board_runtime::{Config, Parts, Runtime};
use cortex_m_rt::entry;
use embassy_executor::InterruptExecutor;
use embassy_rp::interrupt;
use embassy_rp::interrupt::{InterruptExt, Priority};
use embassy_rp::otp;
use port_common::layout::RP2350;
use static_cell::StaticCell;

#[cfg(feature = "defmt")]
use defmt_rtt as _;

/// The largest program or REPL line accepted into RAM, as on the tier-1
/// tether board (`ports/qemu/src/tether/main.rs`), whose Rust heap is the
/// same size ([`heap::RUST_HEAP_SIZE`]). Larger programs are installed and
/// run in place from flash.
pub const MAX_RAM_IMAGE: usize = 32 * 1024;

/// Runs Embassy (USB, timers, pin edges) above thread mode.
static EXECUTOR: InterruptExecutor = InterruptExecutor::new();

#[interrupt]
unsafe fn SWI_IRQ_0() {
    // SAFETY: called only from this interrupt's handler, which is enabled
    // only by `EXECUTOR.start` below.
    unsafe { EXECUTOR.on_interrupt() }
}

#[entry]
fn main() -> ! {
    safeboot::init_stack_limit();
    heap::init();
    let p = embassy_rp::init(Default::default());
    xip::speed_up();
    let decision = safeboot::boot();
    #[cfg(feature = "defmt")]
    defmt::info!("microraku-rp2350 booted; autorun: {}", decision.autorun);

    // Same priority as embassy-rp's GPIO interrupt; above thread mode.
    interrupt::SWI_IRQ_0.set_priority(Priority::P3);
    let spawner = EXECUTOR.start(interrupt::SWI_IRQ_0);
    spawner.spawn(unwrap(usb::usb_task(p.USB, serial_number())));
    spawner.spawn(unwrap(timers::timer_task()));

    let pins = [
        p.PIN_0.into(),
        p.PIN_1.into(),
        p.PIN_2.into(),
        p.PIN_3.into(),
        p.PIN_4.into(),
        p.PIN_5.into(),
        p.PIN_6.into(),
        p.PIN_7.into(),
        p.PIN_8.into(),
        p.PIN_9.into(),
        p.PIN_10.into(),
        p.PIN_11.into(),
        p.PIN_12.into(),
        p.PIN_13.into(),
        p.PIN_14.into(),
        p.PIN_15.into(),
        p.PIN_16.into(),
        p.PIN_17.into(),
        p.PIN_18.into(),
        p.PIN_19.into(),
        p.PIN_20.into(),
        p.PIN_21.into(),
        p.PIN_22.into(),
        p.PIN_23.into(),
        p.PIN_24.into(),
        p.PIN_25.into(),
        p.PIN_26.into(),
        p.PIN_27.into(),
        p.PIN_28.into(),
        p.PIN_29.into(),
    ];

    let Some(gc_region) = heap::gc_region() else {
        // `main` runs once; the region is taken only here.
        panic!("GC region taken twice");
    };
    let mut rt = Runtime::new(Parts {
        platform: board::Pico2::new(safeboot::board_info(&decision)),
        hal: picohal::PicoHal::new(pins::RegIo::new(pins, spawner)),
        transport: usb::UsbTransport::new(),
        flash: flash::PicoFlash::new(p.FLASH, RP2350),
        gc_region,
        plan: RP2350,
        config: Config {
            autorun: decision.autorun,
            max_ram_image: MAX_RAM_IMAGE,
            ..Config::default()
        },
    });
    rt.run()
}

/// A task that could not be spawned: its pool is sized for exactly the
/// spawns above, so this is a firmware bug.
fn unwrap<T, E>(r: Result<T, E>) -> T {
    match r {
        Ok(t) => t,
        Err(_) => panic!("task pool exhausted"),
    }
}

/// The USB serial number: the RP2350's 64-bit chip ID in hex, so
/// `/dev/serial/by-id/` names each board stably and `runners.toml` can pin
/// one. All zeros if OTP cannot be read.
fn serial_number() -> &'static str {
    static SERIAL: StaticCell<[u8; 16]> = StaticCell::new();
    let id = otp::get_chipid().unwrap_or(0);
    let buf = SERIAL.init([0; 16]);
    for (i, b) in buf.iter_mut().enumerate() {
        // The nibble for this digit, most significant first.
        let nibble = ((id >> (60 - 4 * i)) & 0xF) as u8;
        *b = match nibble {
            0..=9 => b'0' + nibble,
            _ => b'A' + nibble - 10,
        };
    }
    // Only ASCII hex digits were written.
    core::str::from_utf8(buf).unwrap_or("0000000000000000")
}

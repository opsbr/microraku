//! microraku firmware for the rp2 boards on Embassy: the Raspberry Pi
//! Pico 2 (RP2350A) and the Pico (RP2040; built and unit-tested, not yet
//! run on a Pico 1). One port for
//! both chips (ADR 0014): each build is for one board, whose definition
//! (`rp2_logic::boards`, selected by `build.rs` from the `board-*`
//! feature) gives the memory map, the heap sizes, the REPL's and the
//! images' limits and the USB identity; the few chip-specific parts are
//! in [`chip`].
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
//! | [`board`] | `Platform`: sleep, clock, reset, info, the stack check's floor |
//! | [`chip`] | the chip: stacks and their guards, fault entry, XIP speed, USB serial; on the RP2040 also the boot ROM's double routines |
//! | [`picohal`] | the VM's HAL: GPIO, timers, events, MMIO |
//! | [`pins`], [`timers`], [`events`], [`clock`] | GPIO registers and edge tasks, HAL timers, the event ring, time |
//! | [`usb`] | the host link: USB CDC-ACM |
//! | [`flash`] | the program partition (embassy-rp's flash driver, XIP) |
//! | [`vm`] | the RAM-placed interpreter loop |
//! | [`heap`] | GC heap and Rust heap, sized by the board (Pico 2: 320 and 128 KiB; Pico: the rest and 64 KiB) |
//! | [`safeboot`] | watchdog, panic/fault handlers, safe boot |
//! | [`prelude`] | the prelude blob in its flash region |
//!
//! **Execution model.** Thread mode runs the runtime's synchronous main
//! loop ([`board_runtime::Runtime::run`]; on the RP2040 on its own process
//! stack, `chip::start`). Embassy runs in an
//! `InterruptExecutor` on the `SWI_IRQ_0` software interrupt: the USB
//! device and CDC tasks, the HAL timer task and one edge task per claimed
//! pin. Interrupt-level code only moves bytes and pushes events into
//! fixed-size rings; it never allocates and never runs Raku. The runtime
//! sleeps in WFI when there is nothing to run (`timers::sleep`). Core 1 is
//! not started.
//!
//! The decisions (HAL semantics, the timer schedule, both chips' MMIO
//! allow-lists and tables, the board definitions, the safe-boot policy,
//! the byte rings) are in `rp2-logic`, tested on the host. See
//! docs/adr/0006-ports-and-runners.md, docs/adr/0014-rp2-port-and-rp2040.md
//! and docs/board.md.
#![no_std]
#![no_main]

extern crate alloc;

// `BOARD`, `PROFILE`, `CHIP` and the `board_name!` macro, from build.rs.
include!(concat!(env!("OUT_DIR"), "/board.rs"));

mod board;
mod chip;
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

use board_runtime::{Parts, Runtime};
use cortex_m_rt::entry;
use embassy_executor::InterruptExecutor;
use embassy_rp::interrupt;
use embassy_rp::interrupt::{InterruptExt, Priority};

#[cfg(feature = "defmt")]
use defmt_rtt as _;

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
    // The stack guards; on the RP2040 also the move to the thread stack.
    chip::start(firmware)
}

/// The firmware, on the runtime's stack. Inlined into `main` where
/// `chip::start` calls it directly (the RP2350).
#[inline(always)]
extern "C" fn firmware() -> ! {
    heap::init();
    // Before `init` takes the peripherals out of reset (safe boot).
    let psm_reset = chip::reset_reached_the_peripherals();
    let p = embassy_rp::init(Default::default());
    chip::speed_up_flash();
    let float = chip::init_float();
    let decision = safeboot::boot(psm_reset);
    #[cfg(feature = "defmt")]
    defmt::info!(
        "microraku-rp2 ({}) booted; autorun: {}",
        BOARD.name,
        decision.autorun
    );

    let plan = board::PLAN;
    let mut flash = flash::PicoFlash::new(p.FLASH, plan);
    // Same priority as embassy-rp's GPIO interrupt; above thread mode.
    interrupt::SWI_IRQ_0.set_priority(Priority::P3);
    let spawner = EXECUTOR.start(interrupt::SWI_IRQ_0);
    spawner.spawn(unwrap(usb::usb_task(
        p.USB,
        chip::serial_number(&mut flash),
    )));
    spawner.spawn(unwrap(timers::timer_task()));
    if let Err(why) = float {
        usb::refuse(why)
    }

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
        platform: board::Rp2Board::new(safeboot::board_info(&decision)),
        hal: picohal::PicoHal::new(pins::RegIo::new(pins, spawner)),
        transport: usb::UsbTransport::new(),
        flash,
        gc_region,
        plan,
        config: board::config(decision.autorun),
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

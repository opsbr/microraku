//! MicroRaku firmware for the ESP boards (ADR 0018): one port for the
//! ESP32-C6 and the ESP32-C3 (RISC-V, built with the repo's stable Rust;
//! the ESP32-S3 joins in step 6). Each build is for one board, whose
//! definition (`esp_logic::boards`, selected by `build.rs` from the
//! `board-*` feature) gives the flash plan, the RAM split, the console, the
//! pins, the LED and the REPL's and images' limits.
//!
//! The board runtime (`board-runtime`, shared with the Picos, tier 1 and
//! the host simulator) does everything that is not about the chip: it
//! boots the VM with the prelude, autoruns the installed program, serves
//! the plain console and the tether protocol, runs programs and REPL lines,
//! and installs programs power-loss safely. This crate plugs in the chip:
//!
//! | Module | Provides |
//! | --- | --- |
//! | [`board`] | `Platform`: sleep, clock, reset, info, the stack check's floor |
//! | [`console`] | the host link: USB-Serial-JTAG with the drop policy (UART0 on `esp32c3-qemu`) |
//! | [`flash`] | the program partition: esp-storage, the MMU map, cache invalidation, the XIP check, the partition-table check |
//! | [`heap`] | the Rust heap (reclaimed region) and the GC heap carved at boot |
//! | [`guard`] | the stack backstop: debug trigger 2 over the guard, the SP monitor |
//! | [`safeboot`] | watchdog, crash record, panic and exception handlers, safe boot, refusals |
//! | [`esphal`], [`pins`], [`led`], [`timers`], [`events`], [`clock`] | the VM's HAL: GPIO and edges, the LED, HAL timers, the event ring, time, MMIO |
//! | [`vm`] | the RAM-placed interpreter loop (`.rwtext`) |
//! | [`prelude`] | the prelude blob, in the app's flash |
//!
//! **Execution model** (as on the Pico 2): esp-rtos runs `main` as its
//! main task, which runs the runtime's synchronous main loop
//! ([`board_runtime::Runtime::run`]) and sleeps in WFI when there is nothing
//! to run. Embassy runs in an `InterruptExecutor` on the software interrupt
//! `FROM_CPU_INTR1`: the console's transmit task, the HAL timer task and
//! one edge task per claimed pin. Interrupt-level code only moves bytes and
//! pushes events into fixed-size rings; it never allocates and never runs
//! Raku.
//!
//! Built, linked and sized; no ESP chip has run it (ADR 0018 D14, M9b).
#![no_std]
#![no_main]

extern crate alloc;

// `BOARD`, `PROFILE`, `CHIP` and the `board_name!` macro, from build.rs.
include!(concat!(env!("OUT_DIR"), "/board.rs"));

mod board;
mod clock;
mod console;
mod esphal;
mod events;
mod flash;
mod guard;
mod heap;
mod led;
mod pins;
mod prelude;
mod safeboot;
mod timers;
mod vm;

use board_runtime::{Parts, Runtime};
use esp_hal::clock::CpuClock;
use esp_hal::interrupt::Priority;
use esp_hal::timer::timg::TimerGroup;
use esp_rtos::embassy::InterruptExecutor;
use static_cell::StaticCell;

esp_bootloader_esp_idf::esp_app_desc!();

/// Runs Embassy (the console's transmit task, timers, pin edges) above the
/// main task.
static EXECUTOR: StaticCell<InterruptExecutor<1>> = StaticCell::new();

#[esp_hal::main]
fn main() -> ! {
    // The Rust heap first: nothing may allocate before it exists.
    heap::init();
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    // The watchdog esp_hal::init turned off, re-armed at once (D10).
    safeboot::start_watchdog(p.RTC_TIMER);
    let decision = safeboot::boot();

    // The carve (D7) and its backstop (D9).
    let carve = heap::carve();
    let trigger = guard::arm(&carve, p.ASSIST_DEBUG);

    let timg0 = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg0.timer0, p.FROM_CPU_INTR0);
    let spawner = EXECUTOR
        .init(InterruptExecutor::new(p.FROM_CPU_INTR1))
        .start(Priority::Priority1);

    #[cfg(console_usj)]
    let transport = console::start(p.USB_DEVICE, spawner);
    #[cfg(console_uart0)]
    let transport = console::start(p.UART0, p.GPIO21, p.GPIO20);
    spawner.spawn(unwrap(timers::timer_task()));

    if let Err(why) = trigger {
        safeboot::refuse(transport, why);
    }
    let plan = board::PLAN;
    let mut flash = flash::EspFlash::new(p.FLASH, plan);
    if let Err(why) = flash.map_program_partition() {
        safeboot::refuse(transport, why);
    }
    if !flash.partition_table_is_ours() {
        safeboot::refuse(
            transport,
            "the partition table is not MicroRaku's: flash the release image",
        );
    }

    // PWM is MMIO on LEDC (D11): its clock is the firmware's.
    esp_hal::ledc::Ledc::new(p.LEDC)
        .set_global_slow_clock(esp_hal::ledc::LSGlobalClkSource::APBClk);
    led::init(p.RMT);

    // The safe-boot gesture: a BOOT press in the second after boot (D10).
    #[cfg(boot_button)]
    let decision = safeboot::gesture(decision, p.GPIO9);

    let Some(gc_region) = heap::gc_region(&carve) else {
        // `main` runs once; the region is taken only here.
        panic!("GC region taken twice");
    };
    let mut rt = Runtime::new(Parts {
        platform: board::EspBoard::new(safeboot::board_info(&decision), carve),
        hal: esphal::EspHal::new(pins::RegIo::new(spawner)),
        transport,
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

//! microraku tether firmware for the ESP32-C6 and -C3 cores on QEMU's
//! `virt` (ADR 0018 D12): the shared board runtime (`ports/common/runtime`)
//! on a RISC-V hart, with an ESP board's settings and RAM split, driven by
//! `tools/test-qemu-tether` with the real host client, as ports/qemu's
//! tether firmware (`ports/qemu/src/tether/main.rs`) is for the Picos.
//!
//! The same source as that firmware where the machine does not matter:
//! the simulated board (pins, HAL timers on the alarm interrupt), the
//! platform glue, the emulated NOR flash, safe boot and the debug channel
//! are ports/qemu's files, compiled against this port's `arch`. What is
//! this machine's:
//!
//! | ports/qemu (AN505) | Here (`virt`) |
//! | --- | --- |
//! | CMSDK UART0 | the 16550 UART behind the PLIC ([`uart`]) on QEMU's `-serial` socket |
//! | NOR over file-backed PSRAM at `0x8000_0000` | NOR over file-backed DRAM at `0x8080_0000` (`QFLASH`, `memory.x`) |
//! | TIMER0 clock, TIMER1 alarm | `mtime`, `mtimecmp` (`cycles`, `alarm`) |
//! | `MSPLIM` (M33), `PSPLIM` (v6m) | a locked PMP region over the 8 KiB guard (`fault`) |
//! | the Pico 2's or the Pico's settings | the C6's (`esp32c6-devkitc`, rv32imac) or the C3's (`esp32c3-rust`, rv32imc) |
//!
//! The RAM split (build.rs, `layout-tether.x`) is the board's carve: the
//! GC heap, the guard and the stack as on the chip, the Rust heap a static
//! as in the chip's reclaimed region ([`heap`]). Runs in real time (no
//! `-icount`): the host talks to it in real time.
#![no_std]
#![no_main]

extern crate alloc;

#[allow(dead_code)]
#[path = "../alarm.rs"]
mod alarm;
#[path = "../arch.rs"]
mod arch;
#[allow(dead_code)]
#[path = "../cycles.rs"]
mod cycles;
#[path = "../fault.rs"]
mod fault;

// ports/qemu's machine-neutral modules (`crate::arch` is this port's).
#[allow(dead_code)]
#[path = "../../../qemu/src/board.rs"]
mod board;
#[allow(dead_code)]
#[path = "../../../qemu/src/console.rs"]
mod console;
#[path = "../../../qemu/src/tether/flash.rs"]
mod flash;
#[path = "../../../qemu/src/mmio.rs"]
mod mmio;
#[path = "../../../qemu/src/tether/platform.rs"]
mod platform;
#[path = "../../../qemu/src/tether/safeboot.rs"]
mod safeboot;
#[path = "../../../qemu/src/tether/semi.rs"]
mod semi;
#[path = "../../../qemu/src/stackmeter.rs"]
mod stackmeter;

mod heap;
mod uart;

use board_runtime::{Config, Parts, Runtime};
use esp_logic::boards::BoardDef;
use port_common::timeline::Table;

use crate::flash::{QemuFlash, PLAN};
use crate::platform::{Qemu, TetherHal, BOARD_NAME};
use crate::semi::Line;

/// The board whose settings and RAM split this lane runs with (build.rs
/// picks it by target).
#[cfg(lane_c6)]
pub const BOARD: BoardDef = esp_logic::boards::ESP32C6_DEVKITC;
/// The board whose settings and RAM split this lane runs with (build.rs
/// picks it by target).
#[cfg(lane_c3)]
pub const BOARD: BoardDef = esp_logic::boards::ESP32C3_RUST;

/// The board settings: the board definition's (ADR 0014 D6, ADR 0018 D7):
/// `max_depth`, the stack margin, `EVAL_STACK`, the REPL reserve and the
/// image limits.
const CONFIG: Config = {
    let run = BOARD.run;
    Config {
        max_ram_image: run.images.max_ram_image as usize,
        repl_budget: run.images.repl_budget as usize,
        install_headroom: run.images.install_headroom as usize,
        max_depth: run.repl.max_depth,
        stack_margin: run.repl.stack_margin as usize,
        eval_stack: run.repl.eval_stack as usize,
        repl_heap_reserve: run.repl.heap_reserve as usize,
        ..Config::DEFAULT
    }
};

/// The largest program or REPL line accepted into RAM: the board's.
pub const MAX_RAM_IMAGE: usize = CONFIG.max_ram_image;

/// The end of the firmware after an exception or a panic (`fault`): an
/// exception is recorded for safe boot and resets the board, as on the
/// boards; a panic ends QEMU, so a test sees it at once.
fn crashed(what: fault::Crash) -> ! {
    match what {
        fault::Crash::Fault => safeboot::reset_with(port_common::safeboot::Cause::Fault),
        fault::Crash::Panic => console::exit(false),
    }
}

/// Interrupts (`crate::arch`'s trap entry): the machine timer is the
/// board's alarm, the external interrupt the UART's receiver (through the
/// PLIC).
#[no_mangle]
extern "C" fn microraku_interrupt(mcause: usize) {
    match arch::irq_code(mcause) {
        arch::irq::MACHINE_TIMER => board::on_alarm(),
        arch::irq::MACHINE_EXTERNAL => uart::interrupt(),
        _ => {}
    }
}

#[no_mangle]
extern "C" fn microraku_main() -> ! {
    fault::init_stack_limit();
    stackmeter::paint();
    heap::init();
    let decision = safeboot::boot();
    cycles::start();
    board::init();
    // The board's clock starts at boot; each program re-bases it.
    board::start(Table::EMPTY, 0, 0);
    let args = semi::args();
    uart::init();

    let mut line = Line::new()
        .str("# microraku-qemu-tether: ")
        .str(BOARD_NAME)
        .str(" (")
        .str(BOARD.name)
        .str("), flash plan at ")
        .hex(PLAN.slots[0].xip_addr(flash::base()))
        .str(" (slots), prelude at ")
        .hex(PLAN.prelude.xip_addr(flash::base()))
        .str(", gc heap ")
        .dec(heap::gc_heap_size() as u64)
        .str(", rust heap ")
        .dec(heap::RUST_HEAP_SIZE as u64)
        .str(", stack ")
        .dec(stackmeter::size() as u64);
    if args.safe_boot {
        line = line.str(", safe boot (no autorun)");
    }
    line.send();

    let Some(gc_region) = heap::gc_region() else {
        panic!("the GC region was taken twice");
    };
    let mut rt = Runtime::new(Parts {
        platform: Qemu {
            name: safeboot::board_name(&decision),
        },
        hal: TetherHal {
            trace_pins: args.trace_pins,
            trace_mem: args.trace_mem,
        },
        transport: uart::Uart0,
        flash: QemuFlash::new(args.cut, args.timing, args.trace_flash),
        gc_region,
        plan: PLAN,
        config: Config {
            autorun: !args.safe_boot && decision.autorun,
            ..CONFIG
        },
    });
    Line::new()
        .str("# microraku-qemu-tether: up, installed: ")
        .str(rt.installed_name().unwrap_or("none"))
        .str(if rt.busy() { " (running)" } else { "" })
        .send();
    rt.run()
}

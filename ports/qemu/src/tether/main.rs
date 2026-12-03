//! microraku tether firmware for QEMU `mps2-an505`: the shared board
//! runtime (`ports/common/runtime`) on an emulated Cortex-M33, so the whole
//! M2 workflow (`microraku --board`: handshake, tethered REPL, run,
//! install, power-up autorun, uninstall, Ctrl-C) is rehearsed end to end
//! before a Pico 2 is attached. `tools/test-qemu-tether` drives it with the
//! real host client.
//!
//! It is the suite firmware's sibling (`src/main.rs`, `tools/run-qemu`):
//! the same memory map, clock, alarm interrupt and simulated board
//! (included below from `src/`), with the Pico 2's parts swapped for what
//! QEMU has:
//!
//! | Pico 2 | Here |
//! | --- | --- |
//! | USB CDC | CMSDK UART0 ([`uart`]) on QEMU's `-serial` socket |
//! | QSPI flash, XIP at `0x1000_0000` | NOR emulated over file-backed PSRAM at `0x8000_0000` ([`flash`]): survives restarts; a kill is a power cut |
//! | prelude blob written with the firmware | the prelude ELF (`ports/qemu/prelude`) loaded into the flash's prelude region |
//! | GPIO, alarms | the simulated board (`board`), TIMER1 interrupt |
//! | RTT / logic analyser | semihosting ([`semi`]): pin and flash traces, test settings |
//!
//! Runs in real time (no `-icount`): the host talks to it in real time, and
//! the runtime's link timeouts count board time.
#![no_std]
#![no_main]

extern crate alloc;

// Shared with the suite firmware. Each is compiled into both binaries;
// what only the suite uses is dead code here.
#[allow(dead_code)]
#[path = "../alarm.rs"]
mod alarm;
#[allow(dead_code)]
#[path = "../board.rs"]
mod board;
#[allow(dead_code)]
#[path = "../console.rs"]
mod console;
#[allow(dead_code)]
#[path = "../cycles.rs"]
mod cycles;
#[allow(dead_code)]
#[path = "../fault.rs"]
mod fault;
#[path = "../stackmeter.rs"]
mod stackmeter;

mod flash;
mod heap;
#[path = "../mmio.rs"]
mod mmio;
mod platform;
mod semi;
mod uart;

use board_runtime::{Config, Parts, Runtime};
use cortex_m_rt::entry;
use port_common::timeline::Table;

use crate::flash::{QemuFlash, PLAN};
use crate::platform::{Qemu, TetherHal, BOARD_NAME};
use crate::semi::Line;

/// The largest program or REPL line accepted into RAM: what the Rust heap
/// can spare after boot ([`heap`]); larger programs are installed and run
/// in place from flash.
pub const MAX_RAM_IMAGE: usize = 32 * 1024;

extern "C" {
    /// cortex-m-rt's default handler (an infinite loop): lines that are
    /// never enabled.
    fn DefaultHandler();
}

/// The device-specific part of the vector table (cortex-m-rt's `device`
/// feature; `build.rs` provides the `device.x` it includes): interrupt 4
/// is the alarm, 32 UART0's receiver; every other line up to 32 is the
/// default handler and never enabled.
#[link_section = ".vector_table.interrupts"]
#[no_mangle]
#[used]
pub static __INTERRUPTS: [unsafe extern "C" fn(); 33] = {
    let mut t: [unsafe extern "C" fn(); 33] = [DefaultHandler; 33];
    t[alarm::Irq::Timer1 as usize] = alarm::interrupt;
    t[uart::Irq::Uart0Rx as usize] = uart::interrupt;
    t
};

#[entry]
fn main() -> ! {
    fault::init_stack_limit();
    stackmeter::paint();
    heap::init();
    cycles::start();
    board::init();
    // The board's clock starts at boot; each program re-bases it.
    board::start(Table::EMPTY, 0, 0);
    let args = semi::args();
    uart::init();

    let mut line = Line::new()
        .str("# microraku-qemu-tether: ")
        .str(BOARD_NAME)
        .str(", flash plan at ")
        .hex(PLAN.slots[0].xip_addr(flash::base()))
        .str(" (slots), prelude at ")
        .hex(PLAN.prelude.xip_addr(flash::base()));
    if args.safe_boot {
        line = line.str(", safe boot (no autorun)");
    }
    line.send();

    let Some(gc_region) = heap::gc_region() else {
        panic!("the GC region was taken twice");
    };
    let mut rt = Runtime::new(Parts {
        platform: Qemu,
        hal: TetherHal {
            trace_pins: args.trace_pins,
            trace_mem: args.trace_mem,
        },
        transport: uart::Uart0,
        flash: QemuFlash::new(args.cut, args.timing, args.trace_flash),
        gc_region,
        plan: PLAN,
        config: Config {
            autorun: !args.safe_boot,
            max_ram_image: MAX_RAM_IMAGE,
            ..Config::default()
        },
    });
    Line::new()
        .str("# microraku-qemu-tether: up, installed: ")
        .str(rt.installed_name().unwrap_or("none"))
        .str(if rt.busy() { " (running)" } else { "" })
        .send();
    rt.run()
}

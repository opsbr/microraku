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
#[path = "../arch.rs"]
mod arch;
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
mod safeboot;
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
#[cfg(not(v6m))]
pub const MAX_RAM_IMAGE: usize = 32 * 1024;

/// The board settings: the Pico 2's (`Config::DEFAULT`) on the M33 lane.
#[cfg(not(v6m))]
const CONFIG: Config = Config {
    max_ram_image: MAX_RAM_IMAGE,
    ..Config::DEFAULT
};

/// The board settings on the v6m lane: the Pico's board definition (ADR
/// 0014 D3, D8): `max_depth` 20, a 2 KiB stack margin, `EVAL_STACK`
/// 16 KiB, a 40 KiB REPL reserve, 16 KiB RAM images.
#[cfg(v6m)]
const CONFIG: Config = {
    let run = rp2_logic::boards::PICO.run;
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

/// The largest program or REPL line accepted into RAM: the Pico's.
#[cfg(v6m)]
pub const MAX_RAM_IMAGE: usize = CONFIG.max_ram_image;

/// The end of the firmware after a fault or a panic (`fault`): a fault is
/// recorded for safe boot and resets the board, as on the Pico; a panic
/// ends QEMU, so a test sees it at once.
fn crashed(what: fault::Crash) -> ! {
    match what {
        fault::Crash::Fault => safeboot::reset_with(port_common::safeboot::Cause::Fault),
        fault::Crash::Panic => console::exit(false),
    }
}

extern "C" {
    /// cortex-m-rt's default handler (an infinite loop): lines that are
    /// never enabled.
    fn DefaultHandler();
}

/// Interrupt lines in the flash vector table: up to UART0's receiver (32)
/// on the M33 lane. cortex-m-rt allows ARMv6-M at most 32, so on the v6m
/// lane the table stops at 31 and [`vectors`] adds line 32 to a copy in
/// RAM (the RP2040 has 26 lines; this is an AN505 artefact).
#[cfg(not(v6m))]
const FLASH_IRQS: usize = 33;
#[cfg(v6m)]
const FLASH_IRQS: usize = 32;

/// The device-specific part of the vector table (cortex-m-rt's `device`
/// feature; `build.rs` provides the `device.x` it includes): interrupt 4
/// is the alarm, 32 UART0's receiver; every other line up to 32 is the
/// default handler and never enabled.
#[link_section = ".vector_table.interrupts"]
#[no_mangle]
#[used]
pub static __INTERRUPTS: [unsafe extern "C" fn(); FLASH_IRQS] = {
    let mut t: [unsafe extern "C" fn(); FLASH_IRQS] = [DefaultHandler; FLASH_IRQS];
    t[alarm::Irq::Timer1 as usize] = alarm::interrupt;
    #[cfg(not(v6m))]
    {
        t[uart::Irq::Uart0Rx as usize] = uart::interrupt;
    }
    t
};

/// The v6m lane's vector table in RAM: the flash table plus UART0's
/// receive line (32), which ARMv6-M's 32-line limit leaves out of it.
#[cfg(v6m)]
mod vectors {
    use core::ptr::{addr_of, addr_of_mut};

    /// 16 exception entries and 33 interrupt lines.
    const ENTRIES: usize = 16 + 33;

    /// VTOR needs the table aligned to the next power of two of its size.
    #[repr(C, align(256))]
    struct Table([usize; ENTRIES]);

    static mut TABLE: Table = Table([0; ENTRIES]);

    extern "C" {
        /// The flash vector table (cortex-m-rt).
        static __vector_table: u32;
    }

    /// Vector Table Offset Register.
    const VTOR: *mut u32 = 0xE000_ED08 as *mut u32;

    /// Copies the flash table, adds line 32 and points VTOR at the copy.
    /// Call before any interrupt is enabled.
    pub fn install() {
        let flash = addr_of!(__vector_table).cast::<usize>();
        // SAFETY: the flash table has ENTRIES - 1 words (cortex-m-rt's
        // exceptions and `__INTERRUPTS`); TABLE is only written here, once,
        // before interrupts are enabled, and VTOR takes its 256-byte
        // aligned address.
        unsafe {
            let t = addr_of_mut!(TABLE.0).cast::<usize>();
            for i in 0..ENTRIES - 1 {
                t.add(i).write_volatile(flash.add(i).read_volatile());
            }
            t.add(16 + crate::uart::Irq::Uart0Rx as usize)
                .write_volatile(crate::uart::interrupt as *const () as usize);
            cortex_m::asm::dsb();
            VTOR.write_volatile(t as u32);
            cortex_m::asm::dsb();
            cortex_m::asm::isb();
        }
    }
}

// The v6m lane's stacks (ADR 0014 D1, D8): thread mode moves to the
// process stack (PSP) at the bottom of RAM, guarded by `PSPLIM` at its
// bottom; handlers keep the main stack at the top, guarded by `MSPLIM`
// (`fault::init_stack_limit`). The M33's limit registers stand in for the
// RP2040's MPU guards; ARMv6-M's assembler rejects `PSPLIM`, so its `msr`
// is an `.inst.w` encoding.
#[cfg(v6m)]
core::arch::global_asm!(
    ".section .text.microraku_enter_thread_stack, \"ax\"",
    ".global microraku_enter_thread_stack",
    ".type microraku_enter_thread_stack, %function",
    ".thumb_func",
    "microraku_enter_thread_stack:",
    "    ldr r1, =__microraku_thread_stack_bottom",
    "    .inst.w 0xf381880b", // msr PSPLIM, r1
    "    ldr r1, =__microraku_thread_stack_top",
    "    msr PSP, r1",
    "    movs r1, #2", // CONTROL.SPSEL: thread mode uses PSP
    "    msr CONTROL, r1",
    "    isb",
    "    bx r0",
    "    .ltorg",
);

#[cfg(v6m)]
extern "C" {
    /// Switches thread mode to the thread stack and calls `f` there.
    fn microraku_enter_thread_stack(f: extern "C" fn() -> !) -> !;
}

#[entry]
fn main() -> ! {
    fault::init_stack_limit();
    #[cfg(v6m)]
    // SAFETY: the thread stack is RAM nothing else uses (`tether-v6m.x`);
    // `thread_main` never returns, so nothing on the main stack is
    // needed again.
    unsafe {
        microraku_enter_thread_stack(thread_main)
    }
    #[cfg(not(v6m))]
    thread_main()
}

/// The firmware, on the thread stack.
extern "C" fn thread_main() -> ! {
    stackmeter::paint();
    #[cfg(v6m)]
    {
        stackmeter::paint_handler();
        vectors::install();
    }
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
        .str(", flash plan at ")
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

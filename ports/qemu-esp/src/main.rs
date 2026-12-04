//! microraku tier-1 firmware for the ESP32-C6 and -C3 cores: the VM on a
//! RISC-V hart under upstream QEMU's `virt` (ADR 0018 D12).
//!
//! ports/qemu's suite firmware (`ports/qemu/src/main.rs`) for RISC-V: the
//! same smoke cases and the same program suite (`suite`), run by the same
//! source files, on the same simulated board, whose events arrive through
//! a real interrupt (the CLINT's machine timer, `alarm`). Prints TAP over
//! semihosting and exits QEMU with status 0 (all passed) or 1. Built for
//! `riscv32imac-unknown-none-elf` it runs the C6's instruction set, for
//! `riscv32imc-unknown-none-elf` the C3's (no atomics: QEMU's
//! `-cpu rv32,a=false` traps any).
#![no_std]
#![no_main]

extern crate alloc;

mod alarm;
mod arch;
mod cycles;
mod fault;

// ports/qemu's machine-neutral modules (`crate::arch` is this port's).
#[path = "../../qemu/src/board.rs"]
mod board;
#[path = "../../qemu/src/console.rs"]
mod console;
#[path = "../../qemu/src/hal.rs"]
mod hal;
#[path = "../../qemu/src/heap.rs"]
mod heap;
#[path = "../../qemu/src/mmio.rs"]
mod mmio;
#[path = "../../qemu/src/stackmeter.rs"]
mod stackmeter;
#[path = "../../qemu/src/suite.rs"]
mod suite;
#[path = "../../qemu/src/vm.rs"]
mod vm;

use port_common::smoke::{self, Case};
use port_common::suite::{Kind, SuiteError};
use port_common::tap::Tap;

use crate::console::Console;

/// The largest single block the smoke test allocates: most of the Rust heap,
/// which proves the whole region is mapped, writable RAM.
const LARGE_BLOCK: usize = heap::RUST_HEAP_SIZE - 16 * 1024;

const CASES: &[Case] = &[
    Case::new("boot", smoke::boot),
    Case::new("alloc", smoke::alloc_vec),
    Case::new("alloc-churn", smoke::alloc_churn),
    Case::new("alloc-large", || smoke::alloc_block(LARGE_BLOCK)),
    Case::new("alloc-leak-free", || smoke::leak_free(heap::used)),
    Case::new("ram-func", vm::ram_func_ok),
];

/// The end of the firmware after an exception or a panic (`fault`): the
/// suite fails at once, QEMU exits with status 1.
fn crashed(_: fault::Crash) -> ! {
    console::exit(false)
}

fn u32_of(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Interrupts (`crate::arch`'s trap entry): the machine timer is the
/// board's alarm; no other source is enabled.
#[no_mangle]
extern "C" fn microraku_interrupt(mcause: usize) {
    if arch::irq_code(mcause) == arch::irq::MACHINE_TIMER {
        board::on_alarm();
    }
}

#[no_mangle]
extern "C" fn microraku_main() -> ! {
    fault::init_stack_limit();
    stackmeter::paint();
    heap::init();
    let mut tap = Tap::new(Console::open());
    cycles::start();
    board::init();
    // Virtual time per instruction (`-icount shift`), for instruction counts.
    let clock = cycles::InsnClock::calibrate();

    let found = suite::find();
    let programs = match &found {
        Ok(s) => s.of_kind(Kind::Program).count(),
        Err(_) => 0,
    };
    // Smoke cases, the suite check, one test per program.
    tap.plan(u32_of(CASES.len() + 1 + programs));
    let mut passed = true;
    for case in CASES {
        passed &= tap.ok(case.name, (case.run)());
    }
    // The leak check above must see a quiet heap; the suite runs after it.
    // From here on, the Rust-heap peak is the VM's.
    heap::reset_peak();
    match &found {
        Ok(s) => passed &= suite::run(&mut tap, s, clock),
        Err(SuiteError::Missing) => {
            // `cargo run` without `tools/run-qemu`: nothing to run.
            tap.ok(
                "program suite # SKIP no suite in the program partition",
                true,
            );
        }
        Err(e) => {
            passed &= tap.ok("program suite", false);
            tap.comment(e.as_str());
        }
    }

    tap.metric("gc-heap-bytes", u32_of(heap::GC_HEAP_SIZE));
    tap.metric("rust-heap-bytes", u32_of(heap::RUST_HEAP_SIZE));
    tap.metric("rust-heap-peak", u32_of(heap::peak()));
    tap.metric("rust-heap-leaked", u32_of(heap::used()));
    tap.metric("stack-bytes", u32_of(stackmeter::size()));
    tap.metric("stack-peak", u32_of(stackmeter::peak()));
    // Instruction counts are exact when an instruction lasts more than two
    // timer counts (`cycles`); runners.toml picks such a shift.
    tap.metric(
        "insn-ns",
        u32::try_from(clock.ns_per_insn()).unwrap_or(u32::MAX),
    );
    tap.metric("icount-exact", u32::from(clock.exact()));
    passed &= tap.finish();
    console::exit(passed)
}

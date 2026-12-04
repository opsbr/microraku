//! microraku tier-1 firmware: the VM on a Cortex-M33 under QEMU `mps2-an505`.
//!
//! Boots, sets up the heaps and the stack guard, runs the port smoke cases,
//! then runs every program of the suite that `tools/run-qemu` loaded into
//! the program partition (`suite`): fresh VM, prelude, program, output and
//! pin writes compared with the host's, on a simulated board whose events
//! arrive through a real interrupt (`board`, `alarm`). Prints TAP over semihosting and exits QEMU with
//! status 0 (all passed) or 1. See docs/adr/0006-ports-and-runners.md.
#![no_std]
#![no_main]

extern crate alloc;

mod alarm;
mod arch;
mod board;
mod console;
mod cycles;
mod fault;
mod hal;
mod heap;
mod mmio;
mod stackmeter;
mod suite;
mod vm;

use cortex_m_rt::entry;
use port_common::smoke::{self, Case};
use port_common::suite::{Kind, SuiteError};
use port_common::tap::Tap;

use crate::console::Console;

/// The largest single block the smoke test allocates: most of the Rust heap,
/// which proves the whole region is mapped, writable RAM.
const LARGE_BLOCK: usize = heap::RUST_HEAP_SIZE - 16 * 1024;

extern "C" {
    /// cortex-m-rt's default handler (an infinite loop): lines that are
    /// never enabled.
    fn DefaultHandler();
}

/// The device-specific part of the vector table (cortex-m-rt's `device`
/// feature; `build.rs` provides the `device.x` it includes): interrupt 4 is
/// the alarm ([`alarm::interrupt`]), every line below it the default
/// handler. No other interrupt is ever enabled.
#[link_section = ".vector_table.interrupts"]
#[no_mangle]
#[used]
pub static __INTERRUPTS: [unsafe extern "C" fn(); 5] = [
    DefaultHandler,
    DefaultHandler,
    DefaultHandler,
    DefaultHandler,
    alarm::interrupt,
];

const CASES: &[Case] = &[
    Case::new("boot", smoke::boot),
    Case::new("alloc", smoke::alloc_vec),
    Case::new("alloc-churn", smoke::alloc_churn),
    Case::new("alloc-large", || smoke::alloc_block(LARGE_BLOCK)),
    Case::new("alloc-leak-free", || smoke::leak_free(heap::used)),
    Case::new("ram-func", vm::ram_func_ok),
];

/// The end of the firmware after a fault or a panic (`fault`): the suite
/// fails at once, QEMU exits with status 1.
fn crashed(_: fault::Crash) -> ! {
    console::exit(false)
}

fn u32_of(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[entry]
fn main() -> ! {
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

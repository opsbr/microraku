//! RAM for the VM (ADR 0018 D7, one shape on every chip, no linker script
//! of our own):
//!
//! | Region | Where | Holds |
//! | --- | --- | --- |
//! | Rust heap | a `#[ram(reclaimed)]` static: the region the 2nd-stage bootloader used, free once the app runs (64 KiB on the C6 and C3) | the VM's side tables, the runtime's queues, RAM images, the standalone REPL's compiles |
//! | GC heap | carved at boot ([`carve`]) from `_stack_end_cpu0` (after `.bss`, `.noinit`, `.uninit`) up to the guard | every Raku value (`gc::Heap`) |
//! | guard | 8 KiB below the stack, 8 KiB aligned (one NAPOT range) | nothing: `crate::guard`'s trigger |
//! | stack | the rest up to the top of main RAM, where esp-hal started `main` | the runtime, the VM, the compiler, interrupts |
//!
//! The carve's arithmetic is `esp_logic::boards::carve` (host-tested); the
//! address of `_stack_end_cpu0` goes through `core::hint::black_box` first
//! (ADR 0018 D1, esp-rs/rust#283: an address of a static masked with `&`
//! is what that Xtensa compiler bug miscompiles; harmless on RISC-V). The
//! carved region lies below the stack `main` runs on, which is far less
//! deep than the stack's 56 KiB when it is zeroed.
//!
//! The global allocator is the board runtime's [`GuardedHeap`]: it counts
//! the heap and makes running out of it while compiling an error instead
//! of a reset.

use core::cell::Cell;
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU32, Ordering};

use board_runtime::{GuardedHeap, RustHeap};
use critical_section::Mutex;
use embedded_alloc::LlffHeap;
use esp_logic::boards::Carve;
use esp_logic::chip::Span;

use crate::{BOARD, CHIP};

/// Rust heap size in bytes: the board's (64 KiB of the reclaimed region on
/// the C6 and C3).
pub const RUST_HEAP_SIZE: usize = BOARD.link.ram.rust_heap as usize;

/// The global allocator: a linked-list heap, counted and guarded.
#[global_allocator]
static ALLOCATOR: GuardedHeap<LlffHeap> = GuardedHeap::new(LlffHeap::empty());

/// The Rust heap: `.dram2_uninit`, free once the app runs (the region
/// starts 16-byte aligned: `esp_logic::chip::Chip::reclaimed`).
#[esp_hal::ram(reclaimed)]
static mut RUST_HEAP: [MaybeUninit<u8>; RUST_HEAP_SIZE] = [MaybeUninit::uninit(); RUST_HEAP_SIZE];

extern "C" {
    /// esp-hal's end of the statics (`.bss`, `.noinit`, `.uninit`): the
    /// bottom of its `.stack` region. Only its address is meaningful.
    static _stack_end_cpu0: u8;
}

/// Set by the first [`init`].
static INITIALISED: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));
/// Set by the first [`gc_region`].
static GC_GIVEN: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));

/// Sets `flag`, returning whether it was set before (no atomic swap on the
/// C3).
fn take(flag: &Mutex<Cell<bool>>) -> bool {
    critical_section::with(|cs| flag.borrow(cs).replace(true))
}

/// Hands the Rust heap region to the allocator. Call first thing in `main`,
/// before anything allocates; later calls do nothing.
pub fn init() {
    if take(&INITIALISED) {
        return;
    }
    // SAFETY: the flag makes this the only call that reaches here, before
    // any allocation; nothing else references RUST_HEAP, so the allocator
    // owns the region for the program's life.
    unsafe {
        ALLOCATOR
            .inner()
            .init(addr_of_mut!(RUST_HEAP) as usize, RUST_HEAP_SIZE)
    }
    board_runtime::heap::init(RUST_HEAP_SIZE);
}

/// The guard's base and size, for the crash handlers (set by [`carve`];
/// plain loads and stores, no compare-and-swap on the C3).
static GUARD: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

/// The boot-time split of main RAM (ADR 0018 D7). Call once, in `main`.
pub fn carve() -> Carve {
    let end = core::hint::black_box(core::ptr::addr_of!(_stack_end_cpu0) as usize) as u32;
    match esp_logic::boards::carve(CHIP, BOARD.link.ram, end) {
        Some(c) => {
            GUARD[0].store(c.guard.base, Ordering::Relaxed);
            GUARD[1].store(c.guard.size, Ordering::Relaxed);
            c
        }
        // The statics leave no GC heap: a build that tier 0's checks and
        // `just budgets` ([ram] static bytes) would have caught.
        None => panic!("the statics leave no room for the GC heap"),
    }
}

/// The stack guard (empty before [`carve`]).
pub fn guard() -> Span {
    Span {
        base: GUARD[0].load(Ordering::Relaxed),
        size: GUARD[1].load(Ordering::Relaxed),
    }
}

/// The carved GC region, zeroed, for the board runtime (which zeroes it
/// again for every VM). `None` after the first call.
pub fn gc_region(c: &Carve) -> Option<&'static mut [u8]> {
    if take(&GC_GIVEN) {
        return None;
    }
    let base = c.heap.base as usize as *mut u8;
    let size = c.heap.size as usize;
    // SAFETY: the flag makes this the only reference ever created to the
    // region: RAM between the statics and the guard, which nothing else
    // uses (esp-hal's stack-guard word and esp-rtos's watchpoint there are
    // switched off, ADR 0018 D9; the stack lies above the guard), 16-byte
    // aligned. After `write_bytes` every byte is initialised.
    Some(unsafe {
        base.write_bytes(0, size);
        core::slice::from_raw_parts_mut(base, size)
    })
}

/// The stack pointer.
#[inline(always)]
pub fn stack_pointer() -> u32 {
    let sp: u32;
    // SAFETY: reads a register.
    unsafe { core::arch::asm!("mv {0}, sp", out(reg) sp, options(nomem, nostack)) };
    sp
}

/// Rust-heap usage for the board's `info`.
pub fn usage() -> RustHeap {
    board_runtime::heap::usage()
}

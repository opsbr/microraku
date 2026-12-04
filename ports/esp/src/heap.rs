//! RAM for the VM (ADR 0018 D7, one shape on every chip, no linker script
//! of our own):
//!
//! | Region | Where | Holds |
//! | --- | --- | --- |
//! | Rust heap | a `#[ram(reclaimed)]` static: the region the 2nd-stage bootloader used, free once the app runs (64 KiB on the C6 and C3, 72 KiB on the S3) | the VM's side tables, the runtime's queues, RAM images, the standalone REPL's compiles |
//! | GC heap | carved at boot ([`carve`]) from `_stack_end_cpu0` (after `.bss`, `.noinit`, `.uninit`) up to the guard | every Raku value (`gc::Heap`) |
//! | guard | 8 KiB below the stack; 8 KiB aligned on RISC-V (one NAPOT range), 16 bytes on the S3 | nothing: `crate::chip`'s backstop |
//! | stack | the rest up to the top of main RAM, where esp-hal started `main` | the runtime, the VM, the compiler, interrupts |
//!
//! A `gc-psram` build (S3 boards with PSRAM, ADR 0018 D7) swaps the heaps:
//! the carved region is the Rust heap, handed to the allocator in [`init`]
//! (the carve is arithmetic on a linker symbol, so it needs nothing
//! initialised), and the GC heap is all of PSRAM (`crate::chip::psram_heap`).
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
#[cfg(not(feature = "gc-psram"))]
use core::mem::MaybeUninit;
#[cfg(not(feature = "gc-psram"))]
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicU32, Ordering};

use board_runtime::{GuardedHeap, RustHeap};
use critical_section::Mutex;
use embedded_alloc::LlffHeap;
use esp_logic::boards::Carve;
use esp_logic::chip::Span;

use crate::{BOARD, CHIP};

/// Rust heap size in bytes: the board's (64 KiB of the reclaimed region on
/// the C6 and C3, 72 KiB on the S3).
#[cfg(not(feature = "gc-psram"))]
pub const RUST_HEAP_SIZE: usize = BOARD.link.ram.rust_heap as usize;

/// The global allocator: a linked-list heap, counted and guarded.
#[global_allocator]
static ALLOCATOR: GuardedHeap<LlffHeap> = GuardedHeap::new(LlffHeap::empty());

/// The Rust heap: `.dram2_uninit`, free once the app runs (the region
/// starts 16-byte aligned: `esp_logic::chip::Chip::reclaimed`). A
/// `gc-psram` build has its Rust heap in the carve instead and leaves the
/// reclaimed region unused (ADR 0018 D7: later, flash bounce buffers and
/// M10's sector cache).
#[cfg(not(feature = "gc-psram"))]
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
#[cfg(not(feature = "gc-psram"))]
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
    #[cfg(not(feature = "gc-psram"))]
    let (base, size) = (addr_of_mut!(RUST_HEAP) as usize, RUST_HEAP_SIZE);
    // gc-psram: the carved region (main RAM below the guard, which `main`'s
    // stack never reaches) is the Rust heap; the GC heap is PSRAM
    // (`crate::chip::psram_heap`).
    #[cfg(feature = "gc-psram")]
    let (base, size) = {
        let c = carve();
        (c.heap.base as usize, c.heap.size as usize)
    };
    // SAFETY: the flag makes this the only call that reaches here, before
    // any allocation; nothing else references the region (RUST_HEAP, or
    // with gc-psram the carve, whose GC region is never handed out), so
    // the allocator owns it for the program's life.
    unsafe { ALLOCATOR.inner().init(base, size) }
    board_runtime::heap::init(size);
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
#[cfg(not(feature = "gc-psram"))]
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

/// Rust-heap usage for the board's `info`.
pub fn usage() -> RustHeap {
    board_runtime::heap::usage()
}

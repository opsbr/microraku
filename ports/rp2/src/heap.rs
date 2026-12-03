//! RAM for the VM: the GC heap and the Rust heap, both static regions in
//! SRAM, sized by the board definition (`rp2_logic::boards`, ADR 0014 D3,
//! D6). The Pico 2's are sized like tier 1 (`ports/qemu/src/tether/heap.rs`,
//! ADR 0006) so out-of-memory behaviour measured under QEMU carries over:
//!
//! | Region | Size (Pico 2) | Holds |
//! | --- | --- | --- |
//! | GC heap | [`GC_HEAP_SIZE`] (320 KiB) | every Raku value (`gc::Heap`, ADR 0003); zeroed by the runtime for each VM |
//! | Rust heap | [`RUST_HEAP_SIZE`] (128 KiB) | the VM's side tables and the runtime's queues (~48 KB once a VM has booted), RAM images received over USB (at most the board's `max_ram_image`), the standalone REPL's compiles, natives' temporaries |
//!
//! The Pico 2's split since M4 (ADR 0012, 2026-12-03; was 384 + 88 KiB):
//! the on-board compiler needs Rust heap and stack (the stack gets the
//! rest, ~49.6 KiB). The global allocator is the board runtime's
//! [`GuardedHeap`]: it counts the heap and makes running out of it while
//! compiling an error instead of a reset.
//!
//! Both live in `.uninit` (not zeroed at reset) directly below the stack;
//! `main` arms the chip's stack guard (`MSPLIM` at the top of `.uninit` on
//! the RP2350), so an overflowing stack faults instead of overwriting a
//! heap.

use core::cell::Cell;
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use board_runtime::{GuardedHeap, RustHeap};
use critical_section::Mutex;
use embedded_alloc::LlffHeap;

use crate::{BOARD, PROFILE};

/// GC heap size in bytes: the board's (Pico 2: 320 KiB, as on tier 1).
pub const GC_HEAP_SIZE: usize = match BOARD.gc_heap(PROFILE) {
    Some(n) => n as usize,
    None => panic!("a GC heap that takes the rest of RAM is M6 step 5 (the RP2040)"),
};

/// Rust heap size in bytes: the board's (Pico 2: 128 KiB, as on the tier-1
/// tether board, `ports/qemu/src/tether/heap.rs`, where the runtime's use
/// of it is measured: ~48 KB once a VM has booted, 73.5 KB peak over the
/// test programs with 32 KiB RAM images, plus the standalone REPL's
/// compiles, ADR 0012).
pub const RUST_HEAP_SIZE: usize = BOARD.ram(PROFILE).rust_heap as usize;

/// The global allocator: a linked-list heap, counted and guarded.
#[global_allocator]
static ALLOCATOR: GuardedHeap<LlffHeap> = GuardedHeap::new(LlffHeap::empty());

/// 16-byte aligned: the GC sees whole blocks from the first byte, and the
/// Rust heap suits any Cortex-M type.
#[repr(C, align(16))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

#[link_section = ".uninit.microraku.rust_heap"]
static mut RUST_HEAP: Region<RUST_HEAP_SIZE> = Region([MaybeUninit::uninit(); RUST_HEAP_SIZE]);

#[link_section = ".uninit.microraku.gc_heap"]
static mut GC_HEAP: Region<GC_HEAP_SIZE> = Region([MaybeUninit::uninit(); GC_HEAP_SIZE]);

/// Set by the first [`init`].
static INITIALISED: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));
/// Set by the first [`gc_region`].
static GC_GIVEN: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));

/// Sets `flag`, returning whether it was set before: a test-and-set in a
/// critical section (ARMv6-M, the RP2040, has no atomic swap).
fn take(flag: &Mutex<Cell<bool>>) -> bool {
    critical_section::with(|cs| flag.borrow(cs).replace(true))
}

/// Hands the Rust heap region to the allocator. Call first thing in `main`,
/// before anything allocates; later calls do nothing (re-initialising would
/// hand out memory that live allocations still use).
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

/// The GC region, zeroed, for the board runtime (which zeroes it again for
/// every VM). `None` after the first call.
pub fn gc_region() -> Option<&'static mut [u8]> {
    if take(&GC_GIVEN) {
        return None;
    }
    let base = addr_of_mut!(GC_HEAP).cast::<u8>();
    // SAFETY: the flag makes this the only reference ever created to the
    // region. It is GC_HEAP_SIZE writable bytes; after `write_bytes` every
    // byte is initialised, so the `&mut [u8]` view is sound, and `'static`
    // because the static is.
    Some(unsafe {
        base.write_bytes(0, GC_HEAP_SIZE);
        core::slice::from_raw_parts_mut(base, GC_HEAP_SIZE)
    })
}

/// Rust-heap usage for the board's `info`.
pub fn usage() -> RustHeap {
    board_runtime::heap::usage()
}

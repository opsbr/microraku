//! RAM of the tether firmware: the GC heap region the board runtime hands
//! to each VM, and the Rust heap.
//!
//! The split of every M33 firmware since M4 (ADR 0012), the Pico 2's too,
//! so a program that fits tier 1 fits the board:
//!
//! | Region | Size | Holds |
//! | --- | --- | --- |
//! | GC heap | [`GC_HEAP_SIZE`] (320 KiB) | every Raku value (`gc::Heap`, ADR 0003); zeroed by the runtime for each VM |
//! | Rust heap | [`RUST_HEAP_SIZE`] (128 KiB) | the VM's side tables (~38 KB after boot), the runtime's queues (plain and framed output, the reply cache, the console's history and type-ahead: ~12 KB), images received into RAM (`EXEC`, REPL lines; at most [`crate::MAX_RAM_IMAGE`]), the standalone REPL's compiles (AST, code buffers, the image) and the temporaries of natives |
//! | stack | the rest (~47 KiB) | guarded by `MSPLIM`; the parser's worst path at the board's `max_depth` 32 is ~37 KB (ADR 0012) |
//!
//! The global allocator is the board runtime's [`GuardedHeap`]: it counts
//! the heap for `INFO` and turns running out of it while compiling into an
//! error (`board_runtime::heap`). Installed programs and the prelude run
//! in place from the emulated flash and cost no RAM image. A native that
//! runs out of Rust heap still panics (`Bail out!`).

use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use board_runtime::{GuardedHeap, RustHeap};
use embedded_alloc::LlffHeap;

/// GC heap size in bytes.
pub const GC_HEAP_SIZE: usize = 320 * 1024;

/// Rust heap size in bytes.
pub const RUST_HEAP_SIZE: usize = 128 * 1024;

/// The global allocator: a linked-list heap, counted and guarded.
#[global_allocator]
static ALLOCATOR: GuardedHeap<LlffHeap> = GuardedHeap::new(LlffHeap::empty());

/// 16-byte aligned so the GC sees whole blocks from the first byte, and the
/// Rust heap suits any Cortex-M type.
#[repr(C, align(16))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

#[link_section = ".uninit.microraku.rust_heap"]
static mut RUST_HEAP: Region<RUST_HEAP_SIZE> = Region([MaybeUninit::uninit(); RUST_HEAP_SIZE]);

#[link_section = ".uninit.microraku.gc_heap"]
static mut GC_HEAP: Region<GC_HEAP_SIZE> = Region([MaybeUninit::uninit(); GC_HEAP_SIZE]);

static INITIALISED: AtomicBool = AtomicBool::new(false);
static GC_TAKEN: AtomicBool = AtomicBool::new(false);

/// Hands the Rust heap region to the allocator. Call first thing in `main`;
/// later calls do nothing.
pub fn init() {
    if INITIALISED.swap(true, Ordering::AcqRel) {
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

/// The GC heap region, for `board_runtime::Parts::gc_region` (which owns
/// it for the board's life and zeroes it for each VM). `None` after the
/// first call.
pub fn gc_region() -> Option<&'static mut [u8]> {
    if GC_TAKEN.swap(true, Ordering::AcqRel) {
        return None;
    }
    let base = addr_of_mut!(GC_HEAP).cast::<u8>();
    // SAFETY: the flag makes this the only reference ever created to the
    // region (GC_HEAP_SIZE writable bytes, `'static`). The bytes are zeroed
    // first so that viewing them as initialised `u8`s is sound.
    unsafe {
        base.write_bytes(0, GC_HEAP_SIZE);
        Some(core::slice::from_raw_parts_mut(base, GC_HEAP_SIZE))
    }
}

/// Rust-heap usage for `INFO`.
pub fn rust_heap() -> RustHeap {
    board_runtime::heap::usage()
}

//! Global allocator over a static region in main SRAM.
//!
//! The region lives in `.uninit` (not zeroed at reset) directly below the
//! stack; `main` sets the Armv8-M stack limit register (`MSPLIM`) at the top
//! of `.uninit`, so a stack overflow faults instead of corrupting the heap.
//!
//! VM integration: `gc::Heap` will manage its own block region. Either carve
//! it out of this allocator at startup (one `alloc` of the GC heap size), or
//! split `HEAP_SIZE` into a Rust-heap part and a static GC region here.

use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use embedded_alloc::LlffHeap;

/// Heap size in bytes. Main SRAM is 512 KiB; the rest holds statics (Embassy
/// task arenas, USB buffers), RAM-placed code and the stack. Tier 1 (QEMU)
/// uses the same figure so out-of-memory behaviour matches.
pub const HEAP_SIZE: usize = 400 * 1024;

#[global_allocator]
static ALLOCATOR: LlffHeap = LlffHeap::empty();

/// The heap's backing store, 8-byte aligned so the region (and every block
/// the allocator carves from its start) suits any Cortex-M type.
#[repr(C, align(8))]
struct HeapMem([MaybeUninit<u8>; HEAP_SIZE]);

#[link_section = ".uninit.microraku.heap"]
static mut HEAP_MEM: HeapMem = HeapMem([MaybeUninit::uninit(); HEAP_SIZE]);

/// Set by the first [`init`].
static INITIALISED: AtomicBool = AtomicBool::new(false);

/// Hands the heap region to the allocator. Call first thing in `main`, before
/// anything allocates. Only the first call has an effect: a later one (say,
/// from a REPL reset path) returns without touching the allocator, because
/// re-initialising it would hand out memory that live allocations still use.
pub fn init() {
    if INITIALISED.swap(true, Ordering::AcqRel) {
        return;
    }
    // SAFETY: the flag above makes this the only call that reaches here, and
    // it runs before any allocation; nothing else references HEAP_MEM, so the
    // allocator gets exclusive ownership of the region for the program's life.
    unsafe { ALLOCATOR.init(addr_of_mut!(HEAP_MEM) as usize, HEAP_SIZE) }
}

/// Bytes currently allocated.
pub fn used() -> usize {
    ALLOCATOR.used()
}

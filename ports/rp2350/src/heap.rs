//! RAM for the VM: the GC heap and the Rust heap, both static regions in
//! main SRAM, sized like tier 1 (`ports/qemu/src/tether/heap.rs`, ADR 0006) so
//! out-of-memory behaviour measured under QEMU carries over:
//!
//! | Region | Size | Holds |
//! | --- | --- | --- |
//! | GC heap | [`GC_HEAP_SIZE`] (384 KiB) | every Raku value (`gc::Heap`, ADR 0003); zeroed by the runtime for each VM |
//! | Rust heap | [`RUST_HEAP_SIZE`] (88 KiB) | the VM's side tables and the runtime's queues (~48 KB once a VM has booted), RAM images received over USB (at most [`crate::MAX_RAM_IMAGE`]), natives' temporaries |
//!
//! Both live in `.uninit` (not zeroed at reset) directly below the stack;
//! `main` sets the stack limit (`MSPLIM`) at the top of `.uninit`, so an
//! overflowing stack faults instead of overwriting a heap.

use core::alloc::{GlobalAlloc, Layout};
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use board_runtime::RustHeap;
use embedded_alloc::LlffHeap;

/// GC heap size in bytes, as on tier 1.
pub const GC_HEAP_SIZE: usize = 384 * 1024;

/// Rust heap size in bytes, as on the tier-1 tether board
/// (`ports/qemu/src/tether/heap.rs`), where the runtime's use of it was
/// measured: ~48 KB once a VM has booted, 73.5 KB peak over the test
/// programs with RAM images up to [`crate::MAX_RAM_IMAGE`].
pub const RUST_HEAP_SIZE: usize = 88 * 1024;

/// The global allocator: a linked-list heap that also records its peak
/// (reported by the board's `info`).
struct Tracking {
    heap: LlffHeap,
    peak: AtomicUsize,
}

// SAFETY: every method forwards to `LlffHeap`'s `GlobalAlloc`, which upholds
// the contract (a critical-section-protected linked-list allocator); the
// peak counter only reads `used()` after a successful allocation.
unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded with the caller's guarantees.
        let p = unsafe { self.heap.alloc(layout) };
        if !p.is_null() {
            self.peak.fetch_max(self.heap.used(), Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { self.heap.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Tracking = Tracking {
    heap: LlffHeap::empty(),
    peak: AtomicUsize::new(0),
};

/// 16-byte aligned: the GC sees whole blocks from the first byte, and the
/// Rust heap suits any Cortex-M type.
#[repr(C, align(16))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

#[link_section = ".uninit.microraku.rust_heap"]
static mut RUST_HEAP: Region<RUST_HEAP_SIZE> = Region([MaybeUninit::uninit(); RUST_HEAP_SIZE]);

#[link_section = ".uninit.microraku.gc_heap"]
static mut GC_HEAP: Region<GC_HEAP_SIZE> = Region([MaybeUninit::uninit(); GC_HEAP_SIZE]);

/// Set by the first [`init`].
static INITIALISED: AtomicBool = AtomicBool::new(false);
/// Set by the first [`gc_region`].
static GC_GIVEN: AtomicBool = AtomicBool::new(false);

/// Hands the Rust heap region to the allocator. Call first thing in `main`,
/// before anything allocates; later calls do nothing (re-initialising would
/// hand out memory that live allocations still use).
pub fn init() {
    if INITIALISED.swap(true, Ordering::AcqRel) {
        return;
    }
    // SAFETY: the flag makes this the only call that reaches here, before
    // any allocation; nothing else references RUST_HEAP, so the allocator
    // owns the region for the program's life.
    unsafe {
        ALLOCATOR
            .heap
            .init(addr_of_mut!(RUST_HEAP) as usize, RUST_HEAP_SIZE)
    }
}

/// The GC region, zeroed, for the board runtime (which zeroes it again for
/// every VM). `None` after the first call.
pub fn gc_region() -> Option<&'static mut [u8]> {
    if GC_GIVEN.swap(true, Ordering::AcqRel) {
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
    RustHeap {
        used: ALLOCATOR.heap.used(),
        peak: ALLOCATOR.peak.load(Ordering::Relaxed),
        size: RUST_HEAP_SIZE,
    }
}

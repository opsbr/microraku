//! RAM of the tether firmware: the GC heap region the board runtime hands
//! to each VM, and the Rust heap.
//!
//! The suite firmware's GC heap (`src/heap.rs`, the RP2350 budget), so a
//! program that fits tier 1 fits here, and a larger Rust heap, because the
//! board runtime keeps more on it than the suite does; the stack gives up
//! the 8 KiB:
//!
//! | Region | Size | Holds |
//! | --- | --- | --- |
//! | GC heap | [`GC_HEAP_SIZE`] (384 KiB) | every Raku value (`gc::Heap`, ADR 0003); zeroed by the runtime for each VM |
//! | Rust heap | [`RUST_HEAP_SIZE`] (88 KiB) | the VM's side tables (~38 KB after boot), the runtime's queues (plain and framed output, the reply cache: ~10 KB), images received into RAM (`EXEC`, REPL lines; at most [`crate::MAX_RAM_IMAGE`]) and the temporaries of natives |
//! | stack | the rest (~24 KiB) | guarded by `MSPLIM` |
//!
//! Measured over every `t/spec` and `examples` program run through
//! `microraku --board` (`trace-mem`): Rust heap ~48 KB idle after boot,
//! peak 73.5 KB; stack peak 16 KB.
//!
//! Installed programs and the prelude run in place from the emulated flash
//! and cost no RAM image. The runtime reserves RAM images with
//! `try_reserve`, so an image that does not fit is an error message, not a
//! panic; a native that runs out of Rust heap still panics (`Bail out!`).

use core::alloc::{GlobalAlloc, Layout};
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use board_runtime::RustHeap;
use embedded_alloc::LlffHeap;

/// GC heap size in bytes.
pub const GC_HEAP_SIZE: usize = 384 * 1024;

/// Rust heap size in bytes.
pub const RUST_HEAP_SIZE: usize = 88 * 1024;

/// The global allocator: a linked-list heap that also records its peak
/// (reported by `INFO` as `rust-heap-peak`).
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
            .heap
            .init(addr_of_mut!(RUST_HEAP) as usize, RUST_HEAP_SIZE)
    }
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
    RustHeap {
        used: ALLOCATOR.heap.used(),
        peak: ALLOCATOR.peak.load(Ordering::Relaxed),
        size: RUST_HEAP_SIZE,
    }
}

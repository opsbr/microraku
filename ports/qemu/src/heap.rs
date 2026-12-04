//! RAM for the VM: the GC heap and the Rust heap, both static regions.
//!
//! The RP2350 budget (docs/design.md, "Tier 1 details") is reproduced here:
//! 512 KiB of main SRAM, of which 464 KiB are heaps.
//!
//! | Region | Size | Holds |
//! | --- | --- | --- |
//! | GC heap | [`GC_HEAP_SIZE`] (320 KiB) | every Raku value: strings, arrays, frames, closures (`gc::Heap`, ADR 0003) |
//! | Rust heap | [`RUST_HEAP_SIZE`] (80 KiB) | the VM's side tables (globals, natives, image links, inline caches, the root stack: ~38 KB after boot) and the temporaries of natives |
//! | stack | the rest of the 512 KiB (~100 KiB) | Rust call stack (the interpreter itself does not recurse per Raku call) |
//!
//! **Rust-heap headroom.** What a booted VM leaves free of the Rust heap is
//! what natives can use for temporaries (`Vec`/`String`) while a program
//! runs; running out is a panic, i.e. `Bail out!` for the whole suite. The
//! firmware reports it as `# vm-boot-rust-heap-free`, and `tools/run-qemu`
//! runs the host reference of every program with `MICRORAKU_RUST_HEAP_LIMIT`
//! set to `runners.toml [qemu] rust_heap_limit` (a counting allocator in
//! `port-host`), checking that limit against the reported headroom. A
//! program that would exhaust the board's Rust heap therefore fails on the
//! host, with a clear message, and is never packed into the suite.
//! The split was 400 + 64 KiB until 2026-12-02; then 16 KiB moved from the
//! GC heap (program peaks are 45-110 KB, apart from the GC stress tests
//! that are meant to fill it) to the Rust heap, whose boot usage of ~38 KB
//! (16 KiB of it the 4096-entry root stack) had left only ~26 KB.
//!
//! Since M4 (ADR 0012, 2026-12-03) the GC heap is 320 KiB on every M33
//! firmware (was 384 KiB): the board firmwares gave 64 KiB to the Rust heap
//! and the stack for the on-board compiler, and tier 1 keeps the same GC
//! heap so a program that fits here fits the board. This firmware has no
//! compiler; its stack gets the 64 KiB.
//!
//! Both heaps live in `.uninit` (not zeroed at reset), directly below the

//! stack; [`crate::fault`] sets the stack limit at the top of `.uninit`, so
//! a stack overflow faults instead of corrupting a heap.
//!
//! The GC region is handed to one `gc::Heap` at a time ([`take_gc_heap`]):
//! every program runs in a fresh VM, and the next VM gets the region only
//! after the previous one has been dropped ([`crate::vm::Session`]).

use core::alloc::{GlobalAlloc, Layout};
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use embedded_alloc::LlffHeap;

/// GC heap size in bytes: (about) the RP2350 budget, so tier-1 runs hit
/// out-of-memory where the board would. `gc::Heap::from_static` keeps
/// about 1/65 of it for the allocation bitmap.
pub const GC_HEAP_SIZE: usize = 320 * 1024;

/// Rust heap size in bytes: the VM's side tables plus room for the
/// temporaries of natives (see the module docs, "Rust-heap headroom"). The
/// firmware reports the peak as `# rust-heap-peak`.
pub const RUST_HEAP_SIZE: usize = 80 * 1024;

/// The global allocator: a linked-list heap that also records its peak.
struct Tracking {
    heap: LlffHeap,
    peak: AtomicUsize,
}

// SAFETY: every method forwards to `LlffHeap`'s `GlobalAlloc`, which upholds
// the contract (it is a critical-section-protected linked-list allocator);
// the peak counter only reads `used()` after a successful allocation.
unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded with the caller's guarantees.
        let p = unsafe { self.heap.alloc(layout) };
        if !p.is_null() {
            let used = self.heap.used();
            // ARMv6-M and riscv32imc have no atomic read-modify-write (the
            // v6m lane, ports/qemu-esp's C3 lane: `cfg(no_rmw)`); a
            // plain load and store is enough, since only thread mode
            // allocates.
            #[cfg(not(no_rmw))]
            self.peak.fetch_max(used, Ordering::Relaxed);
            #[cfg(no_rmw)]
            if used > self.peak.load(Ordering::Relaxed) {
                self.peak.store(used, Ordering::Relaxed);
            }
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

/// Set by the first [`init`].
static INITIALISED: AtomicBool = AtomicBool::new(false);
/// True while a `gc::Heap` owns the GC region.
static GC_TAKEN: AtomicBool = AtomicBool::new(false);

/// Sets `flag` and returns its old value: `swap(true)`, or the same in a
/// critical section without atomic read-modify-write (`cfg(no_rmw)`:
/// ARMv6-M, riscv32imc).
pub(crate) fn take(flag: &AtomicBool) -> bool {
    #[cfg(not(no_rmw))]
    return flag.swap(true, Ordering::AcqRel);
    #[cfg(no_rmw)]
    critical_section::with(|_| {
        let was = flag.load(Ordering::Acquire);
        flag.store(true, Ordering::Release);
        was
    })
}

/// Hands the Rust heap region to the allocator. Call first thing in `main`,
/// before anything allocates. Only the first call has an effect: a later
/// one returns without touching the allocator, because re-initialising it
/// would hand out memory that live allocations still use.
pub fn init() {
    if take(&INITIALISED) {
        return;
    }
    // SAFETY: the flag above makes this the only call that reaches here, and
    // it runs before any allocation; nothing else references RUST_HEAP, so
    // the allocator gets exclusive ownership of the region for the program's
    // life.
    unsafe {
        ALLOCATOR
            .heap
            .init(addr_of_mut!(RUST_HEAP) as usize, RUST_HEAP_SIZE)
    }
}

/// Rust-heap bytes currently allocated.
pub fn used() -> usize {
    ALLOCATOR.heap.used()
}

/// The most Rust-heap bytes allocated at once since boot or the last
/// [`reset_peak`].
pub fn peak() -> usize {
    ALLOCATOR.peak.load(Ordering::Relaxed)
}

/// Restarts [`peak`] from the current usage (after the smoke tests, whose
/// deliberately large block would hide the VM's own peak).
pub fn reset_peak() {
    ALLOCATOR.peak.store(used(), Ordering::Relaxed);
}

/// A fresh `gc::Heap` over the static GC region, or `None` while another
/// heap still owns it.
///
/// The region is zeroed first: `gc::Heap::from_static` takes initialised
/// bytes, and a heap must never see the previous VM's objects.
///
/// Give the region back with [`release_gc_heap`] once the heap is dropped;
/// [`crate::vm::Session`] pairs the two.
pub fn take_gc_heap() -> Option<gc::Heap> {
    if take(&GC_TAKEN) {
        return None;
    }
    let base = addr_of_mut!(GC_HEAP).cast::<u8>();
    // SAFETY: the flag above guarantees no live reference to the region
    // exists (the previous heap, if any, was dropped before
    // `release_gc_heap`), so this is the only access. The region is
    // GC_HEAP_SIZE writable bytes; after `write_bytes` every byte is
    // initialised, so viewing it as `&mut [u8]` is sound, and the slice is
    // `'static` because the static is.
    let region: &'static mut [u8] = unsafe {
        base.write_bytes(0, GC_HEAP_SIZE);
        core::slice::from_raw_parts_mut(base, GC_HEAP_SIZE)
    };
    Some(gc::Heap::from_static(region))
}

/// Marks the GC region free for the next [`take_gc_heap`].
///
/// # Safety
///
/// The `gc::Heap` returned by the last [`take_gc_heap`] (and the VM owning
/// it) must have been dropped: the next call hands the same memory out
/// again.
pub unsafe fn release_gc_heap() {
    GC_TAKEN.store(false, Ordering::Release);
}

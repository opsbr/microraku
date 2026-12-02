//! A counting global allocator, so tier 0 sees the Rust-heap use of the VM
//! the way a board does.
//!
//! On a board the VM's own heap (the GC arena, bounded by `--heap-limit`
//! here) is separate from the small Rust heap that natives use for
//! temporaries (ports/qemu: 80 KiB, ~43 KB of it free once a VM has booted;
//! `runners.toml [qemu] rust_heap_limit`). The host's Rust heap is unbounded, so
//! a native that builds a large temporary `Vec` or `String` would go
//! unnoticed here and abort on the board. This allocator counts live bytes;
//! once the program starts running ([`mark_baseline`]) `--stats` reports
//! the peak above that baseline (`rust_heap_peak_bytes`) and
//! `--rust-heap-limit BYTES` makes allocations beyond `baseline + BYTES`
//! fail like they would on the board (Rust's allocation-error handler
//! aborts the process).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The process's allocator (see the module documentation).
pub struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static BASELINE: AtomicUsize = AtomicUsize::new(0);
/// Extra bytes allowed above the baseline (`usize::MAX`: no limit).
static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);

#[global_allocator]
static GLOBAL: Counting = Counting;

impl Counting {
    fn reserve(&self, size: usize) -> bool {
        let live = LIVE.fetch_add(size, Ordering::Relaxed) + size;
        let limit = LIMIT.load(Ordering::Relaxed);
        if limit != usize::MAX && live > BASELINE.load(Ordering::Relaxed).saturating_add(limit) {
            LIVE.fetch_sub(size, Ordering::Relaxed);
            return false;
        }
        PEAK.fetch_max(live, Ordering::Relaxed);
        true
    }
}

// SAFETY: every method forwards to `System` with the caller's layout and
// pointer unchanged, so `System`'s guarantees carry over; the counters are
// plain atomics. A refused allocation returns null, which `GlobalAlloc`
// permits.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !self.reserve(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: forwarded unchanged (see the impl's comment).
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !self.reserve(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: forwarded unchanged.
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: `ptr` was allocated by `System` with `layout` (we only
        // ever hand out `System` pointers).
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let old = layout.size();
        if new_size > old && !self.reserve(new_size - old) {
            return std::ptr::null_mut();
        }
        // SAFETY: forwarded unchanged; `ptr` and `layout` come from a
        // `System` allocation.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if p.is_null() {
            if new_size > old {
                LIVE.fetch_sub(new_size - old, Ordering::Relaxed);
            }
        } else if new_size < old {
            LIVE.fetch_sub(old - new_size, Ordering::Relaxed);
        }
        p
    }
}

/// Marks the start of the program run: later peaks are reported relative
/// to the bytes live now, and the limit (if any) applies from here.
pub fn mark_baseline() {
    let live = LIVE.load(Ordering::Relaxed);
    BASELINE.store(live, Ordering::Relaxed);
    PEAK.store(live, Ordering::Relaxed);
}

/// Sets the allowed Rust-heap growth above the baseline.
pub fn set_limit(bytes: usize) {
    LIMIT.store(bytes, Ordering::Relaxed);
}

/// Peak live bytes above the baseline since [`mark_baseline`].
pub fn peak_above_baseline() -> usize {
    PEAK.load(Ordering::Relaxed)
        .saturating_sub(BASELINE.load(Ordering::Relaxed))
}

//! The board's Rust heap: [`GuardedHeap`], the global allocator wrapper
//! both firmware ports put around their heap, and its statistics.
//!
//! It counts the bytes in use and their peak (`INFO`'s `rust-heap-*`),
//! enforces the heap's size, and carries the **compile guard** of the
//! standalone REPL (ADR 0012): while the runtime compiles an input it arms
//! a limit `size − reserve`; an allocation that takes the heap above it
//! still succeeds when it fits, but trips a sticky flag. The parser and the
//! compiler poll the flag ([`crate::compile_abort`], their `abort` hook)
//! at every nesting step, statement and expression and stop with an error,
//! so the reserve only has to cover what is allocated between two polls;
//! the buffers whose size follows the input grow with `try_reserve`
//! (parser lists, code and image buffers) and fail cleanly on their own.
//! Out of memory while compiling is therefore an error message, never a
//! reset. While no compile runs the guard is disarmed and the heap behaves
//! as before (an allocation that fails in a native still panics: ADR 0010).
//!
//! The state is a set of statics, as the allocator itself is one: a
//! program has one global allocator. The counters use read-modify-write
//! atomics where the target has them and plain loads and stores otherwise
//! (thread mode is the only allocator user on a board: interrupt handlers
//! never allocate).

use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::platform::RustHeap;

/// Bytes the compile guard keeps free below the heap's size.
pub const COMPILE_RESERVE: usize = 8 * 1024;

static SIZE: AtomicUsize = AtomicUsize::new(0);
static USED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// The armed limit (`usize::MAX`: disarmed).
static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);
static TRIPPED: AtomicBool = AtomicBool::new(false);
/// Peak since [`arm`] (the compile's own peak).
static ARMED_PEAK: AtomicUsize = AtomicUsize::new(0);

#[cfg(target_has_atomic = "ptr")]
fn add(a: &AtomicUsize, n: usize) -> usize {
    a.fetch_add(n, Ordering::Relaxed) + n
}

#[cfg(not(target_has_atomic = "ptr"))]
fn add(a: &AtomicUsize, n: usize) -> usize {
    let v = a.load(Ordering::Relaxed) + n;
    a.store(v, Ordering::Relaxed);
    v
}

#[cfg(target_has_atomic = "ptr")]
fn sub(a: &AtomicUsize, n: usize) {
    a.fetch_sub(n, Ordering::Relaxed);
}

#[cfg(not(target_has_atomic = "ptr"))]
fn sub(a: &AtomicUsize, n: usize) {
    a.store(a.load(Ordering::Relaxed).saturating_sub(n), Ordering::Relaxed);
}

fn raise(a: &AtomicUsize, v: usize) {
    if v > a.load(Ordering::Relaxed) {
        a.store(v, Ordering::Relaxed);
    }
}

/// A global allocator around `A` (the port's `LlffHeap`, or `System` in a
/// host test) that counts, limits and guards the heap (see the module
/// docs). Declare it as the `#[global_allocator]` and call [`init`] with
/// the heap's size before the first allocation.
pub struct GuardedHeap<A> {
    inner: A,
}

impl<A> GuardedHeap<A> {
    /// Wraps `inner`.
    pub const fn new(inner: A) -> GuardedHeap<A> {
        GuardedHeap { inner }
    }

    /// The wrapped allocator (to hand it its region).
    pub fn inner(&self) -> &A {
        &self.inner
    }
}

/// Records the heap's size (allocations beyond it fail).
pub fn init(size: usize) {
    SIZE.store(size, Ordering::Relaxed);
}

// SAFETY: every method forwards to `A`'s `GlobalAlloc` with the caller's
// guarantees; the wrapper only refuses requests (returns null) and counts
// bytes, which never affects the memory `A` hands out.
unsafe impl<A: GlobalAlloc> GlobalAlloc for GuardedHeap<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let n = layout.size();
        let size = SIZE.load(Ordering::Relaxed);
        if size != 0 && USED.load(Ordering::Relaxed) + n > size {
            refused();
            return core::ptr::null_mut();
        }
        // SAFETY: forwarded with the caller's guarantees.
        let p = unsafe { self.inner.alloc(layout) };
        if p.is_null() {
            refused();
        } else {
            counted(n);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded with the caller's guarantees.
        unsafe { self.inner.dealloc(ptr, layout) };
        sub(&USED, layout.size());
    }
}

/// An allocation failed: while armed, the compile stops (a fallible
/// growth that failed is out of memory too, even below the limit, when
/// the heap is fragmented).
fn refused() {
    if LIMIT.load(Ordering::Relaxed) != usize::MAX {
        TRIPPED.store(true, Ordering::Relaxed);
    }
}

fn counted(n: usize) {

    let used = add(&USED, n);
    raise(&PEAK, used);
    if used > LIMIT.load(Ordering::Relaxed) {
        TRIPPED.store(true, Ordering::Relaxed);
    }
    raise(&ARMED_PEAK, used);
}

/// Heap usage: bytes in use, the most ever in use, and the size (0 when
/// no [`GuardedHeap`] is installed: the host simulator).
pub fn usage() -> RustHeap {
    RustHeap {
        used: USED.load(Ordering::Relaxed),
        peak: PEAK.load(Ordering::Relaxed),
        size: SIZE.load(Ordering::Relaxed),
    }
}

/// Starts a new peak: from now on [`usage`]'s `peak` is the most in use
/// since this call (it starts at the bytes in use now). For measurements
/// only (the browser playground's test exports, ADR 0017 D7); a board
/// never calls it, so `INFO`'s `rust-heap-peak` stays the peak since boot.
pub fn reset_peak() {
    PEAK.store(USED.load(Ordering::Relaxed), Ordering::Relaxed);
}

/// True when a [`GuardedHeap`] with a known size is installed.
pub fn installed() -> bool {
    SIZE.load(Ordering::Relaxed) != 0
}

/// Arms the compile guard: from now on an allocation that takes the heap
/// above `size − reserve` trips it. Returns false (and arms nothing) when
/// that limit is already passed.
pub fn arm(reserve: usize) -> bool {
    TRIPPED.store(false, Ordering::Relaxed);
    let used = USED.load(Ordering::Relaxed);
    ARMED_PEAK.store(used, Ordering::Relaxed);
    if !installed() {
        return true;
    }
    let limit = SIZE.load(Ordering::Relaxed).saturating_sub(reserve);
    if used > limit {
        return false;
    }
    LIMIT.store(limit, Ordering::Relaxed);
    true
}

/// Disarms the guard; returns whether it tripped and the peak since
/// [`arm`].
pub fn disarm() -> (bool, usize) {
    LIMIT.store(usize::MAX, Ordering::Relaxed);
    let t = TRIPPED.swap_or_store(false);
    (t, ARMED_PEAK.load(Ordering::Relaxed))
}

/// True while armed and tripped.
pub fn tripped() -> bool {
    TRIPPED.load(Ordering::Relaxed)
}

trait SwapOrStore {
    fn swap_or_store(&self, v: bool) -> bool;
}

impl SwapOrStore for AtomicBool {
    fn swap_or_store(&self, v: bool) -> bool {
        let old = self.load(Ordering::Relaxed);
        self.store(v, Ordering::Relaxed);
        old
    }
}

/// An approximation of the stack pointer: the address of a local.
#[inline(always)]
pub(crate) fn stack_here() -> usize {
    let marker = 0u8;
    core::hint::black_box(&marker) as *const u8 as usize
}

//! Peak stack use, by painting.
//!
//! [`paint`] fills the unused part of the stack region (from its bottom up
//! to just below the current stack pointer) with a pattern; [`peak`] later
//! finds the lowest word that no longer holds it. The VM keeps Raku frames
//! on the GC heap, so this measures the Rust side only: the dispatch loop,
//! natives and formatting. Tier 1 reports it because stack depth is one of
//! the things it guarantees for the board (docs/design.md, "Development
//! and test environment").
//!
//! The region is the stack the firmware's code runs on: the main stack,
//! or, on the v6m tether firmware, the thread stack at the bottom of RAM
//! (`build.rs`, `tether-v6m.x`; `memory.x` provides the symbols as the
//! main stack's bounds otherwise). The handler stack of that firmware has
//! its own meter ([`paint_handler`], [`handler_peak`]).

extern "C" {
    /// Lowest address of the thread code's stack.
    static __microraku_thread_stack_bottom: u32;
    /// Its top (the initial stack pointer).
    static __microraku_thread_stack_top: u32;
    /// Lowest address of the main stack (MSP), from cortex-m-rt.
    static _stack_end: u32;
    /// Top of the main stack.
    static _stack_start: u32;
}

const PAINT: u32 = 0x5AC3_5AC3;

/// Bytes left unpainted below the stack pointer, for the frames of
/// `paint` itself.
const MARGIN: usize = 256;

/// The stack pointer of the code running now (thread mode: PSP on the
/// split layout, else MSP).
#[inline(always)]
pub fn sp() -> usize {
    let sp: usize;
    // SAFETY: reads the stack pointer register; no memory access.
    unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack)) };
    sp
}

fn bottom() -> usize {
    // Linker symbol: only its address is meaningful.
    core::ptr::addr_of!(__microraku_thread_stack_bottom) as usize
}

fn top() -> usize {
    // Linker symbol: only its address is meaningful.
    core::ptr::addr_of!(__microraku_thread_stack_top) as usize
}

/// The lowest address of the stack (the floor of the stack checks).
#[allow(dead_code)] // the tether firmware's
pub fn floor() -> usize {
    bottom()
}

/// The stack region's size in bytes.
pub fn size() -> usize {
    top() - bottom()
}

/// Paints `[lo, hi)`, word-aligned.
fn paint_range(lo: usize, hi: usize) {
    let mut p = (lo + 3) & !3;
    while p < hi {
        // SAFETY: callers pass an unused part of a stack region: below
        // every live frame of that stack and above its bottom. Nothing else
        // references it, so overwriting it is sound. Word-aligned.
        unsafe { (p as *mut u32).write_volatile(PAINT) };
        p += 4;
    }
}

/// Bytes from `top` down to the lowest word in `[lo, top)` that lost the
/// paint.
fn peak_in(lo: usize, top: usize) -> usize {
    let mut p = (lo + 3) & !3;
    while p < top {
        // SAFETY: an aligned read inside a stack region, which is mapped
        // RAM; a word that a live frame owns may be read concurrently only by
        // this code, so the value is just compared.
        if unsafe { (p as *const u32).read_volatile() } != PAINT {
            break;
        }
        p += 4;
    }
    top - p
}

/// Paints the free stack. Call once, early in `main` (on the split
/// layout: once on the thread stack).
pub fn paint() {
    // `[bottom, sp - MARGIN)`: the margin covers this function's frame.
    paint_range(bottom(), sp().saturating_sub(MARGIN));
}

/// The deepest the stack has reached since [`paint`], in bytes from the top.
pub fn peak() -> usize {
    peak_in(bottom(), top())
}

/// Whether the thread code has its own stack (the v6m tether firmware's
/// split layout), apart from the handlers' main stack.
#[allow(dead_code)] // the tether firmware's
pub fn split() -> bool {
    // Through `black_box`: the addresses of two distinct extern statics,
    // which the compiler assumes are never equal, so a plain `!=` folds to
    // `true` (it did: the M33 lane reported a handler stack it has not).
    // On the single-stack layout the linker gives both the same address.
    core::hint::black_box(bottom())
        != core::hint::black_box(core::ptr::addr_of!(_stack_end) as usize)
}

/// The handler stack's size (the main stack of the split layout).
#[allow(dead_code)] // the tether firmware's
pub fn handler_size() -> usize {
    core::ptr::addr_of!(_stack_start) as usize - core::ptr::addr_of!(_stack_end) as usize
}

/// Paints the handler stack but its top `MARGIN` bytes (the frames left by
/// the reset handler that switched to the thread stack). Split layout
/// only, from thread mode: no handler runs on it yet.
#[allow(dead_code)] // the tether firmware's
pub fn paint_handler() {
    let lo = core::ptr::addr_of!(_stack_end) as usize;
    let hi = core::ptr::addr_of!(_stack_start) as usize - MARGIN;
    paint_range(lo, hi);
}

/// The deepest the handler stack has reached since [`paint_handler`].
#[allow(dead_code)] // the tether firmware's
pub fn handler_peak() -> usize {
    peak_in(
        core::ptr::addr_of!(_stack_end) as usize,
        core::ptr::addr_of!(_stack_start) as usize,
    )
}

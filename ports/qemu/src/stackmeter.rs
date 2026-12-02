//! Peak stack use, by painting.
//!
//! [`paint`] fills the unused part of the stack region (from cortex-m-rt's
//! `_stack_end` up to just below the current stack pointer) with a pattern;
//! [`peak`] later finds the lowest word that no longer holds it. The VM keeps
//! Raku frames on the GC heap, so this measures the Rust side only: the
//! dispatch loop, natives and formatting. Tier 1 reports it because stack
//! depth is one of the things it guarantees for the board
//! (docs/design.md, "Development and test environment").

extern "C" {
    /// Lowest address of the stack region (top of `.uninit`).
    static _stack_end: u32;
    /// Initial stack pointer (top of RAM).
    static _stack_start: u32;
}

const PAINT: u32 = 0x5AC3_5AC3;

/// Bytes left unpainted below the stack pointer, for the frames of
/// `paint` itself.
const MARGIN: usize = 256;

fn stack_end() -> usize {
    // Linker symbol: only its address is meaningful.
    core::ptr::addr_of!(_stack_end) as usize
}

/// The stack region's size in bytes.
pub fn size() -> usize {
    // Linker symbol: only its address is meaningful.
    core::ptr::addr_of!(_stack_start) as usize - stack_end()
}

/// Paints the free stack. Call once, early in `main`.
pub fn paint() {
    let sp = cortex_m::register::msp::read() as usize;
    let mut p = (stack_end() + 3) & !3;
    let stop = sp.saturating_sub(MARGIN);
    while p < stop {
        // SAFETY: `[_stack_end, sp - MARGIN)` is the unused part of the main
        // stack: below every live frame (the stack grows down from
        // `_stack_start` and `sp` is the deepest point so far, minus a margin
        // for this function's own frame) and above `.uninit`. Nothing else
        // references it, so overwriting it is sound. Word-aligned.
        unsafe { (p as *mut u32).write_volatile(PAINT) };
        p += 4;
    }
}

/// The deepest the stack has reached since [`paint`], in bytes from the top.
pub fn peak() -> usize {
    let mut p = (stack_end() + 3) & !3;
    let top = stack_end() + size();
    while p < top {
        // SAFETY: an aligned read inside the stack region, which is mapped
        // RAM; a word that a live frame owns may be read concurrently only by
        // this code, so the value is just compared.
        if unsafe { (p as *const u32).read_volatile() } != PAINT {
            break;
        }
        p += 4;
    }
    top - p
}

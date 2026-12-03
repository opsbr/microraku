//! The VM's stack floor (ADR 0014 D3.4): the lowest stack address the
//! VM's own recursions may reach (`vm_core::StackCheck`).
//!
//! The VM keeps Raku frames on the GC heap, but its structural operations
//! (`cmp`, `eqv`, flattening) and formatting (`say`, `.raku`) recurse in
//! Rust, up to 64 levels each; on a small stack (the RP2040's 32 KiB
//! thread stack) that can run out while a program runs, where the
//! standalone REPL's compile-time check does not reach. So every VM the
//! runtime starts polls [`vm_stack_low`] at each level of those
//! recursions and throws "Nesting too deep for the board's stack" below
//! the floor: the stack's bottom (from [`Platform::stack_free`]) plus the
//! board's stack margin (`Config::stack_margin`), set once at boot. A
//! port that does not report its stack gets no floor (0), and the check
//! never trips.
//!
//! [`Platform::stack_free`]: crate::Platform::stack_free

#[cfg(not(feature = "std"))]
mod cell {
    use core::sync::atomic::{AtomicUsize, Ordering};

    static FLOOR: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn get() -> usize {
        FLOOR.load(Ordering::Relaxed)
    }
    pub(super) fn set(v: usize) {
        FLOOR.store(v, Ordering::Relaxed)
    }
}

// The simulator runs several boards on threads of one process: the floor
// is per thread, as each board's stack is.
#[cfg(feature = "std")]
mod cell {
    extern crate std;
    use core::cell::Cell;

    std::thread_local! {
        static FLOOR: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) fn get() -> usize {
        FLOOR.with(|c| c.get())
    }
    pub(super) fn set(v: usize) {
        FLOOR.with(|c| c.set(v))
    }
}

/// The lowest address the stack may reach, `margin` above its bottom, from
/// the port's `stack_free` (0 when the port does not know its stack).
///
/// Not inlined, and the stack pointer and the local compared with it are
/// taken in this small frame: `stack_free` measures from the stack
/// pointer, the checks from the address of a local, and in a caller's
/// large frame (`Runtime::new`'s is ~5 KB) the two differ by up to the
/// frame's size, which raised the floor by kilobytes.
#[inline(never)]
pub(crate) fn floor_of<P: crate::Platform>(plat: &P, margin: usize) -> usize {
    match plat.stack_free() {
        Some(free) => crate::heap::stack_here()
            .saturating_sub(free)
            .saturating_add(margin),
        None => 0,
    }
}

/// Sets the floor (0: none).
pub(crate) fn set(floor: usize) {
    cell::set(floor);
}

/// The floor (0: none).
pub fn floor() -> usize {
    cell::get()
}

/// The VM's stack check (`vm_core::StackCheck`): true below the floor.
pub fn vm_stack_low() -> bool {
    let floor = cell::get();
    floor != 0 && crate::heap::stack_here() < floor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trips_below_the_floor_only() {
        set(0);
        assert!(!vm_stack_low(), "no floor, no trip");
        let here = crate::heap::stack_here();
        // A floor 64 KiB below here: not low.
        set(here - 64 * 1024);
        assert!(!vm_stack_low());
        // A floor above here: low.
        set(here + 4096);
        assert!(vm_stack_low());
        set(0);
    }
}

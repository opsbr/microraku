//! RAM for the VM: the GC heap and the Rust heap, both regions in SRAM,
//! sized by the board definition (`rp2_logic::boards`, ADR 0014 D3, D6).
//! The Pico 2's are sized like tier 1 (`ports/qemu/src/tether/heap.rs`,
//! ADR 0006) so out-of-memory behaviour measured under QEMU carries over;
//! the Pico's as the QEMU v6m lane's tether board:
//!
//! | Region | Pico 2 | Pico | Holds |
//! | --- | --- | --- | --- |
//! | GC heap | 320 KiB, a static | the rest of RAM (141,840 B in the full profile, 154,144 B tethered, with this build's statics) | every Raku value (`gc::Heap`, ADR 0003); zeroed by the runtime for each VM |
//! | Rust heap | [`RUST_HEAP_SIZE`] 128 KiB | 64 KiB | the VM's side tables and the runtime's queues (~12 KB once a VM has booted), RAM images received over USB (at most the board's `max_ram_image`), the standalone REPL's compiles, natives' temporaries |
//!
//! The Pico 2's split since M4 (ADR 0012, 2026-12-03; was 384 + 88 KiB):
//! the on-board compiler needs Rust heap and stack (the stack gets the
//! rest, ~49.6 KiB). The global allocator is the board runtime's
//! [`GuardedHeap`]: it counts the heap and makes running out of it while
//! compiling an error instead of a reset.
//!
//! Both live in `.uninit` (not zeroed at reset). On the Pico 2 they lie
//! directly below the stack, and `main` arms `MSPLIM` at the top of
//! `.uninit`, so an overflowing stack faults instead of overwriting a
//! heap; on the Pico the GC heap is what the linker leaves between the
//! end of `.uninit` and the handler stack's MPU guard (`build.rs`), and
//! the thread stack lies below all of it (`crate::chip`).

use core::cell::Cell;
use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;

use board_runtime::{GuardedHeap, RustHeap};
use critical_section::Mutex;
use embedded_alloc::LlffHeap;

use crate::{BOARD, PROFILE};

/// The GC heap's size in bytes when the board fixes it (Pico 2: 320 KiB,
/// as on tier 1), else 0: the Pico's GC heap is the rest of RAM, between
/// the end of `.uninit` and the handler stack's guard (`build.rs`'s
/// `memory.x`: `__microraku_gc_start` .. `__microraku_gc_end`).
const GC_STATIC_SIZE: usize = match BOARD.gc_heap(PROFILE) {
    Some(n) => n as usize,
    None => 0,
};

extern "C" {
    /// The GC heap of a board whose GC heap is the rest of RAM (16-byte
    /// aligned start; both 0 on a board with a fixed size).
    static mut __microraku_gc_start: u8;
    static __microraku_gc_end: u8;
}

/// Rust heap size in bytes: the board's (Pico 2: 128 KiB, as on the tier-1
/// tether board, `ports/qemu/src/tether/heap.rs`, where the runtime's use
/// of it is measured: ~48 KB once a VM has booted, 73.5 KB peak over the
/// test programs with 32 KiB RAM images, plus the standalone REPL's
/// compiles, ADR 0012).
pub const RUST_HEAP_SIZE: usize = BOARD.ram(PROFILE).rust_heap as usize;

/// The global allocator: a linked-list heap, counted and guarded.
#[global_allocator]
static ALLOCATOR: GuardedHeap<LlffHeap> = GuardedHeap::new(LlffHeap::empty());

/// 16-byte aligned: the GC sees whole blocks from the first byte, and the
/// Rust heap suits any Cortex-M type.
#[repr(C, align(16))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

#[link_section = ".uninit.microraku.rust_heap"]
static mut RUST_HEAP: Region<RUST_HEAP_SIZE> = Region([MaybeUninit::uninit(); RUST_HEAP_SIZE]);

#[link_section = ".uninit.microraku.gc_heap"]
static mut GC_HEAP: Region<GC_STATIC_SIZE> = Region([MaybeUninit::uninit(); GC_STATIC_SIZE]);

/// The GC heap region: its start and size.
fn gc_bounds() -> (*mut u8, usize) {
    if let Some(size) = BOARD.gc_heap(PROFILE) {
        return (addr_of_mut!(GC_HEAP).cast::<u8>(), size as usize);
    }
    // Linker symbols: only their addresses are meaningful.
    let start = addr_of_mut!(__microraku_gc_start);
    let end = core::ptr::addr_of!(__microraku_gc_end) as usize;
    (start, end.saturating_sub(start as usize))
}

/// Set by the first [`init`].
static INITIALISED: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));
/// Set by the first [`gc_region`].
static GC_GIVEN: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));

/// Sets `flag`, returning whether it was set before: a test-and-set in a
/// critical section (ARMv6-M, the RP2040, has no atomic swap).
fn take(flag: &Mutex<Cell<bool>>) -> bool {
    critical_section::with(|cs| flag.borrow(cs).replace(true))
}

/// Hands the Rust heap region to the allocator. Call first thing in `main`,
/// before anything allocates; later calls do nothing (re-initialising would
/// hand out memory that live allocations still use).
pub fn init() {
    if take(&INITIALISED) {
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

/// The GC region, zeroed, for the board runtime (which zeroes it again for
/// every VM). `None` after the first call.
pub fn gc_region() -> Option<&'static mut [u8]> {
    if take(&GC_GIVEN) {
        return None;
    }
    let (base, size) = gc_bounds();
    // SAFETY: the flag makes this the only reference ever created to the
    // region: `size` writable bytes of RAM nothing else uses (the static,
    // or the linker's rest of RAM), 16-byte aligned. After `write_bytes`
    // every byte is initialised, so the `&mut [u8]` view is sound, and
    // `'static` because the memory is.
    Some(unsafe {
        base.write_bytes(0, size);
        core::slice::from_raw_parts_mut(base, size)
    })
}

/// Rust-heap usage for the board's `info`.
pub fn usage() -> RustHeap {
    board_runtime::heap::usage()
}

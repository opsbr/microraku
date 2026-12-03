//! RAM of the tether firmware: the GC heap region the board runtime hands
//! to each VM, and the Rust heap.
//!
//! On the M33 lane, the split of every M33 firmware since M4 (ADR 0012),
//! the Pico 2's too, so a program that fits tier 1 fits the board:
//!
//! | Region | Size | Holds |
//! | --- | --- | --- |
//! | GC heap | [`GC_HEAP_SIZE`] (320 KiB) | every Raku value (`gc::Heap`, ADR 0003); zeroed by the runtime for each VM |
//! | Rust heap | [`RUST_HEAP_SIZE`] (128 KiB) | the VM's side tables (~12 KB after boot), the runtime's queues (plain and framed output, the reply cache, the console's history and type-ahead: ~12 KB), images received into RAM (`EXEC`, REPL lines; at most [`crate::MAX_RAM_IMAGE`]), the standalone REPL's compiles (AST, code buffers, the image) and the temporaries of natives |
//! | stack | the rest (~47 KiB) | guarded by `MSPLIM`; the parser's worst path at the board's `max_depth` 32 is ~37 KB (ADR 0012) |
//!
//! On the v6m lane (`cfg(v6m)`, ADR 0014 D8), the Pico's split
//! (`rp2_logic::boards::PICO`, profile `full`): a 32 KiB thread stack at
//! the bottom of RAM, the statics, a 64 KiB Rust heap, the GC heap the
//! rest up to the handler stack's guard (`build.rs`, `tether-v6m.x`).
//!
//! The global allocator is the board runtime's [`GuardedHeap`]: it counts
//! the heap for `INFO` and turns running out of it while compiling into an
//! error (`board_runtime::heap`). Installed programs and the prelude run
//! in place from the emulated flash and cost no RAM image. A native that
//! runs out of Rust heap still panics (`Bail out!`).

use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use board_runtime::{GuardedHeap, RustHeap};
use embedded_alloc::LlffHeap;

/// GC heap size in bytes.
#[cfg(not(v6m))]
pub const GC_HEAP_SIZE: usize = 320 * 1024;

/// Rust heap size in bytes.
#[cfg(not(v6m))]
pub const RUST_HEAP_SIZE: usize = 128 * 1024;
/// Rust heap size in bytes: the Pico's.
#[cfg(v6m)]
pub const RUST_HEAP_SIZE: usize =
    rp2_logic::boards::PICO.ram(rp2_logic::boards::Profile::Full).rust_heap as usize;

/// The global allocator: a linked-list heap, counted and guarded.
#[global_allocator]
static ALLOCATOR: GuardedHeap<LlffHeap> = GuardedHeap::new(LlffHeap::empty());

/// 16-byte aligned so the GC sees whole blocks from the first byte, and the
/// Rust heap suits any Cortex-M type.
#[repr(C, align(16))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

#[link_section = ".uninit.microraku.rust_heap"]
static mut RUST_HEAP: Region<RUST_HEAP_SIZE> = Region([MaybeUninit::uninit(); RUST_HEAP_SIZE]);

#[cfg(not(v6m))]
#[link_section = ".uninit.microraku.gc_heap"]
static mut GC_HEAP: Region<GC_HEAP_SIZE> = Region([MaybeUninit::uninit(); GC_HEAP_SIZE]);

#[cfg(v6m)]
extern "C" {
    /// The GC heap of the Pico's split: from the end of `.uninit` (16-byte
    /// aligned) to the handler stack's guard (`tether-v6m.x`).
    static mut __microraku_gc_start: u8;
    static __microraku_gc_end: u8;
}

static INITIALISED: AtomicBool = AtomicBool::new(false);
static GC_TAKEN: AtomicBool = AtomicBool::new(false);

/// Sets `flag` and returns its old value: `swap(true)`, or the same in a
/// critical section on the v6m lane (ARMv6-M has no atomic swap).
fn take(flag: &AtomicBool) -> bool {
    #[cfg(not(v6m))]
    return flag.swap(true, Ordering::AcqRel);
    #[cfg(v6m)]
    critical_section::with(|_| {
        let was = flag.load(Ordering::Acquire);
        flag.store(true, Ordering::Release);
        was
    })
}

/// Hands the Rust heap region to the allocator. Call first thing in `main`;
/// later calls do nothing.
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

/// The GC heap region: its start and size.
fn gc_bounds() -> (*mut u8, usize) {
    #[cfg(not(v6m))]
    return (addr_of_mut!(GC_HEAP).cast::<u8>(), GC_HEAP_SIZE);
    #[cfg(v6m)]
    {
        // Linker symbols: only their addresses are meaningful.
        let start = addr_of_mut!(__microraku_gc_start);
        let end = core::ptr::addr_of!(__microraku_gc_end) as usize;
        (start, end - start as usize)
    }
}

/// The GC heap's size in bytes.
pub fn gc_heap_size() -> usize {
    gc_bounds().1
}

/// The GC heap region, for `board_runtime::Parts::gc_region` (which owns
/// it for the board's life and zeroes it for each VM). `None` after the
/// first call.
pub fn gc_region() -> Option<&'static mut [u8]> {
    if take(&GC_TAKEN) {
        return None;
    }
    let (base, size) = gc_bounds();
    // SAFETY: the flag makes this the only reference ever created to the
    // region (`size` writable bytes of RAM that nothing else uses,
    // `'static`). The bytes are zeroed first so that viewing them as
    // initialised `u8`s is sound.
    unsafe {
        base.write_bytes(0, size);
        Some(core::slice::from_raw_parts_mut(base, size))
    }
}

/// Rust-heap usage for `INFO`.
pub fn rust_heap() -> RustHeap {
    board_runtime::heap::usage()
}

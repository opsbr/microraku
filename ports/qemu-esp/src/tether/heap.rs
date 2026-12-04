//! RAM of the tether firmware: the GC heap region the board runtime hands
//! to each VM, and the Rust heap, as the lane's ESP board has them (ADR
//! 0018 D7):
//!
//! | Region | Size | Here |
//! | --- | --- | --- |
//! | GC heap | the board's carve (`esp_logic::boards::BoardDef::carve` with `STATIC_ALLOWANCE` of statics) | `__microraku_gc_start` .. `__microraku_gc_end`, below the guard (build.rs, `layout-tether.x`) |
//! | Rust heap | [`RUST_HEAP_SIZE`], the board's (64 KiB on the C6 and C3) | a static in `.uninit`, as on the chip in its reclaimed region |
//! | guard, stack | 8 KiB; the board's stack plus the guard's rounding | above the GC heap (`crate::fault`, `crate::stackmeter`) |
//!
//! The global allocator is the board runtime's [`GuardedHeap`], as on
//! every board. Interrupts are single-hart and take a critical section,
//! so the flags below need no atomic read-modify-write (the rv32imc lane
//! has none).

use core::mem::MaybeUninit;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};

use board_runtime::{GuardedHeap, RustHeap};
use embedded_alloc::LlffHeap;

/// Rust heap size in bytes: the board's.
pub const RUST_HEAP_SIZE: usize = crate::BOARD.link.ram.rust_heap as usize;

/// The global allocator: a linked-list heap, counted and guarded.
#[global_allocator]
static ALLOCATOR: GuardedHeap<LlffHeap> = GuardedHeap::new(LlffHeap::empty());

/// 16-byte aligned, as the chips' reclaimed regions give it.
#[repr(C, align(16))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

#[link_section = ".uninit.microraku.rust_heap"]
static mut RUST_HEAP: Region<RUST_HEAP_SIZE> = Region([MaybeUninit::uninit(); RUST_HEAP_SIZE]);

extern "C" {
    /// The GC heap of the board's carve (`layout-tether.x`).
    static mut __microraku_gc_start: u8;
    static __microraku_gc_end: u8;
}

static INITIALISED: AtomicBool = AtomicBool::new(false);
static GC_TAKEN: AtomicBool = AtomicBool::new(false);

/// Sets `flag` and returns its old value, in a critical section.
fn take(flag: &AtomicBool) -> bool {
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
    // Linker symbols: only their addresses are meaningful.
    let start = addr_of_mut!(__microraku_gc_start);
    let end = core::ptr::addr_of!(__microraku_gc_end) as usize;
    (start, end - start as usize)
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

//! The wasm module's exports (the ABI in the crate docs), its one global
//! [`Port`], its static regions and its global allocator. wasm32 only: the
//! host tests build their own `Port` and share no global state.
//!
//! The ABI is internal (only `web/worker.js` and the test tools call it),
//! but every buffer it is given is still checked against the linear
//! memory's size, so a wrong pointer is an error code, not a trap or a
//! write somewhere else.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::mem::MaybeUninit;
use std::ptr::addr_of_mut;

use board_runtime::GuardedHeap;

use crate::flash::{MemFlash, FLASH_SIZE, LOG_HEADER, SECTOR};
use crate::platform::ClockMode;
use crate::port::{self, Port, Settings, GC_HEAP};
use crate::{js, name_and_source, prelude, ABI, RUST_HEAP};

/// The guarded heap (`board_runtime::heap`), which says on fd 3 when it
/// refuses an allocation: an infallible allocation that fails aborts
/// through std's alloc-error path, not the panic hook, so without this the
/// page's crash notice would only say "unreachable" (D5).
struct PageHeap(GuardedHeap<System>);

// SAFETY: forwards to `GuardedHeap`'s `GlobalAlloc` with the caller's
// guarantees; it only reports a refusal (null) on fd 3, which allocates
// nothing.
unsafe impl GlobalAlloc for PageHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded.
        let p = unsafe { self.0.alloc(layout) };
        if p.is_null() {
            refused(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded.
        unsafe { self.0.dealloc(ptr, layout) }
    }
}

/// `out of Rust heap (N bytes requested, U of S in use)` on fd 3, without
/// allocating. The Worker keeps the last one and shows it only when a trap
/// follows in the same call: a refusal that was handled (a compile's
/// guarded growth, `mr_alloc`) is not a crash.
fn refused(n: usize) {
    fn num(out: &mut [u8], at: &mut usize, mut v: usize) {
        let mut d = [0u8; 20];
        let mut k = 0;
        loop {
            d[k] = b'0' + (v % 10) as u8;
            k += 1;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        while k > 0 && *at < out.len() {
            k -= 1;
            out[*at] = d[k];
            *at += 1;
        }
    }
    fn text(out: &mut [u8], at: &mut usize, s: &[u8]) {
        for &b in s {
            if *at < out.len() {
                out[*at] = b;
                *at += 1;
            }
        }
    }
    let u = board_runtime::heap::usage();
    let mut b = [0u8; 128];
    let mut i = 0;
    text(&mut b, &mut i, b"out of Rust heap (");
    num(&mut b, &mut i, n);
    text(&mut b, &mut i, b" bytes requested, ");
    num(&mut b, &mut i, u.used);
    text(&mut b, &mut i, b" of ");
    num(&mut b, &mut i, u.size);
    text(&mut b, &mut i, b" in use)");
    js::write(3, &b[..i]);
}

/// The Rust heap: std's allocator, counted, limited to [`RUST_HEAP`] and
/// guarded while the board compiles (`board_runtime::heap`).
#[global_allocator]
static ALLOCATOR: PageHeap = PageHeap(GuardedHeap::new(System));

/// 16-byte aligned: the GC sees whole blocks from the first byte.
#[repr(C, align(16))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

/// The panel snapshot's buffer (`mr_buffer(0)`).
pub const PINS_BUFFER: usize = crate::panel::PINS * crate::panel::RECORD;
/// The flash log's buffer (`mr_buffer(1)`): 16 sectors at a time.
pub const FLASH_LOG_BUFFER: usize = 16 * (LOG_HEADER + SECTOR);

/// The GC heap, the flash and the page's two scratch buffers:
/// zero-initialised statics (no file size, not on the Rust heap, D7).
static mut GC_REGION: Region<GC_HEAP> = Region([MaybeUninit::zeroed(); GC_HEAP]);
static mut FLASH_REGION: Region<FLASH_SIZE> = Region([MaybeUninit::zeroed(); FLASH_SIZE]);
static mut PINS_REGION: Region<PINS_BUFFER> = Region([MaybeUninit::zeroed(); PINS_BUFFER]);
static mut LOG_REGION: Region<FLASH_LOG_BUFFER> = Region([MaybeUninit::zeroed(); FLASH_LOG_BUFFER]);

thread_local! {
    static PORT: RefCell<Option<Port>> = const { RefCell::new(None) };
    static SETTINGS: Cell<Settings> = Cell::new(Settings::default());
}

fn with_port<R>(none: R, f: impl FnOnce(&mut Port) -> R) -> R {
    PORT.with(|p| match p.borrow_mut().as_mut() {
        Some(port) => f(port),
        None => none,
    })
}

fn booted() -> bool {
    PORT.with(|p| p.borrow().is_some())
}

/// `[ptr, ptr + len)` lies inside linear memory (and does not wrap).
fn in_memory(ptr: usize, len: usize) -> bool {
    let size = core::arch::wasm32::memory_size(0).saturating_mul(65536);
    ptr != 0 && ptr.checked_add(len).is_some_and(|end| end <= size)
}

/// The buffer `ptr`/`len`, or `None` when it is null with a length or lies
/// outside linear memory. `len` 0 is the empty buffer.
///
/// # Safety
///
/// Inside linear memory, `ptr`/`len` must be a buffer nothing else is
/// writing (one from `mr_alloc`).
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if !in_memory(ptr as usize, len) {
        return None;
    }
    // SAFETY: inside memory (checked); the caller's contract.
    Some(unsafe { core::slice::from_raw_parts(ptr, len) })
}

/// As [`bytes`], writable.
///
/// # Safety
///
/// As [`bytes`]; nothing else may hold the buffer.
unsafe fn bytes_mut<'a>(ptr: *mut u8, len: usize) -> Option<&'a mut [u8]> {
    if len == 0 || !in_memory(ptr as usize, len) {
        return None;
    }
    // SAFETY: inside memory (checked); the caller's contract.
    Some(unsafe { core::slice::from_raw_parts_mut(ptr, len) })
}

#[no_mangle]
pub extern "C" fn mr_abi() -> i32 {
    ABI
}

#[no_mangle]
pub extern "C" fn mr_alloc(len: usize) -> *mut u8 {
    let mut v: Vec<u8> = Vec::new();
    if v.try_reserve_exact(len.max(1)).is_err() {
        return core::ptr::null_mut();
    }
    let p = v.as_mut_ptr();
    core::mem::forget(v);
    p
}

/// # Safety
///
/// `ptr` and `len` as `mr_alloc` gave them.
#[no_mangle]
pub unsafe extern "C" fn mr_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        // SAFETY: a buffer `mr_alloc(len)` made: capacity `len.max(1)`.
        drop(unsafe { Vec::from_raw_parts(ptr, 0, len.max(1)) });
    }
}

/// The page's scratch buffers, statics (not on the Rust heap): 0 the panel
/// snapshot's ([`PINS_BUFFER`] bytes, for `mr_pins`), 1 the flash log's
/// ([`FLASH_LOG_BUFFER`] bytes, for `mr_flash_log`); null for another kind.
#[no_mangle]
pub extern "C" fn mr_buffer(kind: i32) -> *mut u8 {
    match kind {
        0 => addr_of_mut!(PINS_REGION).cast::<u8>(),
        1 => addr_of_mut!(LOG_REGION).cast::<u8>(),
        _ => core::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "C" fn mr_config(event_queue: usize, gc_heap: usize) -> i32 {
    if booted() {
        return 1;
    }
    SETTINGS.with(|s| {
        s.set(Settings {
            event_queue: event_queue.max(1),
            gc_heap: gc_heap.min(GC_HEAP),
        })
    });
    0
}

/// # Safety
///
/// `flash_ptr` is a buffer from `mr_alloc(flash_len)`, which this takes and
/// frees whatever the answer, or `flash_len` is 0.
#[no_mangle]
pub unsafe extern "C" fn mr_boot(flash_ptr: *mut u8, flash_len: usize, autorun: i32) -> i32 {
    // The page's buffer goes in every case (it would count against the
    // guarded heap's limit as idle use otherwise).
    let free = |r: i32| {
        if flash_len != 0 && in_memory(flash_ptr as usize, flash_len) {
            // SAFETY: as `mr_free`: the caller gives the buffer up.
            unsafe { mr_free(flash_ptr, flash_len) };
        }
        r
    };
    if booted() {
        return free(1);
    }
    if flash_len != 0 && (flash_len != FLASH_SIZE || !in_memory(flash_ptr as usize, flash_len)) {
        return free(2);
    }
    std::panic::set_hook(Box::new(crate::panic_hook));
    // SAFETY: mr_boot gets here once (checked above, and the module is
    // single-threaded), so these are the only references ever made to the
    // regions; zeroed statics are initialised bytes.
    let (gc, mem): (&'static mut [u8], &'static mut [u8]) = unsafe {
        (
            core::slice::from_raw_parts_mut(addr_of_mut!(GC_REGION).cast::<u8>(), GC_HEAP),
            core::slice::from_raw_parts_mut(addr_of_mut!(FLASH_REGION).cast::<u8>(), FLASH_SIZE),
        )
    };
    let flash = if flash_len == FLASH_SIZE {
        // SAFETY: inside memory (checked); the caller's contract.
        mem.copy_from_slice(unsafe { core::slice::from_raw_parts(flash_ptr, flash_len) });
        free(0);
        MemFlash::new(mem)
    } else {
        let mut f = MemFlash::erased(mem, prelude::PRELUDE);
        // The page's mirror starts erased: it gets the prelude from the
        // first `mr_flash_log`, so a power cycle can boot from the mirror.
        f.mark_written(
            port_common::layout::SIM.prelude.offset as usize,
            prelude::PRELUDE.len(),
        );
        f
    };
    // The limit from here on: what a boot leaves is the idle use.
    board_runtime::heap::init(RUST_HEAP);
    let settings = SETTINGS.with(|s| s.get());
    let port = Port::boot(gc, flash, autorun != 0, settings);
    PORT.with(|p| *p.borrow_mut() = Some(port));
    0
}

/// # Safety
///
/// `ptr`/`len`: a readable buffer.
#[no_mangle]
pub unsafe extern "C" fn mr_input(ptr: *const u8, len: usize) -> i32 {
    // SAFETY: the caller's contract.
    let Some(b) = (unsafe { bytes(ptr, len) }) else {
        return -1;
    };
    with_port(-1, |p| p.input(b) as i32)
}

#[no_mangle]
pub extern "C" fn mr_step(budget_ms: i32) -> i32 {
    let budget = u64::try_from(budget_ms).unwrap_or(0) * 1000;
    with_port(port::StepState::Idle as i32, |p| p.step(budget) as i32)
}

#[no_mangle]
pub extern "C" fn mr_wake_in_us() -> f64 {
    with_port(-1.0, |p| p.wake_in_us())
}

/// Page-time microseconds the clock has skipped in total because the
/// Worker was starved (the 1 s catch-up cap, D4), for the page's status
/// line.
#[no_mangle]
pub extern "C" fn mr_skipped_us() -> f64 {
    with_port(0.0, |p| p.skipped_us() as f64)
}

#[no_mangle]
pub extern "C" fn mr_busy() -> i32 {
    with_port(0, |p| i32::from(p.busy()))
}

/// `mr_run` and `mr_install`: 3 when the board has not booted or the
/// buffer is bad.
unsafe fn source(ptr: *const u8, len: usize, f: impl FnOnce(&mut Port, &str, &str) -> i32) -> i32 {
    // SAFETY: the caller's contract.
    let Some(b) = (unsafe { bytes(ptr, len) }) else {
        return 3;
    };
    let (name, src) = name_and_source(b);
    with_port(3, |p| f(p, &name, &src))
}

/// # Safety
///
/// `ptr`/`len`: a readable buffer.
#[no_mangle]
pub unsafe extern "C" fn mr_run(ptr: *const u8, len: usize) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { source(ptr, len, |p, n, s| p.run(n, s)) }
}

/// # Safety
///
/// `ptr`/`len`: a readable buffer.
#[no_mangle]
pub unsafe extern "C" fn mr_install(ptr: *const u8, len: usize) -> i32 {
    // SAFETY: the caller's contract.
    unsafe { source(ptr, len, |p, n, s| p.install(n, s)) }
}

#[no_mangle]
pub extern "C" fn mr_outcome() -> i32 {
    with_port(-1, |p| p.outcome())
}

/// # Safety
///
/// `ptr`: a writable buffer of [`PINS_BUFFER`] bytes (`mr_buffer(0)`).
#[no_mangle]
pub unsafe extern "C" fn mr_pins(ptr: *mut u8) -> i32 {
    // SAFETY: the caller's contract.
    let Some(out) = (unsafe { bytes_mut(ptr, PINS_BUFFER) }) else {
        return 0;
    };
    with_port(0, |p| p.pins(out) as i32)
}

#[no_mangle]
pub extern "C" fn mr_pin_input(pin: u32, level: i32) -> i32 {
    with_port(1, |p| p.pin_input(pin, level != 0))
}

#[no_mangle]
pub extern "C" fn mr_set_clock(mode: i32) {
    let m = match mode {
        1 => ClockMode::Virtual,
        2 => ClockMode::FastForward,
        _ => ClockMode::Real,
    };
    with_port((), |p| p.set_clock(m));
}

/// # Safety
///
/// `ptr`/`cap`: a writable buffer (`mr_buffer(1)`).
#[no_mangle]
pub unsafe extern "C" fn mr_flash_log(ptr: *mut u8, cap: usize) -> i32 {
    // SAFETY: the caller's contract.
    let Some(out) = (unsafe { bytes_mut(ptr, cap) }) else {
        return 0;
    };
    with_port(0, |p| p.flash_log(out) as i32)
}

/// # Safety
///
/// `ptr`/`len`: a readable buffer.
#[no_mangle]
pub unsafe extern "C" fn mr_load_events(ptr: *const u8, len: usize) -> i32 {
    // SAFETY: the caller's contract.
    let Some(b) = (unsafe { bytes(ptr, len) }) else {
        return 1;
    };
    let text = String::from_utf8_lossy(b);
    with_port(1, |p| match p.load_events(&text) {
        Ok(()) => 0,
        Err(m) => {
            js::write(2, m.as_bytes());
            js::write(2, b"\n");
            1
        }
    })
}

#[no_mangle]
pub extern "C" fn mr_rust_heap_peak() -> i32 {
    port::take_rust_heap_peak() as i32
}

#[no_mangle]
pub extern "C" fn mr_rust_heap_used() -> i32 {
    port::rust_heap_used() as i32
}

/// A deliberate panic (the page's `#debug` trap button and the Worker
/// checks): the panic hook's message on fd 2, then the abort's trap, the
/// path every Rust panic takes to the page's crash notice (D5).
#[no_mangle]
pub extern "C" fn mr_panic() {
    panic!("a deliberate panic (mr_panic)");
}

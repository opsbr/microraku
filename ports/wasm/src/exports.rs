//! The wasm module's exports (the ABI in the crate docs), its one global
//! [`Port`], its static regions and its global allocator. wasm32 only: the
//! host tests build their own `Port` and share no global state.

use std::alloc::System;
use std::cell::{Cell, RefCell};
use std::mem::MaybeUninit;
use std::ptr::addr_of_mut;

use board_runtime::GuardedHeap;

use crate::flash::{MemFlash, FLASH_SIZE};
use crate::platform::ClockMode;
use crate::port::{self, Port, Settings, GC_HEAP};
use crate::{js, name_and_source, prelude, ABI, RUST_HEAP};

/// The Rust heap: std's allocator, counted, limited to [`RUST_HEAP`] and
/// guarded while the board compiles (`board_runtime::heap`).
#[global_allocator]
static ALLOCATOR: GuardedHeap<System> = GuardedHeap::new(System);

/// 16-byte aligned: the GC sees whole blocks from the first byte.
#[repr(C, align(16))]
struct Region<const N: usize>([MaybeUninit<u8>; N]);

/// The GC heap and the flash: zero-initialised statics (no file size, not
/// on the Rust heap, D7).
static mut GC_REGION: Region<GC_HEAP> = Region([MaybeUninit::zeroed(); GC_HEAP]);
static mut FLASH_REGION: Region<FLASH_SIZE> = Region([MaybeUninit::zeroed(); FLASH_SIZE]);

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

/// # Safety
///
/// `ptr` must point to `len` readable bytes (from `mr_alloc`), or `len`
/// must be 0.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if len == 0 || ptr.is_null() {
        &[]
    } else {
        // SAFETY: the caller's contract.
        unsafe { core::slice::from_raw_parts(ptr, len) }
    }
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

#[no_mangle]
pub extern "C" fn mr_config(event_queue: usize, gc_heap: usize) -> i32 {
    if PORT.with(|p| p.borrow().is_some()) {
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
/// `flash_ptr` is a buffer from `mr_alloc(flash_len)` (taken and freed
/// here), or `flash_len` is 0.
#[no_mangle]
pub unsafe extern "C" fn mr_boot(flash_ptr: *mut u8, flash_len: usize, autorun: i32) -> i32 {
    if PORT.with(|p| p.borrow().is_some()) {
        return 1;
    }
    if flash_len != 0 && flash_len != FLASH_SIZE {
        return 2;
    }
    std::panic::set_hook(Box::new(crate::panic_hook));
    // SAFETY: mr_boot runs once (checked above, and the module is
    // single-threaded), so these are the only references ever made to the
    // regions; zeroed statics are initialised bytes.
    let (gc, mem): (&'static mut [u8], &'static mut [u8]) = unsafe {
        (
            core::slice::from_raw_parts_mut(addr_of_mut!(GC_REGION).cast::<u8>(), GC_HEAP),
            core::slice::from_raw_parts_mut(addr_of_mut!(FLASH_REGION).cast::<u8>(), FLASH_SIZE),
        )
    };
    let flash = if flash_len == FLASH_SIZE {
        // SAFETY: the caller's contract.
        mem.copy_from_slice(unsafe { bytes(flash_ptr, flash_len) });
        // SAFETY: as `mr_free`: the buffer is the caller's to give up.
        unsafe { mr_free(flash_ptr, flash_len) };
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
pub unsafe extern "C" fn mr_input(ptr: *const u8, len: usize) {
    // SAFETY: the caller's contract.
    let b = unsafe { bytes(ptr, len) };
    with_port((), |p| p.input(b));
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

/// # Safety
///
/// `ptr`/`len`: a readable buffer.
#[no_mangle]
pub unsafe extern "C" fn mr_run(ptr: *const u8, len: usize) -> i32 {
    // SAFETY: the caller's contract.
    let (name, src) = name_and_source(unsafe { bytes(ptr, len) });
    with_port(1, |p| p.run(&name, &src))
}

/// # Safety
///
/// `ptr`/`len`: a readable buffer.
#[no_mangle]
pub unsafe extern "C" fn mr_install(ptr: *const u8, len: usize) -> i32 {
    // SAFETY: the caller's contract.
    let (name, src) = name_and_source(unsafe { bytes(ptr, len) });
    with_port(1, |p| p.install(&name, &src))
}

#[no_mangle]
pub extern "C" fn mr_outcome() -> i32 {
    with_port(-1, |p| p.outcome())
}

/// # Safety
///
/// `ptr`: a writable buffer of 30 × `panel::RECORD` bytes.
#[no_mangle]
pub unsafe extern "C" fn mr_pins(ptr: *mut u8) -> i32 {
    if ptr.is_null() {
        return 0;
    }
    // SAFETY: the caller's contract.
    let out =
        unsafe { core::slice::from_raw_parts_mut(ptr, crate::panel::PINS * crate::panel::RECORD) };
    with_port(0, |p| p.pins(out) as i32)
}

#[no_mangle]
pub extern "C" fn mr_pin_input(pin: u32, level: i32) -> i32 {
    with_port(1, |p| p.pin_input(pin, level != 0))
}

#[no_mangle]
pub extern "C" fn mr_set_clock(mode: i32) {
    let m = if mode == 1 {
        ClockMode::Virtual
    } else {
        ClockMode::Real
    };
    with_port((), |p| p.set_clock(m));
}

/// # Safety
///
/// `ptr`/`cap`: a writable buffer.
#[no_mangle]
pub unsafe extern "C" fn mr_flash_log(ptr: *mut u8, cap: usize) -> i32 {
    if ptr.is_null() || cap == 0 {
        return 0;
    }
    // SAFETY: the caller's contract.
    let out = unsafe { core::slice::from_raw_parts_mut(ptr, cap) };
    with_port(0, |p| p.flash_log(out) as i32)
}

/// # Safety
///
/// `ptr`/`len`: a readable buffer.
#[no_mangle]
pub unsafe extern "C" fn mr_load_events(ptr: *const u8, len: usize) -> i32 {
    // SAFETY: the caller's contract.
    let text = String::from_utf8_lossy(unsafe { bytes(ptr, len) }).into_owned();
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

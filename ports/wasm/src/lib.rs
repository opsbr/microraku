//! MicroRaku in the browser (ADR 0017): **a board in a tab**. The shared
//! board runtime (`board-runtime`: banner, standalone REPL, program store,
//! Ctrl-C, exit statuses) runs with `hal-fake` as its HAL, in a
//! `wasm32-unknown-unknown` module with a hand-written C ABI (D2) that a
//! Web Worker drives (`web/worker.js`): the VM never blocks (D3), so the
//! Worker calls [`mr_step`](exports) for a few milliseconds at a time and
//! comes back at the wake-up time or when input arrives.
//!
//! # The ABI (version [`ABI`])
//!
//! Exports (`#[no_mangle] extern "C"`; buffers come from `mr_alloc` and
//! go back with `mr_free`; text is UTF-8; a buffer that is null with a
//! length, or reaches past linear memory, is refused with an error code):
//!
//! | Export | Does |
//! | --- | --- |
//! | `mr_abi() -> i32` | [`ABI`]; `worker.js` refuses a module whose version differs |
//! | `mr_alloc(len) -> ptr`, `mr_free(ptr, len)` | buffers (null when the Rust heap refuses) |
//! | `mr_buffer(kind) -> ptr` | the page's two scratch buffers, statics that are not on the Rust heap: 0 for `mr_pins` (30 × [`panel::RECORD`] bytes), 1 for `mr_flash_log` (16 × (8 + 4,096) bytes); null for another kind |
//! | `mr_boot(flash_ptr, flash_len, autorun) -> i32` | powers up: the flash from the given image (exactly 1 MiB) or, with `flash_len` 0, an erased flash with the embedded prelude (whose sectors the first `mr_flash_log` hands out, so a mirror that starts erased becomes a whole image). **The buffer is taken and freed whatever the answer**, so it never counts against the Rust heap's limit; 0 ok, 1 already booted, 2 a bad flash buffer (not 1 MiB, null, outside memory) |
//! | `mr_input(ptr, len) -> i32` | console bytes (keys, paste, Ctrl-C = 0x03): the bytes taken (at most [`platform::INPUT_CAP`] wait at once; the rest is dropped), −1 a bad buffer or not booted |
//! | `mr_step(budget_ms) -> i32` | [`port::StepState`]: 0 more to do, 1 idle, 2 reset |
//! | `mr_wake_in_us() -> f64` | until the board wakes by itself; −1: only input wakes it |
//! | `mr_busy() -> i32` | a job or a REPL compile is in progress |
//! | `mr_skipped_us() -> f64` | page time the clock skipped in total because the Worker was starved (the 1 s catch-up cap, D4) |
//! | `mr_run(ptr, len) -> i32`, `mr_install(ptr, len) -> i32` | `run_source` / `install_source` of `NAME NUL SOURCE` (no NUL: the name is `main.raku`): 0 started, 1 failed (the console says why, out of memory included), 2 busy, 3 not booted or a bad buffer |
//! | `mr_outcome() -> i32` | `exit << 8 \| outcome` of the last finished program, −1 none |
//! | `mr_pins(ptr) -> i32` | the panel snapshot: 30 records of [`panel::RECORD`] bytes (layout in [`panel::Panel::snapshot`]); 0 for a bad buffer |
//! | `mr_pin_input(pin, level) -> i32` | a panel button: the input's level now; 0 ok, 1 no such pin |
//! | `mr_set_clock(mode)` | 0 real time, 1 virtual (a wait nothing can end is a deadlock, as on the host: the tests), 2 fast-forward (the page's: such a wait waits for input or a button) (D4) |
//! | `mr_flash_log(ptr, cap) -> i32` | flash sectors written since the last call ([`flash::MemFlash::take_log`]), bytes written |
//!
//! Test exports (`tools/microraku-wasm`): `mr_config(event_queue, gc_heap)
//! -> i32` (before `mr_boot`; the GC heap can only shrink the static
//! region), `mr_load_events(ptr, len) -> i32` (an event script for the
//! next program; 1 and the message on fd 2 when it is bad),
//! `mr_rust_heap_peak() -> i32` (the guarded heap's peak since the last
//! call, which starts a new one), `mr_rust_heap_used() -> i32` and
//! `mr_panic()` (a deliberate panic: the hook's message on fd 2, then the
//! trap; the page's `#debug` button and the Worker checks).
//!
//! Imports (`env`, both required): `js_now_us() -> f64` and
//! `js_write(fd, ptr, len)` ([`js`]): fd 1 the console, 2 the panic hook,
//! 3 the Rust heap refused an allocation (`out of Rust heap (...)`; the
//! page shows it when a trap follows in the same call, since std's
//! alloc-error abort does not go through the panic hook).
//!
//! # Memory (D7)
//!
//! The GC heap (320 KiB) and the flash (1 MiB) are zero-initialised
//! statics, as the rp2 port's regions are: they cost no file size and do
//! not count against the guarded Rust heap ([`RUST_HEAP`]), which then
//! holds what a board's does plus whole-program compiles.

use std::borrow::Cow;

pub mod flash;
pub mod js;
pub mod panel;
pub mod platform;
pub mod port;

/// The prelude blob `build.rs` embedded.
pub mod prelude {
    include!(concat!(env!("OUT_DIR"), "/prelude.rs"));
}

/// The ABI version (`mr_abi`).
pub const ABI: i32 = 3;

/// The guarded Rust heap's limit (D7): 1 MiB, larger than the Pico 2's
/// 128 KiB because the page compiles whole programs on the board.
pub const RUST_HEAP: usize = 1024 * 1024;

/// The name a program gets when `mr_run` names none.
pub const DEFAULT_NAME: &str = "main.raku";

/// Splits `NAME NUL SOURCE` (see the ABI); without a NUL the name is
/// [`DEFAULT_NAME`]. Borrows valid UTF-8 (what the page's `TextEncoder`
/// gives): a large program is on the Rust heap once, in the page's buffer,
/// not twice.
pub fn name_and_source(bytes: &[u8]) -> (Cow<'_, str>, Cow<'_, str>) {
    match bytes.iter().position(|&b| b == 0) {
        Some(i) => (
            String::from_utf8_lossy(&bytes[..i]),
            String::from_utf8_lossy(&bytes[i + 1..]),
        ),
        None => (Cow::Borrowed(DEFAULT_NAME), String::from_utf8_lossy(bytes)),
    }
}

/// An approximation of the stack pointer: the address of a local (on
/// wasm32, a local whose address is taken lives on the shadow stack).
#[inline(never)]
pub fn stack_here() -> usize {
    let marker = 0u8;
    core::hint::black_box(&marker) as *const u8 as usize
}

/// The shadow stack's bottom and size (wasm32: the linker's
/// `__stack_low`/`__stack_high`; rustc puts the 1 MiB stack first in
/// linear memory). `None` on the host: the tests' threads have no
/// reported stack, so the REPL's stack guard stays off there.
pub fn stack_bounds() -> Option<(usize, usize)> {
    #[cfg(target_arch = "wasm32")]
    {
        extern "C" {
            static __stack_low: u8;
            static __stack_high: u8;
        }
        // Linker symbols: only their addresses mean anything.
        let low = &raw const __stack_low as usize;
        let high = &raw const __stack_high as usize;
        // The REPL's compile checks keep a margin (`Config::stack_margin`)
        // above the bottom, as on a board.
        return Some((low, high.saturating_sub(low)));
    }
    #[allow(unreachable_code)]
    None
}

/// The panic hook (D2): the panic's message and place on fd 2 before the
/// abort, so the page's crash notice can show it. Formats into a fixed
/// buffer: a panic may come from an exhausted heap.
pub fn panic_hook(info: &std::panic::PanicHookInfo<'_>) {
    use std::fmt::Write as _;
    struct Buf {
        b: [u8; 1024],
        n: usize,
    }
    impl std::fmt::Write for Buf {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            let room = self.b.len() - self.n;
            let k = s.len().min(room);
            self.b[self.n..self.n + k].copy_from_slice(&s.as_bytes()[..k]);
            self.n += k;
            Ok(())
        }
    }
    let mut b = Buf { b: [0; 1024], n: 0 };
    let _ = writeln!(b, "{info}");
    js::write(2, &b.b[..b.n]);
}

#[cfg(target_arch = "wasm32")]
mod exports;

//! The two JS imports (ADR 0017 D2): `env.js_now_us() -> f64`
//! (`performance.now() * 1000`) and `env.js_write(fd, ptr, len)` (console
//! bytes to the page: fd 1 the console, fd 2 the panic hook). Both are
//! required at instantiation.
//!
//! On the host (the tests) they are stubs: a per-thread clock the test
//! sets ([`set_now_us`]; until then, real time since the thread's first
//! call) and a per-thread capture of what was written ([`take_written`]).

#[cfg(target_arch = "wasm32")]
mod imp {
    #[link(wasm_import_module = "env")]
    extern "C" {
        fn js_now_us() -> f64;
        fn js_write(fd: i32, ptr: *const u8, len: usize);
    }

    /// The page's clock in microseconds (`performance.now() * 1000`).
    pub fn now_us() -> f64 {
        // SAFETY: an import without preconditions.
        unsafe { js_now_us() }
    }

    /// Hands `bytes` to the page (`fd` 1: console, 2: crash notice).
    pub fn write(fd: i32, bytes: &[u8]) {
        if !bytes.is_empty() {
            // SAFETY: the pointer and length describe `bytes`, which the
            // import only reads before it returns.
            unsafe { js_write(fd, bytes.as_ptr(), bytes.len()) }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::time::Instant;

    thread_local! {
        static NOW: Cell<Option<f64>> = const { Cell::new(None) };
        static START: Instant = Instant::now();
        static WRITTEN: RefCell<Vec<(i32, Vec<u8>)>> = const { RefCell::new(Vec::new()) };
    }

    /// The stub clock: what [`set_now_us`] set, else real time since this
    /// thread first asked.
    pub fn now_us() -> f64 {
        NOW.with(|n| n.get())
            .unwrap_or_else(|| START.with(|s| s.elapsed().as_secs_f64() * 1e6))
    }

    /// Captures `bytes` for [`take_written`].
    pub fn write(fd: i32, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        WRITTEN.with(|w| {
            let mut w = w.borrow_mut();
            match w.last_mut() {
                Some((f, b)) if *f == fd => b.extend_from_slice(bytes),
                _ => w.push((fd, bytes.to_vec())),
            }
        });
    }

    /// Sets this thread's stub clock (`None`: real time again).
    pub fn set_now_us(t: Option<f64>) {
        NOW.with(|n| n.set(t));
    }

    /// What was written to `fd` on this thread since the last call.
    pub fn take_written(fd: i32) -> Vec<u8> {
        WRITTEN.with(|w| {
            let mut w = w.borrow_mut();
            let mut out = Vec::new();
            w.retain(|(f, b)| {
                if *f == fd {
                    out.extend_from_slice(b);
                    false
                } else {
                    true
                }
            });
            out
        })
    }
}

pub use imp::*;

/// [`now_us`] as whole microseconds (never negative).
pub fn now() -> u64 {
    let t = now_us();
    if t > 0.0 {
        t as u64
    } else {
        0
    }
}

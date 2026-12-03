//! Ctrl-C on the host: a SIGINT handler that only sets a flag.
//!
//! While a program runs on the board, the poll loop sees the flag and
//! sends `INTERRUPT`. At the tethered REPL's prompt the flag ends the REPL
//! cleanly: the tool says `BYE`, so the board goes back to its plain
//! console at once instead of after its framed-mode silence timeout.
//!
//! std has no signal API and a new dependency needs an ADR, so this calls
//! libc's `signal(2)` and `siginterrupt(3)` (std links libc on every Unix).
//! The handler stores to an atomic, which is async-signal-safe.
//! `siginterrupt(SIGINT, 1)` makes a blocking `read` of the terminal fail
//! with `EINTR` instead of restarting, so the REPL's line reader
//! ([`crate::session`]) notices Ctrl-C at the prompt. The handler is
//! installed only while a [`Guard`] lives (a program run, the REPL).

use std::sync::atomic::{AtomicBool, Ordering};

/// Set by the handler.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// The flag the handler sets (pass it to `Board::follow` and friends).
pub fn flag() -> &'static AtomicBool {
    &INTERRUPTED
}

/// Takes the flag: true if Ctrl-C was pressed since the last call.
pub fn take() -> bool {
    INTERRUPTED.swap(false, Ordering::SeqCst)
}

#[cfg(unix)]
mod sys {
    use std::os::raw::c_int;

    pub const SIGINT: c_int = 2;
    pub const SIG_DFL: usize = 0;

    extern "C" {
        pub fn signal(signum: c_int, handler: usize) -> usize;
        pub fn siginterrupt(signum: c_int, flag: c_int) -> c_int;
    }

    pub extern "C" fn on_sigint(_: c_int) {
        super::INTERRUPTED.store(true, super::Ordering::SeqCst);
    }
}

/// Restores the default SIGINT action when dropped.
pub struct Guard {
    _private: (),
}

impl Guard {
    /// Installs the handler (clearing the flag).
    pub fn install() -> Guard {
        INTERRUPTED.store(false, Ordering::SeqCst);
        #[cfg(unix)]
        // SAFETY: `signal` and `siginterrupt` are the libc functions std
        // already links; the handler is an `extern "C" fn(c_int)` that only
        // stores to an atomic (async-signal-safe).
        unsafe {
            sys::signal(
                sys::SIGINT,
                sys::on_sigint as extern "C" fn(std::os::raw::c_int) as usize,
            );
            sys::siginterrupt(sys::SIGINT, 1);
        }
        Guard { _private: () }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: restores the default action; see `install`.
        unsafe {
            sys::signal(sys::SIGINT, sys::SIG_DFL);
        }
    }
}

//! Test console over Arm semihosting.
//!
//! QEMU started with `-semihosting-config enable=on,target=native` forwards
//! `SYS_WRITE` on `:tt` to its own stdout and turns `SYS_EXIT` into its exit
//! status (0 for `ApplicationExit`, 1 otherwise). That is the whole tier-1
//! transport: TAP goes out through [`Console`], the verdict through [`exit`].

use crate::arch::semihosting::{debug, hio};
use port_common::tap::Sink;

/// Semihosting stdout. Writing is a no-op when no debugger/host is attached
/// (`open` failed), so firmware never blocks on a missing console.
pub struct Console {
    stream: Option<hio::HostStream>,
}

impl Console {
    /// Opens the host's stdout (`:tt`).
    pub fn open() -> Self {
        Self {
            stream: hio::hstdout().ok(),
        }
    }
}

impl Sink for Console {
    fn write_str(&mut self, s: &str) {
        if let Some(stream) = self.stream.as_mut() {
            // A failed write means the host went away; the runner sees the
            // truncated TAP stream, so there is nothing useful to do here.
            let _ = stream.write_all(s.as_bytes());
        }
    }
}

/// Ends the QEMU run with the given verdict. QEMU's process exit status is 0
/// for `true` and 1 for `false`.
pub fn exit(success: bool) -> ! {
    debug::exit(if success {
        debug::EXIT_SUCCESS
    } else {
        debug::EXIT_FAILURE
    });
    // Only reached when no semihosting host is attached.
    loop {
        crate::arch::wfi();
    }
}

/// For the panic handler only: formatted panic messages. Everything else
/// writes through [`Sink`], which needs no `core::fmt`.
impl core::fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        Sink::write_str(self, s);
        Ok(())
    }
}

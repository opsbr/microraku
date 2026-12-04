//! The tether firmware's debug channel: Arm semihosting.
//!
//! The host link is UART0; semihosting plays the part a debug probe plays
//! on the Pico 2 (RTT, a logic analyser): QEMU's stdout carries a boot line,
//! the pin trace and the flash trace for `tools/test-qemu-tether` to check,
//! and the command line (`-semihosting-config ...,arg=...`) carries the
//! test's settings ([`Args`]). Nothing the board runtime or the host
//! client does depends on it: with no semihosting host attached, writes go
//! nowhere and the arguments are empty.

use core::cell::Cell;

use crate::arch::semihosting::hio::{self, HostStream};
use crate::arch::semihosting::nr;
use critical_section::Mutex;
use port_common::tap::{write_u64, Sink};

/// QEMU's stdout, opened once.
static OUT: Mutex<Cell<Option<HostStream>>> = Mutex::new(Cell::new(None));
/// Set once [`OUT`] has been opened (or the open failed).
static OPENED: Mutex<Cell<bool>> = Mutex::new(Cell::new(false));

fn stream() -> Option<HostStream> {
    critical_section::with(|cs| {
        if !OPENED.borrow(cs).replace(true) {
            OUT.borrow(cs).set(hio::hstdout().ok());
        }
        OUT.borrow(cs).get()
    })
}

/// Writes raw bytes to QEMU's stdout.
pub fn write(bytes: &[u8]) {
    if let Some(mut s) = stream() {
        // A failed write means the host went away; nothing to do.
        let _ = s.write_all(bytes);
    }
}

/// One line of output, built without `core::fmt` and sent at once (so
/// lines never interleave).
pub struct Line {
    buf: [u8; 192],
    len: usize,
}

impl Line {
    /// An empty line.
    pub fn new() -> Line {
        Line {
            buf: [0; 192],
            len: 0,
        }
    }

    /// Appends text (cut at the buffer's end).
    pub fn str(mut self, s: &str) -> Line {
        Sink::write_str(&mut self, s);
        self
    }

    /// Appends a decimal number.
    pub fn dec(mut self, n: u64) -> Line {
        write_u64(&mut self, n);
        self
    }

    /// Appends `0x` and eight hex digits.
    pub fn hex(mut self, n: u32) -> Line {
        let mut digits = [0u8; 10];
        digits[0] = b'0';
        digits[1] = b'x';
        for (i, d) in digits[2..].iter_mut().enumerate() {
            let nibble = (n >> (28 - 4 * i)) & 0xF;
            *d = b"0123456789abcdef"[nibble as usize];
        }
        self.push(&digits);
        self
    }

    fn push(&mut self, b: &[u8]) {
        let n = b.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&b[..n]);
        self.len += n;
    }

    /// Ends the line and writes it.
    pub fn send(mut self) {
        if self.len == self.buf.len() {
            self.len -= 1;
        }
        self.buf[self.len] = b'\n';
        write(&self.buf[..=self.len]);
    }
}

impl Sink for Line {
    fn write_str(&mut self, s: &str) {
        self.push(s.as_bytes());
    }
}

/// Emulated flash timing (`flash-timing=`): how long erases and programs
/// take, from the Pico 2's flash data sheet (Winbond W25Q32: 4 KiB sector
/// erase 45 ms typical, 400 ms maximum; 256-byte page program 0.7 ms
/// typical, 3 ms maximum).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Timing {
    /// Instant (the default).
    Off,
    /// Typical times.
    Typical,
    /// Worst-case times.
    Max,
}

/// The test's settings, from the semihosting command line (space-separated
/// words; unknown words are reported and ignored).
#[derive(Clone, Copy)]
pub struct Args {
    /// `trace-pins`: print every output pin write as `--trace-pins` does
    /// on the host (`<us> pin.set pin=<n> level=<0|1>`, time since the
    /// program started).
    pub trace_pins: bool,
    /// `trace-flash`: print every flash erase and program.
    pub trace_flash: bool,
    /// `trace-mem`: print the stack and Rust-heap peaks whenever a job
    /// ends (`# mem: stack-peak=N/SIZE rust-heap-peak=N/SIZE`).
    pub trace_mem: bool,
    /// `safe-boot`: do not run the installed program at power-up.
    pub safe_boot: bool,
    /// `cut=N[:K]`: the power fails during flash operation `N` (counted
    /// from 0 since boot) after `K` bytes of it (default 0), as
    /// `port_common::flash::SimFlash` models it; QEMU then exits.
    pub cut: Option<(u32, u32)>,
    /// `flash-timing=off|typ|max`.
    pub timing: Timing,
}

/// Reads the semihosting command line.
pub fn args() -> Args {
    let mut a = Args {
        trace_pins: false,
        trace_flash: false,
        trace_mem: false,
        safe_boot: false,
        cut: None,
        timing: Timing::Off,
    };
    let mut buf = [0u8; 256];
    // SYS_GET_CMDLINE: a two-word block (buffer, size); the size word comes
    // back as the length of the NUL-terminated line.
    let mut block = [buf.as_mut_ptr() as usize, buf.len()];
    // SAFETY: `block` describes `buf`, which outlives the call; the host
    // writes at most `buf.len()` bytes into it and the length into
    // `block[1]`.
    let r =
        unsafe { crate::arch::semihosting::syscall1(nr::GET_CMDLINE, block.as_mut_ptr() as usize) };
    if r != 0 {
        return a;
    }
    let len = block[1].min(buf.len());
    let line = core::str::from_utf8(&buf[..len]).unwrap_or("");
    for word in line.split(' ').filter(|w| !w.is_empty()) {
        match word {
            "trace-pins" => a.trace_pins = true,
            "trace-flash" => a.trace_flash = true,
            "trace-mem" => a.trace_mem = true,
            "safe-boot" => a.safe_boot = true,
            "flash-timing=off" => a.timing = Timing::Off,
            "flash-timing=typ" => a.timing = Timing::Typical,
            "flash-timing=max" => a.timing = Timing::Max,
            w if w.starts_with("cut=") => match parse_cut(&w[4..]) {
                Some(c) => a.cut = Some(c),
                None => Line::new()
                    .str("# microraku-qemu-tether: bad argument ")
                    .str(w)
                    .send(),
            },
            // QEMU passes the program name first when `arg=` names one.
            "microraku" => {}
            w => Line::new()
                .str("# microraku-qemu-tether: unknown argument ")
                .str(w)
                .send(),
        }
    }
    a
}

/// `N` or `N:K`.
fn parse_cut(s: &str) -> Option<(u32, u32)> {
    let (n, k) = match s.split_once(':') {
        Some((n, k)) => (n, k),
        None => (s, "0"),
    };
    Some((n.parse().ok()?, k.parse().ok()?))
}

//! Host-side byte transports to a board: a serial device (USB CDC), a TCP
//! socket (QEMU's `-serial tcp`), a Unix socket, or an in-process channel
//! in tests.
//!
//! `PORT` syntax ([`open`]):
//!
//! | `PORT` | Transport |
//! | --- | --- |
//! | `/dev/ttyACM0` (any path) | serial device, put in raw mode with `stty` |
//! | `tcp:HOST:PORT` | TCP client |
//! | `unix:PATH` | Unix-socket client |
//! | `auto` | the single `/dev/serial/by-id/*` entry naming `microraku` or `Pico` |
//!
//! std has no termios, and new dependencies need an ADR, so a serial
//! device is configured by running `stty` (coreutils, found on `PATH`) on
//! the already open device, passed as its standard input:
//! `stty raw -echo clocal min 0 time 1 <PORT` (GNU and BSD `stty` alike).
//! Configuring the open descriptor keeps the settings for as long as it is
//! open (macOS resets a tty when its last descriptor closes) and raises DTR
//! once. `min 0 time 1` makes a read return after at most 0.1 s without
//! data, which is how reads get a timeout. On macOS use the callout device
//! (`/dev/cu.usbmodem*`), which does not wait for a carrier.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A byte stream to a board.
pub trait HostTransport: Send {
    /// Reads what is available, waiting up to `timeout` for the first
    /// byte; 0 when nothing arrived.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;
    /// Sends all of `buf`.
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;
    /// A short description for messages (`/dev/ttyACM0`, `tcp:...`).
    fn describe(&self) -> String;
}

impl<T: HostTransport + ?Sized> HostTransport for Box<T> {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        (**self).read(buf, timeout)
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        (**self).write_all(buf)
    }
    fn describe(&self) -> String {
        (**self).describe()
    }
}

/// Opens `spec` (see the module docs).
pub fn open(spec: &str) -> Result<Box<dyn HostTransport>, String> {
    if let Some(rest) = spec.strip_prefix("tcp:") {
        let s = TcpStream::connect(rest).map_err(|e| format!("cannot connect to {spec}: {e}"))?;
        let _ = s.set_nodelay(true);
        return Ok(Box::new(Socket {
            inner: SocketKind::Tcp(s),
            name: spec.to_string(),
        }));
    }
    if let Some(rest) = spec.strip_prefix("unix:") {
        let s = UnixStream::connect(rest).map_err(|e| format!("cannot connect to {spec}: {e}"))?;
        return Ok(Box::new(Socket {
            inner: SocketKind::Unix(s),
            name: spec.to_string(),
        }));
    }
    let path = if spec == "auto" {
        find_auto(Path::new("/dev/serial/by-id"))?
    } else {
        PathBuf::from(spec)
    };
    Ok(Box::new(Serial::open(&path)?))
}

/// The single board under `dir` (`/dev/serial/by-id`) whose name contains
/// `microraku` or `Pico` (case-insensitive).
pub fn find_auto(dir: &Path) -> Result<PathBuf, String> {
    let entries = std::fs::read_dir(dir).map_err(|_| {
        format!(
            "--board auto: no serial devices ({} does not exist); is the board plugged in?",
            dir.display()
        )
    })?;
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            n.contains("microraku") || n.contains("pico")
        })
        .collect();
    found.sort();
    match found.len() {
        0 => Err(format!(
            "--board auto: no microraku or Pico device in {}; give the port explicitly",
            dir.display()
        )),
        1 => Ok(found.remove(0)),
        _ => {
            let list: Vec<String> = found.iter().map(|p| p.display().to_string()).collect();
            Err(format!(
                "--board auto: several boards found, pick one:\n  {}",
                list.join("\n  ")
            ))
        }
    }
}

/// A serial device in raw mode.
pub struct Serial {
    file: File,
    name: String,
}

/// `O_NOCTTY`: opening the board's tty never makes it this process's
/// controlling terminal.
#[cfg(target_os = "linux")]
const O_NOCTTY: i32 = 0o400;
#[cfg(target_os = "macos")]
const O_NOCTTY: i32 = 0x20000;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const O_NOCTTY: i32 = 0;

impl Serial {
    /// Opens `path` and puts the open device in raw mode with `stty`.
    pub fn open(path: &Path) -> Result<Serial, String> {
        use std::os::unix::fs::OpenOptionsExt;
        let name = path.display().to_string();
        if !path.exists() {
            return Err(format!(
                "{name} does not exist; is the board plugged in? (see docs/board.md)"
            ));
        }
        // Open first, then configure this open file: the settings then
        // last as long as the descriptor (macOS resets a tty when its last
        // descriptor closes), DTR rises once, and a permission problem is
        // reported as one.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NOCTTY)
            .open(path)
            .map_err(|e| {
                if e.kind() == ErrorKind::PermissionDenied {
                    format!(
                        "cannot open {name}: permission denied (add the udev rule in \
                         docs/board.md, or join the dialout group)"
                    )
                } else {
                    format!("cannot open {name}: {e}")
                }
            })?;
        stty_raw(&file, &name)?;
        Ok(Serial { file, name })
    }
}

/// The `stty` settings: raw bytes, no echo, ignore modem lines, and reads
/// that return after at most 0.1 s without data (`min 0 time 1`).
pub const STTY_ARGS: [&str; 7] = ["raw", "-echo", "clocal", "min", "0", "time", "1"];

/// Runs `stty` on `file` (as its standard input, which GNU and BSD `stty`
/// both configure without `-F`/`-f`).
fn stty_raw(file: &File, name: &str) -> Result<(), String> {
    let stdin = file
        .try_clone()
        .map_err(|e| format!("cannot configure {name}: {e}"))?;
    match Command::new("stty")
        .args(STTY_ARGS)
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let why = String::from_utf8_lossy(&o.stderr).trim().to_string();
            Err(format!(
                "cannot put {name} in raw mode (is it a serial device?): {why}"
            ))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Err(format!(
            "cannot configure {name}: `stty` is not on PATH (it is part of coreutils)"
        )),
        Err(e) => Err(format!("cannot run stty for {name}: {e}")),
    }
}

impl HostTransport for Serial {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        // Each read returns after at most 0.1 s (`min 0 time 1`).
        let end = Instant::now() + timeout;
        let mut at_once = 0;
        loop {
            let started = Instant::now();
            match self.file.read(buf) {
                // Without data a read returns after those 0.1 s; one that
                // returns nothing at once is at end of file: the tty was
                // hung up because the board left USB (it reset, or was
                // unplugged), and every further read does the same.
                Ok(0) if started.elapsed() < Duration::from_millis(10) => {
                    at_once += 1;
                    if at_once >= 3 {
                        return Err(io::Error::new(
                            ErrorKind::BrokenPipe,
                            "the port hung up (the board left USB: it reset or was unplugged)",
                        ));
                    }
                }
                Ok(0) => at_once = 0,
                Ok(n) => return Ok(n),
                Err(e)
                    if e.kind() == ErrorKind::Interrupted || e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            if Instant::now() >= end {
                return Ok(0);
            }
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.file.write_all(buf)?;
        self.file.flush()
    }

    fn describe(&self) -> String {
        self.name.clone()
    }
}

enum SocketKind {
    Tcp(TcpStream),
    Unix(UnixStream),
}

/// A TCP or Unix-socket client.
pub struct Socket {
    inner: SocketKind,
    name: String,
}

impl HostTransport for Socket {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let t = Some(timeout.max(Duration::from_millis(1)));
        let r = match &mut self.inner {
            SocketKind::Tcp(s) => {
                s.set_read_timeout(t)?;
                s.read(buf)
            }
            SocketKind::Unix(s) => {
                s.set_read_timeout(t)?;
                s.read(buf)
            }
        };
        match r {
            Ok(0) => Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "the board closed the connection",
            )),
            Ok(n) => Ok(n),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                Ok(0)
            }
            Err(e) => Err(e),
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        match &mut self.inner {
            SocketKind::Tcp(s) => s.write_all(buf),
            SocketKind::Unix(s) => s.write_all(buf),
        }
    }

    fn describe(&self) -> String {
        self.name.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_picks_exactly_one_board() {
        let dir = std::env::temp_dir().join(format!("tether-auto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(find_auto(&dir).unwrap_err().contains("does not exist"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("usb-FTDI_FT232R-if00"), "").unwrap();
        assert!(find_auto(&dir)
            .unwrap_err()
            .contains("no microraku or Pico"));
        std::fs::write(dir.join("usb-microraku_microraku-pico2_E66-if00"), "").unwrap();
        assert!(find_auto(&dir)
            .unwrap()
            .ends_with("usb-microraku_microraku-pico2_E66-if00"));
        std::fs::write(
            dir.join("usb-Raspberry_Pi_Debug_Probe__CMSIS-DAP__Pico-if01"),
            "",
        )
        .unwrap();
        assert!(find_auto(&dir).unwrap_err().contains("several boards"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_serial_port_is_explained() {
        let e = open("/dev/does-not-exist-microraku").err().unwrap();
        assert!(e.contains("does not exist"), "{e}");
        let e = open("tcp:127.0.0.1:1").err().unwrap();
        assert!(e.contains("cannot connect"), "{e}");
    }

    /// The device is opened before `stty` runs, so the real problem is
    /// reported (not a BSD-flag error from GNU `stty`, as before).
    #[test]
    fn serial_errors_name_the_real_cause() {
        // Not a tty: `stty` itself refuses it.
        let e = open("/dev/null").err().unwrap();
        assert!(e.contains("cannot put /dev/null in raw mode"), "{e}");
        assert!(!e.contains("-f"), "{e}");
        // Unreadable: the udev hint (unless running as root).
        let f = std::env::temp_dir().join(format!("tether-noperm-{}", std::process::id()));
        std::fs::write(&f, "").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&f).is_err() {
            let e = open(f.to_str().unwrap()).err().unwrap();
            assert!(e.contains("permission denied (add the udev rule"), "{e}");
        }
        let _ = std::fs::remove_file(&f);
    }
}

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
//! | `auto` | the one board: a `/dev/serial/by-id/*` entry naming `microraku` or `Pico`, or, when there is none (Linux), an ESP board's USB-Serial-JTAG (`303a:1001`) that answers `HELLO` |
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
//!
//! Modem lines ([`crate::lines`], ADR 0018 D5): Linux raises DTR and RTS
//! together on open and drops both on close, which is safe for an ESP
//! board's USB-Serial-JTAG, so they are left alone there; on macOS both
//! are set to (1,1) after the open. [`hard_reset`] is the one place that
//! sets other states (`--hard-reset`).
//!
//! A serial device is locked (`flock`, exclusive, not waiting) while it is
//! open: a second `microraku` (or picocom, which locks too) is refused
//! with one sentence instead of sharing the board; espflash's exclusive
//! open (`TIOCEXCL`) shows as the same sentence.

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
        let mut probe = |p: &Path| match Serial::open_checked(p) {
            Ok(s) => {
                if crate::client::answers_hello(s, PROBE_TIMEOUT) {
                    Probe::Answered
                } else {
                    Probe::Silent
                }
            }
            Err(OpenError::Busy(_)) => Probe::Busy,
            Err(OpenError::Other(e)) => Probe::CannotOpen(e),
        };
        find_auto(&AutoDirs::system(), &mut probe)?
    } else {
        PathBuf::from(spec)
    };
    Ok(Box::new(Serial::open(&path)?))
}

/// How long `--board auto` waits for an ESP board's `HELLO` reply.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

/// What `--board auto`'s probe of one ESP tty found.
#[derive(Debug, PartialEq, Eq)]
pub enum Probe {
    /// It answered `HELLO` as microraku.
    Answered,
    /// It was opened but did not answer (other firmware, or a hung board).
    Silent,
    /// Another program holds it ([`Serial::open`]'s lock): not touched.
    Busy,
    /// It could not be opened (the reason, e.g. permission denied).
    CannotOpen(String),
}

/// Where `--board auto` looks (tests use fake directories).
pub struct AutoDirs<'a> {
    /// `/dev/serial/by-id`: Picos by name.
    pub by_id: &'a Path,
    /// `/sys/class/tty`: ESP boards by USB ID (Linux).
    pub sys_class_tty: &'a Path,
    /// `/dev`: where those ttys' nodes are.
    pub dev: &'a Path,
}

impl AutoDirs<'static> {
    /// The system's directories.
    pub fn system() -> AutoDirs<'static> {
        AutoDirs {
            by_id: Path::new("/dev/serial/by-id"),
            sys_class_tty: Path::new(crate::usb::SYS_CLASS_TTY),
            dev: Path::new("/dev"),
        }
    }
}

/// `--board auto` (ADR 0018 D5): the one board attached. Picos (and any
/// board whose USB strings name microraku) by their `/dev/serial/by-id`
/// name, which contains `microraku` or `Pico` (case-insensitive); only when
/// there is none, and on Linux only, every ESP board's USB-Serial-JTAG (USB
/// `303a:1001`, whose strings are fixed in hardware), kept when `probe` (a
/// `HELLO` with [`PROBE_TIMEOUT`]) says it runs microraku. So a user who
/// wants a Pico never touches an ESP board's tty. The probe skips a tty
/// another program holds ([`Serial::open`]'s lock), since its `HELLO`
/// would abandon that program's transfer on a microraku board. Probing an
/// ESP board that runs other firmware is not free: Linux's open raises DTR
/// and RTS together (no reset), but the `HELLO` frame's bytes reach that
/// firmware (its `0x01` bytes are Ctrl-A, which switches a MicroPython
/// REPL into raw mode). On macOS the open may pass through the reset or
/// download state, so ESP boards are not probed there and need `--board
/// PORT`. Two boards are an error that lists them; the errors name every
/// tty probed and what it did.
pub fn find_auto(dirs: &AutoDirs, probe: &mut dyn FnMut(&Path) -> Probe) -> Result<PathBuf, String> {
    let named: Option<Vec<PathBuf>> = std::fs::read_dir(dirs.by_id).ok().map(|entries| {
        entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let n = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                n.contains("microraku") || n.contains("pico")
            })
            .collect()
    });
    let mut found = named.clone().unwrap_or_default();
    found.sort();
    let esp = if cfg!(target_os = "linux") && found.is_empty() {
        crate::usb::esp_ttys(dirs.sys_class_tty, dirs.dev)
    } else {
        Vec::new()
    };
    if named.is_none() && esp.is_empty() {
        return Err(format!(
            "--board auto: no serial devices ({} does not exist); is the board plugged in?{}",
            dirs.by_id.display(),
            ESP_ELSEWHERE
        ));
    }
    let mut notes = Vec::new();
    for (tty, _mac) in &esp {
        let name = tty.display();
        match probe(tty) {
            Probe::Answered => found.push(tty.clone()),
            Probe::Silent => notes.push(format!("{name} (an ESP board) did not answer as microraku")),
            Probe::Busy => notes.push(format!(
                "{name} (an ESP board) is in use by another program, so it was not asked"
            )),
            Probe::CannotOpen(why) => notes.push(format!("{name} (an ESP board): {why}")),
        }
    }
    match found.len() {
        0 => {
            let esp_note = if notes.is_empty() {
                String::new()
            } else {
                format!("; {}", notes.join("; "))
            };
            Err(format!(
                "--board auto: no microraku or Pico device in {}{esp_note}; give the port explicitly{}",
                dirs.by_id.display(),
                ESP_ELSEWHERE
            ))
        }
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

/// What `--board auto`'s errors add where ESP boards are not probed.
#[cfg(target_os = "linux")]
const ESP_ELSEWHERE: &str = "";
#[cfg(not(target_os = "linux"))]
const ESP_ELSEWHERE: &str = " (an ESP board is found only on Linux: give --board PORT for one)";

/// `microraku --board PORT --hard-reset` (ADR 0018 D5): resets an ESP
/// board through its USB-Serial-JTAG's modem lines, RTS=1/DTR=0 and then
/// (1,1), one `TIOCMSET` each ([`crate::lines::hard_reset`]). A hung
/// board cannot answer `HELLO`, so on Linux the port's USB ID decides:
/// anything but `303a:1001` is refused, as is a port that is not a tty
/// (`auto`, `tcp:`, `unix:`); on macOS the port given is trusted. With
/// `MICRORAKU_HARD_RESET_SERIAL` set (a MAC; `tools/run-hw` sets it), on
/// Linux the board's USB serial number must be that MAC too, so a board
/// that took the tty's name after the expected one left USB is never
/// reset. A tty another program holds ([`Serial::open`]'s lock) is
/// refused. Returns what to print.
pub fn hard_reset(spec: &str) -> Result<String, String> {
    let want = std::env::var("MICRORAKU_HARD_RESET_SERIAL").ok();
    hard_reset_in(
        spec,
        Path::new(crate::usb::SYS_CLASS_TTY),
        want.as_deref().filter(|s| !s.is_empty()),
        crate::lines::HARD_RESET_HOLD,
    )
}

/// [`hard_reset`] with the sysfs directory, the expected USB serial (MAC)
/// and the reset's hold time.
pub fn hard_reset_in(
    spec: &str,
    sys_class_tty: &Path,
    serial: Option<&str>,
    hold: Duration,
) -> Result<String, String> {
    if spec == "auto" {
        return Err(String::from(
            "--hard-reset needs the board's port, not auto: a hung board cannot answer HELLO (on Linux, /dev/serial/by-id/usb-Espressif_USB_JTAG_serial_debug_unit_<MAC>-if00)",
        ));
    }
    if spec.starts_with("tcp:") || spec.starts_with("unix:") {
        return Err(format!(
            "{spec} has no modem lines: --hard-reset resets an ESP board through the RTS and DTR lines of its USB serial port"
        ));
    }
    let path = Path::new(spec);
    if !path.exists() {
        return Err(format!(
            "{spec} does not exist; is the board plugged in? (see docs/board.md)"
        ));
    }
    if cfg!(target_os = "linux") {
        match crate::usb::usb_id_of_tty(sys_class_tty, path) {
            None => {
                return Err(format!(
                    "{spec} is not a USB serial device: --hard-reset resets an ESP board through its USB-Serial-JTAG console (USB 303a:1001)"
                ))
            }
            Some(id) if !id.is_esp_usj() => {
                return Err(format!(
                    "{spec} is USB {:04x}:{:04x}, not an ESP board's USB-Serial-JTAG console (303a:1001): --hard-reset resets only those (for a Pico: --reset)",
                    id.vid, id.pid
                ))
            }
            Some(id) => {
                if let Some(want) = serial {
                    if !id.serial.eq_ignore_ascii_case(want) {
                        return Err(format!(
                            "{spec} is the ESP board {}, not {want} (MICRORAKU_HARD_RESET_SERIAL): not reset",
                            id.serial
                        ));
                    }
                }
            }
        }
    }
    let file = open_rw(path, spec)?;
    lock(&file, spec)?;
    crate::lines::hard_reset(&mut crate::lines::Tty(&file), hold).map_err(|e| {
        format!("cannot reset {spec} through its modem lines (is it a serial device?): {e}")
    })?;
    Ok(format!(
        "reset {spec} through its RTS and DTR lines; the board restarts"
    ))
}

/// Opens `path` for reading and writing without making it the controlling
/// terminal; `name` for messages.
fn open_rw(path: &Path, name: &str) -> Result<File, OpenError> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(O_NOCTTY)
        .open(path)
        .map_err(|e| {
            if e.kind() == ErrorKind::PermissionDenied {
                OpenError::Other(format!(
                    "cannot open {name}: permission denied (add the udev rule in \
                     docs/board.md, or join the dialout group)"
                ))
            } else if e.raw_os_error() == Some(EBUSY) {
                // Another program opened it with TIOCEXCL (espflash does).
                OpenError::Busy(busy(name))
            } else {
                OpenError::Other(format!("cannot open {name}: {e}"))
            }
        })
}

/// `EBUSY` (Linux and macOS).
const EBUSY: i32 = 16;

/// The sentence for a tty another program holds.
fn busy(name: &str) -> String {
    format!(
        "{name} is in use by another program (another microraku, espflash or a terminal): close it first"
    )
}

unsafe extern "C" {
    /// `flock(2)` (libc, which std links; hand-declared as `crate::lines`
    /// declares `ioctl`: no `libc` crate).
    fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
}

/// `LOCK_EX | LOCK_NB` (Linux and macOS).
const LOCK_EX_NB: std::ffi::c_int = 2 | 4;

/// Takes an exclusive advisory lock on the open tty, or fails with
/// [`OpenError::Busy`] when another process holds one: two microraku
/// processes never talk to one board at once (a `HELLO` or `BYE` from a
/// second one would abandon the first one's transfer), nor does one share
/// a tty with a terminal program that locks it (picocom). The lock goes
/// with the descriptor.
fn lock(file: &File, name: &str) -> Result<(), OpenError> {
    use std::os::fd::AsRawFd;
    // SAFETY: flock on a descriptor this function borrows; no memory is
    // passed.
    if unsafe { flock(file.as_raw_fd(), LOCK_EX_NB) } == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if e.kind() == ErrorKind::WouldBlock {
        Err(OpenError::Busy(busy(name)))
    } else {
        Err(OpenError::Other(format!("cannot lock {name}: {e}")))
    }
}

/// Why opening a serial device failed.
pub enum OpenError {
    /// Another program holds the tty (the sentence).
    Busy(String),
    /// Anything else (the sentence).
    Other(String),
}

impl From<OpenError> for String {
    fn from(e: OpenError) -> String {
        match e {
            OpenError::Busy(s) | OpenError::Other(s) => s,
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
    /// Opens `path`, locks it (refusing a tty another program holds) and
    /// puts the open device in raw mode with `stty`.
    pub fn open(path: &Path) -> Result<Serial, String> {
        Ok(Serial::open_checked(path)?)
    }

    /// [`Serial::open`], telling a busy tty from other failures.
    pub fn open_checked(path: &Path) -> Result<Serial, OpenError> {
        let name = path.display().to_string();
        if !path.exists() {
            return Err(OpenError::Other(format!(
                "{name} does not exist; is the board plugged in? (see docs/board.md)"
            )));
        }
        // Open first, then lock and configure this open file: the settings
        // then last as long as the descriptor (macOS resets a tty when its
        // last descriptor closes), DTR rises once, a permission problem is
        // reported as one, and a busy tty is left as it was (stty runs only
        // after the lock).
        let file = open_rw(path, &name)?;
        lock(&file, &name)?;
        stty_raw(&file, &name).map_err(OpenError::Other)?;
        // macOS: both modem lines up, together (ADR 0018 D5); Linux's
        // open has already raised both in one request.
        #[cfg(target_os = "macos")]
        let _ = crate::lines::set_lines(&mut crate::lines::Tty(&file), crate::lines::Lines::OPEN);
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

    use crate::usb::fake::FakeSys;

    /// `find_auto` on a fake system: `by-id` and the fake sysfs.
    fn auto(s: &FakeSys, probe: &mut dyn FnMut(&Path) -> Probe) -> Result<PathBuf, String> {
        let by_id = s.root.join("by-id");
        let class = s.class_tty();
        let dev = s.dev();
        find_auto(
            &AutoDirs {
                by_id: &by_id,
                sys_class_tty: &class,
                dev: &dev,
            },
            probe,
        )
    }

    #[test]
    fn auto_picks_exactly_one_board() {
        let s = FakeSys::new("auto");
        let dir = s.root.join("by-id");
        let mut never = |_: &Path| -> Probe { panic!("no ESP board to probe") };
        assert!(auto(&s, &mut never).unwrap_err().contains("does not exist"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("usb-FTDI_FT232R-if00"), "").unwrap();
        assert!(auto(&s, &mut never)
            .unwrap_err()
            .contains("no microraku or Pico"));
        std::fs::write(dir.join("usb-microraku_microraku-pico2_E66-if00"), "").unwrap();
        assert!(auto(&s, &mut never)
            .unwrap()
            .ends_with("usb-microraku_microraku-pico2_E66-if00"));
        std::fs::write(
            dir.join("usb-Raspberry_Pi_Debug_Probe__CMSIS-DAP__Pico-if01"),
            "",
        )
        .unwrap();
        assert!(auto(&s, &mut never).unwrap_err().contains("several boards"));
    }

    /// ADR 0018 D5: on Linux, when no Pico is found by name, every
    /// `303a:1001` tty is asked `HELLO`, and only one that answers counts;
    /// other USB ttys are never probed, a busy one is skipped, and the
    /// errors name each tty probed.
    #[cfg(target_os = "linux")]
    #[test]
    fn auto_probes_esp_boards_on_linux() {
        let s = FakeSys::new("auto-esp");
        let c6 = s.usb_tty("ttyACM0", 0x303a, 0x1001, "F4:12:FA:00:00:01");
        let other = s.usb_tty("ttyACM1", 0x303a, 0x1001, "F4:12:FA:00:00:02");
        s.usb_tty("ttyUSB0", 0x0403, 0x6001, "FTDI");
        // No by-id directory at all: the ESP boards alone decide.
        let mut probed = Vec::new();
        let mut only_c6 = |p: &Path| {
            probed.push(p.to_path_buf());
            if p == c6 {
                Probe::Answered
            } else {
                Probe::Silent
            }
        };
        assert_eq!(auto(&s, &mut only_c6).unwrap(), c6);
        assert_eq!(probed, [c6.clone(), other.clone()]);
        // None answers (both run other firmware): an error naming both.
        let e = auto(&s, &mut |_| Probe::Silent).unwrap_err();
        assert!(
            e.contains(&format!("{} (an ESP board) did not answer as microraku", c6.display()))
                && e.contains(&format!("{} (an ESP board) did not answer", other.display())),
            "{e}"
        );
        // A busy tty is not asked, and says so; an unopenable one says why.
        let e = auto(&s, &mut |p: &Path| {
            if p == c6 {
                Probe::Busy
            } else {
                Probe::CannotOpen(format!("cannot open {}: permission denied", p.display()))
            }
        })
        .unwrap_err();
        assert!(
            e.contains("is in use by another program, so it was not asked")
                && e.contains("permission denied"),
            "{e}"
        );
        // Two answer: listed, as two Picos are.
        let e = auto(&s, &mut |_| Probe::Answered).unwrap_err();
        assert!(
            e.contains("several boards") && e.contains("ttyACM0") && e.contains("ttyACM1"),
            "{e}"
        );
        // A Pico by name: the ESP ttys are not touched at all.
        let dir = s.root.join("by-id");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("usb-microraku_microraku-pico2_E66-if00"), "").unwrap();
        let mut never = |_: &Path| -> Probe { panic!("an ESP tty was probed with a Pico found") };
        assert!(auto(&s, &mut never)
            .unwrap()
            .ends_with("usb-microraku_microraku-pico2_E66-if00"));
    }

    /// Two opens of one tty: the second is refused while the first holds
    /// it (the advisory lock), and works once the first is closed.
    #[test]
    fn a_held_tty_is_busy() {
        let f = std::env::temp_dir().join(format!("tether-lock-{}", std::process::id()));
        std::fs::write(&f, "").unwrap();
        let first = open_rw(&f, "first").ok().unwrap();
        lock(&first, "first").ok().unwrap();
        let second = open_rw(&f, "second").ok().unwrap();
        match lock(&second, "second") {
            Err(OpenError::Busy(s)) => assert!(s.contains("is in use by another program"), "{s}"),
            _ => panic!("the second lock was granted"),
        }
        drop(first);
        assert!(lock(&second, "second").is_ok());
        let _ = std::fs::remove_file(&f);
    }

    /// `--hard-reset`'s refusals (ADR 0018 D5), and the real `ioctl` on a
    /// fake ESP tty (a plain file: not a tty).
    #[test]
    fn hard_reset_refuses_what_is_not_an_esp_usj() {
        let s = FakeSys::new("hard");
        let class = s.class_tty();
        let z = Duration::ZERO;
        let e = hard_reset_in("auto", &class, None, z).unwrap_err();
        assert!(e.contains("needs the board's port, not auto"), "{e}");
        let e = hard_reset_in("tcp:127.0.0.1:1", &class, None, z).unwrap_err();
        assert!(e.contains("has no modem lines"), "{e}");
        let e = hard_reset_in("unix:/tmp/x", &class, None, z).unwrap_err();
        assert!(e.contains("has no modem lines"), "{e}");
        let e = hard_reset_in("/dev/does-not-exist-microraku", &class, None, z).unwrap_err();
        assert!(e.contains("does not exist"), "{e}");
        let pico = s.usb_tty("ttyACM0", 0x1209, 0x0001, "E66");
        let esp = s.usb_tty("ttyACM1", 0x303a, 0x1001, "F4:12:FA:00:00:01");
        let uart = s.plain_tty("ttyS0");
        if cfg!(target_os = "linux") {
            let e = hard_reset_in(pico.to_str().unwrap(), &class, None, z).unwrap_err();
            assert!(
                e.contains("is USB 1209:0001, not an ESP board's USB-Serial-JTAG"),
                "{e}"
            );
            let e = hard_reset_in(uart.to_str().unwrap(), &class, None, z).unwrap_err();
            assert!(e.contains("is not a USB serial device"), "{e}");
            // Another ESP board took the expected one's tty name.
            let e = hard_reset_in(esp.to_str().unwrap(), &class, Some("F4:12:FA:00:00:99"), z)
                .unwrap_err();
            assert!(
                e.contains("is the ESP board F4:12:FA:00:00:01, not F4:12:FA:00:00:99"),
                "{e}"
            );
        }
        // Passes the ID check (the MAC in any case), then the real
        // TIOCMGET fails: not a tty.
        let e = hard_reset_in(esp.to_str().unwrap(), &class, Some("f4:12:fa:00:00:01"), z)
            .unwrap_err();
        assert!(
            e.contains("cannot reset") && e.contains("is it a serial device?"),
            "{e}"
        );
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

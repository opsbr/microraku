//! The modem lines of a serial device, DTR and RTS (ADR 0018 D5).
//!
//! On an ESP board's USB-Serial-JTAG (USJ) console the two lines are wired
//! to the chip: RTS=1/DTR=0 holds it in reset, RTS=0/DTR=1 sets its
//! download flag, RTS=0/DTR=0 clears that flag, and (1,1) does nothing
//! (C3 TRM Table 30.3-2; the C6's and S3's are the same). Hence the rules
//! here:
//!
//! * the lines are only ever set together, both in one `TIOCMSET` (after a
//!   `TIOCMGET` that keeps the other bits): setting one alone
//!   (`TIOCMBIS`/`TIOCMBIC`) from the open state (1,1) passes through the
//!   reset or the download state;
//! * Linux's own handling is kept: `cdc-acm` raises both lines in one
//!   request on open and drops both on close (HUPCL), which are (1,1) and
//!   (0,0): neither resets the chip, and (0,0) only clears a download
//!   flag, which matters only before a reset (read from Linux v6.12
//!   `cdc-acm.c`, not run on a board);
//! * on macOS the open state is set explicitly after the open; whether the
//!   OS passes through another state first is UNVERIFIED;
//! * [`hard_reset`] (`microraku --board PORT --hard-reset`): RTS=1/DTR=0,
//!   then (1,1), one `TIOCMSET` each.
//!
//! std has no termios or `ioctl`, and `libc` would be a new dependency for
//! five constants (ADR 0018 D4), so `ioctl` is declared here by hand (std
//! links libc anyway), with the request numbers of Linux and macOS.

use std::fs::File;
use std::io;
use std::time::Duration;

/// `TIOCM_DTR` (Linux and macOS).
pub const TIOCM_DTR: u32 = 0x002;
/// `TIOCM_RTS` (Linux and macOS).
pub const TIOCM_RTS: u32 = 0x004;

/// How long [`hard_reset`] holds the reset state (espflash's USJ reset
/// waits 100 ms too).
pub const HARD_RESET_HOLD: Duration = Duration::from_millis(100);

/// The state of the two lines (`true` = asserted, "1").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lines {
    /// Data Terminal Ready.
    pub dtr: bool,
    /// Request To Send.
    pub rts: bool,
}

impl Lines {
    /// (1,1): what an open port has; no effect on a USJ.
    pub const OPEN: Lines = Lines {
        dtr: true,
        rts: true,
    };
    /// (0,0): what a closed port has; a USJ clears its download flag (no
    /// reset).
    pub const CLOSED: Lines = Lines {
        dtr: false,
        rts: false,
    };
    /// RTS=1/DTR=0: a USJ holds the chip in reset.
    pub const RESET: Lines = Lines {
        dtr: false,
        rts: true,
    };
    /// RTS=0/DTR=1: a USJ sets the chip's download flag.
    pub const DOWNLOAD: Lines = Lines {
        dtr: true,
        rts: false,
    };

    /// `bits` (a `TIOCMGET` word) with DTR and RTS replaced by these.
    pub fn apply(self, bits: u32) -> u32 {
        let mut b = bits & !(TIOCM_DTR | TIOCM_RTS);
        if self.dtr {
            b |= TIOCM_DTR;
        }
        if self.rts {
            b |= TIOCM_RTS;
        }
        b
    }

    /// The lines in a `TIOCMGET` word.
    pub fn of(bits: u32) -> Lines {
        Lines {
            dtr: bits & TIOCM_DTR != 0,
            rts: bits & TIOCM_RTS != 0,
        }
    }
}

/// The two modem-line requests the rules above use: there is no way to
/// set one line alone through this trait.
pub trait ModemLines {
    /// `TIOCMGET`: the modem bits.
    fn get(&mut self) -> io::Result<u32>;
    /// `TIOCMSET`: all modem bits at once.
    fn set(&mut self, bits: u32) -> io::Result<()>;
}

/// Sets both lines in one `TIOCMSET`, keeping the other modem bits.
pub fn set_lines(m: &mut dyn ModemLines, lines: Lines) -> io::Result<()> {
    let bits = m.get()?;
    m.set(lines.apply(bits))
}

/// Resets an ESP chip through its USJ: RTS=1/DTR=0 for `hold`, then (1,1),
/// one `TIOCMSET` each, so it never passes through the download state.
/// A `TIOCMSET` failing because the device left USB (the chip's reset took
/// its USJ with it, perhaps before the first request's control transfer
/// was acknowledged: UNVERIFIED which) still counts as done; a `TIOCMGET`
/// failing does not (the port was gone before anything was sent).
pub fn hard_reset(m: &mut dyn ModemLines, hold: Duration) -> io::Result<()> {
    let bits = m.get()?;
    match m.set(Lines::RESET.apply(bits)) {
        Ok(()) => {}
        Err(e) if port_gone(&e) => return Ok(()),
        Err(e) => return Err(e),
    }
    std::thread::sleep(hold);
    match set_lines(m, Lines::OPEN) {
        Ok(()) => Ok(()),
        Err(e) if port_gone(&e) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Whether a request failed because the device left USB: `EIO` and
/// `ENXIO` (6, macOS's for a vanished device) on both systems, and
/// Linux's `ENODEV` (19; macOS's 19 is also `ENODEV`).
pub fn port_gone(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5) | Some(6) | Some(19))
}

/// A real tty's modem lines (`ioctl` on its descriptor).
pub struct Tty<'a>(pub &'a File);

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod sys {
    use std::os::raw::{c_int, c_ulong};

    #[cfg(target_os = "linux")]
    pub const TIOCMGET: c_ulong = 0x5415;
    #[cfg(target_os = "linux")]
    pub const TIOCMSET: c_ulong = 0x5418;
    #[cfg(target_os = "macos")]
    pub const TIOCMGET: c_ulong = 0x4004_746A;
    #[cfg(target_os = "macos")]
    pub const TIOCMSET: c_ulong = 0x8004_746D;

    extern "C" {
        pub fn ioctl(fd: c_int, req: c_ulong, ...) -> c_int;
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl ModemLines for Tty<'_> {
    fn get(&mut self) -> io::Result<u32> {
        use std::os::unix::io::AsRawFd;
        let mut bits: std::os::raw::c_int = 0;
        // SAFETY: `ioctl` is libc's (std links it); TIOCMGET writes one
        // `int` through the pointer, which points at a live local.
        let r = unsafe { sys::ioctl(self.0.as_raw_fd(), sys::TIOCMGET, &mut bits as *mut _) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(bits as u32)
    }

    fn set(&mut self, bits: u32) -> io::Result<()> {
        use std::os::unix::io::AsRawFd;
        let b = bits as std::os::raw::c_int;
        // SAFETY: as in `get`; TIOCMSET reads one `int` through the pointer.
        let r = unsafe { sys::ioctl(self.0.as_raw_fd(), sys::TIOCMSET, &b as *const _) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl ModemLines for Tty<'_> {
    fn get(&mut self) -> io::Result<u32> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "modem lines are handled on Linux and macOS only",
        ))
    }
    fn set(&mut self, _: u32) -> io::Result<()> {
        self.get().map(|_| ())
    }
}

/// A fake tty for tests: records every request and models a USJ's reset
/// logic (ADR 0018 D5), so a test can see what the chip would do.
#[derive(Debug)]
pub struct FakeUsj {
    /// The modem bits (DTR and RTS among them).
    pub bits: u32,
    /// Every request, in order: `Get`, or `Set` with the new lines.
    pub requests: Vec<FakeRequest>,
    /// What the chip did, in order.
    pub events: Vec<UsjEvent>,
    download_flag: bool,
}

/// A request a [`FakeUsj`] received.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FakeRequest {
    /// `TIOCMGET`.
    Get,
    /// `TIOCMSET` with these lines.
    Set(Lines),
}

/// What a chip behind a [`FakeUsj`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsjEvent {
    /// The lines reached RTS=1/DTR=0: the chip is held in reset.
    ResetHeld,
    /// The lines reached RTS=0/DTR=1: the download flag is set.
    DownloadFlag,
    /// The lines reached (0,0) with the flag set: the flag is cleared.
    DownloadFlagCleared,
    /// The chip left reset and boots the app.
    BootApp,
    /// The chip left reset with the download flag set: ROM download mode.
    BootDownload,
}

impl FakeUsj {
    /// A port opened as Linux opens it: (1,1), plus other bits (`extra`,
    /// e.g. CTS or DSR) that must survive every request.
    pub fn open(extra: u32) -> FakeUsj {
        FakeUsj {
            bits: Lines::OPEN.apply(extra),
            requests: Vec::new(),
            events: Vec::new(),
            download_flag: false,
        }
    }

    /// The lines now.
    pub fn lines(&self) -> Lines {
        Lines::of(self.bits)
    }
}

impl ModemLines for FakeUsj {
    fn get(&mut self) -> io::Result<u32> {
        self.requests.push(FakeRequest::Get);
        Ok(self.bits)
    }

    fn set(&mut self, bits: u32) -> io::Result<()> {
        let before = Lines::of(self.bits);
        let after = Lines::of(bits);
        self.bits = bits;
        self.requests.push(FakeRequest::Set(after));
        if after == before {
            return Ok(());
        }
        if after == Lines::RESET {
            self.events.push(UsjEvent::ResetHeld);
        } else if after == Lines::DOWNLOAD {
            self.download_flag = true;
            self.events.push(UsjEvent::DownloadFlag);
        } else if after == Lines::CLOSED && self.download_flag {
            self.download_flag = false;
            self.events.push(UsjEvent::DownloadFlagCleared);
        }
        if before == Lines::RESET {
            let boot = if self.download_flag || after == Lines::DOWNLOAD {
                UsjEvent::BootDownload
            } else {
                UsjEvent::BootApp
            };
            self.download_flag = false;
            self.events.push(boot);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTS_DSR: u32 = 0x020 | 0x100;

    #[test]
    fn hard_reset_resets_and_boots_the_app() {
        let mut t = FakeUsj::open(CTS_DSR);
        hard_reset(&mut t, Duration::ZERO).unwrap();
        assert_eq!(t.events, [UsjEvent::ResetHeld, UsjEvent::BootApp]);
        assert_eq!(
            t.requests,
            [
                FakeRequest::Get,
                FakeRequest::Set(Lines::RESET),
                FakeRequest::Get,
                FakeRequest::Set(Lines::OPEN)
            ]
        );
        // The other modem bits are kept; the port ends in the open state.
        assert_eq!(t.bits, Lines::OPEN.apply(CTS_DSR));
        assert_eq!(t.lines(), Lines::OPEN);
    }

    /// Every set changes both lines at once: from any state, reaching any
    /// other passes through no third state.
    #[test]
    fn set_lines_never_passes_through_a_third_state() {
        let all = [Lines::OPEN, Lines::CLOSED, Lines::RESET, Lines::DOWNLOAD];
        for from in all {
            for to in all {
                let mut t = FakeUsj::open(0);
                t.bits = from.apply(0);
                set_lines(&mut t, to).unwrap();
                let sets: Vec<_> = t
                    .requests
                    .iter()
                    .filter_map(|r| match r {
                        FakeRequest::Set(l) => Some(*l),
                        FakeRequest::Get => None,
                    })
                    .collect();
                assert_eq!(sets, [to], "{from:?} -> {to:?}");
            }
        }
    }

    /// What the rules prevent: setting one line at a time from the open
    /// state, as `TIOCMBIC` of RTS and then of DTR would, passes through
    /// the download state on the way to (0,0) (which clears the flag
    /// again: harmless alone, but a reset in between would boot the ROM's
    /// downloader); dropping DTR first holds the chip in reset. The fake
    /// shows both.
    #[test]
    fn one_line_at_a_time_passes_through_other_states() {
        let mut t = FakeUsj::open(0);
        t.set(Lines::DOWNLOAD.apply(0)).unwrap(); // RTS dropped alone
        t.set(Lines::CLOSED.apply(0)).unwrap(); // then DTR
        assert_eq!(
            t.events,
            [UsjEvent::DownloadFlag, UsjEvent::DownloadFlagCleared]
        );
        // Download state, then a reset before (0,0): the ROM's downloader.
        let mut t = FakeUsj::open(0);
        t.set(Lines::DOWNLOAD.apply(0)).unwrap();
        t.set(Lines::RESET.apply(0)).unwrap();
        t.set(Lines::OPEN.apply(0)).unwrap();
        assert_eq!(
            t.events,
            [
                UsjEvent::DownloadFlag,
                UsjEvent::ResetHeld,
                UsjEvent::BootDownload
            ]
        );
        // And dropping DTR first holds the chip in reset.
        let mut t = FakeUsj::open(0);
        t.set(Lines::RESET.apply(0)).unwrap();
        assert_eq!(t.events, [UsjEvent::ResetHeld]);
    }

    #[test]
    fn a_vanished_port_counts_as_reset() {
        for errno in [5, 6, 19] {
            assert!(port_gone(&io::Error::from_raw_os_error(errno)), "{errno}");
        }
        assert!(!port_gone(&io::Error::from_raw_os_error(13)));
    }

    #[test]
    fn bits_round_trip() {
        assert_eq!(Lines::of(Lines::RESET.apply(0xFFFF_FFFF)), Lines::RESET);
        assert_eq!(Lines::OPEN.apply(0), TIOCM_DTR | TIOCM_RTS);
        assert_eq!(Lines::CLOSED.apply(0x100), 0x100);
    }

    /// The real `ioctl` on something that is not a tty fails cleanly.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn tty_ioctl_on_a_file_is_an_error() {
        let f = std::env::temp_dir().join(format!("tether-lines-{}", std::process::id()));
        std::fs::write(&f, "").unwrap();
        let file = File::open(&f).unwrap();
        assert!(Tty(&file).get().is_err());
        assert!(set_lines(&mut Tty(&file), Lines::OPEN).is_err());
        let _ = std::fs::remove_file(&f);
    }
}

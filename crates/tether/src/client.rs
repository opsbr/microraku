//! [`Board`]: the commands of the tether protocol over a [`Link`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use port_common::crc32::crc32;
use port_common::proto::{
    self, cmd, job, outcome, prelude_state, status, stream, target, Hello, HelloError, InfoValue,
    PollReply, Reader, Writer, CHUNK, HELLO_MAGIC, PROTOCOL_VERSION,
};

use crate::front::{FrontEnd, IMAGE_VERSION};
use crate::link::{Link, LinkConfig, LinkError};
use crate::transport::HostTransport;

/// How often `connect` sends HELLO when the reply is not a HELLO's.
const HELLO_TRIES: u32 = 3;

/// Where a job's output goes.
pub trait Output {
    /// Standard-output bytes.
    fn stdout(&mut self, bytes: &[u8]);
    /// Standard-error bytes.
    fn stderr(&mut self, bytes: &[u8]);
}

/// The process's own standard output and error.
pub struct StdOutput;

impl Output for StdOutput {
    fn stdout(&mut self, bytes: &[u8]) {
        use std::io::Write;
        let mut o = std::io::stdout();
        let _ = o.write_all(bytes);
        let _ = o.flush();
    }
    fn stderr(&mut self, bytes: &[u8]) {
        use std::io::Write;
        let mut e = std::io::stderr();
        let _ = e.write_all(bytes);
        let _ = e.flush();
    }
}

/// Output kept in memory (tests).
#[derive(Default, Debug, Clone)]
pub struct Captured {
    /// Standard output.
    pub out: Vec<u8>,
    /// Standard error.
    pub err: Vec<u8>,
}

impl Captured {
    /// Standard output as text.
    pub fn out_text(&self) -> String {
        String::from_utf8_lossy(&self.out).into_owned()
    }
    /// Standard error as text.
    pub fn err_text(&self) -> String {
        String::from_utf8_lossy(&self.err).into_owned()
    }
}

impl Output for Captured {
    fn stdout(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }
    fn stderr(&mut self, bytes: &[u8]) {
        self.err.extend_from_slice(bytes);
    }
}

/// How a job ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobEnd {
    /// `proto::outcome` code.
    pub outcome: u8,
    /// Exit status.
    pub exit: u8,
}

/// A failure talking to the board.
#[derive(Debug)]
pub enum Error {
    /// The link failed.
    Link(LinkError),
    /// The board refused the request (its message).
    Board(String),
    /// The board and this host cannot work together (an actionable
    /// message).
    Mismatch(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Link(e) => write!(f, "{e}"),
            Error::Board(m) => write!(f, "{m}"),
            Error::Mismatch(m) => write!(f, "{m}"),
        }
    }
}

impl From<LinkError> for Error {
    fn from(e: LinkError) -> Self {
        Error::Link(e)
    }
}

/// Information about an installed program, from `INFO`.
pub type Info = Vec<(String, InfoValue)>;

/// A connected board.
pub struct Board<T: HostTransport> {
    link: Link<T>,
    hello: Hello,
    /// Warnings from the handshake (print them).
    pub warnings: Vec<String>,
    /// How often an idle job is polled at most.
    pub poll_max: Duration,
}

impl<T: HostTransport> Board<T> {
    /// Handshake: switches the board to framed mode and checks that it
    /// runs images from `front` (protocol, bytecode format, builtins,
    /// prelude). Every mismatch is an error with a message saying what to
    /// do, except a prelude that differs from the host's (a warning:
    /// programs that use only what both have still work).
    pub fn connect(t: T, front: &FrontEnd, config: LinkConfig) -> Result<Board<T>, Error> {
        let mut link = Link::new(t, config);
        let mut w = Writer::new();
        w.bytes(&HELLO_MAGIC).u16(PROTOCOL_VERSION);
        let p = w.finish();
        // A late reply from an earlier session (a duplicate, or one that
        // crossed a retransmission) can carry the sequence number this link
        // starts from (1 in 256): a reply that is not a HELLO's is dropped
        // with whatever follows it, and the HELLO goes again with the next
        // number. A real non-board fails every try.
        let mut tries = 0;
        let hello = loop {
            tries += 1;
            let r = link.request(cmd::HELLO, &p).map_err(|e| match e {
                LinkError::NoReply { .. } => Error::Mismatch(format!(
                    "no answer from {}: is it a microraku board? (flash the firmware: docs/board.md; a board busy in a long computation answers between slices)",
                    link_name(&mut link)
                )),
                e => Error::Link(e),
            })?;
            match Hello::decode(&r.payload) {
                Ok(h) if r.status == status::OK => break h,
                Err(HelloError::Version(v)) if r.status == status::OK => {
                    // Leave it in plain mode for a terminal.
                    let _ = link.request(cmd::BYE, &[]);
                    return Err(Error::Mismatch(protocol_mismatch(v)));
                }
                _ if tries < HELLO_TRIES => link.drain(config.timeout)?,
                _ if r.status != status::OK => {
                    return Err(Error::Mismatch(String::from(
                        "the board refused the handshake",
                    )))
                }
                _ => {
                    return Err(Error::Mismatch(String::from(
                        "the device answered, but not as a microraku board",
                    )))
                }
            }
        };
        let mut board = Board {
            link,
            hello,
            warnings: Vec::new(),
            poll_max: Duration::from_millis(20),
        };
        board.check(front)?;
        Ok(board)
    }

    fn check(&mut self, front: &FrontEnd) -> Result<(), Error> {
        let h = self.hello.clone();
        let host = claimed_image_version();
        let fail = |this: &mut Self, m: String| {
            let _ = this.link.request(cmd::BYE, &[]);
            Err(Error::Mismatch(m))
        };
        if let Some(m) = format_mismatch(h.image_version, host) {
            return fail(self, m);
        }
        if h.build_id != front.build_id() {
            // Build ids have no order: say both ways out.
            return fail(
                self,
                format!(
                    "the board's firmware and this microraku come from different builds (builtins: build id {:08x} on the board, {:08x} here): use the microraku of the board's release, or flash the firmware built from this checkout (docs/board.md)",
                    h.build_id,
                    front.build_id()
                ),
            );
        }
        match h.prelude_state {
            prelude_state::OK => {}
            _ => {
                let what = if h.detail.is_empty() {
                    String::from("the board has no usable prelude")
                } else {
                    h.detail.clone()
                };
                return fail(self, format!("{}: {what}", h.board));
            }
        }
        if h.prelude_crc != front.prelude_crc() {
            self.warnings.push(format!(
                "warning: the prelude on the board differs from this host's (board {:08x}, host {:08x}); programs using changed builtins may fail to load. Flash the firmware and prelude from this checkout (docs/board.md)",
                h.prelude_crc,
                front.prelude_crc()
            ));
        }
        Ok(())
    }

    /// What the board said in the handshake.
    pub fn hello(&self) -> &Hello {
        &self.hello
    }

    /// The link (statistics, transport).
    pub fn link(&mut self) -> &mut Link<T> {
        &mut self.link
    }

    /// A request that the board may answer `BUSY` (inside a program's
    /// output call): retried with a fresh sequence number.
    fn call(&mut self, kind: u8, payload: &[u8]) -> Result<Vec<u8>, Error> {
        self.call_then_gone(kind, payload, false)
            .map(Option::unwrap_or_default)
    }

    /// [`call`](Self::call); with `gone_ok`, `Ok(None)` when the port went
    /// away after the request was sent ([`Link::request_then_gone`]).
    fn call_then_gone(
        &mut self,
        kind: u8,
        payload: &[u8],
        gone_ok: bool,
    ) -> Result<Option<Vec<u8>>, Error> {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let r = if gone_ok {
                match self.link.request_then_gone(kind, payload)? {
                    Some(r) => r,
                    None => return Ok(None),
                }
            } else {
                self.link.request(kind, payload)?
            };
            match r.status {
                status::OK => return Ok(Some(r.payload)),
                status::BUSY if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                status::BUSY => return Err(Error::Board(String::from("the board stayed busy"))),
                status::ERROR => return Err(Error::Board(String::from_utf8_lossy(&r.payload).into_owned())),
                status::UNKNOWN => {
                    return Err(Error::Mismatch(format!(
                        "the board does not know request 0x{kind:02x}: flash the firmware built from this checkout"
                    )))
                }
                _ => return Err(Error::Board(format!("the board rejected request 0x{kind:02x} as malformed"))),
            }
        }
    }

    /// Sends an image (`target`: program, REPL line or install).
    fn upload(&mut self, tgt: u8, image: &[u8], name: &str) -> Result<Vec<u8>, Error> {
        let mut w = Writer::new();
        w.u8(tgt)
            .u32(image.len() as u32)
            .u32(crc32(image))
            .str(name);
        self.call(cmd::LOAD_BEGIN, &w.finish())?;
        for (i, chunk) in image.chunks(CHUNK).enumerate() {
            let mut w = Writer::new();
            w.u32((i * CHUNK) as u32).bytes(chunk);
            self.call(cmd::LOAD_DATA, &w.finish())?;
        }
        self.call(cmd::LOAD_END, &[])
    }

    /// Runs a program image in a fresh VM on the board, streaming its
    /// output. Setting `interrupt` sends `INTERRUPT` (Ctrl-C).
    pub fn exec(
        &mut self,
        image: &[u8],
        name: &str,
        out: &mut dyn Output,
        interrupt: &AtomicBool,
    ) -> Result<JobEnd, Error> {
        let r = self.upload(target::PROGRAM, image, name)?;
        self.follow(job_id(&r)?, out, interrupt)
    }

    /// Runs a REPL line image in the session's VM. `Err(Error::Board)`
    /// means the board did not load it (it never ran).
    pub fn exec_repl(
        &mut self,
        image: &[u8],
        name: &str,
        out: &mut dyn Output,
        interrupt: &AtomicBool,
    ) -> Result<JobEnd, Error> {
        let r = self.upload(target::REPL, image, name)?;
        self.follow(job_id(&r)?, out, interrupt)
    }

    /// Starts a new REPL session on the board (a fresh VM).
    pub fn repl_reset(&mut self) -> Result<(), Error> {
        self.call(cmd::REPL_RESET, &[]).map(|_| ())
    }

    /// Installs a program image (power-loss safe); returns the header
    /// sequence number.
    pub fn install(&mut self, image: &[u8], name: &str) -> Result<u32, Error> {
        let r = self.upload(target::INSTALL, image, name)?;
        Ok(Reader::new(&r).u32().unwrap_or(0))
    }

    /// Removes the installed program.
    pub fn uninstall(&mut self) -> Result<(), Error> {
        self.call(cmd::UNINSTALL, &[]).map(|_| ())
    }

    /// Runs the installed program, streaming its output.
    pub fn run_installed(
        &mut self,
        out: &mut dyn Output,
        interrupt: &AtomicBool,
    ) -> Result<JobEnd, Error> {
        let r = self.call(cmd::RUN_INSTALLED, &[])?;
        self.follow(job_id(&r)?, out, interrupt)
    }

    /// Board statistics.
    pub fn info(&mut self) -> Result<Info, Error> {
        let r = self.call(cmd::INFO, &[])?;
        let mut info = proto::decode_info(&r);
        // The further pages (`cmd::INFO`), until one is empty or brings no
        // new key: an M5 board answers page 0 to every page; a key already
        // seen keeps its first value.
        for page in 1..proto::INFO_PAGES_MAX {
            let r = self.call(cmd::INFO, &[page])?;
            let mut new = false;
            for (k, v) in proto::decode_info(&r) {
                if !info.iter().any(|(seen, _)| *seen == k) {
                    info.push((k, v));
                    new = true;
                }
            }
            if !new {
                break;
            }
        }
        Ok(info)
    }

    /// Reboots the board. The connection drops on USB (the board
    /// re-enumerates): the port going away after the request was sent is
    /// a reset too, since the reply can be lost with it. A board that does
    /// not answer while its port stays is an error.
    pub fn reset(&mut self) -> Result<(), Error> {
        self.call_then_gone(cmd::RESET, &[], true).map(|_| ())
    }

    /// A test request ([`proto::cmd::TEST`]): `code` is one of
    /// [`proto::test`]. Only a `test-commands` firmware knows it. Each
    /// request (a stack overflow, a hang) ends in a reset, so, as for
    /// [`reset`](Self::reset), the port going away after it was sent
    /// counts as done.
    pub fn test_command(&mut self, code: u8) -> Result<(), Error> {
        self.call_then_gone(cmd::TEST, &[code], true).map(|_| ())
    }

    /// Hangs the board on purpose ([`proto::test::HANG`], a
    /// `test-commands` firmware only): it replies, then stops feeding its
    /// watchdog, which resets it one period later. The request is sent at
    /// most three times, so no copy of it can reach the board after that
    /// reset (which would hang it again): with the default link, the last
    /// goes 2 s after the first, well inside the 8 s period.
    pub fn test_hang(&mut self) -> Result<(), Error> {
        let saved = self.link.config;
        self.link.config.retries = saved.retries.min(2);
        let r = self.test_command(proto::test::HANG);
        self.link.config = saved;
        r
    }

    /// Returns the board to its plain console.
    pub fn bye(&mut self) -> Result<(), Error> {
        self.call(cmd::BYE, &[]).map(|_| ())
    }

    /// Stops the running job.
    pub fn interrupt(&mut self) -> Result<(), Error> {
        self.call(cmd::INTERRUPT, &[]).map(|_| ())
    }

    /// Polls a job until it is done, writing its output.
    pub fn follow(
        &mut self,
        id: u16,
        out: &mut dyn Output,
        interrupt: &AtomicBool,
    ) -> Result<JobEnd, Error> {
        let mut idle = Duration::from_millis(1);
        let mut interrupted_at: Option<Instant> = None;
        loop {
            if interrupt.swap(false, Ordering::SeqCst) && interrupted_at.is_none() {
                self.interrupt()?;
                interrupted_at = Some(Instant::now());
            }
            let r = self.call(cmd::POLL, &[])?;
            let Some((reply, records)) = PollReply::decode(&r) else {
                return Err(Error::Board(String::from("malformed POLL reply")));
            };
            let mut got = false;
            for rec in records {
                let Ok((st, bytes)) = rec else { break };
                got = true;
                if st == stream::STDERR {
                    out.stderr(bytes);
                } else {
                    out.stdout(bytes);
                }
            }
            if reply.job != id {
                // Another job replaced ours (a second host, or a reset).
                return Ok(JobEnd {
                    outcome: outcome::INTERRUPTED,
                    exit: 130,
                });
            }
            if reply.state == job::DONE {
                return Ok(JobEnd {
                    outcome: reply.outcome,
                    exit: reply.exit,
                });
            }
            if let Some(t) = interrupted_at {
                if t.elapsed() > Duration::from_secs(5) {
                    return Err(Error::Board(String::from(
                        "the board did not stop the program; reset it: `microraku --board PORT --reset`, unplug and replug it, or short RUN to GND",
                    )));
                }
            }
            if got {
                idle = Duration::from_millis(1);
            } else {
                std::thread::sleep(idle);
                idle = (idle * 2).min(self.poll_max);
            }
        }
    }
}

/// Whether the device behind `t` answers `HELLO` as a microraku board
/// within `timeout` (one try; any protocol version counts), for `--board
/// auto`'s probe of ESP boards (ADR 0018 D5). A board that answered is
/// sent `BYE`, back to its plain console.
pub fn answers_hello<T: HostTransport>(t: T, timeout: Duration) -> bool {
    let mut link = Link::new(
        t,
        LinkConfig {
            timeout,
            retries: 0,
        },
    );
    let mut w = Writer::new();
    w.bytes(&HELLO_MAGIC).u16(PROTOCOL_VERSION);
    let ours = match link.request(cmd::HELLO, &w.finish()) {
        Ok(r) if r.status == status::OK => {
            !matches!(Hello::decode(&r.payload), Err(HelloError::NotABoard))
        }
        _ => false,
    };
    if ours {
        let _ = link.request(cmd::BYE, &[]);
    }
    ours
}

/// The bytecode format this host checks the board against: the one its
/// compiler writes ([`IMAGE_VERSION`]), unless
/// `MICRORAKU_TETHER_IMAGE_VERSION=MAJOR.MINOR` is set. That variable is a
/// test hook: it makes this host claim another format, so the QEMU board
/// tests (`tools/test-qemu-tether`) can check that a host and a board of
/// different formats refuse each other cleanly. A malformed value is
/// ignored.
fn claimed_image_version() -> u32 {
    std::env::var("MICRORAKU_TETHER_IMAGE_VERSION")
        .ok()
        .and_then(|v| {
            let (maj, min) = v.split_once('.')?;
            Some((
                maj.trim().parse::<u16>().ok()?,
                min.trim().parse::<u16>().ok()?,
            ))
        })
        .map_or(IMAGE_VERSION, |(maj, min)| {
            (u32::from(maj) << 16) | u32::from(min)
        })
}

/// The message for a board that speaks tether protocol `board` (not
/// [`PROTOCOL_VERSION`]): which side is older and what to update (ADR
/// 0014 D7).
pub fn protocol_mismatch(board: u16) -> String {
    if board > PROTOCOL_VERSION {
        format!(
            "the board speaks tether protocol {board}, this microraku speaks {PROTOCOL_VERSION}: this microraku is older than the board's firmware: update microraku (use the one of the board's release)"
        )
    } else {
        format!(
            "the board speaks tether protocol {board}, this microraku speaks {PROTOCOL_VERSION}: the board's firmware is older than this microraku: flash the firmware built from this checkout (docs/board.md)"
        )
    }
}

/// The message when a board that runs bytecode format `board` cannot run
/// the images this host writes (format `host`; both `major << 16 |
/// minor`), or `None` when it can: the same major and a board minor at
/// least the host's ("minor bumps only add", ADR 0007). Says which side is
/// older (ADR 0014 D7).
pub fn format_mismatch(board: u32, host: u32) -> Option<String> {
    let (bmaj, bmin) = (board >> 16, board & 0xFFFF);
    let (hmaj, hmin) = (host >> 16, host & 0xFFFF);
    if bmaj == hmaj && hmin <= bmin {
        return None;
    }
    let head = format!("the board runs bytecode {bmaj}.{bmin}, this compiler writes {hmaj}.{hmin}");
    Some(if (bmaj, bmin) < (hmaj, hmin) {
        format!("{head}: the board's firmware is older than this microraku: flash the firmware built from this checkout (docs/board.md)")
    } else {
        format!("{head}: this microraku is older than the board's firmware: update microraku (use the one of the board's release)")
    })
}

fn job_id(r: &[u8]) -> Result<u16, Error> {
    Reader::new(r)
        .u16()
        .ok_or_else(|| Error::Board(String::from("malformed job reply")))
}

fn link_name<T: HostTransport>(link: &mut Link<T>) -> String {
    link.transport().describe()
}

/// Formats `INFO` pairs as aligned `key: value` lines.
pub fn format_info(info: &Info) -> String {
    let w = info.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    let mut s = String::new();
    for (k, v) in info {
        let v = match v {
            InfoValue::Num(n) if k.ends_with("-crc") || k == "build-id" => format!("{n:08x}"),
            InfoValue::Num(n) => n.to_string(),
            InfoValue::Text(t) if k == "repl" && t == "tethered-only" => {
                format!("{t} (no compiler on the board)")
            }
            InfoValue::Text(t) => t.clone(),
        };
        s.push_str(&format!("{k:w$}  {v}\n"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0014 D7: mismatch messages say which side is older.
    #[test]
    fn mismatch_messages_say_which_side_is_older() {
        let v = |maj: u32, min: u32| maj << 16 | min;
        // The board runs what this host writes, or a later minor: fine.
        assert_eq!(format_mismatch(v(1, 2), v(1, 2)), None);
        assert_eq!(format_mismatch(v(1, 3), v(1, 2)), None);
        // An older board.
        let m = format_mismatch(v(1, 1), v(1, 2)).unwrap();
        assert!(m.starts_with("the board runs bytecode 1.1, this compiler writes 1.2: the board's firmware is older than this microraku: flash the firmware"), "{m}");
        let m = format_mismatch(v(1, 2), v(99, 0)).unwrap();
        assert!(m.contains("the board's firmware is older"), "{m}");
        // A newer board (another major).
        let m = format_mismatch(v(2, 0), v(1, 2)).unwrap();
        assert!(m.ends_with("this microraku is older than the board's firmware: update microraku (use the one of the board's release)"), "{m}");
        assert!(protocol_mismatch(2).contains("this microraku is older"));
        assert!(protocol_mismatch(0).contains("the board's firmware is older"));
    }
}

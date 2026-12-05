//! The tether protocol: how the host tool (`microraku --board`, crate
//! `tether`) talks to a board over a byte stream (USB CDC, a UART, QEMU's
//! `-serial tcp`). The decisions behind it are in
//! `docs/adr/0010-tethered-protocol-and-install.md`.
//!
//! # Framing
//!
//! A frame is `kind:u8 seq:u8 payload crc32:u32le`, COBS-encoded
//! ([`crate::cobs`]) and terminated by `0x00`. The CRC covers kind, seq and
//! payload. The payload is at most [`MAX_PAYLOAD`] bytes, so a whole
//! encoded frame ([`MAX_ENCODED`]) fits comfortably in the RAM buffers of
//! a 64-byte-packet USB CDC link. Garbage, plain text and truncated frames
//! are dropped at the next `0x00`.
//!
//! # Exchanges
//!
//! The host is the only initiator (stop-and-wait ARQ): it sends a request
//! frame (`kind` = a [`cmd`] code, `seq` = its sequence number) and waits
//! for the [`kind::RESP`] frame carrying the same `seq`. On a timeout, a
//! [`kind::NAK`] (the board saw a corrupted frame) or a corrupted reply it
//! sends the same request again with the same `seq`; the board answers a
//! repeated `seq` from its reply cache without executing the request twice.
//! A new request uses the next `seq`. The board never sends anything
//! unsolicited in framed mode: program output is fetched with
//! [`cmd::POLL`], so the board needs no timers or retransmission buffers.
//!
//! # Plain text and framed mode
//!
//! Without a host tool the board's console is plain text (a banner, program
//! output, a minimal line console). The first valid frame (the host sends
//! `0x00` and a [`cmd::HELLO`]) switches the board to framed mode; typed
//! text never contains `0x00` and a frame must pass its CRC, so a human
//! cannot switch modes by accident. [`cmd::BYE`], a dropped connection or
//! [`FRAMED_IDLE_US`] of silence switch back.

use alloc::string::String;
use alloc::vec::Vec;

use crate::cobs::{self, Decoded, Decoder};
use crate::crc32::{crc32, Crc32};

/// The protocol version both sides compare in [`cmd::HELLO`]. Bump it for
/// any incompatible change to frames, commands or payloads.
pub const PROTOCOL_VERSION: u16 = 1;

/// Largest payload of one frame.
pub const MAX_PAYLOAD: usize = 512;
/// Bytes a frame adds around its payload: kind, seq, CRC-32.
pub const FRAME_OVERHEAD: usize = 6;
/// Largest decoded frame.
pub const MAX_FRAME: usize = MAX_PAYLOAD + FRAME_OVERHEAD;
/// Largest encoded frame including its delimiter.
pub const MAX_ENCODED: usize = cobs::max_encoded_len(MAX_FRAME) + 1;
/// Image bytes per [`cmd::LOAD_DATA`] frame: one flash page, so the board
/// can program each chunk directly.
pub const CHUNK: usize = 256;

/// After this long without a valid frame (and no host connection signal),
/// a board in framed mode returns to plain text, so a host tool that died
/// without [`cmd::BYE`] does not leave the console unusable.
pub const FRAMED_IDLE_US: u64 = 10_000_000;

/// Magic at the start of a [`cmd::HELLO`] request payload.
pub const HELLO_MAGIC: [u8; 4] = *b"MRKH";
/// Magic at the start of a [`cmd::HELLO`] reply payload.
pub const BOARD_MAGIC: [u8; 4] = *b"MRKB";

/// Frame kinds sent by the board.
pub mod kind {
    /// A reply: `seq` is the request's, payload starts with a
    /// [`super::status`] byte.
    pub const RESP: u8 = 0x80;
    /// The board received a corrupted frame; the host should resend its
    /// outstanding request at once. `seq` is 0, payload empty.
    pub const NAK: u8 = 0x81;
}

/// Request kinds (host to board).
pub mod cmd {
    /// Handshake: `magic[4] proto:u16`. Reply: [`super::Hello`]. Also
    /// resets the board's reply cache, so start a session with a `seq` the
    /// previous session was unlikely to use.
    pub const HELLO: u8 = 0x01;
    /// Leave framed mode (back to the plain console). Empty reply.
    pub const BYE: u8 = 0x02;
    /// Fetch output and job state. Reply: [`super::PollReply`] header and
    /// output records.
    pub const POLL: u8 = 0x03;
    /// Ctrl-C: stop the running job at the next budget slice.
    pub const INTERRUPT: u8 = 0x04;
    /// Board statistics. Request: empty (page 0), or `page:u8`. Reply:
    /// [`super::encode_info_page`] key/value pairs. One frame holds
    /// [`super::MAX_PAYLOAD`] bytes, so the keys come in pages, filled in
    /// order (the M5 keys first, then those M6 added, ADR 0014 D7:
    /// `chip`, `repl`, `max-depth`, `installed-abi`, ...); a page past the
    /// last is empty. The host asks for pages until one is empty or brings
    /// no new key: an M5 board ignores the page and answers page 0 again,
    /// and a host keeps the first value of each key.
    pub const INFO: u8 = 0x05;
    /// Reboot the board (the reply is sent first).
    pub const RESET: u8 = 0x06;
    /// Start a transfer: `target:u8 size:u32 crc:u32 name:str`
    /// ([`super::target`]). Stops a running job.
    pub const LOAD_BEGIN: u8 = 0x10;
    /// `offset:u32` then image bytes (at most [`super::CHUNK`]); offsets
    /// are sequential multiples of `CHUNK`.
    pub const LOAD_DATA: u8 = 0x11;
    /// Finish a transfer: checks size and CRC, verifies the image, then
    /// runs it (reply `job:u16`) or commits the install (reply empty).
    pub const LOAD_END: u8 = 0x12;
    /// A fresh VM (prelude loaded) for a new tethered REPL session.
    pub const REPL_RESET: u8 = 0x13;
    /// Remove the installed program (power-loss safe).
    pub const UNINSTALL: u8 = 0x20;
    /// Run the installed program in a fresh VM. Reply `job:u16`.
    pub const RUN_INSTALLED: u8 = 0x21;
    /// A test request: `code:u8` ([`super::test`]). Only firmware built
    /// with board-runtime's `test-commands` feature (the QEMU tether
    /// board, never a release firmware) knows it; others reply
    /// [`super::status::UNKNOWN`].
    pub const TEST: u8 = 0x7F;
}

/// The codes of a [`cmd::TEST`] request.
pub mod test {
    /// Overflow the stack on purpose (the reply is sent first): the
    /// board must fault, reset and say so (ADR 0014 D8).
    pub const STACK_OVERFLOW: u8 = 1;
    /// Hang on purpose (the reply is sent first): the main loop spins
    /// without feeding the watchdog (interrupts still run), so the board
    /// must reset one watchdog period later and say so
    /// ([`crate::safeboot::WATCHDOG_US`]). A board without a watchdog (the
    /// QEMU tether boards) hangs until it is reset.
    pub const HANG: u8 = 2;
}

/// The first payload byte of a [`kind::RESP`] frame.
pub mod status {
    /// Done; the rest is the command's reply.
    pub const OK: u8 = 0;
    /// Failed; the rest is a UTF-8 message for the user.
    pub const ERROR: u8 = 1;
    /// Cannot run now (the board is inside a program's output call); send
    /// it again later with a new `seq`.
    pub const BUSY: u8 = 2;
    /// Unknown command kind.
    pub const UNKNOWN: u8 = 3;
    /// Malformed request payload.
    pub const BAD_REQUEST: u8 = 4;
}

/// What a [`cmd::LOAD_BEGIN`] transfer is for.
pub mod target {
    /// A program: run it in a fresh VM (prelude loaded).
    pub const PROGRAM: u8 = 0;
    /// A REPL line: run it in the current VM, keeping its globals.
    pub const REPL: u8 = 1;
    /// Install into the program partition (runs at power-up).
    pub const INSTALL: u8 = 2;
}

/// Output streams in [`cmd::POLL`] records.
pub mod stream {
    /// Standard output.
    pub const STDOUT: u8 = 1;
    /// Standard error (warnings, uncaught exceptions, board messages).
    pub const STDERR: u8 = 2;
}

/// Job states in a [`PollReply`].
pub mod job {
    /// No job has run since the board booted or the VM was reset.
    pub const IDLE: u8 = 0;
    /// Running (or waiting for an event).
    pub const RUNNING: u8 = 1;
    /// Finished, and all of its output has been fetched.
    pub const DONE: u8 = 2;
}

/// How a job ended ([`PollReply::outcome`]).
pub mod outcome {
    /// Finished normally (exit status 0 unless `exit` or an `END` phaser
    /// said otherwise).
    pub const OK: u8 = 0;
    /// An uncaught exception (reported on standard error).
    pub const DIED: u8 = 1;
    /// The program called `exit`.
    pub const EXIT: u8 = 2;
    /// Stopped by [`super::cmd::INTERRUPT`] or Ctrl-C.
    pub const INTERRUPTED: u8 = 3;
    /// Every task waited and nothing could ever wake one.
    pub const DEADLOCK: u8 = 4;
}

/// A decoded frame, borrowing its payload.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    /// [`kind`] or [`cmd`] code.
    pub kind: u8,
    /// Sequence number.
    pub seq: u8,
    /// Payload (without CRC).
    pub payload: &'a [u8],
}

/// Encodes a frame (COBS plus delimiter) and passes the bytes to `out`.
/// A leading delimiter is not included; senders that may have left a
/// partial frame on the line send `0x00` first.
///
/// # Panics
///
/// If `payload` is longer than [`MAX_PAYLOAD`] (a caller bug).
pub fn encode_frame(kind: u8, seq: u8, payload: &[u8], mut out: impl FnMut(u8)) {
    assert!(payload.len() <= MAX_PAYLOAD, "tether payload too long");
    let mut raw = [0u8; MAX_FRAME];
    raw[0] = kind;
    raw[1] = seq;
    raw[2..2 + payload.len()].copy_from_slice(payload);
    let n = 2 + payload.len();
    let crc = crc32(&raw[..n]);
    raw[n..n + 4].copy_from_slice(&crc.to_le_bytes());
    cobs::encode(&raw[..n + 4], &mut out);
    out(0);
}

/// Encodes a frame into a new vector.
pub fn frame_bytes(kind: u8, seq: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(payload.len() + 16);
    encode_frame(kind, seq, payload, |b| v.push(b));
    v
}

/// Checks a decoded frame's length and CRC.
pub fn parse_frame(raw: &[u8]) -> Option<Frame<'_>> {
    if raw.len() < FRAME_OVERHEAD {
        return None;
    }
    let (body, crc) = raw.split_at(raw.len() - 4);
    let want = u32::from_le_bytes([crc[0], crc[1], crc[2], crc[3]]);
    let mut c = Crc32::new();
    c.update(body);
    if c.finish() != want {
        return None;
    }
    Some(Frame {
        kind: body[0],
        seq: body[1],
        payload: &body[2..],
    })
}

/// What one byte fed to a [`FrameReader`] completed.
pub enum Received<'a> {
    /// Nothing yet.
    Pending,
    /// A valid frame.
    Frame(Frame<'a>),
    /// Something that ended at a delimiter but is not a valid frame
    /// (noise, truncation, CRC mismatch).
    Corrupt,
}

/// A streaming frame decoder: COBS plus CRC check.
pub struct FrameReader {
    dec: Decoder<MAX_FRAME>,
}

impl Default for FrameReader {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameReader {
    /// A reader waiting for a frame.
    pub const fn new() -> Self {
        Self {
            dec: Decoder::new(),
        }
    }

    /// Forgets a partial frame.
    pub fn reset(&mut self) {
        self.dec.reset();
    }

    /// Bytes of a partial frame received so far.
    pub fn pending(&self) -> usize {
        self.dec.pending()
    }

    /// Feeds one byte.
    pub fn feed(&mut self, byte: u8) -> Received<'_> {
        match self.dec.feed(byte) {
            Decoded::Pending => Received::Pending,
            Decoded::Error => Received::Corrupt,
            Decoded::Frame(raw) => match parse_frame(raw) {
                Some(f) => Received::Frame(f),
                None => Received::Corrupt,
            },
        }
    }
}

/// Appends little-endian fields to a payload.
#[derive(Default)]
pub struct Writer {
    /// The payload so far.
    pub buf: Vec<u8>,
}

impl Writer {
    /// An empty payload.
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Appends a byte.
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    /// Appends a `u16`.
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// Appends a `u32`.
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// Appends a string as `len:u8` and its bytes, cut to 255 bytes at a
    /// character boundary.
    pub fn str(&mut self, s: &str) -> &mut Self {
        let mut n = s.len().min(255);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.buf.push(n as u8);
        self.buf.extend_from_slice(&s.as_bytes()[..n]);
        self
    }

    /// Appends raw bytes.
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(b);
        self
    }

    /// The payload.
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

/// Reads little-endian fields from a payload; every read is bounds-checked
/// and returns `None` past the end.
#[derive(Clone, Copy)]
pub struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    /// A reader over `payload`.
    pub fn new(payload: &'a [u8]) -> Self {
        Self { rest: payload }
    }

    /// Takes `n` bytes.
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.rest.len() < n {
            return None;
        }
        let (a, b) = self.rest.split_at(n);
        self.rest = b;
        Some(a)
    }

    /// Reads a byte.
    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    /// Reads a `u16`.
    pub fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    /// Reads a `u32`.
    pub fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a `len:u8`-prefixed string; invalid UTF-8 is replaced.
    pub fn str(&mut self) -> Option<String> {
        let n = self.u8()? as usize;
        let b = self.take(n)?;
        Some(String::from_utf8_lossy(b).into_owned())
    }

    /// The bytes not read yet.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    /// True when everything was read.
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }
}

/// State of the prelude reported by [`Hello`].
pub mod prelude_state {
    /// Found, verified, loaded.
    pub const OK: u8 = 0;
    /// Not found: the region is erased or holds something else.
    pub const MISSING: u8 = 1;
    /// Present but unusable (corrupt, wrong format version, built for
    /// another VM); [`super::Hello::detail`] says why.
    pub const BAD: u8 = 2;
}

/// What compiles on a board ([`Hello::repl`], `INFO` `repl`; ADR 0014 D3).
pub mod repl_kind {
    /// The standalone REPL: the parser and the compiler on the board.
    pub const STANDALONE: u8 = 0;
    /// No compiler on the board (the `tethered` size profile): programs
    /// and REPL lines are compiled by `microraku --board`.
    pub const TETHERED_ONLY: u8 = 1;

    /// The kind's name, as `INFO` and `--info` show it.
    pub fn name(k: u8) -> &'static str {
        match k {
            TETHERED_ONLY => "tethered-only",
            _ => "standalone",
        }
    }
}

/// The board's reply to [`cmd::HELLO`].
#[derive(Clone, Default, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub struct Hello {
    /// The board's [`PROTOCOL_VERSION`].
    pub protocol: u16,
    /// Bytecode image format the VM runs (`major << 16 | minor`).
    pub image_version: u32,
    /// [`build_id`] of the VM's builtins: the host compiles against the
    /// same set of global names.
    pub build_id: u32,
    /// [`prelude_state`].
    pub prelude_state: u8,
    /// CRC-32 of the prelude images (0 when missing).
    pub prelude_crc: u32,
    /// GC heap capacity in bytes.
    pub heap_bytes: u32,
    /// Largest installable program (one slot), in bytes.
    pub slot_bytes: u32,
    /// Largest frame payload the board accepts.
    pub max_payload: u16,
    /// Board name (`pico2`, `qemu-an505`, `sim`).
    pub board: String,
    /// Firmware version string.
    pub firmware: String,
    /// Why the prelude is unusable (empty when it is fine).
    pub detail: String,
    /// The chip whose registers programs see (`rp2350`, `rp2040`; ADR
    /// 0014 D7): appended under protocol 1, empty when the board did not
    /// say (every M5 firmware).
    pub chip: String,
    /// What compiles on the board ([`repl_kind`]); appended under protocol
    /// 1, [`repl_kind::STANDALONE`] when the board did not say.
    pub repl: u8,
    /// The largest image the board runs from RAM (`PROGRAM` and `REPL`
    /// loads), in bytes: a host compiling a RAM run whose constant tables
    /// make it larger falls back to computing them on the board (ADR 0016
    /// D8). Appended under protocol 1 in M7; 0 when the board did not say.
    pub max_ram_image: u32,
}

impl Hello {
    /// The reply payload (after the status byte).
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.bytes(&BOARD_MAGIC)
            .u16(self.protocol)
            .u32(self.image_version)
            .u32(self.build_id)
            .u8(self.prelude_state)
            .u32(self.prelude_crc)
            .u32(self.heap_bytes)
            .u32(self.slot_bytes)
            .u16(self.max_payload)
            .str(&self.board)
            .str(&self.firmware)
            .str(&self.detail)
            // Appended in M6 (ADR 0014 D7): an older host stops reading
            // after `detail`.
            .str(&self.chip)
            .u8(self.repl)
            // Appended in M7 (ADR 0016 D8).
            .u32(self.max_ram_image);
        w.finish()
    }

    /// Decodes a reply payload. A board of another protocol version still
    /// starts with the magic and its version: [`HelloError::Version`].
    /// Fields appended under protocol 1 are optional (absent from an
    /// older board's reply: unknown chip, standalone REPL), and bytes
    /// after the fields this host knows are ignored, so an older host
    /// reads a newer board's reply.
    pub fn decode(p: &[u8]) -> Result<Hello, HelloError> {
        let mut r = Reader::new(p);
        if r.take(4) != Some(&BOARD_MAGIC[..]) {
            return Err(HelloError::NotABoard);
        }
        let protocol = r.u16().ok_or(HelloError::NotABoard)?;
        if protocol != PROTOCOL_VERSION {
            return Err(HelloError::Version(protocol));
        }
        let mut f = || -> Option<Hello> {
            Some(Hello {
                protocol,
                image_version: r.u32()?,
                build_id: r.u32()?,
                prelude_state: r.u8()?,
                prelude_crc: r.u32()?,
                heap_bytes: r.u32()?,
                slot_bytes: r.u32()?,
                max_payload: r.u16()?,
                board: r.str()?,
                firmware: r.str()?,
                detail: r.str()?,
                chip: String::new(),
                repl: repl_kind::STANDALONE,
                max_ram_image: 0,
            })
        };
        let mut h = f().ok_or(HelloError::NotABoard)?;
        if let Some(chip) = r.str() {
            h.chip = chip;
            h.repl = r.u8().unwrap_or(repl_kind::STANDALONE);
            h.max_ram_image = r.u32().unwrap_or(0);
        }
        Ok(h)
    }
}

/// Why a [`Hello`] reply could not be used.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub enum HelloError {
    /// Not a microraku board reply.
    NotABoard,
    /// The board speaks this other protocol version.
    Version(u16),
}

/// The fixed part of a [`cmd::POLL`] reply; output records follow it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub struct PollReply {
    /// The job the state is about (0 before the first job).
    pub job: u16,
    /// [`job`] state.
    pub state: u8,
    /// [`outcome`] (when done).
    pub outcome: u8,
    /// Exit status (when done).
    pub exit: u8,
}

impl PollReply {
    /// Bytes of the fixed part.
    pub const LEN: usize = 5;

    /// Writes the fixed part.
    pub fn encode(&self, w: &mut Writer) {
        w.u16(self.job)
            .u8(self.state)
            .u8(self.outcome)
            .u8(self.exit);
    }

    /// Splits a reply into its fixed part and the output records.
    pub fn decode(p: &[u8]) -> Option<(PollReply, Records<'_>)> {
        let mut r = Reader::new(p);
        let reply = PollReply {
            job: r.u16()?,
            state: r.u8()?,
            outcome: r.u8()?,
            exit: r.u8()?,
        };
        Some((reply, Records { r }))
    }
}

/// Output records of a [`cmd::POLL`] reply: `stream:u8 len:u8 bytes`.
pub struct Records<'a> {
    r: Reader<'a>,
}

impl<'a> Iterator for Records<'a> {
    /// `(stream, bytes)`, or `Err` for a malformed record (the rest is
    /// dropped).
    type Item = Result<(u8, &'a [u8]), ()>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.r.is_empty() {
            return None;
        }
        let rec = (|| {
            let s = self.r.u8()?;
            let n = self.r.u8()? as usize;
            Some((s, self.r.take(n)?))
        })();
        if rec.is_none() {
            self.r = Reader::new(&[]);
        }
        Some(rec.ok_or(()))
    }
}

/// A value in an [`cmd::INFO`] reply.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "sim"), derive(Debug))]
pub enum InfoValue {
    /// A number.
    Num(u32),
    /// Text.
    Text(String),
}

/// The most `INFO` pages a host asks for ([`cmd::INFO`]).
pub const INFO_PAGES_MAX: u8 = 8;

/// Encodes page `page` of the `INFO` key/value pairs: `key:str type:u8
/// value` with type 0 = `u32`, 1 = `str`. The pairs fill pages in order,
/// each as many as fit in a reply ([`MAX_PAYLOAD`] less the status byte),
/// so none is dropped; a page past the last is empty. (A pair that alone
/// would not fit, a 255-byte key with a 255-byte text, is left out: the
/// keys are short names.)
pub fn encode_info_page(pairs: &[(&str, InfoValue)], page: u8) -> Vec<u8> {
    let mut w = Writer::new();
    let mut at = 0u8;
    for (k, v) in pairs {
        let mut one = Writer::new();
        one.str(k);
        match v {
            InfoValue::Num(n) => {
                one.u8(0).u32(*n);
            }
            InfoValue::Text(s) => {
                one.u8(1).str(s);
            }
        }
        // One byte stays free for the status byte in front.
        if one.buf.len() >= MAX_PAYLOAD {
            continue;
        }
        if w.buf.len() + one.buf.len() >= MAX_PAYLOAD {
            if at == page {
                break;
            }
            at += 1;
            w.buf.clear();
        }
        w.bytes(&one.buf);
    }
    if at != page {
        w.buf.clear();
    }
    w.finish()
}

/// Decodes `INFO` pairs (stops at the first malformed one).
pub fn decode_info(p: &[u8]) -> Vec<(String, InfoValue)> {
    let mut r = Reader::new(p);
    let mut out = Vec::new();
    while !r.is_empty() {
        let pair = (|| {
            let k = r.str()?;
            let v = match r.u8()? {
                0 => InfoValue::Num(r.u32()?),
                1 => InfoValue::Text(r.str()?),
                _ => return None,
            };
            Some((k, v))
        })();
        match pair {
            Some(p) => out.push(p),
            None => break,
        }
    }
    out
}

/// The VM build id: CRC-32 over the names of the globals a bare VM
/// provides (natives and builtin types, sorted, one per line). The host
/// compiles against exactly these names, so a host and a board whose
/// builtins differ refuse to work together instead of failing on the first
/// unknown native.
pub fn build_id<'a>(names: impl Iterator<Item = &'a str>) -> u32 {
    let mut c = Crc32::new();
    for n in names {
        c.update(n.as_bytes());
        c.update(b"\n");
    }
    c.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    fn decode_all(wire: &[u8]) -> Vec<Result<(u8, u8, Vec<u8>), ()>> {
        let mut r = FrameReader::new();
        let mut out = Vec::new();
        for &b in wire {
            match r.feed(b) {
                Received::Pending => {}
                Received::Corrupt => out.push(Err(())),
                Received::Frame(f) => out.push(Ok((f.kind, f.seq, f.payload.to_vec()))),
            }
        }
        out
    }

    #[test]
    fn frames_round_trip() {
        for len in [0usize, 1, 5, 253, 254, 255, 256, 300, MAX_PAYLOAD] {
            let payload: Vec<u8> = (0..len).map(|i| (i * 13) as u8).collect();
            let wire = frame_bytes(cmd::LOAD_DATA, 7, &payload);
            assert!(wire.len() <= MAX_ENCODED);
            assert_eq!(*wire.last().unwrap(), 0);
            assert_eq!(decode_all(&wire), vec![Ok((cmd::LOAD_DATA, 7, payload))]);
        }
    }

    #[test]
    fn every_single_bit_flip_is_detected() {
        let wire = frame_bytes(kind::RESP, 3, b"\x00hello");
        for i in 0..wire.len() - 1 {
            for bit in 0..8 {
                let mut w = wire.clone();
                w[i] ^= 1 << bit;
                let got = decode_all(&w);
                assert!(
                    got.iter().all(|r| r.is_err()),
                    "flip at byte {i} bit {bit} accepted: {got:?}"
                );
            }
        }
    }

    #[test]
    fn hello_round_trip_and_version_mismatch() {
        let h = Hello {
            protocol: PROTOCOL_VERSION,
            image_version: 0x0001_0001,
            build_id: 0xDEAD_BEEF,
            prelude_state: prelude_state::OK,
            prelude_crc: 42,
            heap_bytes: 384 * 1024,
            slot_bytes: 512 * 1024,
            max_payload: MAX_PAYLOAD as u16,
            board: "pico2".into(),
            firmware: "0.1.0".into(),
            detail: String::new(),
            chip: "rp2350".into(),
            repl: repl_kind::STANDALONE,
            max_ram_image: 32 * 1024,
        };
        assert_eq!(Hello::decode(&h.encode()), Ok(h.clone()));
        let mut other = h.encode();
        other[4] = 9;
        assert_eq!(Hello::decode(&other), Err(HelloError::Version(9)));
        assert_eq!(Hello::decode(b"junk"), Err(HelloError::NotABoard));
        assert_eq!(Hello::decode(&h.encode()[..20]), Err(HelloError::NotABoard));
    }

    /// The fields M6 and M7 append under protocol 1 (ADR 0014 D7, ADR 0016
    /// D8) work in both directions: an older host reads the prefix it knows
    /// from a newer board's reply (`decode` ignores trailing bytes), and a
    /// newer host reads an older board's reply with the new fields at their
    /// defaults.
    #[test]
    fn hello_appended_fields_both_directions() {
        // What an M5 board sent: everything up to `detail`.
        fn m5_encode(h: &Hello) -> Vec<u8> {
            let mut w = Writer::new();
            w.bytes(&BOARD_MAGIC)
                .u16(h.protocol)
                .u32(h.image_version)
                .u32(h.build_id)
                .u8(h.prelude_state)
                .u32(h.prelude_crc)
                .u32(h.heap_bytes)
                .u32(h.slot_bytes)
                .u16(h.max_payload)
                .str(&h.board)
                .str(&h.firmware)
                .str(&h.detail);
            w.finish()
        }
        let pico = Hello {
            protocol: PROTOCOL_VERSION,
            image_version: 0x0001_0002,
            build_id: 0x5c49_1a8e,
            prelude_state: prelude_state::OK,
            prelude_crc: 0x77aa_0e13,
            heap_bytes: 141_488,
            slot_bytes: 256 * 1024,
            max_payload: MAX_PAYLOAD as u16,
            board: "pico".into(),
            firmware: "0.1.0".into(),
            detail: String::new(),
            chip: "rp2040".into(),
            repl: repl_kind::TETHERED_ONLY,
            max_ram_image: 16 * 1024,
        };
        let wire = pico.encode();
        // An M5 host's decoder reads exactly the M5 prefix: same values.
        let m5 = m5_encode(&pico);
        assert!(wire.starts_with(&m5));
        assert_eq!(wire.len(), m5.len() + 1 + "rp2040".len() + 1 + 4);
        // An M6 host and an M5 board: chip unknown, standalone.
        let old = Hello::decode(&m5).expect("decodes");
        assert_eq!(old.chip, "");
        assert_eq!(old.repl, repl_kind::STANDALONE);
        assert_eq!(old.board, "pico");
        assert_eq!(old.max_ram_image, 0);
        // An M7 host and an M6 board: chip and REPL, no RAM image limit.
        let m6 = &wire[..wire.len() - 4];
        let old = Hello::decode(m6).expect("decodes");
        assert_eq!((old.chip.as_str(), old.repl), ("rp2040", repl_kind::TETHERED_ONLY));
        assert_eq!(old.max_ram_image, 0);
        // A future board that appends more: ignored.
        let mut more = wire.clone();
        more.extend_from_slice(b"later");
        assert_eq!(Hello::decode(&more), Ok(pico.clone()));
        assert_eq!(repl_kind::name(pico.repl), "tethered-only");
        assert_eq!(repl_kind::name(repl_kind::STANDALONE), "standalone");
    }

    #[test]
    fn poll_records_and_info() {
        let mut w = Writer::new();
        PollReply {
            job: 3,
            state: job::DONE,
            outcome: outcome::EXIT,
            exit: 7,
        }
        .encode(&mut w);
        w.u8(stream::STDOUT).u8(2).bytes(b"hi");
        w.u8(stream::STDERR).u8(1).bytes(b"!");
        let p = w.finish();
        let (reply, recs) = PollReply::decode(&p).unwrap();
        assert_eq!(reply.exit, 7);
        let recs: Vec<_> = recs.collect();
        assert_eq!(
            recs,
            vec![
                Ok((stream::STDOUT, &b"hi"[..])),
                Ok((stream::STDERR, &b"!"[..]))
            ]
        );
        let (_, bad) = PollReply::decode(&p[..p.len() - 1]).unwrap();
        assert_eq!(bad.last(), Some(Err(())));

        let info = encode_info_page(
            &[
                ("heap-peak", InfoValue::Num(1234)),
                ("installed", InfoValue::Text("blink".into())),
            ],
            0,
        );
        assert_eq!(
            decode_info(&info),
            vec![
                ("heap-peak".into(), InfoValue::Num(1234)),
                ("installed".into(), InfoValue::Text("blink".into())),
            ]
        );
    }

    #[test]
    fn info_pages_drop_nothing() {
        // More than a frame of keys, some long (a safe-boot board name, a
        // 20-digit count): every pair is on exactly one page, in order.
        let long: String = core::iter::repeat_n('x', 255).collect();
        let mut pairs: Vec<(String, InfoValue)> = Vec::new();
        pairs.push((String::from("board"), InfoValue::Text(long.clone())));
        for i in 0..40 {
            pairs.push((alloc::format!("key-number-{i}"), InfoValue::Num(i)));
        }
        pairs.push((String::from("repl-compile-ns"), InfoValue::Text("9".repeat(20))));
        pairs.push((String::from("installed-abi"), InfoValue::Text(long.clone())));
        let refs: Vec<(&str, InfoValue)> =
            pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let mut got = Vec::new();
        let mut pages = 0;
        for page in 0..INFO_PAGES_MAX {
            let p = encode_info_page(&refs, page);
            assert!(p.len() < MAX_PAYLOAD, "page {page}: {} bytes", p.len());
            if p.is_empty() {
                break;
            }
            pages += 1;
            got.extend(decode_info(&p));
        }
        assert!(pages >= 3, "{pages}");
        let want: Vec<(String, InfoValue)> = pairs.clone();
        assert_eq!(got, want);
        // A page past the end is empty; no pairs, no pages.
        assert!(encode_info_page(&refs, pages).is_empty());
        assert!(encode_info_page(&[], 0).is_empty());
        // A pair too big for any frame is left out, not the ones after it.
        let p = encode_info_page(
            &[
                (long.as_str(), InfoValue::Text(long.clone())),
                ("after", InfoValue::Num(1)),
            ],
            0,
        );
        assert_eq!(decode_info(&p), vec![(String::from("after"), InfoValue::Num(1))]);
    }

    #[test]
    fn writer_cuts_long_strings_at_char_boundaries() {
        let s: String = core::iter::repeat_n('é', 200).collect();
        let mut w = Writer::new();
        w.str(&s);
        let b = w.finish();
        assert_eq!(b[0] as usize, b.len() - 1);
        assert!(core::str::from_utf8(&b[1..]).is_ok());
        assert_eq!(b[0] % 2, 0);
    }

    #[test]
    fn build_id_depends_on_names() {
        let a = build_id(["&say", "Int"].into_iter());
        let b = build_id(["&say", "Int", "&new"].into_iter());
        assert_ne!(a, b);
        assert_eq!(a, build_id(["&say", "Int"].into_iter()));
    }
}

//! The board's side of the host link: plain-text console and framed mode,
//! the reply cache, and the output queues.
//!
//! [`Console`] turns transport bytes into [`Input`]s (typed lines, Ctrl-C,
//! tether requests, connection changes) and owns everything the runtime
//! sends: echo, banner and program output in plain mode; replies (cached
//! for retransmission) and polled output records in framed mode. It holds
//! no VM state, so the HAL adapter ([`crate::RtHal`]) can serve `POLL`
//! and `INTERRUPT` from inside a program's output call.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use port_common::line::{self, Event, LineEditor};
use port_common::proto::{
    self, cmd, job, kind, status, stream, FrameReader, PollReply, Received, Writer, MAX_ENCODED,
    MAX_PAYLOAD,
};

use crate::platform::Transport;

/// Longest physical line of the plain console (the REPL; ADR 0012).
pub const LINE_MAX: usize = 256;
/// Type-ahead kept while an input is compiled or runs.
pub const AHEAD_MAX: usize = 2048;
/// Framed-mode output waiting for `POLL` before a program's output call
/// blocks.
pub const OUT_MAX: usize = 4096;
/// Bytes waiting for the transport before plain output is dropped.
pub const TX_MAX: usize = 8192;
/// A plain-mode `0x00` starts a frame capture; it is abandoned after this
/// long without a complete frame (keystrokes typed meanwhile are lost).
pub const CAPTURE_US: u64 = 250_000;
/// A program's framed output call stops waiting for `POLL` after this
/// long and drops its oldest output instead (the host stopped polling).
pub const HOST_STALL_US: u64 = 2_000_000;
/// Discarding the rest of a paste ([`Console::start_discard`]) ends once
/// the link has been seen empty for this long.
pub const PASTE_QUIET_US: u64 = 100_000;

/// Console mode.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Mode {
    /// Plain text: echo, banner, program output as text.
    Plain,
    /// Tether frames only.
    Framed,
}

/// Something that arrived from the host.
pub enum Input {
    /// A tether request (not a repeat: repeats are answered from the cache).
    Request {
        /// [`cmd`] code.
        kind: u8,
        /// Sequence number to reply with.
        seq: u8,
        /// Payload.
        payload: Vec<u8>,
    },
    /// A line typed on the plain console (already echoed). The console
    /// then holds further input ([`Console::hold`]) until the runtime
    /// prints its next prompt ([`Console::release`]).
    Line(Vec<u8>),
    /// A line longer than [`LINE_MAX`]: refused whole (held like a line).
    LineTooLong,
    /// Ctrl-C typed on the plain console (also while input is held: what
    /// was typed ahead is discarded).
    CtrlC,
    /// Ctrl-D on an empty line.
    CtrlD,
    /// A host opened the port.
    Connected,
    /// The host closed the port.
    Disconnected,
}

/// The state `POLL` reports.
#[derive(Clone, Copy, Default)]
pub struct JobState {
    /// Current (or last) job id; 0 before the first.
    pub id: u16,
    /// True while the job runs.
    pub running: bool,
    /// [`proto::outcome`] once finished.
    pub outcome: u8,
    /// Exit status once finished.
    pub exit: u8,
    /// Standard-output bytes the job wrote (the REPL shows a line's value
    /// only when it printed nothing).
    pub stdout_bytes: usize,
}

/// The console (see the module docs).
pub struct Console {
    mode: Mode,
    reader: FrameReader,
    capture_since: Option<u64>,
    editor: LineEditor<LINE_MAX>,
    rx: [u8; 64],
    rx_pos: usize,
    rx_len: usize,
    tx: VecDeque<u8>,
    out: VecDeque<u8>,
    out_dropped: u32,
    /// Framed mode was left because the host went silent while a job ran:
    /// the job's output counts as dropped until the next frame, so a host
    /// that comes back to poll learns what it missed.
    lost_host: bool,
    last_seq: Option<u8>,
    last_reply: Vec<u8>,
    last_frame_us: u64,
    last_poll_us: u64,
    connected: bool,
    /// Plain output: the last byte written ended a line.
    at_line_start: bool,
    /// Plain input is held: a line was entered and the runtime has not
    /// prompted for the next one yet (it compiles or runs the input).
    /// Bytes typed meanwhile wait in `ahead`, unechoed, and are replayed
    /// through the editor after the next prompt, so a pasted session
    /// prints exactly as a typed one.
    hold: bool,
    ahead: VecDeque<u8>,
    /// The rest of a paste is being discarded (see
    /// [`start_discard`](Self::start_discard)).
    discarding: bool,
    /// While discarding: since when the link has been seen empty.
    empty_since: Option<u64>,
    /// Plain input bytes discarded since the last
    /// [`release`](Self::release) (an overflowing type-ahead, the rest of a
    /// paste after a limit error).
    discarded: usize,
    /// A host tool took over in the middle of a plain-text line: the next
    /// plain output starts a fresh line.
    resume_mid_line: bool,
    /// The host closed the port; what it sent before is still being read
    /// ([`Input::Disconnected`] follows once the link is empty).
    closing: bool,
    /// Set when type-ahead started while held (the runtime may explain
    /// that a program is running).
    pub ahead_started: bool,
    /// The job `POLL` reports.
    pub job: JobState,
    /// Set by `INTERRUPT` / Ctrl-C; the runtime stops the job between
    /// slices and clears it.
    pub interrupt: bool,
    /// The `HELLO` reply payload (after the status byte).
    pub hello: Vec<u8>,
}

impl Console {
    /// A console in plain mode. `connected` is the transport's state at
    /// boot (the banner is printed by the runtime).
    pub fn new(connected: bool) -> Console {
        Console {
            mode: Mode::Plain,
            reader: FrameReader::new(),
            capture_since: None,
            editor: LineEditor::new(),
            rx: [0; 64],
            rx_pos: 0,
            rx_len: 0,
            tx: VecDeque::new(),
            out: VecDeque::new(),
            out_dropped: 0,
            lost_host: false,
            last_seq: None,
            last_reply: Vec::new(),
            last_frame_us: 0,
            last_poll_us: 0,
            connected,
            at_line_start: true,
            hold: false,
            ahead: VecDeque::new(),
            discarding: false,
            empty_since: None,
            discarded: 0,
            resume_mid_line: false,
            closing: false,
            ahead_started: false,
            job: JobState::default(),
            interrupt: false,
            hello: Vec::new(),
        }
    }

    /// The current mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// True once a host tool has started talking: framed mode, or the
    /// `0x00` that starts its first frame.
    pub fn host_tool(&self) -> bool {
        self.mode == Mode::Framed || self.capture_since.is_some()
    }

    /// True while a host has the port open.
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Back to plain text because the host is done (BYE) or gone
    /// (disconnect). Output nobody fetched is discarded.
    pub fn leave_framed(&mut self) {
        if self.mode == Mode::Framed {
            self.enter_plain();
            self.out.clear();
            self.out_dropped = 0;
            self.lost_host = false;
        }
    }

    /// Back to plain text after [`proto::FRAMED_IDLE_US`] of host silence
    /// (the host may only be slow): queued output is dropped but counted,
    /// and so is what the job writes until the next frame, so the next
    /// `POLL` reports the loss instead of a clean `DONE`.
    fn lose_host(&mut self) {
        let mut i = 0;
        while i + 1 < self.out.len() {
            let n = self.out[i + 1] as usize;
            self.out_dropped = self.out_dropped.saturating_add(n as u32);
            i += 2 + n;
        }
        self.out.clear();
        self.lost_host = self.job.running || self.out_dropped > 0;
        self.enter_plain();
    }

    fn enter_plain(&mut self) {
        self.mode = Mode::Plain;
        self.reader.reset();
        // The terminal shows what it showed when the host tool took over:
        // a half-typed line (or a prompt) is ended before the next prompt.
        self.at_line_start = !core::mem::take(&mut self.resume_mid_line);
    }

    /// Holds plain input (see [`Input::Line`]): a job starts, or an input
    /// is being compiled.
    pub fn hold(&mut self) {
        self.hold = true;
    }

    /// True while plain input is held.
    pub fn held(&self) -> bool {
        self.hold
    }

    /// The runtime printed a prompt: typed-ahead bytes are replayed through
    /// the editor (echoed as if typed now). Returns how many input bytes
    /// were discarded since the last release (the type-ahead overflowed,
    /// or the rest of a paste followed a limit error); the runtime says so
    /// and drops its unfinished input, so nothing after the gap runs.
    pub fn release(&mut self) -> usize {
        self.hold = false;
        self.ahead_started = false;
        core::mem::take(&mut self.discarded)
    }

    /// Forgets half-typed input: the editor's line and the type-ahead (a
    /// host tool took over, the terminal went away or came back, Ctrl-C).
    /// The history stays.
    pub fn discard_input(&mut self) {
        self.editor.clear();
        self.ahead.clear();
        self.discarded = 0;
        self.discarding = false;
        self.empty_since = None;
    }

    /// Discards the rest of a paste: the type-ahead now, and every plain
    /// byte that arrives until the link has been seen empty for
    /// [`PASTE_QUIET_US`] (or Ctrl-C, or a host tool's `0x00`). Called
    /// when an input hits a limit (a line over [`LINE_MAX`], an input over
    /// the REPL's maximum) or the type-ahead overflows: the lines after
    /// the gap must not run on their own (the body of a half-pasted sub at
    /// top level, half a line joined to the next). The runtime holds its
    /// prompt back meanwhile ([`discarding`](Self::discarding)), so the
    /// next `> ` means the board reads input again.
    pub fn start_discard(&mut self) {
        self.discarded += self.ahead.len();
        self.ahead.clear();
        self.discarding = true;
        self.empty_since = None;
    }

    /// True while the rest of a paste is being discarded.
    pub fn discarding(&self) -> bool {
        self.discarding
    }

    /// The link had nothing to read at `now`: ends discarding after
    /// [`PASTE_QUIET_US`] of that. (Two empty polls that far apart: a
    /// gap in the bytes the board reads is not enough, as it reads nothing
    /// while it compiles or runs a line and the paste's rest waits in the
    /// transport.)
    fn quiet(&mut self, now: u64) {
        if !self.discarding {
            return;
        }
        match self.empty_since {
            None => self.empty_since = Some(now),
            Some(t) if now.saturating_sub(t) >= PASTE_QUIET_US => {
                self.discarding = false;
                self.empty_since = None;
            }
            Some(_) => {}
        }
    }

    /// A new session: the history goes too.
    pub fn forget_history(&mut self) {
        self.editor.forget();
    }

    /// A new job starts: earlier jobs' queued output and drop counts are
    /// forgotten.
    pub fn start_job_output(&mut self) {
        self.out.clear();
        self.out_dropped = 0;
        self.lost_host = false;
    }

    /// Reads the next input, or `None` when the transport has nothing
    /// more. Repeated requests are answered here from the reply cache and
    /// corrupted frames with a NAK.
    pub fn poll_input<T: Transport>(&mut self, tr: &mut T, now: u64) -> Option<Input> {
        let c = tr.connected();
        if c && !self.connected {
            self.connected = true;
            self.closing = false;
            // A new terminal starts with a clean line: nothing the old one
            // left unfinished reaches its first input (unechoed).
            self.rx_pos = self.rx_len;
            self.discard_input();
            return Some(Input::Connected);
        }
        if !c && self.connected {
            // The host closed the port. What it sent before is still read
            // and handled (a script's `printf 'bootsel\r' > PORT` closes
            // at once); once the link is empty the unfinished line is
            // dropped and the disconnect reported.
            self.connected = false;
            self.closing = true;
        }
        if self.mode == Mode::Framed
            && now.saturating_sub(self.last_frame_us) > proto::FRAMED_IDLE_US
            && !(tr.senses_disconnect() && (self.job.running || !self.out.is_empty()))
        {
            self.lose_host();
        }
        if let Some(t) = self.capture_since {
            if now.saturating_sub(t) > CAPTURE_US {
                self.capture_since = None;
                self.reader.reset();
            }
        }
        loop {
            if !self.hold && self.mode == Mode::Plain && self.capture_since.is_none() {
                if let Some(b) = self.ahead.pop_front() {
                    if let Some(input) = self.edit(b) {
                        return Some(input);
                    }
                    continue;
                }
            }
            if self.rx_pos == self.rx_len {
                self.rx_pos = 0;
                self.rx_len = tr.read(&mut self.rx);
                if self.rx_len == 0 {
                    self.quiet(now);
                    if self.closing {
                        self.closing = false;
                        self.leave_framed();
                        self.capture_since = None;
                        self.discard_input();
                        return Some(Input::Disconnected);
                    }
                    return None;
                }
            }
            let b = self.rx[self.rx_pos];
            self.rx_pos += 1;
            let plain = self.mode == Mode::Plain && self.capture_since.is_none();
            if plain && self.discarding {
                if b == 0x03 || b == 0 {
                    // Ctrl-C, or a host tool: handled as usual.
                    self.discarding = false;
                    self.empty_since = None;
                } else {
                    self.discarded += 1;
                    self.empty_since = None;
                    continue;
                }
            }
            if let Some(input) = self.byte(b, now) {
                return Some(input);
            }
        }
    }

    fn byte(&mut self, b: u8, now: u64) -> Option<Input> {
        if self.mode == Mode::Framed || self.capture_since.is_some() {
            return self.frame_byte(b, now);
        }
        if b == 0 {
            // A host tool: the next bytes are a frame.
            self.capture_since = Some(now);
            self.reader.reset();
            return None;
        }
        if self.hold || !self.ahead.is_empty() {
            if b == 0x03 {
                // Ctrl-C interrupts at once; what was typed ahead goes.
                self.ahead.clear();
                self.discarded = 0;
                if self.hold {
                    return Some(Input::CtrlC);
                }
                return self.edit(b);
            }
            if self.ahead.len() >= AHEAD_MAX {
                // A paste longer than the type-ahead: dropping only this
                // byte would join the lines around the gap; the whole
                // rest of the paste goes instead (only whole lines that
                // were typed before it ever run).
                self.discarded += 1;
                self.start_discard();
            } else {
                if self.ahead.is_empty() && self.hold {
                    self.ahead_started = true;
                }
                self.ahead.push_back(b);
            }
            return None;
        }
        self.edit(b)
    }

    /// One byte through the line editor (echoed).
    fn edit(&mut self, b: u8) -> Option<Input> {
        let before = self.tx.len();
        let tx = &mut self.tx;
        let ev = self
            .editor
            .feed(b, &mut |s: &[u8]| tx.extend(s.iter().copied()));
        if self.tx.len() != before {
            self.at_line_start = false;
        }

        match ev {
            Event::None => None,
            Event::Cancel => Some(Input::CtrlC),
            Event::Eof => Some(Input::CtrlD),
            Event::Enter => {
                self.push_tx(line::NEWLINE);
                self.at_line_start = true;
                self.hold = true;
                let too_long = self.editor.overflowed();
                let l = if too_long {
                    Vec::new()
                } else {
                    self.editor.line().to_vec()
                };
                self.editor.commit();
                Some(if too_long {
                    Input::LineTooLong
                } else {
                    Input::Line(l)
                })
            }
        }
    }

    fn frame_byte(&mut self, b: u8, now: u64) -> Option<Input> {
        let framed = self.mode == Mode::Framed;
        match self.reader.feed(b) {
            Received::Pending => {
                if !framed && self.reader.pending() > MAX_ENCODED {
                    self.capture_since = None;
                    self.reader.reset();
                }
                None
            }
            Received::Corrupt => {
                if framed {
                    self.push_tx(&proto::frame_bytes(kind::NAK, 0, &[]));
                }
                // In plain mode the delimiter that ended the noise may
                // start a real frame: keep capturing until the timeout.
                None
            }
            Received::Frame(f) => {
                if f.kind & 0x80 != 0 {
                    // One of our own frames echoed back: ignore.
                    return None;
                }
                self.capture_since = None;
                if self.mode == Mode::Plain {
                    // A host tool took over: half-typed input is moot.
                    // (Field by field: the frame borrows the reader.)
                    self.editor.clear();
                    self.ahead.clear();
                    self.discarded = 0;
                    self.discarding = false;
                    self.empty_since = None;
                    self.hold = false;
                    self.resume_mid_line = !self.at_line_start;
                }

                self.mode = Mode::Framed;
                self.lost_host = false;

                self.last_frame_us = now;
                if f.kind != cmd::HELLO
                    && Some(f.seq) == self.last_seq
                    && !self.last_reply.is_empty()
                {
                    let again = self.last_reply.clone();
                    self.push_tx(&[0]);
                    self.push_tx(&again);
                    return None;
                }
                Some(Input::Request {
                    kind: f.kind,
                    seq: f.seq,
                    payload: f.payload.to_vec(),
                })
            }
        }
    }

    /// Sends a reply and caches it for a repeated request.
    pub fn reply(&mut self, seq: u8, st: u8, payload: &[u8]) {
        let mut p = Vec::with_capacity(1 + payload.len());
        p.push(st);
        p.extend_from_slice(&payload[..payload.len().min(MAX_PAYLOAD - 1)]);
        let bytes = proto::frame_bytes(kind::RESP, seq, &p);
        self.push_tx(&[0]);
        self.push_tx(&bytes);
        self.last_seq = Some(seq);
        self.last_reply = bytes;
    }

    /// Replies OK with `payload`.
    pub fn ok(&mut self, seq: u8, payload: &[u8]) {
        self.reply(seq, status::OK, payload);
    }

    /// Replies with an error message.
    pub fn error(&mut self, seq: u8, msg: &str) {
        self.reply(seq, status::ERROR, msg.as_bytes());
    }

    /// Answers `POLL`: job state and as many whole output records as fit.
    pub fn reply_poll(&mut self, seq: u8, now: u64) {
        self.last_poll_us = now;
        let mut w = Writer::new();
        let mut body = Writer::new();
        if self.out_dropped > 0 {
            let mut msg = alloc::string::String::from("\n[");
            vm_core::numfmt::push_u64(&mut msg, u64::from(self.out_dropped));
            msg.push_str(" bytes of output dropped: the host did not poll]\n");
            body.u8(stream::STDERR)
                .u8(msg.len() as u8)
                .bytes(msg.as_bytes());
            self.out_dropped = 0;
        }
        let room = MAX_PAYLOAD - 1 - PollReply::LEN;
        while self.out.len() >= 2 {
            let n = 2 + self.out[1] as usize;
            if body.buf.len() + n > room {
                break;
            }
            body.buf.extend(self.out.drain(..n));
        }
        let finished = !self.job.running && self.out.is_empty();
        let state = if self.job.id == 0 {
            job::IDLE
        } else if finished {
            job::DONE
        } else {
            job::RUNNING
        };
        PollReply {
            job: self.job.id,
            state,
            outcome: self.job.outcome,
            exit: self.job.exit,
        }
        .encode(&mut w);
        w.bytes(&body.buf);
        let p = w.finish();
        self.ok(seq, &p);
    }

    /// Program output on `stream` (plain mode: text with CRLF line ends;
    /// framed mode: queued records). Returns false when the caller should
    /// wait before writing more: framed output is over [`OUT_MAX`] (wait
    /// for `POLL`), or plain output for a connected terminal is over
    /// [`TX_MAX`] (wait until the terminal has taken it: plain output is
    /// not dropped while someone reads it, ADR 0012).
    pub fn write_out(&mut self, st: u8, bytes: &[u8]) -> bool {
        if st == stream::STDOUT {
            self.job.stdout_bytes = self.job.stdout_bytes.saturating_add(bytes.len());
        }
        match self.mode {
            Mode::Plain => {
                if self.lost_host {
                    // Shown to a terminal, but lost to the tether host.
                    self.out_dropped = self.out_dropped.saturating_add(bytes.len() as u32);
                }
                // Queued whole (never dropped here): the caller waits for
                // the terminal to take it when the queue is over TX_MAX.
                for &b in bytes {
                    if b == b'\n' {
                        self.tx.extend(b"\r\n".iter().copied());
                    } else {
                        self.tx.push_back(b);
                    }
                }
                if let Some(&last) = bytes.last() {
                    self.at_line_start = last == b'\n';
                }
                !self.connected || self.tx.len() < TX_MAX
            }
            Mode::Framed => {
                for chunk in bytes.chunks(255) {
                    self.out.push_back(st);
                    self.out.push_back(chunk.len() as u8);
                    self.out.extend(chunk.iter().copied());
                }
                self.out.len() < OUT_MAX
            }
        }
    }

    /// Framed output is over [`OUT_MAX`], or plain output for a connected
    /// terminal over [`TX_MAX`].
    pub fn out_full(&self) -> bool {
        match self.mode {
            Mode::Framed => self.out.len() >= OUT_MAX,
            Mode::Plain => self.connected && self.tx.len() >= TX_MAX,
        }
    }

    /// Drops plain output a stalled terminal did not take (counted for the
    /// next prompt's notice).
    pub fn drop_plain_output(&mut self) -> usize {
        let n = self.tx.len();
        self.tx.clear();
        n
    }


    /// True when the host has not polled for [`HOST_STALL_US`].
    pub fn host_stalled(&self, now: u64) -> bool {
        now.saturating_sub(self.last_poll_us) > HOST_STALL_US
    }

    /// Drops the oldest output records until there is room again, counting
    /// the bytes for the next `POLL`.
    pub fn drop_oldest_output(&mut self) {
        while self.out.len() >= OUT_MAX / 2 && self.out.len() >= 2 {
            let n = (2 + self.out[1] as usize).min(self.out.len());
            self.out_dropped = self.out_dropped.saturating_add(n as u32 - 2);
            self.out.drain(..n);
        }
    }

    /// Marks the start of a poll period (a new job): a host that is about
    /// to poll is not "stalled" yet.
    pub fn touch_poll(&mut self, now: u64) {
        self.last_poll_us = now;
    }

    /// Plain text from the board itself (banner, messages). Ignored in
    /// framed mode.
    pub fn say(&mut self, text: &str) {
        if self.mode == Mode::Plain {
            for &b in text.as_bytes() {
                if b == b'\n' {
                    self.push_tx(b"\r\n");
                } else {
                    self.push_tx(&[b]);
                }
            }
            if let Some(&last) = text.as_bytes().last() {
                self.at_line_start = last == b'\n';
            }
        }
    }

    /// Starts a fresh line in plain mode if output left one open.
    pub fn end_line(&mut self) {
        if self.mode == Mode::Plain && !self.at_line_start {
            self.say("\n");
        }
    }

    /// Echo for a cancelled input line.
    pub fn echo_cancel(&mut self) {
        if self.mode == Mode::Plain {
            self.push_tx(line::CANCEL);
            self.at_line_start = true;
        }
    }

    fn push_tx(&mut self, bytes: &[u8]) {
        if self.tx.len() + bytes.len() > TX_MAX {
            if self.mode == Mode::Plain {
                // Nobody is reading plain output fast enough: drop it.
                return;
            }
            // Replies must not be lost; make room by dropping plain-mode
            // leftovers (framed mode sends only replies and NAKs).
            let excess = (self.tx.len() + bytes.len()).saturating_sub(TX_MAX);
            self.tx.drain(..excess.min(self.tx.len()));
        }
        self.tx.extend(bytes.iter().copied());
    }

    /// Bytes waiting for the transport.
    pub fn tx_pending(&self) -> usize {
        self.tx.len()
    }

    /// Hands queued bytes to the transport (as many as it takes).
    pub fn flush<T: Transport>(&mut self, tr: &mut T) {
        while !self.tx.is_empty() {
            let (a, _) = self.tx.as_slices();
            let n = tr.write(a);
            if n == 0 {
                return;
            }
            self.tx.drain(..n);
        }
    }

    /// Discards bytes that could not be sent while no host is connected.
    pub fn discard_tx_if_disconnected(&mut self) {
        if !self.connected {
            self.tx.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use port_common::proto::{frame_bytes, Reader};

    #[derive(Default)]
    struct Pipe {
        input: VecDeque<u8>,
        output: Vec<u8>,
        connected: bool,
        senses: bool,
    }

    impl Transport for Pipe {
        fn read(&mut self, buf: &mut [u8]) -> usize {
            let n = buf.len().min(self.input.len());
            for b in buf.iter_mut().take(n) {
                *b = self.input.pop_front().unwrap();
            }
            n
        }
        fn write(&mut self, buf: &[u8]) -> usize {
            self.output.extend_from_slice(buf);
            buf.len()
        }
        fn connected(&self) -> bool {
            self.connected
        }
        fn senses_disconnect(&self) -> bool {
            self.senses
        }
    }

    fn all(c: &mut Console, p: &mut Pipe, now: u64) -> Vec<Input> {
        let mut v = Vec::new();
        while let Some(i) = c.poll_input(p, now) {
            v.push(i);
        }
        c.flush(p);
        v
    }

    fn replies(bytes: &[u8]) -> Vec<(u8, u8, Vec<u8>)> {
        let mut r = FrameReader::new();
        let mut out = Vec::new();
        for &b in bytes {
            if let Received::Frame(f) = r.feed(b) {
                out.push((f.kind, f.seq, f.payload.to_vec()));
            }
        }
        out
    }

    #[test]
    fn plain_lines_echo_and_frames_switch_mode() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        p.input.extend(b"ab\x7fc\r\n");
        let got = all(&mut c, &mut p, 0);
        assert!(matches!(&got[..], [Input::Line(l)] if l == b"ac"));
        assert_eq!(p.output, b"ab\x08 \x08c\r\n");
        // After a 0x00, a frame is a request (not echoed).
        p.output.clear();
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::INFO, 9, b"x"));
        let got = all(&mut c, &mut p, 0);
        assert!(
            matches!(&got[..], [Input::Request { kind: cmd::INFO, seq: 9, payload }] if payload == b"x")
        );
        assert_eq!(c.mode(), Mode::Framed);
        assert!(p.output.is_empty(), "no echo of frame bytes");
        // Replies are cached: a repeat is answered without a new Input.
        c.ok(9, b"answer");
        c.flush(&mut p);
        let first = p.output.clone();
        p.output.clear();
        p.input.extend(frame_bytes(cmd::INFO, 9, b"x"));
        assert!(all(&mut c, &mut p, 0).is_empty());
        assert_eq!(p.output, first);
        assert_eq!(replies(&p.output)[0].2, b"\x00answer");
        // Noise gets a NAK.
        p.output.clear();
        p.input.extend(b"garbage\x00");
        assert!(all(&mut c, &mut p, 0).is_empty());
        assert_eq!(replies(&p.output), vec![(kind::NAK, 0, Vec::new())]);
        // Silence returns to plain text.
        assert!(all(&mut c, &mut p, proto::FRAMED_IDLE_US + 1).is_empty());
        assert_eq!(c.mode(), Mode::Plain);
        // Disconnect / connect edges.
        p.connected = false;
        assert!(matches!(c.poll_input(&mut p, 0), Some(Input::Disconnected)));
        p.connected = true;
        assert!(matches!(c.poll_input(&mut p, 0), Some(Input::Connected)));
    }

    #[test]
    fn capture_times_out_and_noise_keeps_capturing() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        p.input.extend(b"\x00junk");
        assert!(all(&mut c, &mut p, 0).is_empty());
        p.input.extend(b"hi\r");
        // Still capturing: no line yet.
        assert!(all(&mut c, &mut p, 10).is_empty());
        p.input.extend(b"ok\r");
        let got = all(&mut c, &mut p, CAPTURE_US + 20);
        assert!(matches!(&got[..], [Input::Line(l)] if l == b"ok"));
        // Noise then a frame, both after one 0x00.
        p.input.extend(b"\x00noise\x00");
        p.input.extend(frame_bytes(cmd::HELLO, 1, b""));
        let got = all(&mut c, &mut p, CAPTURE_US + 30);
        assert!(matches!(
            &got[..],
            [Input::Request {
                kind: cmd::HELLO,
                ..
            }]
        ));
    }

    #[test]
    fn poll_packs_records_and_reports_done_last() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::HELLO, 1, b""));
        all(&mut c, &mut p, 0);
        c.job = JobState {
            id: 4,
            running: true,
            ..JobState::default()
        };
        let big = [b'x'; 700];
        assert!(c.write_out(stream::STDOUT, &big));
        c.job.running = false;
        c.job.exit = 3;
        let mut seen = 0;
        let mut states = Vec::new();
        for seq in 2..10 {
            p.output.clear();
            c.reply_poll(seq, 0);
            c.flush(&mut p);
            let r = replies(&p.output);
            let (reply, recs) = PollReply::decode(&r[0].2[1..]).unwrap();
            for rec in recs {
                seen += rec.unwrap().1.len();
            }
            states.push(reply.state);
            if reply.state == job::DONE {
                assert_eq!(reply.exit, 3);
                break;
            }
        }
        assert_eq!(seen, 700);
        assert_eq!(states.last(), Some(&job::DONE));
        assert!(states[..states.len() - 1]
            .iter()
            .all(|&s| s == job::RUNNING));
        let _ = Reader::new(&[]);
    }

    /// Decodes a POLL reply: state and the records' text.
    fn poll(c: &mut Console, p: &mut Pipe, seq: u8, now: u64) -> (u8, alloc::string::String) {
        p.output.clear();
        c.reply_poll(seq, now);
        c.flush(p);
        let r = replies(&p.output);
        let (reply, recs) = PollReply::decode(&r[0].2[1..]).unwrap();
        let mut text = alloc::string::String::new();
        for rec in recs {
            text.push_str(core::str::from_utf8(rec.unwrap().1).unwrap());
        }
        (reply.state, text)
    }

    fn framed_console(senses: bool) -> (Console, Pipe) {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            senses,
            ..Pipe::default()
        };
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::HELLO, 1, b""));
        all(&mut c, &mut p, 0);
        c.job = JobState {
            id: 7,
            running: true,
            ..JobState::default()
        };
        (c, p)
    }

    /// A host silent for longer than FRAMED_IDLE_US (but not gone) loses
    /// output, and the next POLL says so instead of a clean DONE.
    #[test]
    fn output_lost_to_a_silent_host_is_reported() {
        let (mut c, mut p) = framed_console(false);
        assert!(c.write_out(stream::STDOUT, b"queued\n"));
        let t = proto::FRAMED_IDLE_US + 1;
        assert!(all(&mut c, &mut p, t).is_empty());
        assert_eq!(c.mode(), Mode::Plain);
        // The job goes on writing in plain mode, then ends.
        assert!(c.write_out(stream::STDOUT, b"plain 1\n"));
        assert!(c.write_out(stream::STDERR, b"plain 2\n"));
        c.job.running = false;
        // The host comes back.
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::POLL, 2, b""));
        let got = all(&mut c, &mut p, t + 10);
        assert!(matches!(
            &got[..],
            [Input::Request {
                kind: cmd::POLL,
                ..
            }]
        ));
        let (state, text) = poll(&mut c, &mut p, 2, t + 10);
        assert_eq!(state, job::DONE);
        assert_eq!(
            text,
            "\n[23 bytes of output dropped: the host did not poll]\n"
        );
        // Reported once; a new job starts clean.
        let (_, text) = poll(&mut c, &mut p, 3, t + 20);
        assert_eq!(text, "");
        c.write_out(stream::STDOUT, b"x");
        c.start_job_output();
        let (_, text) = poll(&mut c, &mut p, 4, t + 30);
        assert_eq!(text, "");
    }

    /// With a transport that senses disconnects (USB DTR), a running job
    /// keeps framed mode through host silence: nothing is lost.
    #[test]
    fn a_link_that_senses_disconnects_keeps_framed_mode_for_a_job() {
        let (mut c, mut p) = framed_console(true);
        assert!(c.write_out(stream::STDOUT, b"kept\n"));
        let t = proto::FRAMED_IDLE_US + 1;
        all(&mut c, &mut p, t);
        assert_eq!(c.mode(), Mode::Framed);
        assert!(c.write_out(stream::STDOUT, b"also kept\n"));
        c.job.running = false;
        let (state, text) = poll(&mut c, &mut p, 2, t);
        assert_eq!((state, text.as_str()), (job::DONE, "kept\nalso kept\n"));
        // Idle with nothing queued: back to plain text after the timeout.
        all(&mut c, &mut p, 3 * t);
        assert_eq!(c.mode(), Mode::Plain);
        // A real disconnect discards without a report (nobody to tell).
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::HELLO, 5, b""));
        all(&mut c, &mut p, 3 * t);
        c.job.running = true;
        c.write_out(stream::STDOUT, b"gone");
        p.connected = false;
        all(&mut c, &mut p, 3 * t);
        assert_eq!(c.mode(), Mode::Plain);
        p.connected = true;
        all(&mut c, &mut p, 3 * t);
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::POLL, 6, b""));
        all(&mut c, &mut p, 3 * t);
        let (_, text) = poll(&mut c, &mut p, 6, 3 * t);
        assert_eq!(text, "");
    }

    fn lines(got: &[Input]) -> Vec<Vec<u8>> {
        got.iter()
            .filter_map(|i| match i {
                Input::Line(l) => Some(l.clone()),
                _ => None,
            })
            .collect()
    }

    /// Typed ahead while an input is held: not echoed until the runtime
    /// prompts again, then replayed through the editor in order, so a paste
    /// prints like typing.
    #[test]
    fn type_ahead_waits_for_the_prompt() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        p.input.extend(b"say 1\rsay 2\rsay 3\r");
        let got = all(&mut c, &mut p, 0);
        assert_eq!(lines(&got), [b"say 1".to_vec()]);
        assert!(c.held());
        assert_eq!(p.output, b"say 1\r\n", "the rest is not echoed yet");
        // The runtime prints its prompt: the next line comes, echoed now.
        p.output.clear();
        assert_eq!(c.release(), 0);
        let got = all(&mut c, &mut p, 0);
        assert_eq!(lines(&got), [b"say 2".to_vec()]);
        assert_eq!(p.output, b"say 2\r\n");
        c.release();
        assert_eq!(lines(&all(&mut c, &mut p, 0)), [b"say 3".to_vec()]);
        c.release();
        assert!(all(&mut c, &mut p, 0).is_empty());
    }

    /// Ctrl-C while held interrupts at once and drops the type-ahead; a
    /// full type-ahead drops (and counts) the excess.
    #[test]
    fn ctrl_c_and_overflow_of_the_type_ahead() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        p.input.extend(b"loop {}\rsay 'late'\r\x03");
        let got = all(&mut c, &mut p, 0);
        assert!(matches!(&got[..], [Input::Line(_), Input::CtrlC]));
        c.release();
        assert!(all(&mut c, &mut p, 0).is_empty(), "the type-ahead was dropped");
        // Over AHEAD_MAX: the whole type-ahead goes, not only the excess.
        c.hold();
        p.input.extend(core::iter::repeat_n(b'x', AHEAD_MAX + 10));
        all(&mut c, &mut p, 0);
        assert!(c.ahead_started);
        assert!(c.discarding());
        assert_eq!(c.release(), AHEAD_MAX + 10);
        assert!(all(&mut c, &mut p, 0).is_empty(), "nothing is replayed");
    }

    /// A paste that overflows the type-ahead while lines are being run
    /// (the reviewers' 5.5 KB paste on a Pico 2 ran `say te"`, the start
    /// of one line joined to the end of a later one): only lines read
    /// before the overflow ever run, whole; everything after the gap is
    /// discarded until the link has been quiet, then typing works again.
    #[test]
    fn an_overflowing_paste_never_joins_lines() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        let mut paste = Vec::new();
        for n in 0..300 {
            paste.extend_from_slice(alloc::format!("say \"line {n} of the paste\"\r").as_bytes());
        }
        let mut got = Vec::new();
        let mut now = 0;
        // The board takes the paste in pieces while it runs each line.
        for chunk in paste.chunks(700) {
            p.input.extend(chunk.iter().copied());
            for i in all(&mut c, &mut p, now) {
                if let Input::Line(l) = i {
                    got.push(l);
                }
            }
            c.release();
            now += 1_000;
        }
        let total = got.len();
        assert!(total > 0 && total < 300, "{total} lines");
        for (n, l) in got.iter().enumerate() {
            assert_eq!(l, alloc::format!("say \"line {n} of the paste\"").as_bytes());
        }
        assert!(c.discarding());
        // More of the paste after a pause shorter than PASTE_QUIET_US is
        // still discarded...
        p.input.extend(b"say \"tail\"\r");
        now += PASTE_QUIET_US / 2;
        assert!(lines(&all(&mut c, &mut p, now)).is_empty());
        // ...and so is a burst that waited in the link while the board was
        // busy (seen empty once, but not for long enough).
        now += PASTE_QUIET_US * 3;
        p.input.extend(b"say \"late\"\r");
        assert!(lines(&all(&mut c, &mut p, now)).is_empty());
        // Quiet for long enough: typing works again.
        now += PASTE_QUIET_US;
        all(&mut c, &mut p, now);
        assert!(!c.discarding());
        p.input.extend(b"say 1\r");
        assert_eq!(lines(&all(&mut c, &mut p, now)), [b"say 1".to_vec()]);
    }

    /// `start_discard` (a limit error): the rest of a paste is dropped;
    /// Ctrl-C or a host tool's frame ends discarding at once.
    #[test]
    fn discarding_ends_with_ctrl_c_or_a_host_tool() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        c.hold();
        p.input.extend(b"  say 'body';\r}\r");
        all(&mut c, &mut p, 0);
        c.start_discard();
        p.input.extend(b"more\r");
        assert!(all(&mut c, &mut p, 0).is_empty());
        assert_eq!(c.release(), 21);
        p.input.extend(b"x\x03");
        assert!(matches!(&all(&mut c, &mut p, 1)[..], [Input::CtrlC]));
        assert!(!c.discarding());
        c.start_discard();
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::HELLO, 1, b""));
        let got = all(&mut c, &mut p, 2);
        assert!(matches!(&got[..], [Input::Request { kind: cmd::HELLO, .. }]));
    }

    /// An unfinished line an old terminal left (in the console's buffer
    /// and in the transport) never reaches the next terminal's first line:
    /// on a Pico 2, `say "stale` typed before closing the tty became
    /// `say "stalesay 4` after the next terminal typed `say 4`. Whole
    /// lines sent before the close are still input (`printf 'bootsel\r' >
    /// PORT` is how tools/run-hw reboots the board into BOOTSEL).
    #[test]
    fn a_new_terminal_starts_with_clean_input() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        p.input.extend(b"say \"sta");
        all(&mut c, &mut p, 0);
        // The terminal closes with more bytes on their way.
        p.input.extend(b"le");
        p.connected = false;
        let got = all(&mut c, &mut p, 0);
        assert!(matches!(&got[..], [Input::Disconnected]));
        // Bytes that come later (a race with the close) are dropped when
        // the next terminal connects.
        p.input.extend(b"xx");
        all(&mut c, &mut p, 0);
        p.connected = true;
        let got = all(&mut c, &mut p, 0);
        assert!(matches!(&got[..], [Input::Connected]));
        p.input.extend(b"say 4\r");
        assert_eq!(lines(&all(&mut c, &mut p, 0)), [b"say 4".to_vec()]);
        // A command written just before the port closes still runs.
        p.input.extend(b"\x03bootsel\r");
        p.connected = false;
        c.release();
        let got = all(&mut c, &mut p, 0);
        assert!(
            matches!(&got[..], [Input::CtrlC, Input::Line(l), Input::Disconnected] if l == b"bootsel"),
            "{} inputs",
            got.len()
        );
    }

    /// A host tool that takes over a half-typed line: when the console is
    /// plain again, its next output starts on a fresh line.
    #[test]
    fn a_takeover_mid_line_ends_the_line_afterwards() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        p.input.extend(b"say \"half");
        all(&mut c, &mut p, 0);
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::HELLO, 1, b""));
        all(&mut c, &mut p, 0);
        assert_eq!(c.mode(), Mode::Framed);
        c.leave_framed();
        p.output.clear();
        c.end_line();
        c.say("> ");
        c.flush(&mut p);
        assert_eq!(p.output, b"\r\n> ");
    }

    #[test]
    fn long_lines_and_ctrl_d() {
        let mut c = Console::new(true);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        p.input.extend(core::iter::repeat_n(b'y', LINE_MAX + 5));
        p.input.push_back(b'\r');
        let got = all(&mut c, &mut p, 0);
        assert!(matches!(&got[..], [Input::LineTooLong]));
        c.release();
        p.input.extend(b"\x04");
        assert!(matches!(&all(&mut c, &mut p, 0)[..], [Input::CtrlD]));
        // A host tool taking over drops a half-typed line.
        p.input.extend(b"half");
        all(&mut c, &mut p, 0);
        p.input.push_back(0);
        p.input.extend(frame_bytes(cmd::HELLO, 1, b""));
        all(&mut c, &mut p, 0);
        assert_eq!(c.mode(), Mode::Framed);
        c.leave_framed();
        p.input.extend(b"\r");
        assert_eq!(lines(&all(&mut c, &mut p, 0)), [Vec::<u8>::new()]);
    }

    /// Plain output is not dropped while a terminal is connected: the
    /// writer is told to wait (`out_full`) instead.
    #[test]
    fn plain_output_waits_instead_of_dropping() {
        let mut c = Console::new(true);
        let big = [b'z'; TX_MAX + 100];
        assert!(!c.write_out(stream::STDOUT, &big));
        assert!(c.out_full());
        assert_eq!(c.tx_pending(), TX_MAX + 100);
        let mut p = Pipe {
            connected: true,
            ..Pipe::default()
        };
        c.flush(&mut p);
        assert_eq!(p.output.len(), TX_MAX + 100);
        assert!(!c.out_full());
        // Nobody connected: output never waits.
        let mut d = Console::new(false);
        assert!(d.write_out(stream::STDOUT, &big));
    }
}

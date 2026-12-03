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

use port_common::line::{self, Key, LineEditor};
use port_common::proto::{
    self, cmd, job, kind, status, stream, FrameReader, PollReply, Received, Writer, MAX_ENCODED,
    MAX_PAYLOAD,
};

use crate::platform::Transport;

/// Longest plain-console input line.
pub const LINE_MAX: usize = 160;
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
    /// A line typed on the plain console (already echoed).
    Line(Vec<u8>),
    /// Ctrl-C typed on the plain console.
    CtrlC,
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
        self.at_line_start = true;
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
        if c != self.connected {
            self.connected = c;
            if !c {
                self.leave_framed();
                self.capture_since = None;
                self.editor.clear();
                return Some(Input::Disconnected);
            }
            return Some(Input::Connected);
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
            if self.rx_pos == self.rx_len {
                self.rx_pos = 0;
                self.rx_len = tr.read(&mut self.rx);
                if self.rx_len == 0 {
                    return None;
                }
            }
            let b = self.rx[self.rx_pos];
            self.rx_pos += 1;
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
        match self.editor.feed(b) {
            Key::Char(c) => self.push_tx(&[c]),
            Key::Erase => self.push_tx(line::ERASE),
            Key::Ignored => {}
            Key::Cancel => return Some(Input::CtrlC),
            Key::Enter => {
                self.push_tx(line::NEWLINE);
                self.at_line_start = true;
                let l = self.editor.line().to_vec();
                self.editor.clear();
                return Some(Input::Line(l));
            }
        }
        None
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
    /// framed mode: queued records). Returns false when framed output is
    /// over [`OUT_MAX`] and the caller should wait for `POLL`.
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
                for &b in bytes {
                    if b == b'\n' {
                        self.push_tx(b"\r\n");
                    } else {
                        self.push_tx(&[b]);
                    }
                }
                if let Some(&last) = bytes.last() {
                    self.at_line_start = last == b'\n';
                }
                true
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

    /// Framed output is over [`OUT_MAX`].
    pub fn out_full(&self) -> bool {
        self.out.len() >= OUT_MAX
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
}

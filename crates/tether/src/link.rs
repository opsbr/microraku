//! The reliable request/reply link (stop-and-wait ARQ) over a
//! [`HostTransport`]; the frame format is `port_common::proto`.
//!
//! Every request is sent as `0x00` + frame (the leading delimiter flushes
//! any partial frame or plain text on the board's side). The link waits for
//! the reply with the same sequence number; on a timeout, a NAK or a
//! corrupted frame it sends the same request again with the same sequence
//! number, which the board answers from its reply cache without executing
//! the request twice. Replies with another sequence number (late answers
//! to earlier retransmissions) are dropped.

use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use port_common::proto::{self, kind, FrameReader, Received};

use crate::transport::HostTransport;

/// Timeouts and retries.
#[derive(Clone, Copy, Debug)]
pub struct LinkConfig {
    /// How long to wait for a reply before sending the request again.
    pub timeout: Duration,
    /// How many times a request is sent again before giving up.
    pub retries: u32,
}

impl Default for LinkConfig {
    fn default() -> Self {
        LinkConfig {
            timeout: Duration::from_millis(1000),
            retries: 8,
        }
    }
}

/// Counters for diagnostics and tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct LinkStats {
    /// Requests sent (first transmissions).
    pub requests: u64,
    /// Retransmissions.
    pub retransmits: u64,
    /// NAKs received.
    pub naks: u64,
    /// Corrupted frames received.
    pub corrupt: u64,
    /// Replies dropped because their sequence number was stale.
    pub stale: u64,
}

/// Why a request failed.
#[derive(Debug)]
pub enum LinkError {
    /// The transport failed (unplugged, connection closed).
    Io(io::Error),
    /// No valid reply after every retry.
    NoReply {
        /// The request kind.
        kind: u8,
        /// Transmissions made.
        tries: u32,
    },
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LinkError::Io(e) => write!(f, "lost the board: {e}"),
            LinkError::NoReply { kind, tries } => write!(
                f,
                "the board did not answer (request 0x{kind:02x}, {tries} tries); is it running microraku firmware? (Ctrl-C it, reset it, or see docs/board.md)"
            ),
        }
    }
}

impl From<io::Error> for LinkError {
    fn from(e: io::Error) -> Self {
        LinkError::Io(e)
    }
}

enum Rx {
    Resp { seq: u8, payload: Vec<u8> },
    Nak,
    Corrupt,
}

/// A reply: status byte and the rest.
#[derive(Debug, Clone)]
pub struct Reply {
    /// `proto::status` code.
    pub status: u8,
    /// Payload after the status byte.
    pub payload: Vec<u8>,
}

/// The link.
pub struct Link<T: HostTransport> {
    t: T,
    seq: u8,
    reader: FrameReader,
    pending: VecDeque<Rx>,
    /// Settings.
    pub config: LinkConfig,
    /// Counters.
    pub stats: LinkStats,
}

impl<T: HostTransport> Link<T> {
    /// A link over `t`. The first sequence number is taken from the clock,
    /// so a board's reply cache from an earlier session does not match.
    pub fn new(t: T, config: LinkConfig) -> Link<T> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        Link {
            t,
            seq: (nanos >> 8) as u8,
            reader: FrameReader::new(),
            pending: VecDeque::new(),
            config,
            stats: LinkStats::default(),
        }
    }

    /// The transport.
    pub fn transport(&mut self) -> &mut T {
        &mut self.t
    }

    /// Sends a request and returns its reply (see the module docs).
    pub fn request(&mut self, kind_: u8, payload: &[u8]) -> Result<Reply, LinkError> {
        self.exchange(kind_, payload).map_err(|(e, _)| e)
    }

    /// [`request`](Self::request) for a request after which the board
    /// leaves (`RESET`): `Ok(None)` when the transport failed after the
    /// request was sent (the board reset before its reply reached us, and
    /// the port went away with it). A transport that fails before the
    /// request was sent, or a board that never answers while the port
    /// stays, is still an error.
    pub fn request_then_gone(
        &mut self,
        kind_: u8,
        payload: &[u8],
    ) -> Result<Option<Reply>, LinkError> {
        match self.exchange(kind_, payload) {
            Ok(r) => Ok(Some(r)),
            Err((LinkError::Io(_), true)) => Ok(None),
            Err((e, _)) => Err(e),
        }
    }

    /// [`request`](Self::request), and on an error whether the request
    /// had been sent at least once.
    fn exchange(&mut self, kind_: u8, payload: &[u8]) -> Result<Reply, (LinkError, bool)> {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        let mut frame = vec![0u8];
        frame.extend_from_slice(&proto::frame_bytes(kind_, seq, payload));
        self.stats.requests += 1;
        let tries = self.config.retries + 1;
        for attempt in 0..tries {
            if attempt > 0 {
                self.stats.retransmits += 1;
            }
            // A retransmission that fails comes after a request that was
            // sent.
            self.t
                .write_all(&frame)
                .map_err(|e| (LinkError::Io(e), attempt > 0))?;
            let deadline = Instant::now() + self.config.timeout;
            loop {
                match self.recv(deadline).map_err(|e| (e, true))? {
                    None => break,
                    Some(Rx::Nak) => {
                        self.stats.naks += 1;
                        break;
                    }
                    Some(Rx::Corrupt) => {
                        self.stats.corrupt += 1;
                        break;
                    }
                    Some(Rx::Resp { seq: s, payload }) if s == seq => {
                        let (status, rest) = match payload.split_first() {
                            Some((s, r)) => (*s, r.to_vec()),
                            None => (proto::status::BAD_REQUEST, Vec::new()),
                        };
                        return Ok(Reply {
                            status,
                            payload: rest,
                        });
                    }
                    Some(Rx::Resp { .. }) => self.stats.stale += 1,
                }
            }
        }
        Err((LinkError::NoReply { kind: kind_, tries }, true))
    }

    /// The next received frame event, or `None` at the deadline.
    fn recv(&mut self, deadline: Instant) -> Result<Option<Rx>, LinkError> {
        loop {
            if let Some(rx) = self.pending.pop_front() {
                return Ok(Some(rx));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let mut buf = [0u8; 1024];
            let n = self.t.read(&mut buf, deadline - now)?;
            for &b in &buf[..n] {
                match self.reader.feed(b) {
                    Received::Pending => {}
                    Received::Corrupt => self.pending.push_back(Rx::Corrupt),
                    Received::Frame(f) => match f.kind {
                        kind::RESP => self.pending.push_back(Rx::Resp {
                            seq: f.seq,
                            payload: f.payload.to_vec(),
                        }),
                        kind::NAK => self.pending.push_back(Rx::Nak),
                        // Our own requests echoed by a loopback: ignore.
                        _ => {}
                    },
                }
            }
        }
    }

    /// Sends raw bytes (a lone `0x00` to resynchronise).
    pub fn send_raw(&mut self, bytes: &[u8]) -> Result<(), LinkError> {
        Ok(self.t.write_all(bytes)?)
    }

    /// Discards whatever arrives for `d` (plain text before the handshake).
    pub fn drain(&mut self, d: Duration) -> Result<(), LinkError> {
        let end = Instant::now() + d;
        let mut buf = [0u8; 1024];
        while Instant::now() < end {
            let n = self.t.read(&mut buf, end - Instant::now())?;
            for &b in &buf[..n] {
                let _ = self.reader.feed(b);
            }
        }
        self.pending.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use port_common::proto::cmd;

    /// A board that never answers: writes succeed until `write_ok` of
    /// them happened, then fail (the port is gone); reads fail once
    /// `gone_after` writes happened (the tty hung up), else bring nothing.
    struct Silent {
        writes: u32,
        write_ok: u32,
        gone_after: Option<u32>,
    }

    impl Silent {
        fn new(write_ok: u32, gone_after: Option<u32>) -> Link<Silent> {
            let t = Silent {
                writes: 0,
                write_ok,
                gone_after,
            };
            let config = LinkConfig {
                timeout: Duration::from_millis(5),
                retries: 2,
            };
            Link::new(t, config)
        }
    }

    impl HostTransport for Silent {
        fn read(&mut self, _buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
            if self.gone_after.is_some_and(|n| self.writes >= n) {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "hung up"));
            }
            std::thread::sleep(timeout.min(Duration::from_millis(1)));
            Ok(0)
        }

        fn write_all(&mut self, _buf: &[u8]) -> io::Result<()> {
            if self.writes >= self.write_ok {
                return Err(io::Error::from_raw_os_error(5));
            }
            self.writes += 1;
            Ok(())
        }

        fn describe(&self) -> String {
            String::from("silent")
        }
    }

    #[test]
    fn a_port_gone_after_the_request_was_sent_ends_it() {
        // The tty hangs up while the reply is awaited (a board that reset
        // before its reply left it).
        let mut l = Silent::new(u32::MAX, Some(1));
        assert!(matches!(l.request_then_gone(cmd::RESET, &[]), Ok(None)));
        // The retransmission fails: the port went away meanwhile.
        let mut l = Silent::new(1, None);
        assert!(matches!(l.request_then_gone(cmd::RESET, &[]), Ok(None)));
        // Any other request: that is a lost board.
        let mut l = Silent::new(u32::MAX, Some(1));
        assert!(matches!(l.request(cmd::INFO, &[]), Err(LinkError::Io(_))));
    }

    #[test]
    fn no_answer_with_the_port_there_or_a_port_gone_first_is_an_error() {
        let mut l = Silent::new(u32::MAX, None);
        assert!(matches!(
            l.request_then_gone(cmd::RESET, &[]),
            Err(LinkError::NoReply { tries: 3, .. })
        ));
        let mut l = Silent::new(0, None);
        assert!(matches!(
            l.request_then_gone(cmd::RESET, &[]),
            Err(LinkError::Io(_))
        ));
    }
}

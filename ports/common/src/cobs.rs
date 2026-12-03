//! Consistent Overhead Byte Stuffing (COBS) with a `0x00` frame delimiter.
//!
//! COBS removes every zero byte from a frame at a cost of at most one byte
//! per 254, so `0x00` can delimit frames on a byte stream: a receiver that
//! joins mid-stream, or loses bytes to line noise, resynchronises at the next
//! zero. The tether protocol ([`crate::proto`]) frames every message this
//! way; plain console text never contains `0x00`, which is how the board
//! tells a frame from typed text.
//!
//! ```
//! use port_common::cobs::{encode, Decoder, Decoded};
//! let mut wire = Vec::new();
//! encode(&[1, 0, 2, 0], |b| wire.push(b));
//! wire.push(0);
//! assert!(!wire[..wire.len() - 1].contains(&0));
//! let mut dec = Decoder::<16>::new();
//! let mut out = None;
//! for &b in &wire {
//!     if let Decoded::Frame(f) = dec.feed(b) {
//!         out = Some(f.to_vec());
//!     }
//! }
//! assert_eq!(out.unwrap(), [1, 0, 2, 0]);
//! ```

/// The largest encoded size of `n` bytes, without the delimiter.
pub const fn max_encoded_len(n: usize) -> usize {
    n + n / 254 + 1
}

/// Encodes `src` (any bytes) and passes the encoded bytes, which contain no
/// zero, to `out`. The caller appends the `0x00` delimiter.
pub fn encode(src: &[u8], mut out: impl FnMut(u8)) {
    // Each group: a code byte (1 + number of non-zero bytes that follow,
    // 0xFF meaning 254 bytes and no implied zero), then those bytes.
    let mut start = 0;
    loop {
        let rest = &src[start..];
        let run = rest.iter().take(254).position(|&b| b == 0);
        match run {
            Some(n) => {
                out(n as u8 + 1);
                for &b in &rest[..n] {
                    out(b);
                }
                start += n + 1;
            }
            None => {
                let n = rest.len().min(254);
                out(n as u8 + 1);
                for &b in &rest[..n] {
                    out(b);
                }
                start += n;
                if n < 254 {
                    return;
                }
                // A full group of 254: if the data ended exactly here we
                // still need the final (empty) group only when the group
                // implied no zero, which 0xFF never does, so stop.
                if start == src.len() {
                    return;
                }
            }
        }
    }
}

/// What one input byte completed.
pub enum Decoded<'a> {
    /// Nothing yet.
    Pending,
    /// A whole frame, decoded.
    Frame(&'a [u8]),
    /// A delimiter ended something that is not a valid COBS frame (line
    /// noise, a truncated frame, or more than `N` bytes). It was discarded.
    Error,
}

/// A streaming COBS decoder holding at most `N` decoded bytes.
pub struct Decoder<const N: usize> {
    buf: [u8; N],
    len: usize,
    /// Data bytes left in the current group (0: the next byte is a code).
    remaining: u8,
    /// The current group's code (0 before the first code of a frame).
    code: u8,
    /// Set when the frame cannot be valid any more; cleared by a delimiter.
    bad: bool,
    /// Bytes received since the last delimiter.
    seen: usize,
}

impl<const N: usize> Default for Decoder<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Decoder<N> {
    /// An empty decoder, waiting for the first byte of a frame.
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
            remaining: 0,
            code: 0,
            bad: false,
            seen: 0,
        }
    }

    /// Forgets a partial frame.
    pub fn reset(&mut self) {
        self.len = 0;
        self.remaining = 0;
        self.code = 0;
        self.bad = false;
        self.seen = 0;
    }

    /// Bytes received since the last delimiter (a partial frame).
    pub fn pending(&self) -> usize {
        self.seen
    }

    fn push(&mut self, b: u8) {
        if self.len < N {
            self.buf[self.len] = b;
            self.len += 1;
        } else {
            self.bad = true;
        }
    }

    /// Feeds one byte of the stream.
    pub fn feed(&mut self, byte: u8) -> Decoded<'_> {
        if byte == 0 {
            let ok = !self.bad && self.remaining == 0 && self.code != 0;
            let len = self.len;
            let empty = self.seen == 0;
            self.len = 0;
            self.remaining = 0;
            self.code = 0;
            self.bad = false;
            self.seen = 0;
            if ok {
                return Decoded::Frame(&self.buf[..len]);
            }
            // Back-to-back delimiters are idle filler, not errors.
            return if empty {
                Decoded::Pending
            } else {
                Decoded::Error
            };
        }
        self.seen = self.seen.saturating_add(1);
        if self.bad {
            return Decoded::Pending;
        }
        if self.remaining == 0 {
            if self.code != 0 && self.code != 0xFF {
                self.push(0);
            }
            self.code = byte;
            self.remaining = byte - 1;
        } else {
            self.push(byte);
            self.remaining -= 1;
        }
        Decoded::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn enc(src: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        encode(src, |b| v.push(b));
        v
    }

    fn dec(wire: &[u8]) -> Vec<Result<Vec<u8>, ()>> {
        let mut d = Decoder::<1200>::new();
        let mut out = Vec::new();
        for &b in wire {
            match d.feed(b) {
                Decoded::Frame(f) => out.push(Ok(f.to_vec())),
                Decoded::Error => out.push(Err(())),
                Decoded::Pending => {}
            }
        }
        out
    }

    #[test]
    fn known_vectors() {
        assert_eq!(enc(&[]), [1]);
        assert_eq!(enc(&[0]), [1, 1]);
        assert_eq!(enc(&[0, 0]), [1, 1, 1]);
        assert_eq!(enc(&[0x11, 0x22, 0, 0x33]), [3, 0x11, 0x22, 2, 0x33]);
        assert_eq!(enc(&[0x11, 0x22, 0x33, 0x44]), [5, 0x11, 0x22, 0x33, 0x44]);
        let ff: Vec<u8> = (1..=254).collect();
        let mut want = std::vec![0xFF];
        want.extend_from_slice(&ff);
        assert_eq!(enc(&ff), want);
        let mut v255: Vec<u8> = (1..=254).collect();
        v255.push(0xAB);
        let mut want = std::vec![0xFF];
        want.extend(1..=254u8);
        want.extend_from_slice(&[2, 0xAB]);
        assert_eq!(enc(&v255), want);
    }

    #[test]
    fn round_trips_every_length_and_zero_pattern() {
        for len in 0..800usize {
            for pattern in 0..4u32 {
                let src: Vec<u8> = (0..len)
                    .map(|i| match pattern {
                        0 => 0,
                        1 => (i % 255 + 1) as u8,
                        2 => (i * 31 % 7) as u8,
                        _ => {
                            if i % 254 == 253 {
                                0
                            } else {
                                (i as u8) | 1
                            }
                        }
                    })
                    .collect();
                let mut wire = enc(&src);
                assert!(!wire.contains(&0));
                assert!(wire.len() <= max_encoded_len(len));
                wire.push(0);
                assert_eq!(dec(&wire), [Ok(src)], "len {len} pattern {pattern}");
            }
        }
    }

    #[test]
    fn resynchronises_after_garbage_and_truncation() {
        let mut wire = std::vec![b'h', b'i', b'\r', b'\n', 0, 0];
        let a = enc(&[1, 2, 3]);
        wire.extend_from_slice(&a[..2]); // truncated frame
        wire.push(0);
        let b = enc(&[9, 0, 9]);
        wire.extend_from_slice(&b);
        wire.push(0);
        let got = dec(&wire);
        // "hi\r\n" decodes as a (bogus but well-formed) frame, then the
        // truncated one is an error, then the good one.
        assert_eq!(got.len(), 3);
        assert!(got[1].is_err());
        assert_eq!(got[2], Ok(std::vec![9, 0, 9]));
    }

    #[test]
    fn oversized_frames_are_rejected() {
        let src = [7u8; 40];
        let mut wire = enc(&src);
        wire.push(0);
        let mut d = Decoder::<16>::new();
        let mut errors = 0;
        for &b in &wire {
            if let Decoded::Error = d.feed(b) {
                errors += 1;
            }
        }
        assert_eq!(errors, 1);
    }
}

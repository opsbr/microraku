//! The [`Console`] trait (test output, `say`, REPL input) and [`LineReader`].

use crate::error::HalError;

/// The program's text console: semihosting under QEMU, UART or USB CDC on a
/// board, a capture buffer or stdout on the host.
///
/// Test results (TAP) and `say` go through [`console_write`](Self::console_write);
/// the REPL reads through [`console_read`](Self::console_read), usually via a
/// [`LineReader`].
pub trait Console {
    /// Writes all of `bytes`. May block until the transport accepts them
    /// (unlike [`Uart::uart_write`](crate::Uart::uart_write), which never
    /// blocks); output is never silently dropped by the HAL itself.
    fn console_write(&mut self, bytes: &[u8]);

    /// Flushes buffered output, if the transport buffers.
    fn console_flush(&mut self) {}

    /// Copies already-received input bytes into `buf` and returns the count
    /// (possibly 0). Never blocks. Consoles without input return 0.
    fn console_read(&mut self, buf: &mut [u8]) -> usize {
        let _ = buf;
        0
    }

    /// When `enable`, arriving input pushes [`EventKind::ConsoleRx`] (source
    /// [`SourceId::console()`]) so [`Events::wait_for_event`] wakes for it:
    /// the REPL's idle loop and Ctrl-C during a `react` use this. The bytes
    /// themselves stay in the console's input buffer for
    /// [`console_read`](Self::console_read). Disabling removes queued
    /// `ConsoleRx` events. Consoles without input return
    /// [`HalError::Unsupported`].
    ///
    /// [`EventKind::ConsoleRx`]: crate::EventKind::ConsoleRx
    /// [`SourceId::console()`]: crate::SourceId::console
    /// [`Events::wait_for_event`]: crate::Events::wait_for_event
    fn console_listen(&mut self, enable: bool) -> Result<(), HalError> {
        let _ = enable;
        Err(HalError::Unsupported)
    }

    /// Writes a string.
    fn console_write_str(&mut self, s: &str) {
        self.console_write(s.as_bytes());
    }
}

/// Assembles console input into lines for the REPL, without allocating.
///
/// * A line ends at `\n`, `\r` or `\r\n` (the terminator is not included).
/// * Backspace (`0x08`) and DEL (`0x7F`) erase the previous UTF-8 character.
/// * Once a line exceeds `N` bytes, the rest of it is discarded and
///   [`overflowed`](Self::overflowed) is set until the line ends. The kept
///   prefix never ends in a partial UTF-8 character: a character cut by the
///   limit is dropped whole.
///
/// ```
/// use hal::LineReader;
/// let mut r: LineReader<16> = LineReader::new();
/// let mut done = false;
/// for &b in b"say 1x\x7f\r\n" {
///     done = r.feed(b);
///     if done { break; }
/// }
/// assert!(done);
/// assert_eq!(r.line(), b"say 1");
/// ```
pub struct LineReader<const N: usize> {
    buf: [u8; N],
    len: usize,
    complete: bool,
    overflowed: bool,
    /// The previous terminator was `\r`, so a following `\n` is swallowed.
    after_cr: bool,
}

impl<const N: usize> LineReader<N> {
    /// An empty reader.
    pub const fn new() -> Self {
        LineReader {
            buf: [0; N],
            len: 0,
            complete: false,
            overflowed: false,
            after_cr: false,
        }
    }

    /// Feeds one byte. Returns `true` when it completed a line; read it with
    /// [`line`](Self::line). The next `feed` starts a new line.
    pub fn feed(&mut self, byte: u8) -> bool {
        if self.complete {
            self.clear();
        }
        let after_cr = core::mem::replace(&mut self.after_cr, false);
        match byte {
            b'\n' if after_cr => false,
            b'\r' | b'\n' => {
                self.after_cr = byte == b'\r';
                self.complete = true;
                true
            }
            0x08 | 0x7F => {
                self.pop_char();
                false
            }
            _ if self.overflowed => false,
            _ if self.len < N => {
                self.buf[self.len] = byte;
                self.len += 1;
                false
            }
            _ => {
                self.overflowed = true;
                if is_continuation(byte) {
                    // The last character in the buffer is incomplete.
                    self.pop_char();
                }
                false
            }
        }
    }

    /// Removes the last UTF-8 character: continuation bytes, then the lead.
    fn pop_char(&mut self) {
        while self.len > 0 && is_continuation(self.buf[self.len - 1]) {
            self.len -= 1;
        }
        self.len = self.len.saturating_sub(1);
    }

    /// Reads from `console` without blocking until a line completes or input
    /// runs out. Returns the completed line, or `None` (partial input is kept
    /// for the next call).
    pub fn read_line<C: Console + ?Sized>(&mut self, console: &mut C) -> Option<&[u8]> {
        let mut byte = [0u8; 1];
        loop {
            if console.console_read(&mut byte) == 0 {
                return None;
            }
            if self.feed(byte[0]) {
                return Some(self.line());
            }
        }
    }

    /// The current line (complete or partial).
    pub fn line(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// `true` if the last [`feed`](Self::feed) completed the line.
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// `true` if bytes of the current line were discarded for lack of space.
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// Forgets the current line.
    pub fn clear(&mut self) {
        self.len = 0;
        self.complete = false;
        self.overflowed = false;
    }
}

impl<const N: usize> Default for LineReader<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// `true` for UTF-8 continuation bytes (`10xxxxxx`).
const fn is_continuation(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    fn lines<const N: usize>(input: &[u8]) -> Vec<Vec<u8>> {
        let mut r: LineReader<N> = LineReader::new();
        input
            .iter()
            .filter_map(|&b| {
                if r.feed(b) {
                    Some(r.line().to_vec())
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn terminators() {
        assert_eq!(
            lines::<8>(b"a\nb\rc\r\nd\n\ne"),
            [&b"a"[..], b"b", b"c", b"d", b""].map(<[u8]>::to_vec)
        );
    }

    #[test]
    fn crlf_is_one_terminator_but_lf_lf_is_two() {
        assert_eq!(lines::<8>(b"x\r\n\r\n").len(), 2);
        assert_eq!(lines::<8>(b"x\n\n").len(), 2);
        assert_eq!(lines::<8>(b"x\r\r").len(), 2);
    }

    #[test]
    fn backspace_erases_utf8_characters() {
        assert_eq!(lines::<16>("aé\x7f\n".as_bytes()), [b"a".to_vec()]);
        assert_eq!(lines::<16>("ab\x08\x08\x08c\n".as_bytes()), [b"c".to_vec()]);
        assert_eq!(
            lines::<16>("π→\x7f\n".as_bytes()),
            ["π".as_bytes().to_vec()]
        );
    }

    #[test]
    fn overflow_truncates_and_flags() {
        let mut r: LineReader<3> = LineReader::new();
        for &b in b"abcdef" {
            assert!(!r.feed(b));
        }
        assert!(r.overflowed());
        assert!(r.feed(b'\n'));
        assert_eq!(r.line(), b"abc");
        assert!(r.is_complete());
        // The next line starts clean.
        r.feed(b'z');
        assert!(!r.overflowed());
        assert!(!r.is_complete());
        assert_eq!(r.line(), b"z");
    }

    #[test]
    fn overflow_never_splits_a_utf8_character() {
        assert_eq!(lines::<2>("aé\n".as_bytes()), [b"a".to_vec()]);
        // A 3-byte character cut after 1 or 2 bytes.
        assert_eq!(lines::<2>("a→\n".as_bytes()), [b"a".to_vec()]);
        assert_eq!(lines::<3>("a→\n".as_bytes()), [b"a".to_vec()]);
        assert_eq!(lines::<4>("a→b\n".as_bytes()), ["a→".as_bytes().to_vec()]);
        // After the cut, later bytes (even ones that would fit) are dropped,
        // so the kept text is always a prefix of the input.
        let mut r: LineReader<2> = LineReader::new();
        for &b in "aéb".as_bytes() {
            r.feed(b);
        }
        assert!(r.overflowed());
        assert_eq!(r.line(), b"a");
        for l in [
            lines::<5>("añob→x\n".as_bytes()),
            lines::<7>("ππππ\n".as_bytes()),
        ] {
            assert!(core::str::from_utf8(&l[0]).is_ok());
        }
    }

    struct Script {
        input: Vec<u8>,
        pos: usize,
        out: Vec<u8>,
    }

    impl Console for Script {
        fn console_write(&mut self, bytes: &[u8]) {
            self.out.extend_from_slice(bytes);
        }
        fn console_read(&mut self, buf: &mut [u8]) -> usize {
            let n = buf.len().min(self.input.len() - self.pos);
            buf[..n].copy_from_slice(&self.input[self.pos..self.pos + n]);
            self.pos += n;
            n
        }
    }

    #[test]
    fn read_line_from_console() {
        let mut c = Script {
            input: b"1 + 1\r\nsay 2\npart".to_vec(),
            pos: 0,
            out: Vec::new(),
        };
        let mut r: LineReader<32> = LineReader::new();
        assert_eq!(r.read_line(&mut c), Some(&b"1 + 1"[..]));
        assert_eq!(r.read_line(&mut c), Some(&b"say 2"[..]));
        assert_eq!(r.read_line(&mut c), None);
        assert_eq!(r.line(), b"part");
        c.input.extend_from_slice(b"ial\n");
        let dynamic: &mut dyn Console = &mut c;
        assert_eq!(r.read_line(dynamic), Some(&b"partial"[..]));
        dynamic.console_write_str("ok");
        assert_eq!(dynamic.console_listen(true), Err(HalError::Unsupported));
        assert_eq!(c.out, b"ok");
    }
}

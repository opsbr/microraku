//! Byte-at-a-time line editor for serial consoles.
//!
//! A console port (USB CDC, UART) feeds every received byte to
//! [`LineEditor::feed`] and acts on the returned [`Key`]: echo it back, or
//! handle the completed line. It accepts `\r`, `\n` and `\r\n` as line ends
//! (terminal programs differ), backspace/DEL to erase, and Ctrl-C to discard
//! the line. It is the input half of the future tethered REPL.

/// What the console should do after one input byte.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Key {
    /// A byte was appended; echo it.
    Char(u8),
    /// The last byte was erased; echo [`ERASE`].
    Erase,
    /// A line is complete; echo [`NEWLINE`], then read [`LineEditor::line`]
    /// and call [`LineEditor::clear`].
    Enter,
    /// The line was discarded (Ctrl-C); echo [`CANCEL`].
    Cancel,
    /// Nothing to do: a control byte, the `\n` of a `\r\n` pair, erase on an
    /// empty line, or a byte that does not fit in the buffer.
    Ignored,
}

/// Echo for [`Key::Erase`]: back up, blank the cell, back up again.
pub const ERASE: &[u8] = b"\x08 \x08";
/// Echo for [`Key::Enter`].
pub const NEWLINE: &[u8] = b"\r\n";
/// Echo for [`Key::Cancel`].
pub const CANCEL: &[u8] = b"^C\r\n";

/// A fixed-capacity line buffer of `N` bytes.
pub struct LineEditor<const N: usize> {
    buf: [u8; N],
    len: usize,
    after_cr: bool,
}

impl<const N: usize> Default for LineEditor<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> LineEditor<N> {
    /// Creates an empty editor.
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
            after_cr: false,
        }
    }

    /// Processes one input byte.
    pub fn feed(&mut self, byte: u8) -> Key {
        let after_cr = core::mem::replace(&mut self.after_cr, byte == b'\r');
        match byte {
            b'\r' => Key::Enter,
            b'\n' if after_cr => Key::Ignored,
            b'\n' => Key::Enter,
            0x08 | 0x7F => {
                if self.len == 0 {
                    Key::Ignored
                } else {
                    self.len -= 1;
                    Key::Erase
                }
            }
            0x03 => {
                self.len = 0;
                Key::Cancel
            }
            // Printable ASCII and UTF-8 bytes; other control bytes are dropped.
            b if b < 0x20 => Key::Ignored,
            b => {
                if self.len == N {
                    Key::Ignored
                } else {
                    self.buf[self.len] = b;
                    self.len += 1;
                    Key::Char(b)
                }
            }
        }
    }

    /// The current line, without the line terminator.
    pub fn line(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Empties the buffer (after handling a completed line).
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn feed_all<const N: usize>(ed: &mut LineEditor<N>, input: &[u8]) -> Vec<Key> {
        input.iter().map(|&b| ed.feed(b)).collect()
    }

    #[test]
    fn collects_a_line() {
        let mut ed = LineEditor::<16>::new();
        let keys = feed_all(&mut ed, b"tap\r");
        assert_eq!(
            keys,
            [
                Key::Char(b't'),
                Key::Char(b'a'),
                Key::Char(b'p'),
                Key::Enter
            ]
        );
        assert_eq!(ed.line(), b"tap");
        ed.clear();
        assert_eq!(ed.line(), b"");
    }

    #[test]
    fn accepts_every_line_ending() {
        for ending in [&b"\r"[..], b"\n", b"\r\n"] {
            let mut ed = LineEditor::<16>::new();
            let keys = feed_all(&mut ed, ending);
            assert_eq!(keys.iter().filter(|&&k| k == Key::Enter).count(), 1);
        }
        // "\n\n" is two (empty) lines; "\r\n" is one.
        let mut ed = LineEditor::<16>::new();
        assert_eq!(feed_all(&mut ed, b"\n\n"), [Key::Enter, Key::Enter]);
        assert_eq!(feed_all(&mut ed, b"\r\n\r\n").len(), 4);
        assert_eq!(
            feed_all(&mut ed, b"\r\n\r\n")
                .iter()
                .filter(|&&k| k == Key::Enter)
                .count(),
            2
        );
    }

    #[test]
    fn erases() {
        let mut ed = LineEditor::<16>::new();
        let keys = feed_all(&mut ed, b"ab\x7f\x08\x08c");
        assert_eq!(
            keys,
            [
                Key::Char(b'a'),
                Key::Char(b'b'),
                Key::Erase,
                Key::Erase,
                Key::Ignored,
                Key::Char(b'c')
            ]
        );
        assert_eq!(ed.line(), b"c");
    }

    #[test]
    fn cancel_discards_line() {
        let mut ed = LineEditor::<16>::new();
        feed_all(&mut ed, b"oops");
        assert_eq!(ed.feed(0x03), Key::Cancel);
        assert_eq!(ed.line(), b"");
    }

    #[test]
    fn drops_control_bytes_and_overflow() {
        let mut ed = LineEditor::<4>::new();
        assert_eq!(ed.feed(0x1B), Key::Ignored);
        assert_eq!(ed.feed(b'\t'), Key::Ignored);
        feed_all(&mut ed, b"abcdef");
        assert_eq!(ed.line(), b"abcd");
        assert_eq!(ed.feed(b'\r'), Key::Enter);
    }

    #[test]
    fn keeps_utf8_bytes() {
        let mut ed = LineEditor::<16>::new();
        feed_all(&mut ed, "λ".as_bytes());
        assert_eq!(ed.line(), "λ".as_bytes());
    }
}

//! Byte-at-a-time line editor for serial consoles: the input side of the
//! board's standalone REPL (ADR 0012).
//!
//! A console feeds every received byte to [`LineEditor::feed`] together
//! with a sink for the echo, and acts on the returned [`Event`]. What it
//! understands:
//!
//! * printable ASCII and UTF-8 are inserted and echoed; a Tab is stored as
//!   a Tab (pasted string literals keep it) and echoed as a space;
//! * `\r`, `\n` and `\r\n` end a line (terminal programs differ);
//! * Backspace / DEL erase one character (a whole UTF-8 sequence);
//! * Ctrl-U erases the line; Ctrl-C discards it ([`Event::Cancel`]);
//!   Ctrl-D on an empty line is [`Event::Eof`] (ignored otherwise);
//! * Up / Down (`ESC [ A`, `ESC [ B`, or `ESC O A`/`B`) recall earlier
//!   lines from a small history ([`HISTORY_LINES`] lines, at most
//!   [`HISTORY_BYTES`] bytes); every other escape sequence (`ESC [` up to
//!   its final byte, `ESC O x`) is swallowed, so arrow keys never insert
//!   `[A`. An `ESC` followed by any other byte (Alt-key) drops the `ESC`;
//! * a line longer than `N` bytes is never cut silently: further bytes are
//!   refused (the echo rings the bell) and [`LineEditor::overflowed`] tells
//!   the console to reject the whole line;
//! * every other control byte is ignored.
//!
//! The history keeps physical lines (a multi-line input is recalled one
//! line at a time), so comments and heredocs come back exactly as typed.
//! Cursor movement inside a line is not supported (left/right are
//! swallowed).

use alloc::boxed::Box;
use alloc::collections::VecDeque;

/// What the console should do after one input byte (the echo has already
/// gone to the sink).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Event {
    /// Nothing more (the byte was inserted, erased, recalled or ignored).
    None,
    /// A line is complete; echo [`NEWLINE`], read [`LineEditor::line`]
    /// (and [`LineEditor::overflowed`]), then call [`LineEditor::commit`].
    Enter,
    /// Ctrl-C: the line was discarded; echo [`CANCEL`].
    Cancel,
    /// Ctrl-D on an empty line.
    Eof,
}

/// Echo for an erased character: back up, blank the cell, back up again.
pub const ERASE: &[u8] = b"\x08 \x08";
/// Echo for [`Event::Enter`].
pub const NEWLINE: &[u8] = b"\r\n";
/// Echo for [`Event::Cancel`].
pub const CANCEL: &[u8] = b"^C\r\n";
/// Echo for a byte that does not fit in the line (the terminal bell).
pub const BELL: &[u8] = b"\x07";
/// Lines the history keeps.
pub const HISTORY_LINES: usize = 8;
/// Bytes the history keeps at most.
pub const HISTORY_BYTES: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Esc {
    /// Not in an escape sequence.
    No,
    /// After `ESC`.
    Start,
    /// After `ESC [`: parameters until a final byte (0x40..=0x7E).
    Csi,
    /// After `ESC O`: one more byte.
    Ss3,
}

/// A fixed-capacity line buffer of `N` bytes with a history.
pub struct LineEditor<const N: usize> {
    buf: [u8; N],
    len: usize,
    after_cr: bool,
    overflow: bool,
    esc: Esc,
    history: VecDeque<Box<[u8]>>,
    history_bytes: usize,
    /// The history entry shown, while browsing it with Up/Down.
    recall: Option<usize>,
}

impl<const N: usize> Default for LineEditor<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> LineEditor<N> {
    /// Creates an empty editor with an empty history.
    pub const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
            after_cr: false,
            overflow: false,
            esc: Esc::No,
            history: VecDeque::new(),
            history_bytes: 0,
            recall: None,
        }
    }

    /// Processes one input byte; the echo goes to `echo`.
    pub fn feed(&mut self, byte: u8, echo: &mut dyn FnMut(&[u8])) -> Event {
        let after_cr = core::mem::replace(&mut self.after_cr, byte == b'\r');
        match self.esc {
            Esc::No => {}
            Esc::Start => {
                self.esc = match byte {
                    b'[' => Esc::Csi,
                    b'O' => Esc::Ss3,
                    // Alt-key: drop the ESC, take the byte as typed.
                    _ => {
                        self.esc = Esc::No;
                        return self.feed(byte, echo);
                    }
                };
                return Event::None;
            }
            Esc::Csi => {
                if (0x40..=0x7E).contains(&byte) {
                    self.esc = Esc::No;
                    self.arrow(byte, echo);
                } else if !(0x20..=0x3F).contains(&byte) {
                    // Not a CSI byte: give up on the sequence.
                    self.esc = Esc::No;
                }
                return Event::None;
            }
            Esc::Ss3 => {
                self.esc = Esc::No;
                self.arrow(byte, echo);
                return Event::None;
            }
        }
        match byte {
            b'\r' => Event::Enter,
            b'\n' if after_cr => Event::None,
            b'\n' => Event::Enter,
            0x08 | 0x7F => {
                if self.erase_char() {
                    echo(ERASE);
                }
                Event::None
            }
            0x03 => {
                self.len = 0;
                self.overflow = false;
                self.recall = None;
                Event::Cancel
            }
            0x04 => {
                if self.len == 0 {
                    Event::Eof
                } else {
                    Event::None
                }
            }
            0x15 => {
                self.erase_line(echo);
                Event::None
            }
            0x1B => {
                self.esc = Esc::Start;
                Event::None
            }
            b'\t' => {
                if self.insert(b'\t') {
                    echo(b" ");
                } else {
                    echo(BELL);
                }
                Event::None
            }
            // Printable ASCII and UTF-8 bytes; other control bytes are dropped.
            b if b < 0x20 => Event::None,
            b => {
                if self.insert(b) {
                    echo(&[b]);
                } else {
                    echo(BELL);
                }
                Event::None
            }
        }
    }

    fn insert(&mut self, b: u8) -> bool {
        if self.overflow || self.len == N {
            self.overflow = true;
            return false;
        }
        self.buf[self.len] = b;
        self.len += 1;
        true
    }

    /// Erases the last character (all bytes of a UTF-8 sequence); false on
    /// an empty line.
    fn erase_char(&mut self) -> bool {
        if self.len == 0 {
            return false;
        }
        self.len -= 1;
        while self.len > 0 && self.buf[self.len] & 0xC0 == 0x80 {
            self.len -= 1;
        }
        self.overflow = false;
        true
    }

    fn erase_line(&mut self, echo: &mut dyn FnMut(&[u8])) {
        while self.erase_char() {
            echo(ERASE);
        }
        self.overflow = false;
    }

    /// Up (`A`) and Down (`B`) browse the history; other final bytes
    /// (left, right, function keys) do nothing.
    fn arrow(&mut self, key: u8, echo: &mut dyn FnMut(&[u8])) {
        let n = self.history.len();
        let next = match (key, self.recall) {
            (b'A', None) if n > 0 => Some(n - 1),
            (b'A', Some(i)) => Some(i.saturating_sub(1)),
            (b'B', Some(i)) if i + 1 < n => Some(i + 1),
            (b'B', Some(_)) => None,
            _ => return,
        };
        if next == self.recall && next.is_some() {
            return;
        }
        self.erase_line(echo);
        self.recall = next;
        if let Some(i) = next {
            let line = &self.history[i];
            let k = line.len().min(N);
            self.buf[..k].copy_from_slice(&line[..k]);
            self.len = k;
            for &b in &line[..k] {
                echo(if b == b'\t' { b" " } else { core::slice::from_ref(&b) });
            }
        }
    }

    /// The current line, without the line terminator.
    pub fn line(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// True when bytes were refused because the line was full: the console
    /// must reject the line instead of using what fitted.
    pub fn overflowed(&self) -> bool {
        self.overflow
    }

    /// After [`Event::Enter`]: remembers the line in the history (unless it
    /// is empty, too long, or the same as the newest entry) and clears it.
    pub fn commit(&mut self) {
        let line = &self.buf[..self.len];
        let fresh = !line.is_empty()
            && !self.overflow
            && line.len() <= HISTORY_BYTES
            && self.history.back().is_none_or(|l| **l != *line);
        if fresh {
            while self.history.len() >= HISTORY_LINES
                || (!self.history.is_empty() && self.history_bytes + line.len() > HISTORY_BYTES)
            {
                if let Some(old) = self.history.pop_front() {
                    self.history_bytes -= old.len();
                }
            }
            self.history_bytes += line.len();
            self.history.push_back(Box::from(line));
        }
        self.clear();
    }

    /// Empties the line (the history stays).
    pub fn clear(&mut self) {
        self.len = 0;
        self.overflow = false;
        self.recall = None;
        self.esc = Esc::No;
    }

    /// Forgets the history too (a new session).
    pub fn forget(&mut self) {
        self.clear();
        self.history.clear();
        self.history_bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// Feeds `input`; returns the events (without `None`) and the echo.
    fn feed_all<const N: usize>(ed: &mut LineEditor<N>, input: &[u8]) -> (Vec<Event>, Vec<u8>) {
        let mut echo = Vec::new();
        let mut ev = Vec::new();
        for &b in input {
            let e = ed.feed(b, &mut |s: &[u8]| echo.extend_from_slice(s));
            if e != Event::None {
                ev.push(e);
            }
        }
        (ev, echo)
    }

    #[test]
    fn collects_a_line() {
        let mut ed = LineEditor::<16>::new();
        let (ev, echo) = feed_all(&mut ed, b"tap\r");
        assert_eq!(ev, [Event::Enter]);
        assert_eq!(echo, b"tap");
        assert_eq!(ed.line(), b"tap");
        ed.commit();
        assert_eq!(ed.line(), b"");
    }

    #[test]
    fn accepts_every_line_ending() {
        for ending in [&b"\r"[..], b"\n", b"\r\n"] {
            let mut ed = LineEditor::<16>::new();
            assert_eq!(feed_all(&mut ed, ending).0, [Event::Enter]);
        }
        // "\n\n" is two (empty) lines; "\r\n\r\n" two as well.
        let mut ed = LineEditor::<16>::new();
        assert_eq!(feed_all(&mut ed, b"\n\n").0, [Event::Enter, Event::Enter]);
        assert_eq!(feed_all(&mut ed, b"\r\n\r\n").0.len(), 2);
    }

    #[test]
    fn erases_whole_characters() {
        let mut ed = LineEditor::<16>::new();
        let (_, echo) = feed_all(&mut ed, b"ab\x7f\x08\x08c");
        assert_eq!(ed.line(), b"c");
        assert_eq!(echo, b"ab\x08 \x08\x08 \x08c");
        // A multi-byte character goes in one erase, not one byte.
        let mut ed = LineEditor::<16>::new();
        feed_all(&mut ed, "aπ≠".as_bytes());
        feed_all(&mut ed, b"\x7f");
        assert_eq!(ed.line(), "aπ".as_bytes());
        let (_, echo) = feed_all(&mut ed, b"\x7f");
        assert_eq!(ed.line(), b"a");
        assert_eq!(echo, ERASE);
        assert!(core::str::from_utf8(ed.line()).is_ok());
    }

    #[test]
    fn ctrl_keys() {
        let mut ed = LineEditor::<16>::new();
        feed_all(&mut ed, b"oops");
        assert_eq!(feed_all(&mut ed, b"\x03").0, [Event::Cancel]);
        assert_eq!(ed.line(), b"");
        // Ctrl-U erases the line visibly.
        let (_, echo) = feed_all(&mut ed, b"abc\x15");
        assert_eq!(ed.line(), b"");
        assert_eq!(&echo[3..], b"\x08 \x08\x08 \x08\x08 \x08");
        // Ctrl-D only on an empty line.
        assert_eq!(feed_all(&mut ed, b"x\x04").0, []);
        feed_all(&mut ed, b"\x7f");
        assert_eq!(feed_all(&mut ed, b"\x04").0, [Event::Eof]);
    }

    #[test]
    fn tab_is_kept_and_echoed_as_a_space() {
        let mut ed = LineEditor::<16>::new();
        let (_, echo) = feed_all(&mut ed, b"\"a\tb\"");
        assert_eq!(ed.line(), b"\"a\tb\"");
        assert_eq!(echo, b"\"a b\"");
    }

    #[test]
    fn escape_sequences_are_swallowed() {
        let mut ed = LineEditor::<16>::new();
        // Left, right, Home, F5, Delete: nothing is inserted.
        let (_, echo) = feed_all(&mut ed, b"a\x1b[D\x1b[C\x1b[H\x1b[15~\x1b[3~b\x1bOPc");
        assert_eq!(ed.line(), b"abc");
        assert_eq!(echo, b"abc");
        // Alt-x: the ESC is dropped, the x is typed.
        feed_all(&mut ed, b"\x1bx");
        assert_eq!(ed.line(), b"abcx");
    }

    #[test]
    fn history_recalls_physical_lines() {
        let mut ed = LineEditor::<32>::new();
        for l in [&b"one"[..], b"two", b"two", b"", b"three"] {
            feed_all(&mut ed, l);
            feed_all(&mut ed, b"\r");
            ed.commit();
        }
        // Up: newest first; duplicates and empty lines are not kept.
        feed_all(&mut ed, b"\x1b[A");
        assert_eq!(ed.line(), b"three");
        feed_all(&mut ed, b"\x1b[A");
        assert_eq!(ed.line(), b"two");
        feed_all(&mut ed, b"\x1bOA\x1b[A\x1b[A");
        assert_eq!(ed.line(), b"one");
        // Down goes back; past the newest the line is empty again.
        let (_, echo) = feed_all(&mut ed, b"\x1b[B");
        assert_eq!(ed.line(), b"two");
        assert_eq!(echo, b"\x08 \x08\x08 \x08\x08 \x08two");
        feed_all(&mut ed, b"\x1b[B\x1b[B");
        assert_eq!(ed.line(), b"");
        // Recalled text can be edited and entered.
        feed_all(&mut ed, b"\x1b[A\x7f\x7f\x7f\x7f\x7fTHREE\r");
        assert_eq!(ed.line(), b"THREE");
    }

    #[test]
    fn history_is_bounded() {
        let mut ed = LineEditor::<300>::new();
        for i in 0..20u8 {
            feed_all(&mut ed, &[b'a' + i]);
            ed.commit();
        }
        assert_eq!(ed.history.len(), HISTORY_LINES);
        let long = [b'x'; 300];
        for _ in 0..5 {
            feed_all(&mut ed, &long);
            ed.commit();
            feed_all(&mut ed, b"y");
            ed.commit();
        }
        assert!(ed.history_bytes <= HISTORY_BYTES);
        ed.forget();
        feed_all(&mut ed, b"\x1b[A");
        assert_eq!(ed.line(), b"");
    }

    #[test]
    fn overflow_is_flagged_not_cut() {
        let mut ed = LineEditor::<4>::new();
        assert_eq!(feed_all(&mut ed, &[0x01, 0x1f]).0, []);
        let (ev, echo) = feed_all(&mut ed, b"abcdef\r");
        assert_eq!(ev, [Event::Enter]);
        assert!(ed.overflowed());
        assert_eq!(echo, b"abcd\x07\x07");
        ed.commit();
        assert!(!ed.overflowed());
        // An overflowed line is not remembered.
        feed_all(&mut ed, b"\x1b[A");
        assert_eq!(ed.line(), b"");
    }

    #[test]
    fn keeps_utf8_bytes() {
        let mut ed = LineEditor::<16>::new();
        feed_all(&mut ed, "λ".as_bytes());
        assert_eq!(ed.line(), "λ".as_bytes());
    }
}

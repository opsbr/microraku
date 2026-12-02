//! Streaming comparison of a program's output with the expected output.
//!
//! A port feeds every byte the program writes to [`OutputCheck::feed`] as it
//! is written, so the output never has to be buffered (RAM is the scarce
//! resource on a board). The check remembers the first differing byte and
//! the line of actual output around it, which is all a TAP diagnostic needs:
//!
//! ```text
//! #   output differs from the host at line 3:
//! #     host: ok 3 - push
//! #     here: not ok 3 - push
//! ```

/// Bytes of the differing output line kept for the diagnostic.
pub const LINE_CAP: usize = 120;

/// Compares output, fed in pieces, with an expected byte string.
pub struct OutputCheck<'a> {
    expected: &'a [u8],
    /// Bytes received so far.
    seen: usize,
    /// Offset of the first byte that differs (or that the expected output
    /// does not have).
    mismatch: Option<usize>,
    /// The current line of actual output (up to [`LINE_CAP`] bytes); frozen
    /// once the line holding the mismatch is complete.
    line: [u8; LINE_CAP],
    line_len: usize,
    line_truncated: bool,
    frozen: bool,
}

/// The outcome of a comparison.
pub enum Verdict<'a> {
    /// The output was exactly the expected bytes.
    Same,
    /// It was not.
    Differs(Difference<'a>),
}

/// Where and how the output first differed.
pub struct Difference<'a> {
    /// 1-based line number of the first difference.
    pub line: usize,
    /// Byte offset of the first difference.
    pub offset: usize,
    /// The expected line at that point (without its newline); `None` when
    /// the expected output had already ended.
    pub expected: Option<&'a [u8]>,
    /// The actual line at that point (without its newline, possibly cut to
    /// [`LINE_CAP`] bytes); `None` when the actual output had already ended.
    pub got: Option<&'a [u8]>,
    /// True when `got` was cut to [`LINE_CAP`] bytes.
    pub got_truncated: bool,
    /// Total bytes of actual output.
    pub got_bytes: usize,
}

impl<'a> OutputCheck<'a> {
    /// A check against `expected`.
    pub const fn new(expected: &'a [u8]) -> Self {
        Self {
            expected,
            seen: 0,
            mismatch: None,
            line: [0; LINE_CAP],
            line_len: 0,
            line_truncated: false,
            frozen: false,
        }
    }

    /// Feeds the next piece of output.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            let at = self.seen;
            self.seen += 1;
            if self.mismatch.is_none() && self.expected.get(at) != Some(&b) {
                self.mismatch = Some(at);
            }
            if self.frozen {
                continue;
            }
            if b == b'\n' {
                if self.mismatch.is_some() {
                    self.frozen = true;
                } else {
                    self.line_len = 0;
                    self.line_truncated = false;
                }
            } else if self.line_len < LINE_CAP {
                self.line[self.line_len] = b;
                self.line_len += 1;
            } else {
                self.line_truncated = true;
            }
        }
    }

    /// Bytes fed so far.
    pub const fn bytes_seen(&self) -> usize {
        self.seen
    }

    /// True while the output matches the expected output so far.
    pub const fn on_track(&self) -> bool {
        self.mismatch.is_none()
    }

    /// The verdict, once the program has finished writing.
    pub fn verdict(&self) -> Verdict<'_> {
        let offset = match self.mismatch {
            Some(at) => at,
            None if self.seen == self.expected.len() => return Verdict::Same,
            // Output ended early: the difference is where it stopped.
            None => self.seen,
        };
        let line_start = self.expected[..offset.min(self.expected.len())]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        let line = 1 + self.expected[..line_start]
            .iter()
            .filter(|&&b| b == b'\n')
            .count();
        let expected = (line_start < self.expected.len()).then(|| {
            let rest = &self.expected[line_start..];
            let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
            &rest[..end]
        });
        // The actual output ended exactly at a line boundary: nothing to show.
        let ended = self.mismatch.is_none() && self.line_len == 0 && !self.line_truncated;
        Verdict::Differs(Difference {
            line,
            offset,
            expected,
            got: (!ended).then_some(&self.line[..self.line_len]),
            got_truncated: self.line_truncated,
            got_bytes: self.seen,
        })
    }
}

/// The longest prefix of `bytes` that is valid UTF-8 (a cut line may end in
/// the middle of a character).
pub fn utf8_prefix(bytes: &[u8]) -> &str {
    match core::str::from_utf8(bytes) {
        Ok(s) => s,
        // `valid_up_to` is a char boundary, so the second parse cannot fail.
        Err(e) => core::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or(""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// `((line, offset), expected line, got line)`, all `None` when the same.
    type Outcome = (Option<(usize, usize)>, Option<Vec<u8>>, Option<Vec<u8>>);

    fn check(expected: &[u8], pieces: &[&[u8]]) -> Outcome {
        let mut c = OutputCheck::new(expected);
        for p in pieces {
            c.feed(p);
        }
        match c.verdict() {
            Verdict::Same => (None, None, None),
            Verdict::Differs(d) => (
                Some((d.line, d.offset)),
                d.expected.map(<[u8]>::to_vec),
                d.got.map(<[u8]>::to_vec),
            ),
        }
    }

    #[test]
    fn same_output_in_any_pieces() {
        let exp = b"hello\nworld\n";
        assert!(check(exp, &[b"hello\nworld\n"]).0.is_none());
        assert!(check(exp, &[b"he", b"llo\nwo", b"", b"rld\n"]).0.is_none());
        assert!(check(b"", &[]).0.is_none());
        assert!(check(b"no newline", &[b"no ", b"newline"]).0.is_none());
    }

    #[test]
    fn reports_first_differing_line() {
        let (at, exp, got) = check(
            b"ok 1\nok 2 - push\nok 3\n",
            &[b"ok 1\nnot ok 2 - push\nok 3\n"],
        );
        assert_eq!(at, Some((2, 5)));
        assert_eq!(exp.as_deref(), Some(&b"ok 2 - push"[..]));
        assert_eq!(got.as_deref(), Some(&b"not ok 2 - push"[..]));
    }

    #[test]
    fn line_is_captured_across_pieces() {
        let (_, _, got) = check(b"abc\nxyz\n", &[b"abc\nx", b"Y", b"z\nmore\n"]);
        assert_eq!(got.as_deref(), Some(&b"xYz"[..]));
    }

    #[test]
    fn output_too_short() {
        // Ends at a line boundary: nothing to show for the actual line.
        let (at, exp, got) = check(b"a\nb\n", &[b"a\n"]);
        assert_eq!(at, Some((2, 2)));
        assert_eq!(exp.as_deref(), Some(&b"b"[..]));
        assert_eq!(got, None);
        // Ends mid-line.
        let (at, exp, got) = check(b"a\nbc\n", &[b"a\nb"]);
        assert_eq!(at, Some((2, 3)));
        assert_eq!(exp.as_deref(), Some(&b"bc"[..]));
        assert_eq!(got.as_deref(), Some(&b"b"[..]));
    }

    #[test]
    fn output_too_long() {
        let (at, exp, got) = check(b"a\n", &[b"a\nextra\n"]);
        assert_eq!(at, Some((2, 2)));
        assert_eq!(exp, None);
        assert_eq!(got.as_deref(), Some(&b"extra"[..]));
        // A missing final newline is a difference too.
        let (at, _, got) = check(b"a\n", &[b"a"]);
        assert_eq!(at, Some((1, 1)));
        assert_eq!(got.as_deref(), Some(&b"a"[..]));
    }

    #[test]
    fn early_newline_freezes_the_line() {
        let (at, exp, got) = check(b"abcdef\n", &[b"abc\ndef\n"]);
        assert_eq!(at, Some((1, 3)));
        assert_eq!(exp.as_deref(), Some(&b"abcdef"[..]));
        assert_eq!(got.as_deref(), Some(&b"abc"[..]));
    }

    #[test]
    fn long_lines_are_cut() {
        let long = [b'x'; LINE_CAP + 50];
        let mut exp = long.to_vec();
        exp.push(b'\n');
        let mut c = OutputCheck::new(&exp);
        c.feed(&long);
        c.feed(b"y\n");
        let Verdict::Differs(d) = c.verdict() else {
            panic!("should differ");
        };
        assert_eq!(d.got.map(<[u8]>::len), Some(LINE_CAP));
        assert!(d.got_truncated);
        assert_eq!(d.got_bytes, LINE_CAP + 52);
        assert_eq!(d.offset, LINE_CAP + 50);
    }

    #[test]
    fn utf8_prefix_cuts_at_char_boundary() {
        assert_eq!(utf8_prefix("héllo".as_bytes()), "héllo");
        assert_eq!(utf8_prefix(&"hé".as_bytes()[..2]), "h");
        assert_eq!(utf8_prefix(b"\xFFabc"), "");
    }
}

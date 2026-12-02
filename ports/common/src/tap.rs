//! Minimal TAP (Test Anything Protocol, version 12) writer.
//!
//! The writer only emits the subset our runners parse: a plan line (`1..N`),
//! test lines (`ok N - name` / `not ok N - name`), diagnostics (`# ...`) and
//! `Bail out!`. Numbers are formatted by hand so firmware that only reports
//! test results never links `core::fmt`.

/// A byte-oriented text output. Writes are infallible from the caller's point
/// of view: a transport that can drop output (a disconnected USB host) drops
/// it silently, and the runner notices the missing lines.
pub trait Sink {
    /// Writes `s` verbatim. Implementations must not add newlines.
    fn write_str(&mut self, s: &str);
}

impl<S: Sink + ?Sized> Sink for &mut S {
    fn write_str(&mut self, s: &str) {
        (**self).write_str(s);
    }
}

/// A [`Sink`] that appends to a byte buffer, turning `\n` into `\r\n` for
/// serial terminals. Ports whose transport is asynchronous (USB CDC) collect
/// TAP here and send the buffer afterwards; runners strip the `\r`.
pub struct CrlfBuffer<'a>(pub &'a mut alloc::vec::Vec<u8>);

impl Sink for CrlfBuffer<'_> {
    fn write_str(&mut self, s: &str) {
        for (i, part) in s.split('\n').enumerate() {
            if i > 0 {
                self.0.extend_from_slice(b"\r\n");
            }
            self.0.extend_from_slice(part.as_bytes());
        }
    }
}

/// Writes arbitrary text into a TAP stream as diagnostic lines: every line
/// starts with `prefix` (which should start with `#`), so program output
/// that itself looks like TAP (`ok 1`, `1..3`) cannot be mistaken for the
/// stream's own results.
///
/// ```
/// use port_common::tap::{CommentLines, Sink};
///
/// struct Buf(String);
/// impl Sink for Buf {
///     fn write_str(&mut self, s: &str) { self.0.push_str(s) }
/// }
///
/// let mut out = CommentLines::new(Buf(String::new()), "# | ");
/// out.write(b"ok 1\nhal");
/// out.write(b"f a line");
/// assert!(!out.finish()); // a newline had to be added
/// assert_eq!(out.into_sink().0, "# | ok 1\n# | half a line\n");
/// ```
pub struct CommentLines<S: Sink> {
    sink: S,
    prefix: &'static str,
    at_line_start: bool,
}

impl<S: Sink> CommentLines<S> {
    /// A writer that prefixes every line with `prefix`.
    pub const fn new(sink: S, prefix: &'static str) -> Self {
        Self {
            sink,
            prefix,
            at_line_start: true,
        }
    }

    /// Writes `bytes`; invalid UTF-8 is replaced by `U+FFFD`.
    pub fn write(&mut self, bytes: &[u8]) {
        for (i, line) in bytes.split(|&b| b == b'\n').enumerate() {
            if i > 0 {
                // `split` yields one more piece than there are newlines. An
                // empty line still gets its (trimmed) prefix.
                if self.at_line_start {
                    self.sink.write_str(self.prefix.trim_end());
                }
                self.sink.write_str("\n");
                self.at_line_start = true;
            }
            if line.is_empty() {
                continue;
            }
            if self.at_line_start {
                self.sink.write_str(self.prefix);
                self.at_line_start = false;
            }
            write_lossy(&mut self.sink, line);
        }
    }

    /// Ends an unfinished last line. Returns true when the output ended
    /// with a newline (or was empty), false when one had to be added.
    pub fn finish(&mut self) -> bool {
        if self.at_line_start {
            return true;
        }
        self.sink.write_str("\n");
        self.at_line_start = true;
        false
    }

    /// Gives the sink back.
    pub fn into_sink(self) -> S {
        self.sink
    }
}

/// Writes `bytes` to `sink` as text, replacing invalid UTF-8 with `U+FFFD`.
pub fn write_lossy<S: Sink + ?Sized>(sink: &mut S, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        match core::str::from_utf8(bytes) {
            Ok(s) => {
                sink.write_str(s);
                return;
            }
            Err(e) => {
                let (valid, rest) = bytes.split_at(e.valid_up_to());
                // `valid_up_to` is a char boundary, so this parse succeeds.
                sink.write_str(core::str::from_utf8(valid).unwrap_or(""));
                sink.write_str("\u{FFFD}");
                let skip = e.error_len().unwrap_or(rest.len());
                bytes = &rest[skip..];
            }
        }
    }
}

/// Maximum number of decimal digits in a `u32`.
pub const U32_DIGITS: usize = 10;

/// Formats `n` in decimal into `buf` and returns the digits as a `&str`.
///
/// ```
/// let mut buf = [0u8; port_common::tap::U32_DIGITS];
/// assert_eq!(port_common::tap::format_u32(&mut buf, 4096), "4096");
/// ```
pub fn format_u32(buf: &mut [u8; U32_DIGITS], mut n: u32) -> &str {
    let mut i = U32_DIGITS;
    loop {
        i -= 1;
        // `n % 10` is always < 10, so the cast cannot truncate.
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    // Only ASCII digits were written to `buf[i..]`.
    core::str::from_utf8(&buf[i..]).unwrap_or_default()
}

/// Writes `n` in decimal to `sink`.
pub fn write_u32<S: Sink + ?Sized>(sink: &mut S, n: u32) {
    let mut buf = [0u8; U32_DIGITS];
    sink.write_str(format_u32(&mut buf, n));
}

/// Writes `n` in decimal to `sink` (instruction counts can exceed `u32`).
///
/// ```
/// struct Buf(String);
/// impl port_common::tap::Sink for Buf {
///     fn write_str(&mut self, s: &str) { self.0.push_str(s) }
/// }
/// let mut b = Buf(String::new());
/// port_common::tap::write_u64(&mut b, 12_345_678_901);
/// assert_eq!(b.0, "12345678901");
/// ```
pub fn write_u64<S: Sink + ?Sized>(sink: &mut S, n: u64) {
    const BILLION: u64 = 1_000_000_000;
    // Below 10^9 (the common case) the u32 path prints it directly;
    // otherwise print the high part, then the low nine digits zero-padded.
    if let Ok(small) = u32::try_from(n) {
        write_u32(sink, small);
        return;
    }
    // n / 10^9 < 2^64 / 10^9 < 2^35: recurse at most once more.
    write_u64(sink, n / BILLION);
    let mut buf = [0u8; U32_DIGITS];
    // n % 10^9 < 10^9 fits in u32.
    let low = format_u32(&mut buf, (n % BILLION) as u32);
    for _ in low.len()..9 {
        sink.write_str("0");
    }
    sink.write_str(low);
}

/// A TAP producer that numbers tests and tracks failures.
///
/// ```
/// use port_common::tap::{Sink, Tap};
///
/// struct Buf(String);
/// impl Sink for Buf {
///     fn write_str(&mut self, s: &str) { self.0.push_str(s) }
/// }
///
/// let mut tap = Tap::new(Buf(String::new()));
/// tap.plan(1);
/// tap.ok("boot", true);
/// assert!(tap.finish());
/// assert_eq!(tap.into_sink().0, "1..1\nok 1 - boot\n");
/// ```
pub struct Tap<S: Sink> {
    sink: S,
    planned: Option<u32>,
    run: u32,
    failed: u32,
}

impl<S: Sink> Tap<S> {
    /// Creates a writer with no plan and no tests run.
    pub const fn new(sink: S) -> Self {
        Self {
            sink,
            planned: None,
            run: 0,
            failed: 0,
        }
    }

    /// Emits the plan line `1..n`. Call it once, before the first test.
    pub fn plan(&mut self, n: u32) {
        self.planned = Some(n);
        self.sink.write_str("1..");
        write_u32(&mut self.sink, n);
        self.sink.write_str("\n");
    }

    /// Emits the next test line and returns `passed`, so callers can chain.
    pub fn ok(&mut self, name: &str, passed: bool) -> bool {
        self.run += 1;
        if !passed {
            self.failed += 1;
            self.sink.write_str("not ");
        }
        self.sink.write_str("ok ");
        write_u32(&mut self.sink, self.run);
        if !name.is_empty() {
            self.sink.write_str(" - ");
            self.sink.write_str(name);
        }
        self.sink.write_str("\n");
        passed
    }

    /// Emits a diagnostic line `# text`.
    pub fn comment(&mut self, text: &str) {
        self.sink.write_str("# ");
        self.sink.write_str(text);
        self.sink.write_str("\n");
    }

    /// Emits a metric as a diagnostic line `# key: value`. Runners and
    /// `just budgets` scrape these.
    pub fn metric(&mut self, key: &str, value: u32) {
        self.sink.write_str("# ");
        self.sink.write_str(key);
        self.sink.write_str(": ");
        write_u32(&mut self.sink, value);
        self.sink.write_str("\n");
    }

    /// Emits `Bail out! reason`. The runner treats the whole run as failed.
    pub fn bail_out(&mut self, reason: &str) {
        self.failed += 1;
        self.sink.write_str("Bail out! ");
        self.sink.write_str(reason);
        self.sink.write_str("\n");
    }

    /// Number of tests emitted so far.
    pub fn run(&self) -> u32 {
        self.run
    }

    /// Number of failed tests (and bail-outs) so far.
    pub fn failed(&self) -> u32 {
        self.failed
    }

    /// True when every test passed and the number run matches the plan.
    pub fn finish(&self) -> bool {
        self.failed == 0 && self.planned == Some(self.run)
    }

    /// The sink, for writing diagnostic lines directly (e.g. through
    /// [`CommentLines`]). The caller keeps the stream valid TAP: only `#`
    /// lines.
    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    /// Gives the sink back.
    pub fn into_sink(self) -> S {
        self.sink
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;

    pub(crate) struct Buf(pub String);

    impl Sink for Buf {
        fn write_str(&mut self, s: &str) {
            self.0.push_str(s);
        }
    }

    #[test]
    fn formats_u32_edges() {
        let mut buf = [0u8; U32_DIGITS];
        assert_eq!(format_u32(&mut buf, 0), "0");
        assert_eq!(format_u32(&mut buf, 7), "7");
        assert_eq!(format_u32(&mut buf, 10), "10");
        assert_eq!(format_u32(&mut buf, 409_600), "409600");
        assert_eq!(format_u32(&mut buf, u32::MAX), "4294967295");
    }

    #[test]
    fn formats_u32_matches_core_fmt() {
        let mut buf = [0u8; U32_DIGITS];
        for n in (0..100_000u32).chain([999_999, 1_000_000, 123_456_789]) {
            assert_eq!(format_u32(&mut buf, n), std::format!("{n}"));
        }
    }

    #[test]
    fn writes_u64_like_core_fmt() {
        for n in [
            0,
            9,
            u64::from(u32::MAX),
            u64::from(u32::MAX) + 1,
            1_000_000_000_000,
            1_000_000_000_007,
            9_999_999_999_999_999,
            u64::MAX,
        ] {
            let mut b = Buf(String::new());
            write_u64(&mut b, n);
            assert_eq!(b.0, std::format!("{n}"));
        }
    }

    #[test]
    fn passing_run() {
        let mut tap = Tap::new(Buf(String::new()));
        tap.plan(2);
        assert!(tap.ok("boot", true));
        tap.metric("heap-bytes", 409_600);
        assert!(tap.ok("alloc", true));
        assert!(tap.finish());
        assert_eq!(tap.run(), 2);
        assert_eq!(tap.failed(), 0);
        assert_eq!(
            tap.into_sink().0,
            "1..2\nok 1 - boot\n# heap-bytes: 409600\nok 2 - alloc\n"
        );
    }

    #[test]
    fn failing_test_is_reported() {
        let mut tap = Tap::new(Buf(String::new()));
        tap.plan(2);
        tap.ok("a", true);
        assert!(!tap.ok("b", false));
        assert!(!tap.finish());
        assert_eq!(tap.failed(), 1);
        assert_eq!(tap.into_sink().0, "1..2\nok 1 - a\nnot ok 2 - b\n");
    }

    #[test]
    fn plan_mismatch_fails() {
        let mut tap = Tap::new(Buf(String::new()));
        tap.plan(3);
        tap.ok("a", true);
        assert!(!tap.finish());

        let unplanned = Tap::new(Buf(String::new()));
        assert!(!unplanned.finish());
    }

    #[test]
    fn bail_out_fails_run() {
        let mut tap = Tap::new(Buf(String::new()));
        tap.plan(0);
        tap.bail_out("HardFault");
        assert!(!tap.finish());
        assert_eq!(tap.into_sink().0, "1..0\nBail out! HardFault\n");
    }

    #[test]
    fn comment_and_unnamed_test() {
        let mut tap = Tap::new(Buf(String::new()));
        tap.comment("hello");
        tap.ok("", true);
        assert_eq!(tap.into_sink().0, "# hello\nok 1\n");
    }

    #[test]
    fn crlf_buffer_translates_newlines() {
        let mut out = std::vec::Vec::new();
        let mut tap = Tap::new(CrlfBuffer(&mut out));
        tap.plan(1);
        tap.ok("boot", true);
        tap.comment("a\nb");
        assert_eq!(out, b"1..1\r\nok 1 - boot\r\n# a\r\nb\r\n");

        let mut plain = std::vec::Vec::new();
        CrlfBuffer(&mut plain).write_str("no newline");
        assert_eq!(plain, b"no newline");
    }

    #[test]
    fn comment_lines_prefix_every_line() {
        let mut out = CommentLines::new(Buf(String::new()), "# | ");
        out.write(b"");
        assert!(out.finish());
        out.write(b"a\n\nb");
        out.write(b"\n");
        assert!(out.finish());
        out.write(b"ok 1 - x\n1..1");
        assert!(!out.finish());
        assert_eq!(
            out.into_sink().0,
            "# | a\n# |\n# | b\n# | ok 1 - x\n# | 1..1\n"
        );
    }

    #[test]
    fn lossy_utf8() {
        let mut b = Buf(String::new());
        write_lossy(&mut b, b"a\xFFb\xE2\x82");
        assert_eq!(b.0, "a\u{FFFD}b\u{FFFD}");
        let mut b = Buf(String::new());
        write_lossy(&mut b, "λx".as_bytes());
        assert_eq!(b.0, "λx");
    }

    #[test]
    fn sink_through_mut_ref() {
        let mut buf = Buf(String::new());
        {
            let mut tap = Tap::new(&mut buf);
            tap.plan(1);
        }
        assert_eq!(buf.0, "1..1\n");
    }
}

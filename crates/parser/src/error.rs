//! Parse errors.

use alloc::string::String;

use crate::ast::Span;

/// Why parsing failed.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum ErrorKind {
    /// The input is malformed.
    Syntax,
    /// The input ended inside an unfinished construct (open bracket, string,
    /// block, dangling operator). A REPL should read a continuation line.
    Incomplete,
    /// The embedder stopped the parse ([`crate::ParseOptions::abort`]), or
    /// a list could not grow ([`crate::OUT_OF_MEMORY`]). The message says
    /// why; the input itself may be fine.
    Aborted,
}


/// A parse error with its location.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct ParseError {
    /// Error class.
    pub kind: ErrorKind,
    /// Human-readable message (no location prefix).
    pub message: String,
    /// Where the error was detected (`start == end` for a point).
    pub span: Span,
}

impl ParseError {
    /// True when more input could complete the program.
    pub fn is_incomplete(&self) -> bool {
        self.kind == ErrorKind::Incomplete
    }

    /// 1-based line of the error.
    pub fn line(&self) -> u32 {
        self.span.line
    }

    /// 1-based column (codepoints) of the error.
    pub fn col(&self) -> u32 {
        self.span.col
    }

    /// `"line:col: message"`, built without `core::fmt`.
    pub fn render(&self) -> String {
        let mut s = String::with_capacity(self.message.len() + 12);
        push_u32(&mut s, self.span.line);
        s.push(':');
        push_u32(&mut s, self.span.col);
        s.push_str(": ");
        s.push_str(&self.message);
        s
    }
}

impl core::fmt::Display for ParseError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.render())
    }
}

/// Append the decimal form of `n` to `s`.
pub(crate) fn push_u32(s: &mut String, mut n: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for &b in &buf[i..] {
        s.push(b as char);
    }
}

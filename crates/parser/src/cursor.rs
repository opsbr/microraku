//! The parser state and character-level helpers: whitespace, comments, POD,
//! heredoc bodies, identifiers, spans and error construction.
//!
//! The parser is scannerless: Raku's grammar decides what a character means
//! from context (term vs. infix position, whitespace before a postfix), so
//! every parsing function works directly on the source with a byte cursor.
//! Convention: functions skip whitespace *before* what they parse, never
//! after, so `self.pos` right after a node is its end.
//!
//! Stack discipline: every self-recursive path goes through
//! [`Parser::enter`] (or [`Parser::guarded`]/[`Parser::guarded_n`]), and
//! paths with large frames are charged several levels, so that one level
//! costs roughly the same stack everywhere (see `docs/adr/0004`). Functions
//! that stay on the stack while a nested construct is parsed are kept small;
//! bulky or rarely taken bodies are `#[inline(never)]` so their locals do not
//! inflate every recursion frame. `examples/stack.rs` measures the result.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::{Name, Span, VarName};
use crate::error::{ErrorKind, ParseError};

/// Result alias used throughout the parser.
pub(crate) type PResult<T> = Result<T, ParseError>;

/// A user-declared operator (`sub infix:<op>`), visible after its declaration.
#[derive(Clone)]
pub(crate) struct UserOp {
    pub kind: OpCategory,
    pub sym: Box<str>,
    pub prec: u8,
}

/// Operator categories for user-declared operators.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpCategory {
    Infix,
    Prefix,
    Postfix,
}

/// Parser state.
pub(crate) struct Parser<'s> {
    pub src: &'s str,
    pub pos: usize,
    line_starts: Vec<u32>,
    /// Names declared as terms so far (constants, enum values, sigilless
    /// variables, lower-case type names), starting with the
    /// [`crate::ParseContext`]'s. Not scoped: a name stays a term for the
    /// rest of the input (and, on success, for later parses in the context).
    pub terms: Vec<Name>,
    /// User-declared operators.
    pub user_ops: Vec<UserOp>,
    /// Heredoc bodies to skip: `(start, end)` byte ranges.
    skips: Vec<(usize, usize)>,
    /// Inside the condition of a statement control (`if`, `for`, ...): a `{`
    /// after whitespace ends the expression instead of starting a block arg.
    pub no_block_args: bool,
    /// Bracket nesting within the current statement; the "`}` at end of line
    /// ends the statement" rule only applies at depth 0.
    pub nest: u32,
    /// Byte offset just after the last block-closing `}`.
    pub brace_end: usize,
    /// Placeholder variables seen, one frame per open block.
    pub placeholders: Vec<Vec<VarName>>,
    /// Capture-group nesting inside the regex being parsed (for `)>`).
    pub rx_paren_depth: u32,
    /// Closing delimiter of the regex literal being parsed (groups stop there).
    pub rx_delim: char,
    /// An embedded comment or POD block ran to end of input: `(start, what)`.
    pub unterminated: Option<(usize, &'static str)>,
    /// Current nesting depth (see [`Self::enter`]).
    pub depth: u32,
    /// Nesting limit ([`crate::ParseOptions::max_depth`]).
    max_depth: u32,
    /// [`crate::ParseOptions::abort`]: polled at every nesting step and
    /// statement.
    abort: Option<crate::AbortHook>,
    /// Called after each `use`/`need`/`import`/`no` statement
    /// ([`crate::ParseContext::parse_with_hook`]).
    pub hook: Option<&'s mut dyn crate::UseHook>,
}

impl<'s> Parser<'s> {
    /// A parser for `src` starting from the given term and operator
    /// registries (taken from a [`crate::ParseContext`]).
    pub fn new(
        src: &'s str,
        terms: Vec<Name>,
        user_ops: Vec<UserOp>,
        opts: crate::ParseOptions,
    ) -> Self {
        let mut line_starts = Vec::new();
        line_starts.push(0);
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i as u32 + 1);
            }
        }
        Parser {
            src,
            pos: 0,
            line_starts,
            terms,
            user_ops,
            skips: Vec::new(),
            no_block_args: false,
            nest: 0,
            brace_end: usize::MAX,
            placeholders: Vec::new(),
            rx_paren_depth: 0,
            rx_delim: '\0',
            unterminated: None,
            depth: 0,
            max_depth: opts.max_depth,
            abort: opts.abort,
            hook: None,
        }
    }

    // ----- raw access -----

    #[inline]
    pub fn bytes(&self) -> &'s [u8] {
        self.src.as_bytes()
    }

    /// The byte at the cursor, or 0 at end of input.
    #[inline]
    pub fn peek(&self) -> u8 {
        self.peek_at(0)
    }

    /// The byte `off` bytes after the cursor, or 0.
    #[inline]
    pub fn peek_at(&self, off: usize) -> u8 {
        *self.bytes().get(self.pos + off).unwrap_or(&0)
    }

    /// The byte at absolute position `pos`, or 0.
    #[inline]
    pub fn byte_at(&self, pos: usize) -> u8 {
        *self.bytes().get(pos).unwrap_or(&0)
    }

    /// The character at absolute byte position `pos`.
    #[inline]
    pub fn char_at(&self, pos: usize) -> Option<char> {
        self.src.get(pos..).and_then(|s| s.chars().next())
    }

    /// The character at the cursor.
    #[inline]
    pub fn peek_char(&self) -> Option<char> {
        self.char_at(self.pos)
    }

    #[inline]
    pub fn at_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    /// Advance past one character and return it.
    pub fn bump(&mut self) -> Option<char> {
        let c = self.peek_char()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    #[inline]
    pub fn starts(&self, s: &str) -> bool {
        self.src.as_bytes()[self.pos.min(self.src.len())..].starts_with(s.as_bytes())
    }

    #[inline]
    pub fn starts_at(&self, pos: usize, s: &str) -> bool {
        pos <= self.src.len() && self.src.as_bytes()[pos..].starts_with(s.as_bytes())
    }

    /// Consume `s` if the input continues with it.
    pub fn eat(&mut self, s: &str) -> bool {
        if self.starts(s) {
            self.pos += s.len();
            true
        } else {
            false
        }
    }

    // ----- identifiers -----

    /// Characters that can start an identifier: ASCII letters, `_`, and
    /// letters from common non-ASCII ranges (Latin-1/Extended, Greek,
    /// Cyrillic, CJK, Hangul). Kept table-free for code size.
    pub fn is_ident_start(c: char) -> bool {
        if c.is_ascii() {
            return c.is_ascii_alphabetic() || c == '_';
        }
        let u = c as u32;
        matches!(u,
            0xC0..=0xD6 | 0xD8..=0xF6 | 0xF8..=0x2FF | 0x370..=0x3FF | 0x400..=0x52F
            | 0x3040..=0x30FF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
            | 0x1D400..=0x1D7FF)
    }

    pub fn is_ident_char(c: char) -> bool {
        c.is_ascii_digit() || Self::is_ident_start(c)
    }

    /// End of the identifier starting at `pos`, if one starts there.
    /// Identifiers may contain `-` or `'` followed by a letter
    /// (`is-prime`, `don't`).
    pub fn ident_end(&self, pos: usize) -> Option<usize> {
        let c = self.char_at(pos)?;
        if !Self::is_ident_start(c) {
            return None;
        }
        let mut p = pos + c.len_utf8();
        loop {
            match self.char_at(p) {
                Some(c) if Self::is_ident_char(c) => p += c.len_utf8(),
                Some('-') | Some('\'') => match self.char_at(p + 1) {
                    Some(c) if Self::is_ident_start(c) => p += 1,
                    _ => break,
                },
                _ => break,
            }
        }
        Some(p)
    }

    /// The identifier at the cursor, without consuming it.
    pub fn peek_ident(&self) -> Option<&'s str> {
        let end = self.ident_end(self.pos)?;
        Some(&self.src[self.pos..end])
    }

    /// Consume an identifier.
    pub fn ident(&mut self) -> Option<&'s str> {
        let end = self.ident_end(self.pos)?;
        let s = &self.src[self.pos..end];
        self.pos = end;
        Some(s)
    }

    /// Consume an identifier with `::` package qualification (`Foo::Bar`).
    pub fn qualified_ident(&mut self) -> Option<&'s str> {
        let start = self.pos;
        self.ident()?;
        while self.starts("::") && self.ident_end(self.pos + 2).is_some() {
            self.pos += 2;
            self.ident();
        }
        Some(&self.src[start..self.pos])
    }

    /// True if keyword `kw` is at the cursor as a whole word (not followed by
    /// an identifier character, `-letter`, `=>` or `::`).
    pub fn at_kw(&self, kw: &str) -> bool {
        if !self.starts(kw) {
            return false;
        }
        match self.ident_end(self.pos) {
            Some(e) if e == self.pos + kw.len() => {
                if self.starts_at(e, "::") {
                    return false;
                }
                // `if => 1` is a pair, not a keyword.
                let mut p = e;
                while matches!(self.byte_at(p), b' ' | b'\t') {
                    p += 1;
                }
                !(self.starts_at(p, "=>"))
            }
            _ => false,
        }
    }

    /// Consume keyword `kw` if present (see [`Self::at_kw`]).
    pub fn eat_kw(&mut self, kw: &str) -> bool {
        if self.at_kw(kw) {
            self.pos += kw.len();
            true
        } else {
            false
        }
    }

    // ----- whitespace -----

    /// True if only spaces/tabs separate `pos` from the start of its line.
    pub fn at_line_start(&self, pos: usize) -> bool {
        let b = self.bytes();
        let mut p = pos;
        while p > 0 {
            match b[p - 1] {
                b' ' | b'\t' => p -= 1,
                b'\n' => return true,
                _ => return false,
            }
        }
        true
    }

    /// Skip whitespace, comments, POD and heredoc bodies. Returns true if
    /// anything was skipped. Unterminated comments/POD run to end of input
    /// (the caller then reports an incomplete construct).
    pub fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        loop {
            let b = self.peek();
            match b {
                b' ' | b'\t' | b'\r' | 0x0B | 0x0C => self.pos += 1,
                b'\n' => {
                    self.pos += 1;
                    self.skip_heredoc_bodies();
                }
                b'#' => self.skip_comment(),
                b'=' if self.at_line_start(self.pos) && self.peek_at(1).is_ascii_alphabetic() => {
                    self.skip_pod()
                }
                0xC2 if self.peek_at(1) == 0xA0 => self.pos += 2, // NBSP
                _ => break,
            }
        }
        self.pos != start
    }

    /// Skip spaces and tabs only (no newlines or comments).
    pub fn skip_hws(&mut self) {
        while matches!(self.peek(), b' ' | b'\t') {
            self.pos += 1;
        }
    }

    /// If the cursor is at an unspace (`\` followed by whitespace), skip it.
    pub fn skip_unspace(&mut self) -> bool {
        if self.peek() == b'\\' && matches!(self.peek_at(1), b' ' | b'\t' | b'\n' | b'\r' | b'#') {
            self.pos += 1;
            self.skip_ws();
            true
        } else {
            false
        }
    }

    fn skip_heredoc_bodies(&mut self) {
        let mut moved = true;
        while moved {
            moved = false;
            for &(s, e) in &self.skips {
                if s == self.pos {
                    self.pos = e;
                    moved = true;
                    break;
                }
            }
        }
    }

    /// Register a heredoc body to be skipped as whitespace.
    pub fn add_skip(&mut self, start: usize, end: usize) {
        self.skips.push((start, end));
    }

    /// The first unclaimed line start after the line containing `pos`
    /// (heredoc bodies on the same line follow each other).
    pub fn heredoc_body_start(&self, pos: usize) -> usize {
        let mut p = match self.src[pos..].find('\n') {
            Some(i) => pos + i + 1,
            None => self.src.len(),
        };
        let mut moved = true;
        while moved {
            moved = false;
            for &(s, e) in &self.skips {
                if s == p {
                    p = e;
                    moved = true;
                }
            }
        }
        p
    }

    fn skip_comment(&mut self) {
        // `#`(...)`, `#|(...)`, `#=(...)`: embedded comments with brackets.
        let next = self.peek_at(1);
        if matches!(next, b'`' | b'|' | b'=') {
            if let Some(open) = self.char_at(self.pos + 2) {
                if let Some(close) = closing_bracket(open) {
                    self.pos += 2;
                    self.skip_bracketed(open, close);
                    return;
                }
            }
        }
        while !self.at_eof() && self.peek() != b'\n' {
            self.pos += 1;
        }
    }

    /// Skip a bracketed region (possibly with a repeated opener, `{{ }}`),
    /// honouring nesting. The cursor is at the first opener.
    fn skip_bracketed(&mut self, open: char, close: char) {
        let start = self.pos;
        let mut n = 0;
        while self.peek_char() == Some(open) {
            self.bump();
            n += 1;
        }
        let mut depth = 0usize;
        while let Some(c) = self.peek_char() {
            if c == close {
                // need n consecutive closers at depth 0
                if depth == 0 {
                    let mut k = 0;
                    let mut p = self.pos;
                    while k < n && self.char_at(p) == Some(close) {
                        p += close.len_utf8();
                        k += 1;
                    }
                    if k == n {
                        self.pos = p;
                        return;
                    }
                } else {
                    depth -= 1;
                }
            } else if c == open {
                depth += 1;
            }
            self.bump();
        }
        self.note_unterminated(start, "comment");
    }

    fn skip_pod(&mut self) {
        // At `=word` at line start.
        self.pos += 1;
        let word_start = self.pos;
        while self.peek().is_ascii_alphanumeric() || self.peek() == b'_' {
            self.pos += 1;
        }
        let word = &self.src[word_start..self.pos];
        match word {
            "begin" => {
                let begin = self.pos - 6;
                self.skip_hws();
                let ns = self.pos;
                while !self.at_eof() && !self.peek().is_ascii_whitespace() {
                    self.pos += 1;
                }
                let name = &self.src[ns..self.pos];
                // Find a line `=end name`.
                loop {
                    match self.src[self.pos..].find('\n') {
                        None => {
                            self.pos = self.src.len();
                            self.note_unterminated(begin, "POD block");
                            return;
                        }
                        Some(i) => self.pos += i + 1,
                    }
                    let save = self.pos;
                    self.skip_hws();
                    if self.eat("=end") {
                        self.skip_hws();
                        if self.starts(name) {
                            self.pos += name.len();
                            self.skip_line();
                            return;
                        }
                    }
                    self.pos = save;
                }
            }
            "finish" | "END" => self.pos = self.src.len(),
            _ => {
                // Abbreviated/paragraph block: up to the next blank line.
                loop {
                    self.skip_line();
                    if self.at_eof() {
                        return;
                    }
                    let save = self.pos;
                    self.skip_hws();
                    if self.peek() == b'\n' || self.at_eof() {
                        return;
                    }
                    // A new directive ends the paragraph too.
                    if self.peek() == b'=' && self.peek_at(1).is_ascii_alphabetic() {
                        self.pos = save;
                        return;
                    }
                }
            }
        }
    }

    fn note_unterminated(&mut self, start: usize, what: &'static str) {
        if self.unterminated.is_none() {
            self.unterminated = Some((start, what));
        }
    }

    /// Advance to just after the next newline (or end of input).
    fn skip_line(&mut self) {
        match self.src[self.pos..].find('\n') {
            Some(i) => self.pos += i + 1,
            None => self.pos = self.src.len(),
        }
    }

    /// True if only horizontal whitespace and/or a comment follow `pos` on its
    /// line.
    pub fn rest_of_line_blank(&self, pos: usize) -> bool {
        let b = self.bytes();
        let mut p = pos;
        while p < b.len() {
            match b[p] {
                b' ' | b'\t' | b'\r' => p += 1,
                b'\n' | b'#' => return true,
                _ => return false,
            }
        }
        true
    }

    /// The "`}` at the end of a line ends the statement" rule.
    pub fn brace_ends_stmt(&self) -> bool {
        self.nest == 0 && self.pos == self.brace_end && self.rest_of_line_blank(self.pos)
    }

    // ----- spans and errors -----

    /// 1-based (line, column) of byte offset `pos`.
    pub fn line_col(&self, pos: usize) -> (u32, u32) {
        let pos = pos.min(self.src.len());
        let line = match self.line_starts.binary_search(&(pos as u32)) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let ls = self.line_starts[line] as usize;
        let col = self.src[ls..pos].chars().count() as u32 + 1;
        (line as u32 + 1, col)
    }

    /// Span from `start` to `end`.
    pub fn span_range(&self, start: usize, end: usize) -> Span {
        let (line, col) = self.line_col(start);
        Span {
            start: start as u32,
            end: end as u32,
            line,
            col,
        }
    }

    /// Span from `start` to the cursor.
    pub fn span(&self, start: usize) -> Span {
        self.span_range(start, self.pos)
    }

    /// An error at `pos`. It is [`ErrorKind::Incomplete`] when nothing but
    /// whitespace follows `pos`.
    pub fn error_at(&mut self, pos: usize, msg: &str) -> ParseError {
        let save = self.pos;
        self.pos = pos;
        self.skip_ws();
        let kind = if self.at_eof() {
            ErrorKind::Incomplete
        } else {
            ErrorKind::Syntax
        };
        let at = if kind == ErrorKind::Incomplete {
            pos
        } else {
            self.pos
        };
        self.pos = save;
        ParseError {
            kind,
            message: String::from(msg),
            span: self.span_range(at, at),
        }
    }

    /// An error at the cursor.
    pub fn error(&mut self, msg: &str) -> ParseError {
        self.error_at(self.pos, msg)
    }

    /// An "incomplete" error for a construct opened at `start` that the input
    /// never closed.
    pub fn unterminated(&self, start: usize, what: &str) -> ParseError {
        let mut m = String::from("Unterminated ");
        m.push_str(what);
        let (l, c) = self.line_col(start);
        m.push_str(" starting at ");
        crate::error::push_u32(&mut m, l);
        m.push(':');
        crate::error::push_u32(&mut m, c);
        let end = self.src.len();
        ParseError {
            kind: ErrorKind::Incomplete,
            message: m,
            span: self.span_range(end, end),
        }
    }

    /// "Expected X" (or "Unexpected end of input, expected X") at the cursor.
    pub fn expected(&mut self, what: &str) -> ParseError {
        let save = self.pos;
        self.skip_ws();
        let mut m = String::new();
        if self.at_eof() {
            m.push_str("Unexpected end of input, expected ");
            m.push_str(what);
        } else {
            m.push_str("Expected ");
            m.push_str(what);
            m.push_str(" but found ");
            self.describe_here(&mut m);
        }
        let e = self.error(&m);
        self.pos = save;
        e
    }

    /// Append a short description of the text at the cursor.
    pub fn describe_here(&self, m: &mut String) {
        m.push('\'');
        let rest = &self.src[self.pos..];
        for c in rest.chars().take(12).take_while(|c| *c != '\n') {
            m.push(c);
        }
        m.push('\'');
    }

    /// Expect and consume `s`.
    pub fn expect(&mut self, s: &str) -> PResult<()> {
        self.skip_ws();
        if self.eat(s) {
            Ok(())
        } else {
            let mut what = String::from("'");
            what.push_str(s);
            what.push('\'');
            Err(self.expected(&what))
        }
    }

    // ----- nesting guard -----
    //
    // `depth` bounds two things with one budget: the parser's own recursion
    // (every self-recursive path calls `enter`/`leave`) and the nesting of
    // the AST it builds in loops (left-associative operator chains, postfix
    // chains, statement modifiers, `where` chains each charge one level per
    // node they wrap), so the compiler, the dumper and `Drop` can recurse
    // over any tree the parser returns. Errors abort the whole parse, so a
    // failed `enter` never needs a matching `leave`.

    /// Enter one nesting level.
    pub fn enter(&mut self) -> PResult<()> {
        self.enter_n(1)
    }

    /// Enter `n` nesting levels at once (paths with large stack frames).
    ///
    /// "Nesting too deep" is always a syntax error, never
    /// [`ErrorKind::Incomplete`], even when the construct that went too
    /// deep is the last thing in the input: more input cannot make it
    /// shallower, and a REPL must not read the next line into it.
    pub fn enter_n(&mut self, n: u32) -> PResult<()> {
        self.depth += n;
        if self.depth > self.max_depth {
            let mut e = self.error("Nesting too deep");
            e.kind = ErrorKind::Syntax;
            return Err(e);
        }
        self.check_abort()
    }

    /// Polls [`crate::ParseOptions::abort`]: an embedder's out-of-memory
    /// or out-of-stack condition stops the parse with
    /// [`ErrorKind::Aborted`].
    #[inline]
    pub fn check_abort(&mut self) -> PResult<()> {
        if let Some(f) = self.abort {
            if let Some(why) = f() {
                return Err(self.aborted(why));
            }
        }
        Ok(())
    }

    /// An [`ErrorKind::Aborted`] error at the cursor.
    #[inline(never)]
    pub fn aborted(&self, why: &str) -> ParseError {
        ParseError {
            kind: ErrorKind::Aborted,
            message: String::from(why),
            span: self.span_range(self.pos, self.pos),
        }
    }

    /// Appends `x` to `v`, growing it fallibly: a list whose length follows
    /// the input (statements, arguments, list elements, string parts,
    /// parameters, regex atoms) must not abort the program when its next
    /// doubling does not fit in the heap. Out of memory is an
    /// [`ErrorKind::Aborted`] error instead.
    #[inline]
    pub fn push<T>(&self, v: &mut Vec<T>, x: T) -> PResult<()> {
        if v.len() == v.capacity() && v.try_reserve(1).is_err() {
            return Err(self.aborted(crate::OUT_OF_MEMORY));
        }
        v.push(x);
        Ok(())
    }


    /// Leave one nesting level.
    pub fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Run `f` one nesting level deeper.
    pub fn guarded<T>(&mut self, f: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        self.guarded_n(1, f)
    }

    /// Run `f` `n` nesting levels deeper: for recursive paths whose stack
    /// frames cost several ordinary levels (see `docs/adr/0004`).
    pub fn guarded_n<T>(&mut self, n: u32, f: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        self.enter_n(n)?;
        let r = f(self);
        self.depth -= n;
        r
    }

    // ----- term registry -----

    /// Record `name` as a term (constant, enum value, sigilless variable,
    /// type) for the rest of the input.
    pub fn declare_term(&mut self, name: &str) {
        if !self.is_declared_term(name) {
            self.terms.push(name.into());
        }
    }

    pub fn is_declared_term(&self, name: &str) -> bool {
        self.terms.iter().any(|t| &**t == name)
    }
}

/// The closing bracket for an opening bracket character, if it is one.
pub(crate) fn closing_bracket(c: char) -> Option<char> {
    Some(match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        '«' => '»',
        '「' => '」',
        '“' => '”',
        '‘' => '’',
        '⟨' => '⟩',
        '｢' => '｣',
        _ => return None,
    })
}

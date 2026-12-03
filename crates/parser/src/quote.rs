//! Quoting constructs: `'...'`, `"..."`, `q`/`qq`/`Q` forms, word lists,
//! heredocs, escapes and string interpolation.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::*;
use crate::cursor::{closing_bracket, PResult, Parser};
use crate::expr::{mk, Shape};

/// Backslash handling inside a quote.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Esc {
    /// `Q`, `「」`: no escapes.
    None,
    /// `'...'`, `q`: only `\\` and the delimiters.
    Single,
    /// `"..."`, `qq`: the full set.
    Double,
}

/// How a quote body is read.
#[derive(Clone, Copy)]
pub(crate) struct QMode {
    /// Interpolate variables.
    pub interp: bool,
    /// Interpolate `{ code }` blocks.
    pub closures: bool,
    /// Escape handling.
    pub esc: Esc,
}

impl QMode {
    pub const SINGLE: QMode = QMode {
        interp: false,
        closures: false,
        esc: Esc::Single,
    };
    pub const DOUBLE: QMode = QMode {
        interp: true,
        closures: true,
        esc: Esc::Double,
    };
    pub const RAW: QMode = QMode {
        interp: false,
        closures: false,
        esc: Esc::None,
    };
}

/// Where a quote body ends.
#[derive(Clone, Copy)]
pub(crate) enum Stop<'a> {
    /// At an unnested closing character (opener tracked for nesting).
    Delim(char, char),
    /// At a closing string (`»`, `>>`).
    Str(&'a str),
    /// At an absolute byte offset (heredoc bodies).
    At(usize),
}

/// Build a string expression from parts.
pub(crate) fn str_expr(mut parts: Vec<StrPart>, words: bool, span: Span) -> Expr {
    let all_lit = parts.iter().all(|p| matches!(p, StrPart::Lit(_)));
    if words {
        if all_lit {
            let mut text = String::new();
            for p in &parts {
                if let StrPart::Lit(s) = p {
                    text.push_str(s);
                }
            }
            let ws: Vec<Box<str>> = text.split_whitespace().map(Box::from).collect();
            return mk(ExprKind::Words(ws), span);
        }
        return mk(ExprKind::InterpWords(parts), span);
    }
    if parts.is_empty() {
        return mk(ExprKind::Str("".into()), span);
    }
    if parts.len() == 1 && all_lit {
        if let Some(StrPart::Lit(s)) = parts.pop() {
            return mk(ExprKind::Str(s), span);
        }
    }
    mk(ExprKind::Interp(parts), span)
}

impl<'s> Parser<'s> {
    /// `'...'`, `"..."`, `「...」`, `“...”`, `‘...’` at the cursor.
    #[inline(never)]
    pub(crate) fn parse_quote_literal(&mut self) -> PResult<Expr> {
        let start = self.pos;
        let open = self.bump().unwrap_or('"');
        let (close, mode) = match open {
            '\'' => ('\'', QMode::SINGLE),
            '"' => ('"', QMode::DOUBLE),
            '「' => ('」', QMode::RAW),
            '｢' => ('｣', QMode::RAW),
            '“' => ('”', QMode::DOUBLE),
            '‘' => ('’', QMode::SINGLE),
            _ => (open, QMode::DOUBLE),
        };
        let parts = self.parse_quote_parts(Stop::Delim(open, close), mode, start)?;
        Ok(str_expr(parts, false, self.span(start)))
    }

    /// `q`, `qq`, `Q`, `qw`, `qqw` with adverbs; the word is consumed.
    #[inline(never)]
    pub(crate) fn parse_q_quote(&mut self, word: &str, start: usize) -> PResult<Expr> {
        let (mut mode, mut words) = match word {
            "q" => (QMode::SINGLE, false),
            "qq" => (QMode::DOUBLE, false),
            "Q" => (QMode::RAW, false),
            "qw" => (QMode::SINGLE, true),
            "qqw" => (QMode::DOUBLE, true),
            _ => return Err(self.error_at(start, "Shell quotes (qx) are not supported")),
        };
        let mut heredoc = false;
        while self.peek() == b':' {
            self.pos += 1;
            let Some(adv) = self.ident() else {
                return Err(self.expected("a quote adverb"));
            };
            match adv {
                "to" | "heredoc" => heredoc = true,
                "w" | "words" | "ww" | "quotewords" => words = true,
                "q" | "single" => mode = QMode::SINGLE,
                "qq" | "double" => mode = QMode::DOUBLE,
                "s" | "scalar" | "a" | "array" | "h" | "hash" | "f" | "function" => {
                    mode.interp = true
                }
                "c" | "closure" => mode.closures = true,
                "b" | "backslash" => mode.esc = Esc::Double,
                _ => {
                    let mut m = String::from("Unsupported quote adverb :");
                    m.push_str(adv);
                    return Err(self.error(&m));
                }
            }
        }
        let Some(open) = self.peek_char() else {
            return Err(self.expected("a quote delimiter"));
        };
        if open.is_alphanumeric() || open.is_whitespace() || open == '(' {
            return Err(self.expected("a quote delimiter"));
        }
        let close = closing_bracket(open).unwrap_or(open);
        self.pos += open.len_utf8();
        if heredoc {
            let ts = self.pos;
            let Some(off) = self.src[ts..].find(close) else {
                return Err(self.unterminated(start, "heredoc terminator"));
            };
            let term = &self.src[ts..ts + off];
            self.pos = ts + off + close.len_utf8();
            return self.parse_heredoc(term, mode, words, start);
        }
        let parts = self.parse_quote_parts(Stop::Delim(open, close), mode, start)?;
        Ok(str_expr(parts, words, self.span(start)))
    }

    #[inline(never)]
    fn parse_heredoc(
        &mut self,
        term: &str,
        mode: QMode,
        words: bool,
        start: usize,
    ) -> PResult<Expr> {
        let len = self.src.len();
        let body_start = self.heredoc_body_start(self.pos);
        let mut p = body_start;
        let mut found = None;
        while p < len {
            let line_end = self.src[p..].find('\n').map_or(len, |i| p + i);
            if self.src[p..line_end].trim() == term {
                found = Some((p, line_end));
                break;
            }
            p = line_end + 1;
        }
        let Some((tl_start, tl_end)) = found else {
            return Err(self.unterminated(start, "heredoc"));
        };
        let indent = self.src[tl_start..]
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        let mut parts = if mode.interp {
            let save = self.pos;
            self.pos = body_start;
            let r = self.parse_quote_parts(Stop::At(tl_start), mode, start);
            self.pos = save;
            r?
        } else {
            let mut v = Vec::new();
            if tl_start > body_start {
                v.push(StrPart::Lit(self.src[body_start..tl_start].into()));
            }
            v
        };
        dedent(&mut parts, indent);
        let after = if tl_end < len { tl_end + 1 } else { len };
        self.add_skip(body_start, after);
        Ok(str_expr(parts, words, self.span(start)))
    }

    /// `<a b c>` body after the opener: words up to the matching closer.
    pub(crate) fn parse_words_body(
        &mut self,
        open: char,
        close: char,
        start: usize,
    ) -> PResult<Expr> {
        let mut depth = 0usize;
        let mut text = String::new();
        loop {
            let Some(c) = self.peek_char() else {
                return Err(self.unterminated(start, "word list"));
            };
            self.pos += c.len_utf8();
            if c == close {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            } else if c == open {
                depth += 1;
            } else if c == '\\' {
                if let Some(n) = self.peek_char() {
                    self.pos += n.len_utf8();
                    text.push(n);
                    continue;
                }
            }
            text.push(c);
        }
        let ws: Vec<Box<str>> = text.split_whitespace().map(Box::from).collect();
        Ok(mk(ExprKind::Words(ws), self.span(start)))
    }

    /// `«a $x»` / `<<a $x>>` body after the opener.
    pub(crate) fn parse_interp_words_body(&mut self, close: &str, start: usize) -> PResult<Expr> {
        let parts = self.parse_quote_parts(Stop::Str(close), QMode::DOUBLE, start)?;
        Ok(str_expr(parts, true, self.span(start)))
    }

    /// Read a quote body up to `stop`, processing escapes and interpolation.
    #[inline(never)]
    pub(crate) fn parse_quote_parts(
        &mut self,
        stop: Stop<'_>,
        mode: QMode,
        start: usize,
    ) -> PResult<Vec<StrPart>> {
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut depth = 0usize;
        loop {
            match stop {
                Stop::At(e) => {
                    if self.pos >= e {
                        break;
                    }
                }
                Stop::Str(s) => {
                    if self.starts(s) {
                        self.pos += s.len();
                        break;
                    }
                }
                Stop::Delim(_, _) => {}
            }
            let Some(c) = self.peek_char() else {
                return Err(self.unterminated(start, "string"));
            };
            if let Stop::Delim(o, cl) = stop {
                if c == cl {
                    if depth == 0 {
                        self.pos += c.len_utf8();
                        break;
                    }
                    depth -= 1;
                } else if c == o && o != cl {
                    depth += 1;
                }
            }
            if c == '\\' && mode.esc != Esc::None {
                self.parse_escape(&mut lit, mode.esc, stop)?;
                continue;
            }
            if mode.interp && matches!(c, '$' | '@' | '%' | '&') {
                // interpolation frames are large: charged as three levels
                if let Some(e) = self.guarded_n(3, |p| p.try_interp_var())? {
                    if !lit.is_empty() {
                        let l = StrPart::Lit(core::mem::take(&mut lit).into());
                        self.push(&mut parts, l)?;
                    }
                    self.push(&mut parts, StrPart::Expr(e))?;
                    continue;
                }
            }
            let brace_delim = matches!(stop, Stop::Delim('{', _));
            if mode.closures && c == '{' && !brace_delim {
                let bs = self.pos;
                // an interpolated block costs about two levels of stack
                let b = self.guarded(|p| p.parse_block())?;
                if !lit.is_empty() {
                    let l = StrPart::Lit(core::mem::take(&mut lit).into());
                    self.push(&mut parts, l)?;
                }
                let e = mk(
                    ExprKind::StmtPrefix {
                        prefix: StmtPrefix::Do,
                        body: Box::new(b),
                    },
                    self.span(bs),
                );
                self.push(&mut parts, StrPart::Expr(e))?;
                continue;
            }
            lit.push(c);
            self.pos += c.len_utf8();
        }
        if !lit.is_empty() {
            self.push(&mut parts, StrPart::Lit(lit.into()))?;
        }
        Ok(parts)

    }

    /// A backslash sequence at the cursor; appends the result to `out`.
    #[inline(never)]
    fn parse_escape(&mut self, out: &mut String, esc: Esc, stop: Stop<'_>) -> PResult<()> {
        let at = self.pos;
        self.pos += 1;
        let Some(c) = self.peek_char() else {
            out.push('\\');
            return Ok(());
        };
        if esc == Esc::Single {
            let is_delim = match stop {
                Stop::Delim(o, cl) => c == o || c == cl,
                Stop::Str(s) => s.starts_with(c),
                Stop::At(_) => false,
            };
            if c == '\\' || is_delim {
                self.pos += c.len_utf8();
                out.push(c);
            } else {
                out.push('\\');
            }
            return Ok(());
        }
        self.pos += c.len_utf8();
        let simple = match c {
            'n' => Some('\n'),
            't' => Some('\t'),
            'r' => Some('\r'),
            '0' => Some('\0'),
            'a' => Some('\x07'),
            'b' => Some('\x08'),
            'e' => Some('\x1b'),
            'f' => Some('\x0c'),
            _ => None,
        };
        if let Some(ch) = simple {
            out.push(ch);
            return Ok(());
        }
        match c {
            'x' => self.parse_codepoints(out, 16, at),
            'o' => self.parse_codepoints(out, 8, at),
            'c' => self.parse_char_names(out, at),
            c if c.is_alphanumeric() => {
                let mut m = String::from("Unrecognized backslash sequence '\\");
                m.push(c);
                m.push('\'');
                Err(self.error_at(at, &m))
            }
            c => {
                out.push(c);
                Ok(())
            }
        }
    }

    /// `\x41`, `\x[41,42]`, `\o101`, `\o[101]` after the letter.
    fn parse_codepoints(&mut self, out: &mut String, radix: u32, at: usize) -> PResult<()> {
        let bracketed = self.eat("[");
        loop {
            self.skip_hws();
            let ds = self.pos;
            while self
                .peek_char()
                .is_some_and(|c| c.is_digit(radix) || c == '_')
            {
                self.pos += 1;
            }
            let digits: String = self.src[ds..self.pos]
                .chars()
                .filter(|c| *c != '_')
                .collect();
            let cp = u32::from_str_radix(&digits, radix)
                .ok()
                .and_then(char::from_u32);
            match cp {
                Some(ch) => out.push(ch),
                None => return Err(self.error_at(at, "Invalid codepoint in escape")),
            }
            if !bracketed {
                return Ok(());
            }
            self.skip_hws();
            if self.eat(",") {
                continue;
            }
            if self.eat("]") {
                return Ok(());
            }
            return Err(self.expected("']' in codepoint escape"));
        }
    }

    /// `\c[65]`, `\c[LF, SPACE]` after the `c`.
    fn parse_char_names(&mut self, out: &mut String, at: usize) -> PResult<()> {
        if !self.eat("[") {
            return Err(self.error_at(at, "Expected '[' after \\c"));
        }
        loop {
            self.skip_hws();
            let ns = self.pos;
            while !self.at_eof() && !matches!(self.peek(), b',' | b']') {
                self.pos += 1;
            }
            let name = self.src[ns..self.pos].trim();
            let ch = if name.bytes().all(|b| b.is_ascii_digit()) && !name.is_empty() {
                name.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                char_by_name(name)
            };
            match ch {
                Some(c) => out.push(c),
                None => {
                    let mut m = String::from("Unknown character name '");
                    m.push_str(name);
                    m.push('\'');
                    return Err(self.error_at(at, &m));
                }
            }
            if self.eat(",") {
                continue;
            }
            if self.eat("]") {
                return Ok(());
            }
            return Err(self.unterminated(at, "\\c[...] escape"));
        }
    }

    /// At `$`/`@`/`%`/`&` inside an interpolating quote: parse the
    /// interpolated expression, or return `None` if the sigil is literal.
    #[inline(never)]
    pub(crate) fn try_interp_var(&mut self) -> PResult<Option<Expr>> {
        let start = self.pos;
        let sigil = self.peek();
        let n = self.char_at(start + 1);
        let n2 = self.char_at(start + 2);
        let ident_after = |c: Option<char>| c.is_some_and(Self::is_ident_start);
        let var_start =
            ident_after(n) || (matches!(n, Some('!' | '.' | '*' | '?' | '^')) && ident_after(n2));
        let ok = match sigil {
            b'$' => {
                var_start
                    || matches!(n, Some('(' | '/'))
                    || n.is_some_and(|c| c.is_ascii_digit())
                    || (n == Some('<') && ident_after(n2))
                    || (n == Some('!') && !ident_after(n2))
            }
            b'@' | b'%' => var_start || n == Some('('),
            _ => ident_after(n),
        };
        if !ok {
            return Ok(None);
        }
        let v = self.parse_variable()?;
        let is_contextualizer = !matches!(v.kind, ExprKind::Var(_));
        let after_var = self.pos;
        let (e, _) = self.parse_postfixes(v, Shape::Plain, true)?;
        if sigil != b'$' && !is_contextualizer && self.pos == after_var {
            // `@a` / `%h` / `&f` interpolate only with a postfix.
            self.pos = start;
            return Ok(None);
        }
        Ok(Some(e))
    }
}

/// Remove up to `indent` leading spaces/tabs from each line of the literal
/// parts (heredoc bodies are dedented by the terminator's indentation).
fn dedent(parts: &mut Vec<StrPart>, indent: usize) {
    if indent == 0 {
        return;
    }
    let mut strip = indent;
    for part in parts.iter_mut() {
        match part {
            StrPart::Lit(s) => {
                let mut out = String::with_capacity(s.len());
                for c in s.chars() {
                    if strip > 0 && (c == ' ' || c == '\t') {
                        strip -= 1;
                        continue;
                    }
                    strip = 0;
                    out.push(c);
                    if c == '\n' {
                        strip = indent;
                    }
                }
                *s = out.into();
            }
            StrPart::Expr(_) => strip = 0,
        }
    }
    parts.retain(|p| !matches!(p, StrPart::Lit(s) if s.is_empty()));
}

/// The few character names `\c[...]` understands.
fn char_by_name(name: &str) -> Option<char> {
    Some(match name {
        "LF" | "LINE FEED" | "NEW LINE" => '\n',
        "CR" | "CARRIAGE RETURN" => '\r',
        "SPACE" => ' ',
        "TAB" | "CHARACTER TABULATION" => '\t',
        "NUL" | "NULL" => '\0',
        "ESC" | "ESCAPE" => '\x1b',
        "BEL" | "BELL" => '\x07',
        "DEL" | "DELETE" => '\x7f',
        "NBSP" | "NO-BREAK SPACE" => '\u{a0}',
        _ => return None,
    })
}

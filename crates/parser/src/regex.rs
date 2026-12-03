//! The regex sub-parser: regex literals (`/.../`, `rx`, `m`, `s`, `S`),
//! named regex bodies (`token`, `rule`, `regex`) and standalone patterns
//! ([`parse_regex`]), producing [`RxNode`] trees.
//!
//! Precedence (loosest first): `||`, `&&`, `|`, `&`, sequence, quantified
//! atom. Parse-time modifiers (`:i`, `:s`, `:r`) are applied while parsing:
//! case-insensitivity is recorded on literal/class nodes, sigspace inserts
//! `<.ws>` subrule calls where whitespace follows an atom, and ratchet makes
//! quantifiers possessive unless marked `!` or `?`.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::*;
use crate::cursor::{closing_bracket, PResult, Parser};
use crate::error::ParseError;
use crate::expr::{mk, prec};
use crate::quote::{str_expr, QMode, Stop};

/// Parse-time regex modifiers.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct RxFlags {
    /// `:i` / `:ignorecase`.
    pub icase: bool,
    /// `:s` / `:sigspace` (and `rule`).
    pub sigspace: bool,
    /// `:r` / `:ratchet` (and `token`, `rule`).
    pub ratchet: bool,
}

/// Parse a standalone regex pattern (the text between delimiters), for
/// example a runtime `<$var>` interpolation compiled on the host. Uses a
/// fresh [`crate::ParseContext`]; see [`crate::ParseContext::parse_regex`].
pub fn parse_regex(src: &str, flags: RxFlags) -> Result<Regex, ParseError> {
    crate::ParseContext::new().parse_regex(src, flags)
}

fn rx(kind: RxKind, span: Span) -> RxNode {
    RxNode { kind, span }
}

fn ws_node(span: Span) -> RxNode {
    let mut s = subrule("ws");
    s.capture = false;
    rx(RxKind::Subrule(Box::new(s)), span)
}

fn is_ws_node(n: &RxNode) -> bool {
    matches!(&n.kind, RxKind::Subrule(s) if &*s.name == "ws" && !s.capture)
}

fn subrule(name: &str) -> Subrule {
    Subrule {
        name: name.into(),
        capture: true,
        alias: None,
        lexical: false,
        zero_width: None,
        args: Vec::new(),
        regex_arg: None,
    }
}

/// Merge adjacent literals with the same case sensitivity. `None` when the
/// merged list cannot be allocated.
fn merge_literals(items: Vec<RxNode>) -> Option<Vec<RxNode>> {
    let mut out: Vec<RxNode> = Vec::new();
    out.try_reserve_exact(items.len()).ok()?;
    for it in items {
        if let RxKind::Literal { text, icase } = &it.kind {
            if let Some(prev) = out.last_mut() {
                if let RxKind::Literal {
                    text: ptext,
                    icase: pi,
                } = &mut prev.kind
                {
                    if pi == icase {
                        let mut s = String::from(&**ptext);
                        s.push_str(text);
                        *ptext = s.into();
                        prev.span.end = it.span.end;
                        continue;
                    }
                }
            }
        }
        out.push(it);
    }
    Some(out)
}

fn backslash_class
(c: char) -> Option<(BuiltinClass, bool)> {
    let neg = c.is_ascii_uppercase();
    let class = match c.to_ascii_lowercase() {
        'd' => BuiltinClass::Digit,
        'w' => BuiltinClass::Word,
        's' => BuiltinClass::Space,
        'h' => BuiltinClass::HSpace,
        'v' => BuiltinClass::VSpace,
        'n' => BuiltinClass::Newline,
        't' => BuiltinClass::Tab,
        'r' => BuiltinClass::Return,
        'e' => BuiltinClass::Escape,
        'f' => BuiltinClass::FormFeed,
        _ => return None,
    };
    Some((class, neg))
}

impl<'s> Parser<'s> {
    /// A regex literal: at `/` for [`RegexLitKind::Rx`] written as `/.../`,
    /// otherwise just after the `rx`/`m`/`s`/`S` keyword.
    #[inline(never)]
    pub(crate) fn parse_regex_literal(
        &mut self,
        kind: RegexLitKind,
        start: usize,
    ) -> PResult<Expr> {
        let mut adverbs = Vec::new();
        let mut flags = RxFlags::default();
        while self.peek() == b':'
            && self
                .char_at(self.pos + 1)
                .is_some_and(|c| Self::is_ident_start(c) || c == '!')
        {
            let (pair, shape) = self.parse_colonpair()?;
            let arg = crate::expr::to_arg((pair, shape));
            if let Arg::Named { name, value, .. } = &arg {
                let on = !matches!(&value.kind, ExprKind::Ident(v) if &**v == "False");
                match &**name {
                    "i" | "ignorecase" => flags.icase = on,
                    "s" | "sigspace" => flags.sigspace = on,
                    "r" | "ratchet" => flags.ratchet = on,
                    _ => {}
                }
            }
            adverbs.push(arg);
        }
        let Some(open) = self.peek_char() else {
            return Err(self.expected("a regex delimiter"));
        };
        if open.is_alphanumeric() || open.is_whitespace() || open == '(' || open == ':' {
            return Err(self.expected("a regex delimiter"));
        }
        let close = closing_bracket(open).unwrap_or(open);
        self.pos += open.len_utf8();
        let regex = self.parse_regex_until(close, flags)?;
        let mut replacement = None;
        if matches!(kind, RegexLitKind::Subst | RegexLitKind::SubstCopy) {
            if open == close {
                let rs = self.pos;
                let parts = self.parse_quote_parts(Stop::Delim(open, close), QMode::DOUBLE, rs)?;
                replacement = Some(str_expr(parts, false, self.span(rs)));
            } else {
                self.skip_ws();
                if self.peek() == b'=' {
                    self.pos += 1;
                    replacement = Some(self.parse_expr(prec::ITEM_ASSIGN)?);
                } else {
                    let rs = self.pos;
                    let Some(o2) = self.peek_char() else {
                        return Err(self.expected("a substitution replacement"));
                    };
                    let c2 = closing_bracket(o2).unwrap_or(o2);
                    self.pos += o2.len_utf8();
                    let parts = self.parse_quote_parts(Stop::Delim(o2, c2), QMode::DOUBLE, rs)?;
                    replacement = Some(str_expr(parts, false, self.span(rs)));
                }
            }
        }
        let lit = RegexLit {
            kind,
            adverbs,
            regex,
            replacement,
        };
        Ok(mk(ExprKind::Regex(Box::new(lit)), self.span(start)))
    }

    /// Parse a regex body up to `close` (consumed); `'\0'` means end of input.
    pub(crate) fn parse_regex_until(&mut self, close: char, flags: RxFlags) -> PResult<Regex> {
        let start = self.pos;
        let mut f = flags;
        let saved = (self.rx_paren_depth, self.rx_delim);
        self.rx_paren_depth = 0;
        self.rx_delim = close;
        let r = self.rx_level(close, &mut f);
        self.rx_paren_depth = saved.0;
        self.rx_delim = saved.1;
        let node = r?;
        let end = self.pos;
        if close != '\0' {
            if self.peek_char() != Some(close) {
                if self.at_eof() {
                    return Err(self.unterminated(start, "regex"));
                }
                let mut m = String::from("Unexpected ");
                self.describe_here(&mut m);
                m.push_str(" in regex");
                return Err(self.error(&m));
            }
            self.pos += close.len_utf8();
        } else if !self.at_eof() {
            let mut m = String::from("Unexpected ");
            self.describe_here(&mut m);
            m.push_str(" in regex");
            return Err(self.error(&m));
        }
        Ok(Regex {
            node,
            ratchet: flags.ratchet,
            span: self.span_range(start, end),
        })
    }

    /// Whitespace and `#` comments inside a regex.
    fn rx_ws(&mut self) -> bool {
        let start = self.pos;
        loop {
            match self.peek() {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                b'#' => {
                    while !self.at_eof() && self.peek() != b'\n' {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
        self.pos != start
    }

    /// The separator at the cursor, as `(level, length)`: 0 `||`, 1 `&&`,
    /// 2 `|`, 3 `&` (loosest to tightest).
    fn rx_sep(&self) -> Option<(u8, usize)> {
        if self.starts("||") {
            Some((0, 2))
        } else if self.starts("&&") {
            Some((1, 2))
        } else if self.starts("|") {
            Some((2, 1))
        } else if self.starts("&") {
            Some((3, 1))
        } else {
            None
        }
    }

    /// Skip a leading `sep` (with the whitespace before it) if present.
    fn rx_leading(&mut self, sep: &str) {
        let save = self.pos;
        self.rx_ws();
        if self.starts(sep) && self.rx_sep().is_some_and(|(_, l)| l == sep.len()) {
            self.pos += sep.len();
        } else {
            self.pos = save;
        }
    }

    /// Sequences joined by `||`, `&&`, `|` and `&` up to `close`. The
    /// sequences and separators are read flat (no recursion per precedence
    /// level, which keeps the stack cost of a nested group small) and then
    /// grouped by precedence. A leading `||` or `|` is allowed, as in
    /// `[ | a | b ]`.
    fn rx_level(&mut self, close: char, flags: &mut RxFlags) -> PResult<RxNode> {
        self.rx_leading("||");
        self.rx_leading("|");
        let mut items = Vec::new();
        let mut seps = Vec::new();
        loop {
            let s = self.rx_seq(close, flags)?;
            self.push(&mut items, s)?;
            self.rx_ws();
            let Some((level, len)) = self.rx_sep() else {
                break;
            };
            self.pos += len;
            seps.push(level);
            if level < 2 {
                self.rx_leading("|");
            }
        }
        Ok(self.rx_group(items, &seps, 0))
    }

    /// Group `items` (separated by `seps`) into the node for precedence
    /// `level` and tighter.
    fn rx_group(&self, items: Vec<RxNode>, seps: &[u8], level: u8) -> RxNode {
        let mut items = items;
        if items.len() == 1 || level > 3 {
            if let Some(only) = items.pop() {
                return only;
            }
        }
        let mut parts = Vec::new();
        let mut cur = Vec::new();
        let mut cur_seps = Vec::new();
        for (i, it) in items.into_iter().enumerate() {
            cur.push(it);
            match seps.get(i) {
                Some(&l) if l == level => {
                    let run = core::mem::take(&mut cur);
                    parts.push(self.rx_group(run, &cur_seps, level + 1));
                    cur_seps.clear();
                }
                Some(&l) => cur_seps.push(l),
                None => {}
            }
        }
        parts.push(self.rx_group(cur, &cur_seps, level + 1));
        if parts.len() == 1 {
            if let Some(only) = parts.pop() {
                return only;
            }
        }
        let span = self.span_of_items(&parts);
        let kind = match level {
            0 => RxKind::AltSeq(parts),
            1 => RxKind::ConjSeq(parts),
            2 => RxKind::Alt(parts),
            _ => RxKind::Conj(parts),
        };
        rx(kind, span)
    }

    /// The span from the first to the last of `items` (empty at the cursor
    /// if there are none).
    fn span_of_items(&self, items: &[RxNode]) -> Span {
        match (items.first(), items.last()) {
            (Some(f), Some(l)) => self.span_range(f.span.start as usize, l.span.end as usize),
            _ => self.span_range(self.pos, self.pos),
        }
    }

    #[inline(never)]
    fn rx_seq(&mut self, close: char, flags: &mut RxFlags) -> PResult<RxNode> {
        let open = self.pos;
        let mut items: Vec<RxNode> = Vec::new();
        loop {
            let ws_start = self.pos;
            let had_ws = self.rx_ws();
            if had_ws && flags.sigspace && items.last().is_some_and(|l| !is_ws_node(l)) {
                self.push(&mut items, ws_node(self.span(ws_start)))?;
            }
            let Some(c) = self.peek_char() else {
                if close == '\0' {
                    break;
                }
                return Err(self.unterminated(open, "regex"));
            };
            if (c == close || c == self.rx_delim) && c != '\0' {
                break;
            }
            if matches!(c, '|' | '&' | ']') {
                break;
            }
            if c == ')' {
                if self.starts(")>") && self.rx_paren_depth == 0 {
                    let s = self.pos;
                    self.pos += 2;
                    self.push(&mut items, rx(RxKind::CaptureEnd, self.span(s)))?;
                    continue;
                }
                break;
            }
            let Some(atom) = self.rx_quantified(close, flags)? else {
                continue;
            };
            // goal matching: OPEN ~ CLOSE INNER
            let save = self.pos;
            self.rx_ws();
            if self.peek() == b'~' && !self.starts("~~") {
                self.pos += 1;
                self.rx_ws();
                let closing = self.rx_quantified_or_empty(close, flags)?;
                self.rx_ws();
                let inner = self.rx_quantified_or_empty(close, flags)?;
                self.push(&mut items, atom)?;
                self.push(&mut items, inner)?;
                self.push(&mut items, closing)?;
                continue;
            }
            self.pos = save;
            self.push(&mut items, atom)?;
        }
        let mut items = merge_literals(items).ok_or_else(|| self.aborted(crate::OUT_OF_MEMORY))?;

        Ok(match items.len() {
            0 => rx(RxKind::Empty, self.span_range(open, open)),
            1 => match items.pop() {
                Some(only) => only,
                None => rx(RxKind::Empty, self.span_range(open, open)),
            },
            _ => {
                let span = self.span_of_items(&items);
                rx(RxKind::Seq(items), span)
            }
        })
    }

    fn rx_quantified_or_empty(&mut self, close: char, flags: &mut RxFlags) -> PResult<RxNode> {
        let at = self.pos;
        Ok(match self.rx_quantified(close, flags)? {
            Some(n) => n,
            None => rx(RxKind::Empty, self.span_range(at, at)),
        })
    }

    fn rx_quantified(&mut self, close: char, flags: &mut RxFlags) -> PResult<Option<RxNode>> {
        let start = self.pos;
        let Some(atom) = self.rx_atom(close, flags)? else {
            return Ok(None);
        };
        let save = self.pos;
        self.rx_ws();
        let mut greed = None;
        let (min, max) = if self.starts("**") {
            self.pos += 2;
            self.rx_ws();
            // `**` takes its backtracking modifier before the count
            greed = self.rx_backmod();
            self.rx_ws();
            self.rx_count_range()?
        } else {
            match self.peek() {
                b'*' => {
                    self.pos += 1;
                    (0, None)
                }
                b'+' => {
                    self.pos += 1;
                    (1, None)
                }
                b'?' => {
                    self.pos += 1;
                    (0, Some(1))
                }
                _ => {
                    self.pos = save;
                    return Ok(Some(atom));
                }
            }
        };
        let greed = match greed.or_else(|| self.rx_backmod()) {
            Some(g) => g,
            None if flags.ratchet => Greed::Possessive,
            None => Greed::Greedy,
        };
        let mut sep = None;
        let mut trailing_sep = false;
        let save = self.pos;
        self.rx_ws();
        if self.starts("%%") || self.peek() == b'%' {
            trailing_sep = self.starts("%%");
            self.pos += if trailing_sep { 2 } else { 1 };
            self.rx_ws();
            match self.rx_atom(close, flags)? {
                Some(s) => sep = Some(s),
                None => return Err(self.expected("a separator after '%'")),
            }
        } else {
            self.pos = save;
        }
        let q = RxQuant {
            atom,
            min,
            max,
            greed,
            sep,
            trailing_sep,
        };
        Ok(Some(rx(RxKind::Quant(Box::new(q)), self.span(start))))
    }

    /// A backtracking modifier at the cursor: `?` frugal, `!` greedy, `:`
    /// possessive (not the `:` of an inline adverb such as `:i`).
    fn rx_backmod(&mut self) -> Option<Greed> {
        if self.eat("?") {
            Some(Greed::Frugal)
        } else if self.eat("!") {
            Some(Greed::Greedy)
        } else if self.peek() == b':'
            && !self
                .char_at(self.pos + 1)
                .is_some_and(|c| Self::is_ident_start(c) || c == ':' || c == '!')
        {
            self.pos += 1;
            Some(Greed::Possessive)
        } else {
            None
        }
    }

    /// `** N`, `** N..M`, `** N..*`, `** ^N`.
    fn rx_count_range(&mut self) -> PResult<(u32, Option<u32>)> {
        let upto = self.eat("^");
        let Some(lo) = self.rx_uint() else {
            return Err(self.expected("a repetition count after '**'"));
        };
        if upto {
            return Ok((0, Some(lo.saturating_sub(1))));
        }
        if self.eat("..") {
            if self.eat("*") {
                return Ok((lo, None));
            }
            let Some(hi) = self.rx_uint() else {
                return Err(self.expected("an upper repetition bound"));
            };
            return Ok((lo, Some(hi)));
        }
        Ok((lo, Some(lo)))
    }

    fn rx_uint(&mut self) -> Option<u32> {
        let s = self.pos;
        while self.peek().is_ascii_digit() {
            self.pos += 1;
        }
        self.src[s..self.pos].parse().ok()
    }

    /// One atom, or `None` for an inline modifier (`:i`).
    fn rx_atom(&mut self, close: char, flags: &mut RxFlags) -> PResult<Option<RxNode>> {
        let start = self.pos;
        // an atom that nests (group, named capture) costs about two levels
        let kind = self.guarded_n(2, |p| p.rx_atom_kind(close, flags))?;
        Ok(kind.map(|k| rx(k, self.span(start))))
    }

    fn rx_atom_kind(&mut self, close: char, flags: &mut RxFlags) -> PResult<Option<RxKind>> {
        let start = self.pos;
        let Some(c) = self.peek_char() else {
            return Err(self.expected("a regex atom"));
        };
        let kind = match c {
            c if Self::is_ident_char(c) => {
                self.pos += c.len_utf8();
                let mut s = String::new();
                s.push(c);
                RxKind::Literal {
                    text: s.into(),
                    icase: flags.icase,
                }
            }
            '.' => {
                self.pos += 1;
                RxKind::Any
            }
            '\\' => self.rx_escape(flags)?,
            '^' => {
                if self.starts("^^") {
                    self.pos += 2;
                    RxKind::Anchor(RxAnchor::LineStart)
                } else {
                    self.pos += 1;
                    RxKind::Anchor(RxAnchor::Start)
                }
            }
            '$' => {
                let n = self.char_at(self.pos + 1);
                if self.starts("$$")
                    && !self.char_at(self.pos + 2).is_some_and(Self::is_ident_start)
                {
                    self.pos += 2;
                    RxKind::Anchor(RxAnchor::LineEnd)
                } else if n
                    .is_some_and(|n| Self::is_ident_start(n) || n.is_ascii_digit() || n == '<')
                    || (matches!(n, Some('!' | '.' | '*' | '?' | '^'))
                        && self.char_at(self.pos + 2).is_some_and(Self::is_ident_start))
                {
                    self.rx_variable(close, flags)?
                } else {
                    self.pos += 1;
                    RxKind::Anchor(RxAnchor::End)
                }
            }
            '«' => {
                self.pos += c.len_utf8();
                RxKind::Anchor(RxAnchor::WordStart)
            }
            '»' => {
                self.pos += c.len_utf8();
                RxKind::Anchor(RxAnchor::WordEnd)
            }
            '<' if self.starts("<<") => {
                self.pos += 2;
                RxKind::Anchor(RxAnchor::WordStart)
            }
            '>' if self.starts(">>") => {
                self.pos += 2;
                RxKind::Anchor(RxAnchor::WordEnd)
            }
            '<' => {
                self.pos += 1;
                self.rx_assertion(flags)?
            }
            '(' => {
                self.pos += 1;
                self.rx_paren_depth += 1;
                let mut inner_flags = *flags;
                let r = self.rx_level(')', &mut inner_flags);
                self.rx_paren_depth -= 1;
                let inner = r?;
                self.rx_close(start, ')', "capture group")?;
                RxKind::Capture(Box::new(inner))
            }
            '[' => {
                self.pos += 1;
                let saved = self.rx_paren_depth;
                self.rx_paren_depth = 0;
                let mut inner_flags = *flags;
                let r = self.rx_level(']', &mut inner_flags);
                self.rx_paren_depth = saved;
                let inner = r?;
                self.rx_close(start, ']', "group")?;
                RxKind::Group(Box::new(inner))
            }
            '{' => {
                let b = self.parse_block()?;
                RxKind::Code(Box::new(b))
            }
            '\'' | '"' | '「' | '“' | '‘' | '｢' => {
                let e = self.parse_quote_literal()?;
                quoted(e, flags)
            }
            ':' => {
                self.pos += 1;
                return self.rx_modifier(flags);
            }
            '@' => self.rx_variable(close, flags)?,
            _ => {
                let mut m = String::from("Unrecognized regex metacharacter '");
                m.push(c);
                m.push_str("' (must be quoted or escaped to match literally)");
                return Err(self.error(&m));
            }
        };
        Ok(Some(kind))
    }

    fn rx_close(&mut self, open: usize, c: char, what: &str) -> PResult<()> {
        if self.peek_char() == Some(c) {
            self.pos += 1;
            return Ok(());
        }
        if self.at_eof() {
            return Err(self.unterminated(open, what));
        }
        let mut m = String::from("Expected '");
        m.push(c);
        m.push_str("' to close ");
        m.push_str(what);
        Err(self.error(&m))
    }

    /// `$x`, `@a`, `$0`, `$<name>`, `$<name>=atom`.
    fn rx_variable(&mut self, close: char, flags: &mut RxFlags) -> PResult<RxKind> {
        let v = self.parse_variable()?;
        match v.kind {
            ExprKind::MatchPos(n) => Ok(RxKind::Backref(Backref::Pos(n))),
            ExprKind::MatchNamed(name) => {
                let save = self.pos;
                self.rx_ws();
                if self.peek() == b'=' && self.peek_at(1) != b'=' {
                    self.pos += 1;
                    self.rx_ws();
                    let Some(node) = self.rx_quantified(close, flags)? else {
                        return Err(self.expected("an atom after '$<name>='"));
                    };
                    return Ok(RxKind::Named {
                        name,
                        node: Box::new(node),
                    });
                }
                self.pos = save;
                Ok(RxKind::Backref(Backref::Named(name)))
            }
            _ => Ok(RxKind::Interp {
                expr: Box::new(v),
                as_regex: false,
                icase: flags.icase,
            }),
        }
    }

    /// Inline modifiers after `:` (`:i`, `:!s`, `:ratchet`) and `:my` decls.
    fn rx_modifier(&mut self, flags: &mut RxFlags) -> PResult<Option<RxKind>> {
        if self.at_kw("my") || self.at_kw("our") || self.at_kw("state") || self.at_kw("constant") {
            let start = self.pos;
            let e = self.parse_expr(prec::LOWEST)?;
            self.skip_ws();
            if !self.eat(";") {
                return Err(self.expected("';' after :my declaration"));
            }
            let stmt = Stmt {
                kind: StmtKind::Expr(e),
                labels: Vec::new(),
                span: self.span(start),
            };
            return Ok(Some(RxKind::Decl(Box::new(stmt))));
        }
        let on = !self.eat("!");
        let Some(name) = self.ident() else {
            return Err(self.error("Backtracking control ':' is not supported"));
        };
        match name {
            "i" | "ignorecase" => flags.icase = on,
            "s" | "sigspace" => flags.sigspace = on,
            "r" | "ratchet" => flags.ratchet = on,
            "m" | "ignoremark" => {}
            _ => {
                let mut m = String::from("Unsupported regex modifier :");
                m.push_str(name);
                return Err(self.error(&m));
            }
        }
        Ok(None)
    }

    fn rx_escape(&mut self, flags: &RxFlags) -> PResult<RxKind> {
        let at = self.pos;
        self.pos += 1;
        let Some(c) = self.bump() else {
            return Err(self.unterminated(at, "regex escape"));
        };
        if let Some((class, negated)) = backslash_class(c) {
            return Ok(RxKind::Builtin { class, negated });
        }
        let mut s = String::new();
        match c {
            'x' | 'o' | 'c' => {
                self.pos = at;
                self.rx_char_escape(&mut s)?;
            }
            '0' => s.push('\0'),
            c if c.is_alphanumeric() => {
                let mut m = String::from("Unrecognized backslash sequence '\\");
                m.push(c);
                m.push_str("' in regex");
                return Err(self.error_at(at, &m));
            }
            c => s.push(c),
        }
        Ok(RxKind::Literal {
            text: s.into(),
            icase: flags.icase,
        })
    }

    /// `\xNN`, `\x[..]`, `\o[..]`, `\c[..]` at the backslash, appending the
    /// characters to `out`.
    fn rx_char_escape(&mut self, out: &mut String) -> PResult<()> {
        // Reuse the string escape reader by treating it as a double-quoted
        // escape sequence.
        let start = self.pos;
        let save_len = out.len();
        let parts = {
            let end = self.escape_end(start);
            let save = self.pos;
            self.pos = start;
            let r = self.parse_quote_parts(
                Stop::At(end),
                QMode {
                    interp: false,
                    closures: false,
                    esc: crate::quote::Esc::Double,
                },
                start,
            );
            if r.is_err() {
                self.pos = save;
            }
            r?
        };
        for p in parts {
            if let StrPart::Lit(s) = p {
                out.push_str(&s);
            }
        }
        if out.len() == save_len {
            return Err(self.error_at(start, "Invalid escape in regex"));
        }
        Ok(())
    }

    /// End of a `\x..`/`\o..`/`\c[..]` escape starting at `start`.
    fn escape_end(&self, start: usize) -> usize {
        let mut p = start + 2;
        if self.byte_at(p) == b'[' {
            while p < self.src.len() && self.byte_at(p) != b']' {
                p += 1;
            }
            return (p + 1).min(self.src.len());
        }
        while self.byte_at(p).is_ascii_hexdigit() {
            p += 1;
        }
        p
    }

    /// After `<`: assertions, subrules, classes, interpolation.
    fn rx_assertion(&mut self, flags: &mut RxFlags) -> PResult<RxKind> {
        self.guarded(|p| p.rx_assertion_inner(flags))
    }

    fn rx_assertion_inner(&mut self, flags: &mut RxFlags) -> PResult<RxKind> {
        let start = self.pos - 1;
        let c = self.peek_char().unwrap_or('\0');
        let n = self.char_at(self.pos + 1).unwrap_or('\0');
        let class = |class, flags: &RxFlags| RxKind::Class {
            class,
            icase: flags.icase,
        };
        match c {
            '[' | ':' => Ok(class(self.rx_class(None)?, flags)),
            '+' | '-' if n == '[' || n == ':' || Self::is_ident_start(n) => {
                Ok(class(self.rx_class(None)?, flags))
            }
            '?' | '!' => {
                let negated = c == '!';
                self.pos += 1;
                match self.peek() {
                    b'{' => {
                        let b = self.parse_block()?;
                        self.rx_close(start, '>', "assertion")?;
                        Ok(RxKind::CodeAssert {
                            code: Box::new(b),
                            negated,
                        })
                    }
                    b'>' => {
                        self.pos += 1;
                        Ok(if negated { RxKind::Fail } else { RxKind::Pass })
                    }
                    b'[' | b':' | b'-' | b'+' => {
                        let cs = self.pos;
                        let cls = class(self.rx_class(None)?, flags);
                        let mut s = subrule("before");
                        s.capture = false;
                        s.zero_width = Some(negated);
                        s.regex_arg = Some(rx(cls, self.span(cs)));
                        Ok(RxKind::Subrule(Box::new(s)))
                    }
                    b'|' => {
                        self.pos += 1;
                        let _ = self.ident();
                        self.rx_close(start, '>', "assertion")?;
                        Ok(RxKind::Anchor(if negated {
                            RxAnchor::NotWordBoundary
                        } else {
                            RxAnchor::WordBoundary
                        }))
                    }
                    _ => {
                        let Some(name) = self.qualified_ident() else {
                            return Err(self.expected("an assertion name"));
                        };
                        let mut s = subrule(name);
                        s.capture = false;
                        s.zero_width = Some(negated);
                        self.rx_subrule_rest(s, start, flags)
                    }
                }
            }
            '.' => {
                self.pos += 1;
                let Some(name) = self.qualified_ident() else {
                    return Err(self.expected("a rule name"));
                };
                let mut s = subrule(name);
                s.capture = false;
                self.rx_subrule_rest(s, start, flags)
            }
            '&' => {
                self.pos += 1;
                let Some(name) = self.qualified_ident() else {
                    return Err(self.expected("a regex name"));
                };
                let mut s = subrule(name);
                s.capture = false;
                s.lexical = true;
                self.rx_subrule_rest(s, start, flags)
            }
            '$' | '@' => {
                let v = self.parse_variable()?;
                self.rx_close(start, '>', "assertion")?;
                Ok(RxKind::Interp {
                    expr: Box::new(v),
                    as_regex: true,
                    icase: flags.icase,
                })
            }
            '{' => {
                let bs = self.pos;
                let b = self.parse_block()?;
                self.rx_close(start, '>', "assertion")?;
                let e = mk(
                    ExprKind::StmtPrefix {
                        prefix: StmtPrefix::Do,
                        body: Box::new(b),
                    },
                    self.span(bs),
                );
                Ok(RxKind::Interp {
                    expr: Box::new(e),
                    as_regex: true,
                    icase: flags.icase,
                })
            }
            '(' => {
                self.pos += 1;
                Ok(RxKind::CaptureStart)
            }
            '|' => {
                self.pos += 1;
                let _ = self.ident();
                self.rx_close(start, '>', "assertion")?;
                Ok(RxKind::Anchor(RxAnchor::WordBoundary))
            }
            '\'' | '"' => {
                let e = self.parse_quote_literal()?;
                self.rx_close(start, '>', "assertion")?;
                Ok(quoted(e, flags))
            }
            '~' if self.starts("~~") => {
                self.pos += 2;
                self.rx_close(start, '>', "assertion")?;
                let mut s = subrule("~~");
                s.capture = false;
                Ok(RxKind::Subrule(Box::new(s)))
            }
            c if Self::is_ident_start(c) => {
                let name = self.qualified_ident().unwrap_or("");
                let s = subrule(name);
                self.rx_subrule_rest(s, start, flags)
            }
            _ => Err(self.error("Unrecognized assertion")),
        }
    }

    /// After a subrule name: `>`, `=alias`, `(args)`, ` regex-arg`, or a
    /// class composition (`<alpha + [_]>`).
    fn rx_subrule_rest(
        &mut self,
        mut s: Subrule,
        start: usize,
        flags: &mut RxFlags,
    ) -> PResult<RxKind> {
        match self.peek() {
            b'>' => {
                self.pos += 1;
                Ok(RxKind::Subrule(Box::new(s)))
            }
            b'=' => {
                self.pos += 1;
                let alias = s.name;
                let is = self.pos;
                let inner = self.rx_assertion(flags)?;
                Ok(match inner {
                    RxKind::Subrule(mut sub) if sub.alias.is_none() => {
                        sub.alias = Some(alias);
                        sub.capture = true;
                        RxKind::Subrule(sub)
                    }
                    other => RxKind::Named {
                        name: alias,
                        node: Box::new(rx(other, self.span(is))),
                    },
                })
            }
            b'(' => {
                s.args = self.parse_paren_args()?;
                self.rx_close(start, '>', "subrule call")?;
                Ok(RxKind::Subrule(Box::new(s)))
            }
            b' ' | b'\t' | b'\n' => {
                let save = self.pos;
                self.rx_ws();
                if matches!(self.peek(), b'+' | b'-') && s.zero_width.is_none() && s.capture {
                    self.pos = save;
                    let class = self.rx_class(Some(ClassSet::Named(s.name)))?;
                    return Ok(RxKind::Class {
                        class,
                        icase: flags.icase,
                    });
                }
                let mut f = *flags;
                let arg = self.rx_level('>', &mut f)?;
                self.rx_close(start, '>', "subrule argument")?;
                s.regex_arg = Some(arg);
                Ok(RxKind::Subrule(Box::new(s)))
            }
            b'+' | b'-' => {
                let class = self.rx_class(Some(ClassSet::Named(s.name)))?;
                Ok(RxKind::Class {
                    class,
                    icase: flags.icase,
                })
            }
            b':' => {
                Err(self.error("Colon-form subrule arguments are not supported; use <name(...)>"))
            }
            _ => Err(self.expected("'>' to close subrule")),
        }
    }

    /// Character class terms up to and including `>`.
    fn rx_class(&mut self, first: Option<ClassSet>) -> PResult<CharClass> {
        let open = self.pos;
        let mut terms = Vec::new();
        if let Some(f) = first {
            terms.push((false, f));
        }
        loop {
            self.rx_ws();
            if self.peek() == b'>' {
                self.pos += 1;
                break;
            }
            if self.at_eof() {
                return Err(self.unterminated(open, "character class"));
            }
            let negate = if self.eat("-") {
                true
            } else {
                if !self.eat("+") && !terms.is_empty() {
                    return Err(self.expected("'+', '-' or '>' in character class"));
                }
                false
            };
            self.rx_ws();
            let set = match self.peek() {
                b'[' => self.rx_bracket_set()?,
                b':' => {
                    self.pos += 1;
                    let neg = self.eat("!");
                    let Some(name) = self.ident() else {
                        return Err(self.expected("a property name"));
                    };
                    ClassSet::Prop(name.into(), neg)
                }
                _ => match self.qualified_ident() {
                    Some(name) => ClassSet::Named(name.into()),
                    None => return Err(self.expected("a character class")),
                },
            };
            terms.push((negate, set));
        }
        Ok(CharClass { terms })
    }

    /// `[a..z \d _]` at the `[`.
    fn rx_bracket_set(&mut self) -> PResult<ClassSet> {
        let open = self.pos;
        self.pos += 1;
        let mut ranges = Vec::new();
        let mut classes = Vec::new();
        loop {
            while matches!(self.peek(), b' ' | b'\t' | b'\n' | b'\r') {
                self.pos += 1;
            }
            let Some(c) = self.peek_char() else {
                return Err(self.unterminated(open, "character class"));
            };
            if c == ']' {
                self.pos += 1;
                break;
            }
            let lo = match self.rx_class_char()? {
                Ok(ch) => ch,
                Err(cls) => {
                    classes.push(cls);
                    continue;
                }
            };
            let save = self.pos;
            while matches!(self.peek(), b' ' | b'\t') {
                self.pos += 1;
            }
            if self.eat("..") {
                while matches!(self.peek(), b' ' | b'\t') {
                    self.pos += 1;
                }
                match self.rx_class_char()? {
                    Ok(hi) => ranges.push((lo, hi)),
                    Err(_) => return Err(self.error("Invalid character range")),
                }
            } else {
                self.pos = save;
                ranges.push((lo, lo));
            }
        }
        Ok(ClassSet::Chars { ranges, classes })
    }

    /// One character inside `[...]`, or a backslash class.
    fn rx_class_char(&mut self) -> PResult<Result<char, (BuiltinClass, bool)>> {
        let Some(c) = self.peek_char() else {
            return Err(self.expected("a character"));
        };
        if c != '\\' {
            self.pos += c.len_utf8();
            return Ok(Ok(c));
        }
        let at = self.pos;
        self.pos += 1;
        let Some(e) = self.bump() else {
            return Err(self.unterminated(at, "escape"));
        };
        let ch = match e {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'e' => '\x1b',
            'f' => '\x0c',
            '0' => '\0',
            'x' | 'o' | 'c' => {
                self.pos = at;
                let mut s = String::new();
                self.rx_char_escape(&mut s)?;
                let end = self.escape_end(at);
                self.pos = end;
                return Ok(Ok(s.chars().next().unwrap_or('\0')));
            }
            _ => {
                if let Some(cls) = backslash_class(e) {
                    return Ok(Err(cls));
                }
                if e.is_alphanumeric() {
                    return Err(
                        self.error_at(at, "Unrecognized backslash sequence in character class")
                    );
                }
                e
            }
        };
        Ok(Ok(ch))
    }
}

/// A quoted literal inside a regex (`'a b'`, `"$x"`, `<'x'>`).
fn quoted(e: Expr, flags: &RxFlags) -> RxKind {
    match e.kind {
        ExprKind::Str(text) => RxKind::Literal {
            text,
            icase: flags.icase,
        },
        kind => RxKind::Interp {
            expr: Box::new(Expr { kind, span: e.span }),
            as_regex: false,
            icase: flags.icase,
        },
    }
}

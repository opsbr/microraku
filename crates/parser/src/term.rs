//! Terms: literals, variables, names, calls, composers, blocks and the
//! keyword-introduced expressions (declarations, statement prefixes,
//! phasers, control flow).

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::*;
use crate::cursor::{PResult, Parser};
use crate::expr::{mk, prec, Parsed, Shape, MODIFIER_KWS};

/// Native type names (always terms).
const NATIVE_TYPES: &[&str] = &[
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "num",
    "num32",
    "num64",
    "str",
    "byte",
    "atomicint",
];

/// Lower-case builtins that are terms, not listops.
const TERM_BUILTINS: &[&str] = &[
    "now",
    "time",
    "rand",
    "pi",
    "e",
    "tau",
    "i",
    "π",
    "τ",
    "𝑒",
    "callsame",
    "nextsame",
    "nextcallee",
];

fn stmt_prefix_of(w: &str) -> Option<StmtPrefix> {
    Some(match w {
        "do" => StmtPrefix::Do,
        "try" => StmtPrefix::Try,
        "gather" => StmtPrefix::Gather,
        "start" => StmtPrefix::Start,
        "react" => StmtPrefix::React,
        "supply" => StmtPrefix::Supply,
        "lazy" => StmtPrefix::Lazy,
        "eager" => StmtPrefix::Eager,
        "sink" => StmtPrefix::Sink,
        "quietly" => StmtPrefix::Quietly,
        "once" => StmtPrefix::Once,
        _ => return None,
    })
}

pub(crate) fn phaser_of(w: &str) -> Option<PhaserKind> {
    Some(match w {
        "BEGIN" => PhaserKind::Begin,
        "CHECK" => PhaserKind::Check,
        "INIT" => PhaserKind::Init,
        "END" => PhaserKind::End,
        "ENTER" => PhaserKind::Enter,
        "LEAVE" => PhaserKind::Leave,
        "KEEP" => PhaserKind::Keep,
        "UNDO" => PhaserKind::Undo,
        "FIRST" => PhaserKind::First,
        "NEXT" => PhaserKind::Next,
        "LAST" => PhaserKind::Last,
        "PRE" => PhaserKind::Pre,
        "POST" => PhaserKind::Post,
        "CATCH" => PhaserKind::Catch,
        "CONTROL" => PhaserKind::Control,
        "QUIT" => PhaserKind::Quit,
        "CLOSE" => PhaserKind::Close,
        _ => return None,
    })
}

fn control_of(w: &str) -> Option<ControlKind> {
    Some(match w {
        "return" => ControlKind::Return,
        "take" => ControlKind::Take,
        "emit" => ControlKind::Emit,
        "done" => ControlKind::Done,
        "last" => ControlKind::Last,
        "next" => ControlKind::Next,
        "redo" => ControlKind::Redo,
        "succeed" => ControlKind::Succeed,
        "proceed" => ControlKind::Proceed,
        _ => return None,
    })
}

/// Delimiters accepted directly after `q`, `qq`, `rx`, `m`, `s`, ...
pub(crate) fn is_quote_delim(c: char) -> bool {
    matches!(
        c,
        '/' | '{' | '[' | '<' | '«' | '|' | '!' | '\'' | '"' | '「' | '｢' | '~' | '^' | '`'
    )
}

impl<'s> Parser<'s> {
    /// A term (without prefix or postfix operators).
    pub(crate) fn parse_primary(&mut self) -> PResult<Parsed> {
        self.skip_ws();
        let start = self.pos;
        let Some(c) = self.peek_char() else {
            return Err(self.expected("a term"));
        };
        let e = match c {
            '0'..='9' => self.parse_number()?,
            '\'' | '"' | '「' | '“' | '‘' | '｢' => self.parse_quote_literal()?,
            '$' | '@' | '%' | '&' => self.parse_variable()?,
            '(' => return self.parse_paren(),
            '[' => match self.try_parse_reduce()? {
                Some(r) => r,
                None => self.parse_array_composer()?,
            },
            '{' => self.parse_block_or_hash()?,
            '/' => self.parse_regex_literal(RegexLitKind::Rx, start)?,
            '<' if self.starts("<->") => self.parse_pointy_expr()?,
            '<' if self.starts("<<") => {
                self.pos += 2;
                self.parse_interp_words_body(">>", start)?
            }
            '<' => {
                self.pos += 1;
                self.parse_words_body('<', '>', start)?
            }
            '«' => {
                self.pos += c.len_utf8();
                self.parse_interp_words_body("»", start)?
            }
            '-' if self.starts("->") => self.parse_pointy_expr()?,
            '*' => {
                if self.starts("**") {
                    return Err(self.error("HyperWhatever (**) is not supported"));
                }
                self.pos += 1;
                mk(ExprKind::Whatever, self.span(start))
            }
            '.' if self.starts("...") => {
                self.pos += 3;
                mk(ExprKind::Stub(StubKind::Fail), self.span(start))
            }
            '…' => {
                self.pos += c.len_utf8();
                mk(ExprKind::Stub(StubKind::Fail), self.span(start))
            }
            '.' => {
                let n = self.char_at(self.pos + 1);
                if matches!(n, Some('[' | '{' | '<' | '(' | '«')) {
                    // `.[0]`, `.<k>`, `.{$k}`, `.(...)`: postcircumfix on `$_`
                    let topic = self.implicit_topic(start);
                    return self.parse_postfixes(topic, Shape::Plain, false);
                }
                let ok = n.is_some_and(|n| {
                    Self::is_ident_start(n)
                        || matches!(n, '^' | '?' | '+' | '*' | '&' | '$' | '"' | '\'' | '=')
                });
                if !ok {
                    return Err(self.expected("a term"));
                }
                self.pos += 1;
                let mutate = self.eat("=");
                self.parse_method_after_dot(None, start, false, mutate, false)?
            }
            ':' if self.starts("::") => {
                if let Some(name) = self.compile_time_type_name() {
                    let name = String::from(name);
                    return Ok((self.finish_type_term(name, start)?, Shape::Plain));
                }
                return Err(self.error("Indirect names (::(...)) are not supported"));
            }
            ':' => return self.parse_colonpair(),
            '!' if self.starts("!!!") => {
                self.pos += 3;
                mk(ExprKind::Stub(StubKind::Die), self.span(start))
            }
            '?' if self.starts("???") => {
                self.pos += 3;
                mk(ExprKind::Stub(StubKind::Warn), self.span(start))
            }
            '∞' => {
                self.pos += c.len_utf8();
                mk(ExprKind::Ident("Inf".into()), self.span(start))
            }
            '\\' => return Err(self.error("Capture literals (\\(...)) are not supported")),
            c if Self::is_ident_start(c) => return self.parse_ident_term(),
            _ => return Err(self.expected("a term")),
        };
        Ok((e, Shape::Plain))
    }

    // ----- numbers -----

    #[inline(never)]
    pub(crate) fn parse_number(&mut self) -> PResult<Expr> {
        let start = self.pos;
        let radix = if self.peek() == b'0' {
            match self.peek_at(1) {
                b'x' => 16,
                b'o' => 8,
                b'b' => 2,
                b'd' => 10,
                _ => 0,
            }
        } else {
            0
        };
        if radix != 0 && (self.peek_at(2) as char).is_digit(radix) {
            self.pos += 2;
            let digits = self.scan_digits(radix);
            self.check_number_end()?;
            return Ok(mk(
                ExprKind::Int(IntLit {
                    radix: radix as u8,
                    digits: digits.into(),
                }),
                self.span(start),
            ));
        }
        let mut text = self.scan_digits(10);
        let mut is_dec = false;
        let mut is_num = false;
        if self.peek() == b'.' && self.peek_at(1).is_ascii_digit() {
            self.pos += 1;
            text.push('.');
            text.push_str(&self.scan_digits(10));
            is_dec = true;
        }
        if matches!(self.peek(), b'e' | b'E') {
            let n1 = self.peek_at(1);
            let ok = n1.is_ascii_digit()
                || (matches!(n1, b'+' | b'-') && self.peek_at(2).is_ascii_digit());
            if ok {
                self.pos += 1;
                text.push('e');
                if matches!(self.peek(), b'+' | b'-') {
                    text.push(self.peek() as char);
                    self.pos += 1;
                }
                text.push_str(&self.scan_digits(10));
                is_num = true;
            }
        }
        self.check_number_end()?;
        let kind = if is_num {
            ExprKind::Num(text.into())
        } else if is_dec {
            ExprKind::Dec(text.into())
        } else {
            ExprKind::Int(IntLit {
                radix: 10,
                digits: text.into(),
            })
        };
        Ok(mk(kind, self.span(start)))
    }

    /// Digits in `radix` with `_` separators (removed).
    fn scan_digits(&mut self, radix: u32) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek_char() {
            if c.is_digit(radix) {
                s.push(c);
                self.pos += 1;
            } else if c == '_'
                && self
                    .char_at(self.pos + 1)
                    .is_some_and(|d| d.is_digit(radix))
            {
                self.pos += 1;
            } else {
                break;
            }
        }
        s
    }

    fn check_number_end(&mut self) -> PResult<()> {
        if self.peek_char().is_some_and(Self::is_ident_char) {
            return Err(self.error("Malformed number"));
        }
        Ok(())
    }

    // ----- variables -----

    /// A variable or contextualiser at a sigil.
    #[inline(never)]
    pub(crate) fn parse_variable(&mut self) -> PResult<Expr> {
        let start = self.pos;
        let sigil = match self.peek() {
            b'$' => Sigil::Scalar,
            b'@' => Sigil::Array,
            b'%' => Sigil::Hash,
            b'&' => Sigil::Code,
            _ => return Err(self.expected("a variable")),
        };
        self.pos += 1;
        let c = self.peek_char();
        // contextualisers: $(...), @(...), %(...), @$x, $@a
        if c == Some('(') {
            let (inner, _) = self.parse_paren()?;
            let inner = match inner.kind {
                ExprKind::List(ref v) if v.is_empty() => None,
                _ => Some(Box::new(inner)),
            };
            let kind = match (sigil, inner) {
                (Sigil::Hash, i) => ExprKind::Hash(i),
                (s, Some(i)) => ExprKind::Contextualize { sigil: s, expr: i },
                (s, None) => ExprKind::Contextualize {
                    sigil: s,
                    expr: Box::new(mk(ExprKind::List(Vec::new()), self.span(start))),
                },
            };
            return Ok(mk(kind, self.span(start)));
        }
        if matches!(c, Some('$' | '@' | '%' | '&')) && self.var_start_at(self.pos + 1) {
            let inner = self.parse_variable()?;
            return Ok(mk(
                ExprKind::Contextualize {
                    sigil,
                    expr: Box::new(inner),
                },
                self.span(start),
            ));
        }
        let next_is_ident =
            |p: &Self, off: usize| p.char_at(p.pos + off).is_some_and(Self::is_ident_start);
        let twigil = match c {
            Some('!') if next_is_ident(self, 1) => Twigil::Attr,
            Some('.') if next_is_ident(self, 1) => Twigil::Public,
            Some('*') if next_is_ident(self, 1) => Twigil::Dynamic,
            Some('?') if next_is_ident(self, 1) => Twigil::CompileTime,
            Some('^') if next_is_ident(self, 1) => Twigil::Placeholder,
            Some(':') if next_is_ident(self, 1) => Twigil::NamedPlaceholder,
            _ => Twigil::None,
        };
        if twigil != Twigil::None {
            self.pos += 1;
        }
        if let Some(name) = self.parse_var_name()? {
            let v = VarName {
                sigil,
                twigil,
                name: name.into(),
                span: self.span(start),
            };
            if matches!(twigil, Twigil::Placeholder | Twigil::NamedPlaceholder) {
                self.note_placeholder(&v);
            }
            return Ok(mk(ExprKind::Var(v), self.span(start)));
        }
        // special forms
        match (sigil, self.peek()) {
            (Sigil::Scalar, b'/') => {
                self.pos += 1;
                Ok(self.special_var(sigil, "/", start))
            }
            (Sigil::Scalar, b'!') => {
                self.pos += 1;
                Ok(self.special_var(sigil, "!", start))
            }
            (Sigil::Scalar, d) if d.is_ascii_digit() => {
                let mut n: u32 = 0;
                while self.peek().is_ascii_digit() {
                    n = n
                        .saturating_mul(10)
                        .saturating_add((self.peek() - b'0') as u32);
                    self.pos += 1;
                }
                Ok(mk(ExprKind::MatchPos(n), self.span(start)))
            }
            (Sigil::Scalar, b'<') => {
                self.pos += 1;
                let ns = self.pos;
                while !self.at_eof() && self.peek() != b'>' && self.peek() != b'\n' {
                    self.pos += 1;
                }
                let name = &self.src[ns..self.pos];
                if !self.eat(">") || name.is_empty() {
                    return Err(self.error("Malformed $<name> capture variable"));
                }
                Ok(mk(
                    ExprKind::MatchNamed(name.trim().into()),
                    self.span(start),
                ))
            }
            (Sigil::Code, b'[') => {
                // &[+] operator reference
                let p = self.pos + 1;
                if let Some((_, len)) = self.scan_reduce_op(p) {
                    if self.byte_at(p + len) == b']' {
                        let sym = &self.src[p..p + len];
                        self.pos = p + len + 1;
                        let mut name = String::from("infix:<");
                        name.push_str(sym);
                        name.push('>');
                        return Ok(self.special_var(Sigil::Code, &name, start));
                    }
                }
                Err(self.error("Malformed &[op] operator reference"))
            }
            (Sigil::Code, _) => Err(self.expected("a name after '&'")),
            _ => Ok(mk(ExprKind::AnonVar(sigil), self.span(start))),
        }
    }

    fn special_var(&self, sigil: Sigil, name: &str, start: usize) -> Expr {
        let span = self.span(start);
        mk(
            ExprKind::Var(VarName {
                sigil,
                twigil: Twigil::None,
                name: name.into(),
                span,
            }),
            span,
        )
    }

    /// The implicit topic `$_` of `.foo` / `.[0]`: an empty span at `pos`.
    pub(crate) fn implicit_topic(&self, pos: usize) -> Expr {
        let span = self.span_range(pos, pos);
        mk(
            ExprKind::Var(VarName {
                sigil: Sigil::Scalar,
                twigil: Twigil::None,
                name: "_".into(),
                span,
            }),
            span,
        )
    }

    /// True if a variable starts at `pos` (used for `$$x`, `@$x`).
    fn var_start_at(&self, pos: usize) -> bool {
        match self.char_at(pos) {
            Some(c) if Self::is_ident_start(c) => true,
            Some('!' | '.' | '*' | '?' | '^') => {
                self.char_at(pos + 1).is_some_and(Self::is_ident_start)
            }
            Some('/') => self.byte_at(pos - 1) == b'$',
            _ => false,
        }
    }

    /// A variable's identifier part: qualified name with an optional
    /// operator-name extension (`infix:<+>`).
    fn parse_var_name(&mut self) -> PResult<Option<String>> {
        let Some(id) = self.qualified_ident() else {
            return Ok(None);
        };
        let mut name = String::from(id);
        self.parse_name_extension(&mut name)?;
        Ok(Some(name))
    }

    /// Extended names: `infix:<+>`, `infix:«+»`, `foo:sym<bar>`. Appends the
    /// extension (normalised to `:<...>` brackets) to `name`.
    pub(crate) fn parse_name_extension(&mut self, name: &mut String) -> PResult<bool> {
        if self.peek() != b':' || self.peek_at(1) == b':' {
            return Ok(false);
        }
        let mut p = self.pos + 1;
        let mut key = "";
        if let Some(e) = self.ident_end(p) {
            key = &self.src[p..e];
            p = e;
        }
        let (open, close) = if self.starts_at(p, "<") {
            ("<", '>')
        } else if self.starts_at(p, "«") {
            ("«", '»')
        } else {
            return Ok(false);
        };
        let cs = p + open.len();
        let Some(off) = self.src[cs..].find(close) else {
            return Err(self.unterminated(p, "name extension"));
        };
        let content = &self.src[cs..cs + off];
        name.push(':');
        name.push_str(key);
        name.push('<');
        name.push_str(content.trim());
        name.push('>');
        self.pos = cs + off + close.len_utf8();
        Ok(true)
    }

    fn note_placeholder(&mut self, v: &VarName) {
        if let Some(frame) = self.placeholders.last_mut() {
            if !frame
                .iter()
                .any(|p| p.twigil == v.twigil && p.name == v.name)
            {
                frame.push(v.clone());
            }
        }
    }

    // ----- brackets -----

    /// `( ... )`: a parenthesised expression or list.
    #[inline(never)]
    pub(crate) fn parse_paren(&mut self) -> PResult<Parsed> {
        let open = self.pos;
        self.pos += 1;
        // parentheses cost about two levels of stack
        let inner = self.guarded(|s| {
            s.nested(|p| {
                p.skip_ws();
                if p.peek() == b')' {
                    return Ok(None);
                }
                let e = p.parse_expr(prec::LOWEST)?;
                p.skip_ws();
                Ok(Some(e))
            })
        })?;
        if !self.eat(")") {
            if self.at_eof() {
                return Err(self.unterminated(open, "parenthesis"));
            }
            return Err(self.expected("')'"));
        }
        let span = self.span(open);
        let e = match inner {
            Some(mut e) => {
                e.span = span;
                e
            }
            None => mk(ExprKind::List(Vec::new()), span),
        };
        Ok((e, Shape::Paren))
    }

    #[inline(never)]
    fn parse_array_composer(&mut self) -> PResult<Expr> {
        let open = self.pos;
        self.pos += 1;
        // a composer costs about two levels of stack
        let inner = self.guarded(|s| {
            s.nested(|p| {
                p.skip_ws();
                if p.peek() == b']' {
                    return Ok(None);
                }
                let e = p.parse_expr(prec::LOWEST)?;
                p.skip_ws();
                Ok(Some(e))
            })
        })?;
        if !self.eat("]") {
            if self.at_eof() {
                return Err(self.unterminated(open, "array composer"));
            }
            return Err(self.expected("']'"));
        }
        Ok(mk(ExprKind::Array(inner.map(Box::new)), self.span(open)))
    }

    /// `{ ... }` in term position: a hash composer if empty or if its only
    /// statement starts with a pair or a `%` variable; otherwise a closure.
    #[inline(never)]
    fn parse_block_or_hash(&mut self) -> PResult<Expr> {
        let start = self.pos;
        let mut b = self.parse_block()?;
        if b.sig.is_none() && b.placeholders.is_empty() {
            if b.stmts.is_empty() {
                return Ok(mk(ExprKind::Hash(None), self.span(start)));
            }
            if b.stmts.len() == 1 && b.stmts[0].labels.is_empty() {
                if let StmtKind::Expr(e) = &b.stmts[0].kind {
                    let first = match &e.kind {
                        ExprKind::List(items) => items.first(),
                        _ => Some(e),
                    };
                    let hashy = match first.map(|f| &f.kind) {
                        Some(ExprKind::Pair { .. }) => true,
                        Some(ExprKind::Var(v)) => v.sigil == Sigil::Hash,
                        _ => false,
                    } && !uses_topic(e);
                    if hashy {
                        let Some(Stmt {
                            kind: StmtKind::Expr(e),
                            ..
                        }) = b.stmts.pop()
                        else {
                            unreachable!()
                        };
                        return Ok(mk(ExprKind::Hash(Some(Box::new(e))), self.span(start)));
                    }
                }
            }
        }
        b.span = self.span(start);
        Ok(mk(ExprKind::Block(Box::new(b)), self.span(start)))
    }

    #[inline(never)]
    fn parse_pointy_expr(&mut self) -> PResult<Expr> {
        let start = self.pos;
        let b = self.parse_pointy_block()?;
        Ok(mk(ExprKind::Block(Box::new(b)), self.span(start)))
    }

    // ----- colonpairs -----

    /// `:name`, `:!name`, `:name(v)`, `:name<w>`, `:$name`, `:name[...]`,
    /// `:name{...}`.
    #[inline(never)]
    pub(crate) fn parse_colonpair(&mut self) -> PResult<Parsed> {
        let start = self.pos;
        self.pos += 1;
        let key_start = self.pos;
        let key_str = |p: &Self, name: &str, s: usize| mk(ExprKind::Str(name.into()), p.span(s));
        let (key, value) = if self.eat("!") {
            let ks = self.pos;
            let Some(name) = self.ident() else {
                return Err(self.expected("a name after ':!'"));
            };
            let k = key_str(self, name, ks);
            (k, mk(ExprKind::Ident("False".into()), self.span(start)))
        } else if matches!(self.peek(), b'$' | b'@' | b'%' | b'&') {
            let v = self.parse_variable()?;
            let name = match &v.kind {
                ExprKind::Var(n) => n.name.clone(),
                _ => return Err(self.error("Expected a variable in colonpair")),
            };
            (mk(ExprKind::Str(name), v.span), v)
        } else if self.peek().is_ascii_digit() {
            return Err(self.error("Numeric colonpairs (:2nd, :16<FF>) are not supported"));
        } else {
            let Some(name) = self.ident() else {
                return Err(self.expected("a name after ':'"));
            };
            let k = key_str(self, name, key_start);
            let v = match self.peek_char() {
                Some('(') => self.parse_paren()?.0,
                Some('<') if !self.starts("<<") => {
                    let s = self.pos;
                    self.pos += 1;
                    self.parse_words_body('<', '>', s)?
                }
                Some('<') => {
                    let s = self.pos;
                    self.pos += 2;
                    self.parse_interp_words_body(">>", s)?
                }
                Some('«') => {
                    let s = self.pos;
                    self.pos += 2;
                    self.parse_interp_words_body("»", s)?
                }
                Some('[') => self.parse_array_composer()?,
                Some('{') => self.parse_block_or_hash()?,
                _ => mk(ExprKind::Ident("True".into()), self.span(start)),
            };
            (k, v)
        };
        let e = mk(
            ExprKind::Pair {
                key: Box::new(key),
                value: Box::new(value),
            },
            self.span(start),
        );
        Ok((e, Shape::NamedPair))
    }

    // ----- identifiers -----

    /// Is `name` a term (type, constant, builtin term) rather than a listop?
    pub(crate) fn is_term_name(&self, name: &str) -> bool {
        if self.is_declared_term(name) {
            return true;
        }
        let last = name.rsplit("::").next().unwrap_or(name);
        if last
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_uppercase())
        {
            return !matches!(last, "EVAL" | "EVALFILE");
        }
        NATIVE_TYPES.contains(&name) || TERM_BUILTINS.contains(&name)
    }

    #[inline(never)]
    fn parse_ident_term(&mut self) -> PResult<Parsed> {
        let start = self.pos;
        let end = self.ident_end(start).unwrap_or(start);
        let word = &self.src[start..end];

        // `name => value`: the name is auto-quoted.
        {
            let mut p = end;
            while matches!(self.byte_at(p), b' ' | b'\t') {
                p += 1;
            }
            if self.starts_at(p, "=>") {
                let key = mk(ExprKind::Str(word.into()), self.span_range(start, end));
                self.pos = p + 2;
                // the pair value costs an extra level of stack
                let value = self.guarded(|p| p.parse_expr(prec::ITEM_ASSIGN))?;
                let e = mk(
                    ExprKind::Pair {
                        key: Box::new(key),
                        value: Box::new(value),
                    },
                    self.span(start),
                );
                return Ok((e, Shape::NamedPair));
            }
        }

        if let Some(e) = self.parse_keyword_term(word, start, end)? {
            return Ok((e, Shape::Plain));
        }

        self.pos = end;
        let mut name = String::from(word);
        while self.starts("::") && self.ident_end(self.pos + 2).is_some() {
            self.pos += 2;
            let id = self.ident().unwrap_or("");
            name.push_str("::");
            name.push_str(id);
        }
        self.parse_name_extension(&mut name)?;

        let before_unspace = self.pos;
        if !(self.skip_unspace() && self.peek() == b'(') {
            self.pos = before_unspace;
        }
        if self.peek() == b'(' {
            let args = self.parse_paren_args()?;
            return Ok((
                mk(
                    ExprKind::Call {
                        name: name.into(),
                        args,
                    },
                    self.span(start),
                ),
                Shape::Plain,
            ));
        }

        if self.is_term_name(&name) {
            return Ok((self.finish_type_term(name, start)?, Shape::Plain));
        }

        // listop call
        let save = self.pos;
        let had_ws = self.skip_ws();
        if had_ws && self.listop_args_follow() {
            let args = self.parse_arglist(prec::LIST_PREFIX)?;
            return Ok((
                mk(
                    ExprKind::Call {
                        name: name.into(),
                        args,
                    },
                    self.span(start),
                ),
                Shape::Plain,
            ));
        }
        self.pos = save;
        Ok((
            mk(
                ExprKind::Call {
                    name: name.into(),
                    args: Vec::new(),
                },
                self.span(start),
            ),
            Shape::Plain,
        ))
    }

    /// A type-ish term: `Int`, `Int:D`, `Array[Int]`, `X::AdHoc`.
    #[inline(never)]
    fn finish_type_term(&mut self, name: String, start: usize) -> PResult<Expr> {
        let smiley = self.parse_smiley();
        let mut params = Vec::new();
        if smiley == Smiley::None && self.peek() == b'[' && self.type_params_follow() {
            params = self.parse_type_params()?;
        }
        let smiley = if smiley == Smiley::None {
            self.parse_smiley()
        } else {
            smiley
        };
        if smiley == Smiley::None && params.is_empty() {
            return Ok(mk(ExprKind::Ident(name.into()), self.span(start)));
        }
        let ty = TypeRef {
            name: name.into(),
            params,
            smiley,
            coerce_from: None,
            capture: false,
            span: self.span(start),
        };
        Ok(mk(ExprKind::Type(Box::new(ty)), self.span(start)))
    }

    /// `:D`, `:U`, `:_` right after a type name.
    pub(crate) fn parse_smiley(&mut self) -> Smiley {
        if self.peek() != b':' {
            return Smiley::None;
        }
        let s = match self.peek_at(1) {
            b'D' => Smiley::Defined,
            b'U' => Smiley::Undefined,
            b'_' => Smiley::Any,
            _ => return Smiley::None,
        };
        if self.char_at(self.pos + 2).is_some_and(Self::is_ident_char) {
            return Smiley::None;
        }
        self.pos += 2;
        s
    }

    /// `Foo[...]` holds type parameters when it starts with a type name.
    pub(crate) fn type_params_follow(&self) -> bool {
        let mut p = self.pos + 1;
        while matches!(self.byte_at(p), b' ' | b'\t') {
            p += 1;
        }
        if self.starts_at(p, "::") {
            return true;
        }
        match self.ident_end(p) {
            Some(e) => {
                let w = &self.src[p..e];
                self.is_term_name(w) && !self.is_declared_term(w) || NATIVE_TYPES.contains(&w)
            }
            None => false,
        }
    }

    /// Expressions introduced by a keyword, or `None` if `word` is not one
    /// (in this position).
    #[inline(never)]
    fn parse_keyword_term(
        &mut self,
        word: &str,
        start: usize,
        end: usize,
    ) -> PResult<Option<Expr>> {
        let next = self.char_at(end);
        let ws_or = |c: &[char]| next.is_none_or(|n| n.is_whitespace() || c.contains(&n));
        let e = match word {
            "my" | "our" | "state" | "has" | "anon" | "HAS" => {
                self.pos = end;
                let scope = match word {
                    "my" => Scope::My,
                    "our" => Scope::Our,
                    "state" => Scope::State,
                    "anon" => Scope::Anon,
                    _ => Scope::Has,
                };
                self.parse_scoped_decl(scope, start)?
            }
            "constant" if ws_or(&[]) => {
                self.pos = end;
                self.parse_constant(Scope::Our, start)?
            }
            "sub" | "method" | "submethod" | "multi" | "proto" | "only"
                if ws_or(&['(', '{', '!', '^']) =>
            {
                self.pos = start;
                self.parse_routine_or_multi(None, start)?
            }
            "class" | "role" | "grammar" | "module" | "package" if ws_or(&['{']) => {
                self.pos = start;
                self.parse_package(None, start, false)?
            }
            "enum" if ws_or(&['<', '(', '«']) => {
                self.pos = end;
                self.parse_enum(None, start)?
            }
            "subset" if ws_or(&[]) => {
                self.pos = end;
                self.parse_subset(None, start)?
            }
            "token" | "rule" | "regex" if ws_or(&['{']) => {
                self.pos = start;
                self.parse_regex_decl(None, Multi::None, start)?
            }
            "self" => {
                self.pos = end;
                mk(ExprKind::SelfRef, self.span(start))
            }
            "not" | "so" if ws_or(&['(']) => {
                self.pos = end;
                let op = if word == "not" {
                    PrefixOp::LooseNot
                } else {
                    PrefixOp::So
                };
                self.parse_named_prefix(op, start)?
            }
            "temp" | "let" if ws_or(&[]) => {
                self.pos = end;
                let op = if word == "temp" {
                    PrefixOp::Temp
                } else {
                    PrefixOp::Let
                };
                self.parse_named_prefix(op, start)?
            }
            "q" | "qq" | "Q" | "qw" | "qqw" | "qx"
                if next.is_some_and(|c| {
                    is_quote_delim(c) || c == ':' && self.byte_at(end + 1) != b':'
                }) =>
            {
                self.pos = end;
                self.parse_q_quote(word, start)?
            }
            "rx" | "m" | "s" | "S"
                if next.is_some_and(|c| {
                    is_quote_delim(c) && c != '\'' && c != '"'
                        || c == ':' && self.byte_at(end + 1) != b':'
                }) =>
            {
                self.pos = end;
                let kind = match word {
                    "rx" => RegexLitKind::Rx,
                    "m" => RegexLitKind::Match,
                    "s" => RegexLitKind::Subst,
                    _ => RegexLitKind::SubstCopy,
                };
                self.parse_regex_literal(kind, start)?
            }
            _ => {
                if let Some(k) = stmt_prefix_of(word) {
                    if !ws_or(&['{']) {
                        return Ok(None);
                    }
                    self.pos = end;
                    let body = self.parse_blorst()?;
                    mk(
                        ExprKind::StmtPrefix {
                            prefix: k,
                            body: Box::new(body),
                        },
                        self.span(start),
                    )
                } else if let Some(k) = phaser_of(word) {
                    if !ws_or(&['{']) {
                        return Ok(None);
                    }
                    self.pos = end;
                    let body = self.parse_blorst()?;
                    mk(
                        ExprKind::Phaser {
                            kind: k,
                            body: Box::new(body),
                        },
                        self.span(start),
                    )
                } else if let Some(k) = control_of(word) {
                    if next.is_some_and(|c| Self::is_ident_char(c) || c == ':' || c == '.') {
                        return Ok(None);
                    }
                    self.pos = end;
                    self.parse_control(k, start)?
                } else if MODIFIER_KWS.contains(&word)
                    || matches!(
                        word,
                        "elsif" | "else" | "loop" | "repeat" | "default" | "orwith"
                    )
                {
                    if next.is_none_or(|c| !Self::is_ident_char(c) && c != '(' && c != ':') {
                        let mut m = String::from("Unexpected keyword '");
                        m.push_str(word);
                        m.push_str("' in expression");
                        return Err(self.error_at(start, &m));
                    }
                    return Ok(None);
                } else {
                    return Ok(None);
                }
            }
        };
        Ok(Some(e))
    }

    #[inline(never)]
    fn parse_control(&mut self, kind: ControlKind, start: usize) -> PResult<Expr> {
        let mut label = None;
        let mut value = None;
        match kind {
            ControlKind::Last | ControlKind::Next | ControlKind::Redo => {
                let save = self.pos;
                self.skip_hws();
                if let Some(w) = self.peek_ident() {
                    let reserved = MODIFIER_KWS.contains(&w)
                        || matches!(w, "and" | "or" | "xor" | "andthen" | "orelse");
                    let e = self.pos + w.len();
                    if !reserved && !matches!(self.byte_at(e), b'(' | b':' | b'.') {
                        label = Some(SpannedName {
                            name: w.into(),
                            span: self.span_range(self.pos, e),
                        });
                        self.pos = e;
                    } else {
                        self.pos = save;
                    }
                } else {
                    self.pos = save;
                }
            }
            ControlKind::Done | ControlKind::Proceed => {}
            _ => {
                let save = self.pos;
                let had_ws = self.skip_ws();
                if (had_ws || self.peek() == b'(') && self.listop_args_follow() {
                    value = Some(self.parse_expr(prec::LIST_PREFIX)?);
                } else {
                    self.pos = save;
                }
            }
        }
        Ok(mk(
            ExprKind::Control(Box::new(Control { kind, label, value })),
            self.span(start),
        ))
    }
}

/// Does `e` use the topic `$_` (directly, not inside a nested block)? A
/// `{ ... }` that does is a block, never a hash composer.
fn uses_topic(e: &Expr) -> bool {
    let args = |a: &[Arg]| {
        a.iter().any(|a| match a {
            Arg::Pos(e) | Arg::Named { value: e, .. } => uses_topic(e),
        })
    };
    match &e.kind {
        ExprKind::Var(v) => v.sigil == Sigil::Scalar && v.twigil == Twigil::None && &*v.name == "_",
        ExprKind::MethodCall(m) => m.invocant.as_ref().is_none_or(uses_topic) || args(&m.args),
        ExprKind::Interp(parts) | ExprKind::InterpWords(parts) => parts.iter().any(|p| match p {
            StrPart::Expr(x) => !matches!(x.kind, ExprKind::StmtPrefix { .. }) && uses_topic(x),
            StrPart::Lit(_) => false,
        }),
        ExprKind::Call { args: a, .. } => args(a),
        ExprKind::CallExpr { callee, args: a } => uses_topic(callee) || args(a),
        ExprKind::Reduce { args: a, .. } => args(a),
        ExprKind::Index(i) => uses_topic(&i.target) || i.index.as_ref().is_some_and(uses_topic),
        ExprKind::Prefix { expr, .. }
        | ExprKind::Postfix { expr, .. }
        | ExprKind::Contextualize { expr, .. } => uses_topic(expr),
        ExprKind::Infix { lhs, rhs, .. }
        | ExprKind::Pair {
            key: lhs,
            value: rhs,
        }
        | ExprKind::Assign {
            target: lhs,
            value: rhs,
            ..
        }
        | ExprKind::Bind {
            target: lhs,
            value: rhs,
            ..
        } => uses_topic(lhs) || uses_topic(rhs),
        ExprKind::ListInfix { items, .. } | ExprKind::List(items) => items.iter().any(uses_topic),
        ExprKind::Chain { first, rest } => {
            uses_topic(first) || rest.iter().any(|(_, x)| uses_topic(x))
        }
        ExprKind::Ternary {
            cond,
            then,
            otherwise,
        } => uses_topic(cond) || uses_topic(then) || uses_topic(otherwise),
        ExprKind::Array(Some(x)) | ExprKind::Hash(Some(x)) => uses_topic(x),
        ExprKind::WhateverCode { body, .. } => uses_topic(body),
        _ => false,
    }
}

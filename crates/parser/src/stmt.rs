//! Statements, statement lists, blocks and statement-control constructs.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::*;
use crate::cursor::{PResult, Parser};
use crate::expr::{modifier_of, prec};

impl<'s> Parser<'s> {
    /// Statements up to `close` (`}`) or end of input. `open` is the
    /// position of the block's opener for error messages.
    pub(crate) fn parse_statements(
        &mut self,
        close: Option<u8>,
        open: usize,
    ) -> PResult<Vec<Stmt>> {
        let mut stmts = Vec::new();
        loop {
            self.skip_ws();
            if self.at_eof() {
                if close.is_some() {
                    return Err(self.unterminated(open, "block"));
                }
                break;
            }
            if let Some(c) = close {
                if self.peek() == c {
                    break;
                }
            }
            if self.eat(";") {
                continue;
            }
            self.check_abort()?;
            let stmt = self.parse_statement()?;
            let end = self.pos;
            let ended_block = end == self.brace_end;
            self.push(&mut stmts, stmt)?;
            self.skip_ws();
            if self.eat(";") {
                continue;
            }
            if self.at_eof() || close.is_some_and(|c| self.peek() == c) {
                continue;
            }
            if ended_block && self.rest_of_line_blank(end) {
                continue;
            }
            let msg = if self.starts("==>") || self.starts("<==") {
                String::from("Feed operators (==> and <==) are not supported")
            } else if ended_block {
                String::from("Strange text after block (missing semicolon or comma?)")
            } else if self.looks_like_term() {
                String::from("Two terms in a row")
            } else {
                let mut m = String::from("Unexpected ");
                self.describe_here(&mut m);
                m.push_str(" (missing semicolon or operator?)");
                m
            };
            return Err(self.error(&msg));
        }
        Ok(stmts)
    }

    /// Can a term start at the cursor? (Used for error messages.)
    fn looks_like_term(&self) -> bool {
        match self.peek_char() {
            Some(c) => {
                Self::is_ident_start(c)
                    || c.is_ascii_digit()
                    || matches!(
                        c,
                        '$' | '@' | '%' | '&' | '\'' | '"' | '(' | '[' | '{' | '<'
                    )
            }
            None => false,
        }
    }

    /// One statement (with labels and modifiers).
    pub(crate) fn parse_statement(&mut self) -> PResult<Stmt> {
        self.enter()?;
        let r = self.parse_statement_inner();
        self.leave();
        r
    }

    #[inline(never)]
    fn parse_statement_inner(&mut self) -> PResult<Stmt> {
        self.skip_ws();
        let start = self.pos;
        let mut labels = Vec::new();
        // labels: `NAME:` followed by whitespace
        while let Some(end) = self.ident_end(self.pos) {
            if self.byte_at(end) == b':'
                && matches!(self.byte_at(end + 1), b' ' | b'\t' | b'\n' | b'\r')
            {
                labels.push(SpannedName {
                    name: self.src[self.pos..end].into(),
                    span: self.span_range(self.pos, end),
                });
                self.pos = end + 1;
                self.skip_ws();
            } else {
                break;
            }
        }
        let kind = self.parse_statement_kind()?;
        let mut stmt = Stmt {
            kind,
            labels,
            span: self.span(start),
        };
        // statement modifiers apply only to expression statements; each one
        // nests the statement a level deeper
        if matches!(stmt.kind, StmtKind::Expr(_)) {
            let base = self.depth;
            let r = self.parse_modifiers(stmt, start);
            self.depth = base;
            stmt = r?;
        }
        Ok(stmt)
    }

    /// Trailing statement modifiers (`if`, `for`, ...) after `stmt`.
    #[inline(never)]
    fn parse_modifiers(&mut self, mut stmt: Stmt, start: usize) -> PResult<Stmt> {
        while !self.brace_ends_stmt() {
            let save = self.pos;
            self.skip_ws();
            let Some(w) = self.peek_ident().filter(|w| self.at_kw(w)) else {
                self.pos = save;
                break;
            };
            let Some(modifier) = modifier_of(w) else {
                self.pos = save;
                break;
            };
            self.pos += w.len();
            self.enter()?;
            let expr = self.parse_expr(prec::LOWEST)?;
            stmt = Stmt {
                kind: StmtKind::Modified(Box::new(ModifiedStmt {
                    stmt,
                    modifier,
                    expr,
                })),
                labels: Vec::new(),
                span: self.span(start),
            };
        }
        Ok(stmt)
    }

    #[inline(never)]
    fn parse_statement_kind(&mut self) -> PResult<StmtKind> {
        let Some(word) = self.peek_ident() else {
            if self.peek() == b'{' {
                return Ok(StmtKind::Block(self.parse_block()?));
            }
            return Ok(StmtKind::Expr(self.parse_expr(prec::LOWEST)?));
        };
        if !self.at_kw(word) {
            return Ok(StmtKind::Expr(self.parse_expr(prec::LOWEST)?));
        }
        let kw_start = self.pos;
        let kind = match word {
            "if" | "unless" | "with" | "without" => {
                self.pos += word.len();
                let kind = match word {
                    "if" => CondKind::If,
                    "unless" => CondKind::Unless,
                    "with" => CondKind::With,
                    _ => CondKind::Without,
                };
                StmtKind::If(Box::new(self.parse_if(kind, kw_start)?))
            }
            "while" | "until" => {
                self.pos += word.len();
                let cond = self.parse_cond()?;
                let body = self.parse_body()?;
                StmtKind::While(Box::new(WhileStmt {
                    cond,
                    body,
                    until: word == "until",
                }))
            }
            "repeat" => {
                self.pos += word.len();
                self.parse_repeat()?
            }
            "loop" => {
                self.pos += word.len();
                self.parse_loop()?
            }
            "for" | "given" | "when" | "whenever" => {
                self.pos += word.len();
                let expr = self.parse_cond()?;
                let body = self.parse_body()?;
                let eb = Box::new(ExprBlock { expr, body });
                match word {
                    "for" => StmtKind::For(eb),
                    "given" => StmtKind::Given(eb),
                    "when" => StmtKind::When(eb),
                    _ => StmtKind::Whenever(eb),
                }
            }
            "default" => {
                self.pos += word.len();
                StmtKind::Default(self.parse_body()?)
            }
            "use" | "need" | "import" | "no" => {
                self.pos += word.len();
                let kind = match word {
                    "use" => UseKind::Use,
                    "need" => UseKind::Need,
                    "import" => UseKind::Import,
                    _ => UseKind::No,
                };
                let u = self.parse_use(kind)?;
                self.call_use_hook(&u, kw_start)?;
                StmtKind::Use(Box::new(u))
            }
            "also" => {
                self.pos += word.len();
                let traits = self.parse_traits()?;
                if traits.is_empty() {
                    return Err(self.expected("a trait after 'also'"));
                }
                StmtKind::Also(traits)
            }
            "unit" => {
                self.pos += word.len();
                self.skip_ws();
                let e = self.parse_package(None, kw_start, true)?;
                StmtKind::Expr(e)
            }
            "else" | "elsif" | "orwith" => {
                let mut m = String::from("'");
                m.push_str(word);
                m.push_str("' without a preceding 'if'");
                return Err(self.error(&m));
            }
            _ => StmtKind::Expr(self.parse_expr(prec::LOWEST)?),
        };
        Ok(kind)
    }

    /// The condition of a statement control: a `{` after whitespace ends it.
    pub(crate) fn parse_cond(&mut self) -> PResult<Expr> {
        let saved = (self.no_block_args, self.nest);
        self.no_block_args = true;
        self.nest = 0;
        let r = self.parse_expr(prec::LOWEST);
        self.no_block_args = saved.0;
        self.nest = saved.1;
        r
    }

    /// A control body: `{...}`, `-> $x {...}` or `<-> $x {...}`.
    pub(crate) fn parse_body(&mut self) -> PResult<Block> {
        self.skip_ws();
        if self.starts("->") || self.starts("<->") {
            return self.parse_pointy_block();
        }
        if self.peek() == b'{' {
            // a statement-control body costs about two levels of stack
            return self.guarded(|p| p.parse_block());
        }
        Err(self.expected("a block"))
    }

    #[inline(never)]
    fn parse_if(&mut self, first: CondKind, start: usize) -> PResult<IfStmt> {
        let cond = self.parse_cond()?;
        let body = self.parse_body()?;
        let mut clauses = alloc::vec![CondClause {
            kind: first,
            cond,
            body,
            span: self.span(start)
        }];
        let mut otherwise = None;
        let negative = matches!(first, CondKind::Unless | CondKind::Without);
        loop {
            let save = self.pos;
            self.skip_ws();
            let cs = self.pos;
            let kind = if self.at_kw("elsif") {
                Some(("elsif", CondKind::If))
            } else if self.at_kw("orwith") {
                Some(("orwith", CondKind::With))
            } else {
                None
            };
            if let Some((kw, kind)) = kind {
                if negative {
                    return Err(self.error("'unless'/'without' cannot take 'elsif'/'orwith'"));
                }
                self.pos += kw.len();
                let cond = self.parse_cond()?;
                let body = self.parse_body()?;
                let clause = CondClause {
                    kind,
                    cond,
                    body,
                    span: self.span(cs),
                };
                self.push(&mut clauses, clause)?;
                continue;

            }
            if self.at_kw("else") {
                if negative {
                    return Err(self.error("'unless'/'without' cannot take 'else'"));
                }
                self.pos += 4;
                self.skip_ws();
                if self.at_kw("if") {
                    return Err(self.error("Please use 'elsif' instead of 'else if'"));
                }
                otherwise = Some(self.parse_body()?);
                break;
            }
            self.pos = save;
            break;
        }
        Ok(IfStmt { clauses, otherwise })
    }

    #[inline(never)]
    fn parse_repeat(&mut self) -> PResult<StmtKind> {
        self.skip_ws();
        for (kw, until) in [("while", false), ("until", true)] {
            if self.eat_kw(kw) {
                let cond = self.parse_cond()?;
                let body = self.parse_body()?;
                return Ok(StmtKind::Repeat(Box::new(WhileStmt { cond, body, until })));
            }
        }
        let body = self.parse_body()?;
        self.skip_ws();
        for (kw, until) in [("while", false), ("until", true)] {
            if self.eat_kw(kw) {
                let cond = self.parse_expr(prec::LOWEST)?;
                return Ok(StmtKind::Repeat(Box::new(WhileStmt { cond, body, until })));
            }
        }
        Err(self.expected("'while' or 'until' after repeat block"))
    }

    #[inline(never)]
    fn parse_loop(&mut self) -> PResult<StmtKind> {
        self.skip_ws();
        let (mut init, mut cond, mut step) = (None, None, None);
        if self.peek() == b'(' {
            let open = self.pos;
            self.pos += 1;
            let parts = self.nested(|p| {
                let mut parts: [Option<Expr>; 3] = [None, None, None];
                for (i, slot) in parts.iter_mut().enumerate() {
                    p.skip_ws();
                    let end = if i < 2 { b';' } else { b')' };
                    if p.peek() != end {
                        *slot = Some(p.parse_expr(prec::LOWEST)?);
                        p.skip_ws();
                    }
                    if p.peek() != end {
                        if p.at_eof() {
                            return Err(p.unterminated(open, "loop specification"));
                        }
                        return Err(p.expected(if i < 2 {
                            "';' in loop specification"
                        } else {
                            "')'"
                        }));
                    }
                    p.pos += 1;
                }
                Ok(parts)
            })?;
            let [a, b, c] = parts;
            init = a;
            cond = b;
            step = c;
        }
        let body = self.parse_body()?;
        Ok(StmtKind::Loop(Box::new(LoopStmt {
            init,
            cond,
            step,
            body,
        })))
    }

    #[inline(never)]
    fn parse_use(&mut self, kind: UseKind) -> PResult<UseStmt> {
        self.skip_ws();
        let start = self.pos;
        let is_version = self.peek() == b'v' && self.peek_at(1).is_ascii_digit();
        let module: Box<str> = if is_version {
            self.pos += 1;
            while self.peek().is_ascii_alphanumeric() || matches!(self.peek(), b'.' | b'*' | b'+') {
                self.pos += 1;
            }
            self.src[start..self.pos].into()
        } else {
            match self.qualified_ident() {
                Some(m) => m.into(),
                None => return Err(self.expected("a module name")),
            }
        };
        // `:ver<...>`-style adverbs on the module name (ADR 0013).
        let mut adverbs = Vec::new();
        while self.peek() == b':' && self.char_at(self.pos + 1).is_some_and(Self::is_ident_start) {
            let (pair, _) = self.parse_colonpair()?;
            let span = pair.span;
            if let ExprKind::Pair { key, value } = pair.kind {
                let ExprKind::Str(name) = key.kind else {
                    continue;
                };
                let value = match value.kind {
                    ExprKind::Str(s) => Some(s),
                    ExprKind::Words(mut ws) if ws.len() == 1 => ws.pop(),
                    _ => None,
                };
                adverbs.push(UseAdverb { name, value, span });
            }
        }
        let save = self.pos;
        self.skip_ws();
        let args = if self.at_eof() || matches!(self.peek(), b';' | b'}') {
            self.pos = save;
            None
        } else if self.peek() == b':'
            && (self.peek_at(1) == b'!' || self.char_at(self.pos + 1).is_some_and(Self::is_ident_start))
        {
            // Import tags: `use M :a :b` (adverb-style, no comma) or
            // `use M :a, :b`: a list of pairs either way.
            let start = self.pos;
            let mut items = Vec::new();
            loop {
                let (pair, _) = self.parse_colonpair()?;
                items.push(pair);
                let save = self.pos;
                self.skip_ws();
                if self.eat(",") {
                    self.skip_ws();
                }
                if self.peek() != b':' {
                    self.pos = save;
                    break;
                }
            }
            Some(Expr {
                kind: ExprKind::List(items),
                span: self.span(start),
            })
        } else {
            Some(self.parse_expr(prec::LOWEST)?)
        };
        Ok(UseStmt {
            kind,
            module,
            is_version,
            args,
            adverbs,
        })
    }

    /// Calls the [`crate::UseHook`] (if any) for a parsed `use`/`need`/
    /// `import`/`no` statement and declares the terms and operators it
    /// returns for the rest of the parse. A hook error stops the parse at
    /// the statement. (Not inlined: `use` is rare, and its frame would
    /// otherwise grow the recursive statement parser's.)
    #[inline(never)]
    fn call_use_hook(&mut self, u: &UseStmt, start: usize) -> PResult<()> {
        let span = self.span(start);
        let Some(hook) = self.hook.as_deref_mut() else {
            return Ok(());
        };
        match hook.used(u, span) {
            Ok(decls) => {
                for t in &decls.terms {
                    self.declare_term(t);
                }
                for (name, traits) in &decls.operators {
                    // The operator's precedence is relative to another
                    // one: it must be known here (else the default would
                    // silently parse differently from the module).
                    if let Some(other) = self.unknown_precedence_ref(traits) {
                        return Err(precedence_error(name, &other, span));
                    }
                    self.register_operator(name, traits);
                }
                Ok(())
            }
            Err(message) => Err(crate::ParseError {
                kind: crate::ErrorKind::Syntax,
                message,
                span,
            }),
        }
    }

    // ----- blocks -----

    /// `{ statements }` at the cursor.
    pub(crate) fn parse_block(&mut self) -> PResult<Block> {
        let start = self.pos;
        if self.peek() != b'{' {
            return Err(self.expected("'{'"));
        }
        self.enter()?;
        self.pos += 1;
        let saved = (self.nest, self.no_block_args);
        self.nest = 0;
        self.no_block_args = false;
        self.placeholders.push(Vec::new());
        let r = self.parse_statements(Some(b'}'), start);
        let mut ph = self.placeholders.pop().unwrap_or_default();
        self.nest = saved.0;
        self.no_block_args = saved.1;
        self.leave();
        let stmts = r?;
        self.pos += 1; // '}'
        self.brace_end = self.pos;
        ph.sort_by(|a, b| {
            let ka = a.twigil == Twigil::NamedPlaceholder;
            let kb = b.twigil == Twigil::NamedPlaceholder;
            ka.cmp(&kb).then_with(|| a.name.cmp(&b.name))
        });
        Ok(Block {
            sig: None,
            stmts,
            placeholders: ph,
            implicit: false,
            span: self.span(start),
        })
    }

    /// `-> sig { ... }` or `<-> sig { ... }` at the cursor.
    #[inline(never)]
    pub(crate) fn parse_pointy_block(&mut self) -> PResult<Block> {
        // a pointy block costs about two levels of stack
        self.guarded(|p| p.parse_pointy_block_inner())
    }

    fn parse_pointy_block_inner(&mut self) -> PResult<Block> {
        let start = self.pos;
        let rw = self.eat("<->");
        if !rw && !self.eat("->") {
            return Err(self.expected("'->'"));
        }
        // The body's `{` ends the signature (`-> $x where foo { ... }`).
        let saved = self.no_block_args;
        self.no_block_args = true;
        let sig = self.parse_signature(None);
        self.no_block_args = saved;
        let mut sig = sig?;
        if rw {
            for p in &mut sig.params {
                let span = p.span;
                p.traits.push(Trait {
                    verb: TraitVerb::Is,
                    ty: Some(TypeRef {
                        name: "rw".into(),
                        params: Vec::new(),
                        smiley: Smiley::None,
                        coerce_from: None,
                        capture: false,
                        span,
                    }),
                    arg: None,
                    span,
                });
            }
        }
        self.skip_ws();
        let mut b = self.parse_block()?;
        b.sig = Some(Box::new(sig));
        b.span = self.span(start);
        Ok(b)
    }

    /// A statement prefix's argument: a block, or a single statement wrapped
    /// in an implicit block.
    #[inline(never)]
    pub(crate) fn parse_blorst(&mut self) -> PResult<Block> {
        self.skip_ws();
        if self.peek() == b'{' {
            return self.parse_block();
        }
        let start = self.pos;
        // the term-to-statement detour costs about two extra levels of stack
        let stmt = self.guarded_n(2, |p| p.parse_statement())?;
        Ok(Block {
            sig: None,
            stmts: alloc::vec![stmt],
            placeholders: Vec::new(),
            implicit: true,
            span: self.span(start),
        })
    }
}

/// An imported operator whose precedence is relative to an operator this
/// parse does not know.
#[cold]
#[inline(never)]
fn precedence_error(name: &str, other: &str, span: crate::ast::Span) -> crate::ParseError {
    let mut message = alloc::string::String::from("the precedence of ");
    message.push_str(name);
    message.push_str(" (imported by this use) is relative to &");
    message.push_str(other);
    message.push_str(", which is not declared here: use the module that exports it first");
    crate::ParseError {
        kind: crate::ErrorKind::Syntax,
        message,
        span,
    }
}

//! Declarations: variables, constants, routines, packages, enums, subsets,
//! named regexes; types and traits.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::ast::*;
use crate::cursor::{OpCategory, PResult, Parser, UserOp};
use crate::expr::{mk, prec};

impl<'s> Parser<'s> {
    /// After `my`/`our`/`state`/`has`/`anon`: a variable declaration or a
    /// scoped routine/package/enum/subset/constant/regex declaration.
    #[inline(never)]
    pub(crate) fn parse_scoped_decl(&mut self, scope: Scope, start: usize) -> PResult<Expr> {
        self.skip_ws();
        if let Some(w) = self.peek_ident() {
            if self.at_kw(w) {
                match w {
                    "sub" | "method" | "submethod" | "multi" | "proto" | "only" => {
                        return self.parse_routine_or_multi(Some(scope), start);
                    }
                    "class" | "role" | "grammar" | "module" | "package" => {
                        return self.parse_package(Some(scope), start, false);
                    }
                    "enum" => {
                        self.pos += 4;
                        return self.parse_enum(Some(scope), start);
                    }
                    "subset" => {
                        self.pos += 6;
                        return self.parse_subset(Some(scope), start);
                    }
                    "constant" => {
                        self.pos += 8;
                        return self.parse_constant(scope, start);
                    }
                    "token" | "rule" | "regex" => {
                        return self.parse_regex_decl(Some(scope), Multi::None, start);
                    }
                    _ => {}
                }
            }
        }
        // optional type
        let mut ty = None;
        if self.peek_ident().is_some() || self.starts("::") {
            ty = Some(self.parse_type(true)?);
            self.skip_ws();
        }
        let target = match self.peek() {
            b'(' => {
                self.pos += 1;
                let sig = self.nested(|p| p.parse_signature(Some(b')')))?;
                DeclTarget::List(Box::new(sig))
            }
            b'\\' => {
                let vs = self.pos;
                self.pos += 1;
                let Some(name) = self.ident() else {
                    return Err(self.expected("a name after '\\'"));
                };
                self.declare_term(name);
                DeclTarget::Var(VarName {
                    sigil: Sigil::None,
                    twigil: Twigil::None,
                    name: name.into(),
                    span: self.span(vs),
                })
            }
            b'$' | b'@' | b'%' | b'&' => {
                let v = self.parse_variable()?;
                match v.kind {
                    ExprKind::Var(n) => DeclTarget::Var(n),
                    ExprKind::AnonVar(s) => DeclTarget::Var(VarName {
                        sigil: s,
                        twigil: Twigil::None,
                        name: "".into(),
                        span: v.span,
                    }),
                    _ => {
                        return Err(
                            self.error_at(v.span.start as usize, "Expected a variable to declare")
                        )
                    }
                }
            }
            _ => {
                // `my Foo;`? A bare type after a declarator is not valid.
                return Err(self.expected("a variable after the declarator"));
            }
        };
        // shaped arrays: `my int8 @buf[16]`
        let mut shape = None;
        if let DeclTarget::Var(v) = &target {
            if v.sigil == Sigil::Array && self.peek() == b'[' {
                let open = self.pos;
                self.pos += 1;
                let e = self.nested(|p| {
                    let e = p.parse_expr(prec::LOWEST)?;
                    p.skip_ws();
                    Ok(e)
                })?;
                if !self.eat("]") {
                    if self.at_eof() {
                        return Err(self.unterminated(open, "array shape"));
                    }
                    return Err(self.expected("']'"));
                }
                shape = Some(Box::new(e));
            }
        }
        let traits = self.parse_traits()?;
        let save = self.pos;
        self.skip_ws();
        let constraint = if self.eat_kw("where") {
            Some(Box::new(self.parse_expr(prec::CONDITIONAL)?))
        } else {
            self.pos = save;
            None
        };
        let d = VarDecl {
            scope,
            constant: false,
            ty,
            target,
            shape,
            traits,
            constraint,
            init: None,
        };
        Ok(mk(ExprKind::VarDecl(Box::new(d)), self.span(start)))
    }

    /// `constant NAME = expr` (the keyword is consumed).
    #[inline(never)]
    pub(crate) fn parse_constant(&mut self, scope: Scope, start: usize) -> PResult<Expr> {
        self.skip_ws();
        let mut ty = None;
        // `constant Int X = 1`: a type followed by a name
        if let Some(w) = self.peek_ident() {
            let after = self.pos + w.len();
            let mut p = after;
            while matches!(self.byte_at(p), b' ' | b'\t') {
                p += 1;
            }
            let trait_word = self.ident_end(p).is_some_and(|e| {
                matches!(
                    &self.src[p..e],
                    "is" | "does" | "of" | "returns" | "handles"
                )
            });
            let next_is_name = self.ident_end(p).is_some()
                || matches!(self.byte_at(p), b'$' | b'@' | b'%' | b'\\');
            if p > after && next_is_name && !trait_word {
                ty = Some(self.parse_type(false)?);
                self.skip_ws();
            }
        }
        let target = if matches!(self.peek(), b'$' | b'@' | b'%' | b'&') {
            match self.parse_variable()?.kind {
                ExprKind::Var(n) => n,
                _ => return Err(self.expected("a constant name")),
            }
        } else {
            let vs = self.pos;
            self.eat("\\");
            let Some(name) = self.qualified_ident() else {
                return Err(self.expected("a constant name"));
            };
            self.declare_term(name);
            VarName {
                sigil: Sigil::None,
                twigil: Twigil::None,
                name: name.into(),
                span: self.span(vs),
            }
        };
        let traits = self.parse_traits()?;
        self.skip_ws();
        let init = if self.eat(":=") {
            VarInit::Bind(Box::new(self.parse_expr(prec::LIST_PREFIX)?))
        } else if self.peek() == b'=' && self.peek_at(1) != b'=' {
            self.pos += 1;
            VarInit::Assign(Box::new(self.parse_expr(prec::LIST_PREFIX)?))
        } else {
            return Err(self.expected("'=' after constant name"));
        };
        let d = VarDecl {
            scope,
            constant: true,
            ty,
            target: DeclTarget::Var(target),
            shape: None,
            traits,
            constraint: None,
            init: Some(init),
        };
        Ok(mk(ExprKind::VarDecl(Box::new(d)), self.span(start)))
    }

    /// `[multi|proto|only] [sub|method|submethod|token|rule|regex] ...` at the
    /// cursor.
    #[inline(never)]
    pub(crate) fn parse_routine_or_multi(
        &mut self,
        scope: Option<Scope>,
        start: usize,
    ) -> PResult<Expr> {
        let mut multi = Multi::None;
        for (kw, m) in [
            ("multi", Multi::Multi),
            ("proto", Multi::Proto),
            ("only", Multi::Only),
        ] {
            if self.eat_kw(kw) {
                multi = m;
                self.skip_ws();
                break;
            }
        }
        let kind = if self.eat_kw("sub") {
            RoutineKind::Sub
        } else if self.eat_kw("method") {
            RoutineKind::Method
        } else if self.eat_kw("submethod") {
            RoutineKind::Submethod
        } else if multi != Multi::None
            && (self.at_kw("token") || self.at_kw("rule") || self.at_kw("regex"))
        {
            return self.parse_regex_decl(scope, multi, start);
        } else if multi != Multi::None {
            RoutineKind::Sub
        } else {
            return Err(self.expected("'sub' or 'method'"));
        };
        self.skip_ws();
        let mut private = false;
        let mut meta = false;
        if kind != RoutineKind::Sub {
            if self.peek() == b'!' && self.char_at(self.pos + 1).is_some_and(Self::is_ident_start) {
                self.pos += 1;
                private = true;
            } else if self.peek() == b'^'
                && self.char_at(self.pos + 1).is_some_and(Self::is_ident_start)
            {
                self.pos += 1;
                meta = true;
            }
        }
        let mut name = None;
        let ns = self.pos;
        if let Some(id) = self.qualified_ident() {
            let mut n = String::from(id);
            self.parse_name_extension(&mut n)?;
            name = Some(SpannedName {
                name: n.into(),
                span: self.span(ns),
            });
        }
        self.skip_ws();
        let sig = if self.peek() == b'(' {
            self.pos += 1;
            Some(Box::new(self.nested(|p| p.parse_signature(Some(b')')))?))
        } else {
            None
        };
        let traits = self.parse_traits()?;
        if let Some(n) = &name {
            self.register_operator(&n.name, &traits);
        }
        self.skip_ws();
        let (body, onlystar) = if self.starts("{*}") {
            let bs = self.pos;
            self.pos += 3;
            self.brace_end = self.pos;
            let b = Block {
                sig: None,
                stmts: Vec::new(),
                placeholders: Vec::new(),
                implicit: false,
                span: self.span(bs),
            };
            (b, true)
        } else if self.peek() == b'{' {
            (self.parse_block()?, false)
        } else {
            return Err(self.expected("a routine body"));
        };
        let r = RoutineDecl {
            kind,
            scope,
            multi,
            name,
            private,
            meta,
            sig,
            traits,
            body,
            onlystar,
        };
        Ok(mk(ExprKind::Routine(Box::new(r)), self.span(start)))
    }

    /// Make `sub infix:<op>` and friends usable as operators. Returns false
    /// if `name` is not an operator name.
    pub(crate) fn register_operator(&mut self, name: &str, traits: &[Trait]) -> bool {
        let (cat, rest) = if let Some(r) = name.strip_prefix("infix:<") {
            (OpCategory::Infix, r)
        } else if let Some(r) = name.strip_prefix("prefix:<") {
            (OpCategory::Prefix, r)
        } else if let Some(r) = name.strip_prefix("postfix:<") {
            (OpCategory::Postfix, r)
        } else {
            return false;
        };
        let Some(sym) = rest.strip_suffix('>') else {
            return false;
        };
        if sym.is_empty() {
            return false;
        }
        let mut prec = match cat {
            OpCategory::Infix => prec::ADDITIVE,
            OpCategory::Prefix => prec::SYMBOLIC_UNARY,
            OpCategory::Postfix => prec::AUTOINC,
        };
        // `is equiv/tighter/looser(&infix:<op>)`
        for t in traits {
            let Some(ty) = &t.ty else { continue };
            let delta: i8 = match &*ty.name {
                "equiv" => 0,
                "tighter" => 1,
                "looser" => -1,
                _ => continue,
            };
            let Some(arg) = &t.arg else { continue };
            if let ExprKind::Var(v) = &arg.kind {
                if let Some(other) = v
                    .name
                    .strip_prefix("infix:<")
                    .and_then(|r| r.strip_suffix('>'))
                {
                    if let Some(p) = self.infix_prec_of(other) {
                        prec = (p as i8 + delta).clamp(1, prec::AUTOINC as i8) as u8;
                    }
                }
            }
        }
        self.user_ops.push(UserOp {
            kind: cat,
            sym: sym.into(),
            prec,
        });
        true
    }

    /// The infix a precedence trait (`is tighter(&infix:<op>)`) of
    /// `traits` refers to when this parse does not know it.
    pub(crate) fn unknown_precedence_ref(&self, traits: &[Trait]) -> Option<alloc::string::String> {
        for t in traits {
            let Some(ty) = &t.ty else { continue };
            if !matches!(&*ty.name, "equiv" | "tighter" | "looser") {
                continue;
            }
            let Some(arg) = &t.arg else { continue };
            if let ExprKind::Var(v) = &arg.kind {
                if let Some(other) = v
                    .name
                    .strip_prefix("infix:<")
                    .and_then(|r| r.strip_suffix('>'))
                {
                    if self.infix_prec_of(other).is_none() {
                        return Some(alloc::string::String::from(&*v.name));
                    }
                }
            }
        }
        None
    }

    /// A declared name at the cursor (`Foo::Bar`), registered as a term.
    fn declared_name(&mut self) -> Option<SpannedName> {
        let start = self.pos;
        let n = self.qualified_ident()?;
        self.declare_term(n);
        Some(SpannedName {
            name: n.into(),
            span: self.span(start),
        })
    }

    // ----- packages -----

    /// `class`/`role`/`grammar`/`module`/`package` at the cursor.
    #[inline(never)]
    pub(crate) fn parse_package(
        &mut self,
        scope: Option<Scope>,
        start: usize,
        unit: bool,
    ) -> PResult<Expr> {
        let kind = if self.eat_kw("class") {
            PackageKind::Class
        } else if self.eat_kw("role") {
            PackageKind::Role
        } else if self.eat_kw("grammar") {
            PackageKind::Grammar
        } else if self.eat_kw("module") {
            PackageKind::Module
        } else if self.eat_kw("package") {
            PackageKind::Package
        } else {
            return Err(self.expected("a package declarator"));
        };
        self.skip_ws();
        let name = self.declared_name();
        // `:ver<...>`/`:auth<...>` adverbs are accepted and ignored.
        while self.peek() == b':' && self.char_at(self.pos + 1).is_some_and(Self::is_ident_start) {
            let _ = self.parse_colonpair()?;
        }
        let params = if self.peek() == b'[' {
            self.pos += 1;
            Some(Box::new(self.nested(|p| p.parse_signature(Some(b']')))?))
        } else {
            None
        };
        let traits = self.parse_traits()?;
        self.skip_ws();
        let body = if unit {
            if !self.eat(";") {
                return Err(self.expected("';' after a unit declaration"));
            }
            let bs = self.pos;
            let stmts = self.parse_statements(None, bs)?;
            Block {
                sig: None,
                stmts,
                placeholders: Vec::new(),
                implicit: true,
                span: self.span(bs),
            }
        } else if self.peek() == b'{' {
            self.parse_block()?
        } else {
            return Err(self.expected("a package body '{'"));
        };
        let d = PackageDecl {
            kind,
            scope,
            name,
            params,
            traits,
            body,
            unit,
        };
        Ok(mk(ExprKind::Package(Box::new(d)), self.span(start)))
    }

    /// `enum Name [of Type] [traits] <values>` (keyword consumed).
    #[inline(never)]
    pub(crate) fn parse_enum(&mut self, scope: Option<Scope>, start: usize) -> PResult<Expr> {
        self.skip_ws();
        let name = self.declared_name();
        self.skip_ws();
        let base = if self.eat_kw("of") {
            self.skip_ws();
            Some(self.parse_type(false)?)
        } else {
            None
        };
        let traits = self.parse_traits()?;
        self.skip_ws();
        let values = self.parse_primary()?.0;
        // register the value names as terms
        match &values.kind {
            ExprKind::Words(ws) => {
                for w in ws {
                    self.declare_term(w);
                }
            }
            ExprKind::List(items) => {
                for it in items {
                    match &it.kind {
                        ExprKind::Pair { key, .. } => {
                            if let ExprKind::Str(s) = &key.kind {
                                self.declare_term(s);
                            }
                        }
                        ExprKind::Str(s) => self.declare_term(s),
                        ExprKind::Words(ws) => ws.iter().for_each(|w| self.declare_term(w)),
                        _ => {}
                    }
                }
            }
            ExprKind::Pair { key, .. } => {
                if let ExprKind::Str(s) = &key.kind {
                    self.declare_term(s);
                }
            }
            _ => {}
        }
        let d = EnumDecl {
            scope,
            name,
            base,
            traits,
            values,
        };
        Ok(mk(ExprKind::Enum(Box::new(d)), self.span(start)))
    }

    /// `subset Name [of Type] [where expr]` (keyword consumed).
    #[inline(never)]
    pub(crate) fn parse_subset(&mut self, scope: Option<Scope>, start: usize) -> PResult<Expr> {
        self.skip_ws();
        let Some(name) = self.declared_name() else {
            return Err(self.expected("a subset name"));
        };
        self.skip_ws();
        let of = if self.eat_kw("of") {
            self.skip_ws();
            Some(self.parse_type(false)?)
        } else {
            None
        };
        let traits = self.parse_traits()?;
        self.skip_ws();
        let constraint = if self.eat_kw("where") {
            Some(self.parse_expr(prec::LOOSE_UNARY)?)
        } else {
            None
        };
        let d = SubsetDecl {
            scope,
            name,
            of,
            constraint,
            traits,
        };
        Ok(mk(ExprKind::Subset(Box::new(d)), self.span(start)))
    }

    /// `token`/`rule`/`regex` declaration at the cursor.
    #[inline(never)]
    pub(crate) fn parse_regex_decl(
        &mut self,
        scope: Option<Scope>,
        multi: Multi,
        start: usize,
    ) -> PResult<Expr> {
        let kind = if self.eat_kw("token") {
            RegexDeclKind::Token
        } else if self.eat_kw("rule") {
            RegexDeclKind::Rule
        } else if self.eat_kw("regex") {
            RegexDeclKind::Regex
        } else {
            return Err(self.expected("'token', 'rule' or 'regex'"));
        };
        self.skip_ws();
        let ns = self.pos;
        let Some(id) = self.qualified_ident() else {
            return Err(self.expected("a regex name"));
        };
        let mut name = String::from(id);
        let base_len = name.len();
        self.parse_name_extension(&mut name)?;
        let name_span = self.span(ns);
        let sym = if name.len() > base_len {
            let ext = &name[base_len..];
            ext.find('<')
                .map(|i| Box::<str>::from(&ext[i + 1..ext.len() - 1]))
        } else {
            None
        };
        self.skip_ws();
        let sig = if self.peek() == b'(' {
            self.pos += 1;
            Some(Box::new(self.nested(|p| p.parse_signature(Some(b')')))?))
        } else {
            None
        };
        let traits = self.parse_traits()?;
        self.skip_ws();
        let body = if self.starts("{*}") {
            self.pos += 3;
            self.brace_end = self.pos;
            None
        } else if self.peek() == b'{' {
            let flags = crate::regex::RxFlags {
                icase: false,
                sigspace: kind == RegexDeclKind::Rule,
                ratchet: kind != RegexDeclKind::Regex,
            };
            self.pos += 1;
            let r = self.parse_regex_until('}', flags)?;
            self.brace_end = self.pos;
            Some(r)
        } else {
            return Err(self.expected("a regex body '{'"));
        };
        let d = RegexDecl {
            kind,
            scope,
            multi,
            name: SpannedName {
                name: name.into(),
                span: name_span,
            },
            sym,
            sig,
            traits,
            body,
        };
        Ok(mk(ExprKind::RegexDecl(Box::new(d)), self.span(start)))
    }

    // ----- traits and types -----

    /// Zero or more traits (`is ...`, `does ...`, `returns ...`, `of ...`,
    /// `handles ...`, `hides ...`).
    #[inline(never)]
    pub(crate) fn parse_traits(&mut self) -> PResult<Vec<Trait>> {
        let mut traits = Vec::new();
        loop {
            let save = self.pos;
            self.skip_ws();
            let ts = self.pos;
            let verb = if self.eat_kw("is") {
                TraitVerb::Is
            } else if self.eat_kw("does") {
                TraitVerb::Does
            } else if self.eat_kw("returns") {
                TraitVerb::Returns
            } else if self.eat_kw("of") {
                TraitVerb::Of
            } else if self.eat_kw("handles") {
                TraitVerb::Handles
            } else if self.eat_kw("hides") {
                TraitVerb::Hides
            } else {
                self.pos = save;
                return Ok(traits);
            };
            self.skip_ws();
            let (ty, arg) = if verb == TraitVerb::Handles {
                (None, Some(Box::new(self.parse_primary()?.0)))
            } else {
                let ty = self.parse_type(false)?;
                let arg = match self.peek() {
                    b'(' => Some(Box::new(self.parse_paren()?.0)),
                    b'<' => {
                        let s = self.pos;
                        self.pos += 1;
                        Some(Box::new(self.parse_words_body('<', '>', s)?))
                    }
                    _ => None,
                };
                (Some(ty), arg)
            };
            traits.push(Trait {
                verb,
                ty,
                arg,
                span: self.span(ts),
            });
        }
    }

    /// A type reference: `Int`, `Int:D`, `Array[Int]`, `Foo::Bar`, `::T`,
    /// `::?CLASS`, and (if `coerce`) `Int(Str)` / `Int()`.
    pub(crate) fn parse_type(&mut self, coerce: bool) -> PResult<TypeRef> {
        self.guarded(|p| p.parse_type_inner(coerce))
    }

    fn parse_type_inner(&mut self, coerce: bool) -> PResult<TypeRef> {
        let start = self.pos;
        let mut capture = false;
        let name = match self.compile_time_type_name() {
            Some(n) => n,
            None => {
                capture = self.eat("::");
                let Some(name) = self.qualified_ident() else {
                    return Err(self.expected("a type name"));
                };
                if capture {
                    self.declare_term(name);
                }
                name
            }
        };
        let mut params = Vec::new();
        if self.peek() == b'[' {
            params = self.parse_type_params()?;
        }
        let smiley = self.parse_smiley();
        let mut coerce_from = None;
        if coerce && self.peek() == b'(' {
            self.pos += 1;
            self.skip_ws();
            let from = if self.peek() == b')' {
                TypeRef {
                    name: "Any".into(),
                    params: Vec::new(),
                    smiley: Smiley::None,
                    coerce_from: None,
                    capture: false,
                    span: self.span(self.pos),
                }
            } else {
                self.parse_type(false)?
            };
            self.expect(")")?;
            coerce_from = Some(Box::new(from));
        }
        Ok(TypeRef {
            name: name.into(),
            params,
            smiley,
            coerce_from,
            capture,
            span: self.span(start),
        })
    }

    /// `::?CLASS` / `::?ROLE` / `::?PACKAGE` / `::?MODULE` at the cursor
    /// (consumed), as a type name.
    pub(crate) fn compile_time_type_name(&mut self) -> Option<&'s str> {
        if !self.starts("::?") {
            return None;
        }
        let end = self.ident_end(self.pos + 3)?;
        let word = &self.src[self.pos + 3..end];
        if !matches!(word, "CLASS" | "ROLE" | "PACKAGE" | "MODULE") {
            return None;
        }
        let name = &self.src[self.pos..end];
        self.pos = end;
        Some(name)
    }

    /// `[T1, T2]` type parameters at the cursor.
    pub(crate) fn parse_type_params(&mut self) -> PResult<Vec<TypeRef>> {
        let open = self.pos;
        self.pos += 1;
        let mut params = Vec::new();
        loop {
            self.skip_ws();
            if self.eat("]") {
                break;
            }
            if self.at_eof() {
                return Err(self.unterminated(open, "type parameter list"));
            }
            params.push(self.parse_type(true)?);
            self.skip_ws();
            if self.eat(",") {
                continue;
            }
            self.expect("]")?;
            break;
        }
        Ok(params)
    }
}

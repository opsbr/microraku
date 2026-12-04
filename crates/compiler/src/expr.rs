//! Expressions: literals, variables, operators, assignment, subscripts.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use bytecode::op::{self, Op, VIV_ASSOC, VIV_HASH};
use parser::ast::*;

use crate::func::{Compiler, Loc, Reg};
use crate::scan::lex_name;
use crate::{CResult, CompileError, ConstVal};

/// Lists longer than this are built in chunks instead of with one
/// `NEWLIST` over consecutive registers (a frame has 255).
const LONG_LIST: usize = 200;

/// The elements per `NEWLIST` when a long list is built in chunks.
const LIST_CHUNK: usize = 64;

/// The opcode of a builtin binary operator, if it has one.
pub(crate) fn binop_code(op: BinOp) -> Option<Op> {
    use BinOp::*;
    Some(match op {
        Pow => Op::Pow,
        Mul => Op::Mul,
        Div => Op::Div,
        IntDiv => Op::IntDiv,
        Mod => Op::Mod,
        IntMod => Op::IntMod,
        Divisible => Op::Divisible,
        BitAnd => Op::BitAnd,
        ShiftLeft => Op::Shl,
        ShiftRight => Op::Shr,
        Gcd => Op::Gcd,
        Lcm => Op::Lcm,
        Add => Op::Add,
        Sub => Op::Sub,
        BitOr => Op::BitOr,
        BitXor => Op::BitXor,
        Repeat => Op::Repeat,
        Concat => Op::Concat,
        NumCmp => Op::NumCmp,
        Cmp => Op::Cmp,
        Leg => Op::Leg,
        Range => Op::Range,
        RangeExMin => Op::RangeExMin,
        RangeExMax => Op::RangeExMax,
        RangeExBoth => Op::RangeExBoth,
        NumEq => Op::NumEq,
        NumNe => Op::NumNe,
        Lt => Op::NumLt,
        Le => Op::NumLe,
        Gt => Op::NumGt,
        Ge => Op::NumGe,
        StrEq => Op::StrEq,
        StrNe => Op::StrNe,
        StrLt => Op::StrLt,
        StrLe => Op::StrLe,
        StrGt => Op::StrGt,
        StrGe => Op::StrGe,
        Identical => Op::Ident,
        ContainerIdentity => Op::Ident,
        Eqv => Op::Eqv,
        Smartmatch => Op::Smatch,
        Before => Op::Before,
        After => Op::After,
        Min => Op::Min,
        Max => Op::Max,
        Pair => Op::NewPair,
        _ => return None,
    })
}

impl Compiler<'_> {
    /// True for a `$` variable, which a list or a `for` loop takes as one
    /// item; a `$` constant is never itemized (ADR 0016 D4: `constant $l =
    /// (1, 2, 3); for $l { }` runs three times). Not inlined: it is on
    /// the recursive expression path, whose frames bound a board's
    /// compile depth.
    #[inline(never)]
    fn is_dollar_var(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Var(v) if v.sigil == Sigil::Scalar && v.twigil != Twigil::Attr => {
                !self.is_constant(&lex_name(v))
            }
            _ => false,
        }
    }

    /// `dest` or a fresh temporary.
    pub(crate) fn target(&mut self, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        match dest {
            Some(d) => Ok(d),
            None => self.alloc(span),
        }
    }

    /// Compiles `e` into `dest`.
    pub(crate) fn expr_to(&mut self, e: &Expr, dest: Reg) -> CResult<()> {
        let r = self.expr(e, Some(dest))?;
        if r != dest {
            self.emit_abc(Op::Move, dest, r, 0);
        }
        Ok(())
    }

    /// Compiles `e` into a fresh temporary.
    pub(crate) fn expr_tmp(&mut self, e: &Expr) -> CResult<Reg> {
        let t = self.alloc(e.span)?;
        self.expr_to(e, t)?;
        Ok(t)
    }

    /// Compiles an expression used as an element of a list: a `$`
    /// variable is itemized (it does not flatten).
    pub(crate) fn list_elem(&mut self, e: &Expr, dest: Reg) -> CResult<()> {
        self.expr_to(e, dest)?;
        if self.is_dollar_var(e) {
            self.emit_abc(Op::Item, dest, dest, 0);
        }
        Ok(())
    }

    /// Compiles the list of a `for` loop or a reduction.
    pub(crate) fn list_expr(&mut self, e: &Expr, dest: Option<Reg>) -> CResult<Reg> {
        if self.is_dollar_var(e) {
            let d = self.target(dest, e.span)?;
            self.expr_to(e, d)?;
            self.emit_abc(Op::Item, d, d, 0);
            return Ok(d);
        }
        self.expr(e, dest)
    }

    /// Compiles `e`; the value ends up in the returned register (which is
    /// `dest` when given, possibly a variable's own register otherwise).
    pub(crate) fn expr(&mut self, e: &Expr, dest: Option<Reg>) -> CResult<Reg> {
        self.at(e.span);
        self.check(e.span)?;

        if let Some(c) = self.fold(e) {
            return self.load_constval(&c, dest, e.span);
        }
        #[cfg(feature = "image-lists")]
        if self.opts.image_lists {
            if let Some(d) = self.image_literal(e, dest)? {
                return Ok(d);
            }
        }
        let span = e.span;
        match &e.kind {
            ExprKind::Int(lit) => {
                let d = self.target(dest, span)?;
                match crate::fold::int_lit(lit) {
                    Some(v) => self.load_int(d, v, span)?,
                    None => {
                        return Err(CompileError::at(
                            span,
                            "Integer literal out of range (64-bit Int; this build has no bignum support)",
                        ))
                    }
                }
                Ok(d)
            }
            ExprKind::Num(t) | ExprKind::Dec(t) => {
                let d = self.target(dest, span)?;
                self.load_num(d, num_value(t), span)?;
                Ok(d)
            }
            ExprKind::Str(s) => {
                let d = self.target(dest, span)?;
                self.load_str(d, s, span)?;
                Ok(d)
            }
            ExprKind::Interp(parts) => self.interp(parts, dest, span),
            ExprKind::Words(ws) => self.words(ws, dest, span),
            ExprKind::InterpWords(parts) => {
                let d = self.target(dest, span)?;
                self.interp(parts, Some(d), span)?;
                self.method_simple(d, "words", span)?;
                Ok(d)
            }
            ExprKind::Regex(_) => Err(CompileError::at(
                span,
                "regexes are not supported yet; for strings use .contains, .index, .starts-with, .split(Str) or .subst(Str, Str)",
            )),

            ExprKind::Var(v) => self.var(v, dest, span),
            ExprKind::AnonVar(_) => Err(CompileError::at(
                span,
                "anonymous state variables are not supported yet",
            )),
            ExprKind::MatchPos(_) | ExprKind::MatchNamed(_) => Err(CompileError::at(
                span,
                "match variables are not supported yet",
            )),
            ExprKind::SelfRef => match self.resolve("self") {
                Some(loc) => self.load_loc(loc, dest, span),
                None => Err(CompileError::at(
                    span,
                    "'self' used where no object is available",
                )),
            },
            ExprKind::Ident(n) => self.ident(n, dest, span),
            ExprKind::Type(t) => self.type_name(&t.name, dest, span),
            ExprKind::Whatever => {
                let d = self.target(dest, span)?;
                self.load_global(d, "*", span)?;
                Ok(d)
            }
            ExprKind::WhateverCode { arity, body } => {
                let code = self.whatever_code(*arity, body, span)?;
                let d = self.target(dest, span)?;
                let k = self.kconst(code, span)?;
                self.emit_abx(Op::Closure, d, k);
                Ok(d)
            }
            ExprKind::WhateverParam(n) => {
                let mut name = String::from("*");
                bytecode::verify::push_u32(&mut name, *n);
                match self.resolve(&name) {
                    Some(loc) => self.load_loc(loc, dest, span),
                    None => Err(CompileError::at(span, "misplaced Whatever")),
                }
            }
            ExprKind::Stub(k) => {
                let d = self.target(dest, span)?;
                let msg = match k {
                    StubKind::Fail | StubKind::Die => "Stub code executed",
                    StubKind::Warn => "Stub code executed",
                };
                self.load_str(d, msg, span)?;
                self.emit_abc(Op::Throw, d, 0, 0);
                Ok(d)
            }
            ExprKind::Call { name, args } => self.call_named(name, args, dest, span),
            ExprKind::CallExpr { callee, args } => self.call_expr(callee, args, dest, span),
            ExprKind::MethodCall(m) => self.method_call(m, dest, span),
            ExprKind::Index(ix) => self.index(ix, dest, span),
            ExprKind::Prefix { op, expr } => self.prefix(op, expr, dest, span),
            ExprKind::Postfix { op, expr } => self.postfix(op, expr, dest, span),
            ExprKind::Infix { op, lhs, rhs } => self.infix(op, lhs, rhs, dest, span),
            ExprKind::ListInfix { op, items } => self.list_infix(op, items, dest, span),
            ExprKind::Chain { first, rest } => self.chain(first, rest, dest, span),
            ExprKind::Ternary {
                cond,
                then,
                otherwise,
            } => {
                let d = self.target(dest, span)?;
                let mark = self.mark();
                let c = self.expr(cond, None)?;
                self.release(mark);
                let j = self.jump(Op::JmpFalse, c);
                self.expr_to(then, d)?;
                let end = self.jump(Op::Jmp, 0);
                self.patch_here(j)?;
                self.expr_to(otherwise, d)?;
                self.patch_here(end)?;
                Ok(d)
            }
            ExprKind::Assign {
                target,
                value,
                op,
                list,
            } => self.assign(target, value, op.as_ref(), *list, dest, span),
            ExprKind::Bind { target, value, .. } => self.bind(target, value, dest, span),
            ExprKind::Pair { key, value } => {
                let d = self.target(dest, span)?;
                let k = self.alloc(span)?;
                let v = self.alloc(span)?;
                self.expr_to(key, k)?;
                self.expr_to(value, v)?;
                self.emit_abc(Op::NewPair, d, k, v);
                Ok(d)
            }
            ExprKind::List(items) => self.list(items, Op::NewList, dest, span),
            ExprKind::Array(x) => match x.as_deref() {
                None => {
                    let d = self.target(dest, span)?;
                    self.emit_abc(Op::NewArray, d, 0, 0);
                    Ok(d)
                }
                Some(Expr {
                    kind: ExprKind::List(items),
                    ..
                }) => self.list(items, Op::NewArray, dest, span),
                Some(one) => {
                    // Single-argument rule: one list contributes its elements.
                    let d = self.target(dest, span)?;
                    let v = self.alloc(span)?;
                    self.list_elem(one, v)?;
                    let t = self.alloc(span)?;
                    self.emit_abc(Op::NewArray, t, 0, 0);
                    self.emit_abc(Op::Store, t, v, 0);
                    self.emit_abc(Op::Move, d, t, 0);
                    Ok(d)
                }
            },
            ExprKind::Hash(x) => {
                let d = self.target(dest, span)?;
                match x.as_deref() {
                    None => {
                        self.emit_abc(Op::NewHash, d, 0, 0);
                    }
                    Some(Expr {
                        kind: ExprKind::List(items),
                        ..
                    }) if items.len() > LONG_LIST => {
                        // As one list argument (F6).
                        let v = self.alloc(span)?;
                        self.list(items, Op::NewList, Some(v), span)?;
                        self.emit_abc(Op::NewHash, d, v, 1);
                    }
                    Some(Expr {
                        kind: ExprKind::List(items),
                        ..
                    }) => {
                        let base = self.alloc_n(items.len(), span)?;
                        for (i, it) in items.iter().enumerate() {
                            self.expr_to(it, base + i as u8)?;
                        }
                        self.emit_abc(Op::NewHash, d, base, items.len() as u8);
                    }
                    Some(one) => {
                        let v = self.alloc(span)?;
                        self.expr_to(one, v)?;
                        self.emit_abc(Op::NewHash, d, v, 1);
                    }
                }
                Ok(d)
            }
            ExprKind::Contextualize { sigil, expr } => {
                let d = self.target(dest, span)?;
                let v = self.alloc(span)?;
                self.expr_to(expr, v)?;
                match sigil {
                    Sigil::Scalar => self.emit_abc(Op::Item, d, v, 0),
                    Sigil::Hash => self.emit_abc(Op::NewHash, d, v, 1),
                    _ => self.emit_abc(Op::Decont, d, v, 0),
                };
                Ok(d)
            }
            ExprKind::Reduce { op, triangle, args } => self.reduce(op, *triangle, args, dest, span),
            ExprKind::Block(b) => {
                let code = self.closure_block(b, None)?;
                let d = self.target(dest, span)?;
                let k = self.kconst(code, span)?;
                self.emit_abx(Op::Closure, d, k);
                Ok(d)
            }
            ExprKind::Routine(r) => self.routine_decl(r, dest, span),
            ExprKind::Package(p) => self.package_decl(p, dest, span),
            ExprKind::VarDecl(d) => self.var_decl(d, dest, span),
            ExprKind::Enum(en) => self.enum_decl(en, dest, span),
            ExprKind::Subset(_) => Err(CompileError::at(span, "subset is not supported yet")),
            ExprKind::RegexDecl(_) => Err(CompileError::at(
                span,
                "named regexes are not supported yet",
            )),
            ExprKind::StmtPrefix { prefix, body } => self.stmt_prefix(*prefix, body, dest, span),
            ExprKind::Phaser { kind, body } => {
                let d = self.target(dest, span)?;
                match kind {
                    PhaserKind::Begin => {
                        let r = self.begin_block(body, false, span)?;
                        self.emit_abc(Op::Move, d, r, 0);
                    }
                    _ => {
                        return Err(CompileError::at(
                            span,
                            "this phaser is not supported in an expression",
                        ))
                    }
                }
                Ok(d)
            }
            ExprKind::Control(c) => self.control(c, span, dest),
        }
    }

    // ---- literals ---------------------------------------------------------------

    pub(crate) fn load_constval(
        &mut self,
        c: &ConstVal,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        match c {
            ConstVal::Nil => self.load_nil(d),
            ConstVal::Bool(b) => self.load_bool(d, *b),
            ConstVal::Int(i) => self.load_int(d, *i, span)?,
            ConstVal::Num(f) => self.load_num(d, *f, span)?,
            ConstVal::Str(s) => self.load_str(d, s, span)?,
            ConstVal::Runtime => self.load_nil(d),
            ConstVal::Word { .. } => {
                // The image object (a mutable one never comes here: its
                // global holds the heap copy, ADR 0016 D5).
                let w = self.const_word_checked(c, span)?.unwrap_or(0);
                let k = self.kconst(w, span)?;
                self.emit_abx(Op::LoadK, d, k);
            }
        }
        Ok(d)
    }

    fn interp(&mut self, parts: &[StrPart], dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        if parts.is_empty() {
            self.load_str(d, "", span)?;
            return Ok(d);
        }
        let acc = self.alloc(span)?;
        let part = self.alloc(span)?;
        for (i, p) in parts.iter().enumerate() {
            let r = if i == 0 { acc } else { part };
            match p {
                StrPart::Lit(s) => self.load_str(r, s, span)?,
                StrPart::Expr(e) => {
                    let mark = self.mark();
                    let v = self.expr(e, None)?;
                    self.emit_abc(Op::ToStr, r, v, 0);
                    self.release(mark);
                }
            }
            if i > 0 {
                self.emit_abc(Op::Concat, acc, acc, part);
            }
        }
        self.emit_abc(Op::Move, d, acc, 0);
        Ok(d)
    }

    fn word_value(&mut self, w: &str, dest: Reg, span: Span) -> CResult<()> {
        // Integer-looking words act as Ints (allomorphs are simplified).
        let b = w.as_bytes();
        let digits = if b.first() == Some(&b'-') { &b[1..] } else { b };
        if !digits.is_empty() && digits.len() <= 9 && digits.iter().all(|c| c.is_ascii_digit()) {
            if let Ok(v) = w.parse::<i64>() {
                return self.load_int(dest, v, span);
            }
        }
        self.load_str(dest, w, span)
    }

    fn words(&mut self, ws: &[Box<str>], dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        if ws.len() == 1 {
            self.word_value(&ws[0], d, span)?;
            return Ok(d);
        }
        if ws.len() > LONG_LIST {
            // Very long word lists: in chunks, as `list` does (F6).
            self.emit_abc(Op::NewList, d, 0, 0);
            for chunk in ws.chunks(LIST_CHUNK) {
                let mark = self.mark();
                let t = self.alloc(span)?;
                let base = self.alloc_n(chunk.len(), span)?;
                for (i, w) in chunk.iter().enumerate() {
                    self.word_value(w, base + i as u8, span)?;
                }
                self.emit_abc(Op::NewList, t, base, chunk.len() as u8);
                self.append_chunk(d, t, span)?;
                self.release(mark);
            }
            return Ok(d);
        }
        let base = self.alloc_n(ws.len(), span)?;
        for (i, w) in ws.iter().enumerate() {
            self.word_value(w, base + i as u8, span)?;
        }
        self.emit_abc(Op::NewList, d, base, ws.len() as u8);
        Ok(d)
    }

    fn list(&mut self, items: &[Expr], op: Op, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        if items.len() > LONG_LIST {
            // Very long literal lists: an empty list or Array, then each
            // chunk built as a List and appended as a Slip, its registers
            // released before the next (F6, ADR 0016).
            self.emit_abc(op, d, 0, 0);
            for chunk in items.chunks(LIST_CHUNK) {
                let mark = self.mark();
                let t = self.alloc(span)?;
                self.list(chunk, Op::NewList, Some(t), span)?;
                self.append_chunk(d, t, span)?;
                self.release(mark);
            }
            return Ok(d);
        }
        let base = self.alloc_n(items.len(), span)?;
        for (i, it) in items.iter().enumerate() {
            self.list_elem(it, base + i as u8)?;
        }
        self.emit_abc(op, d, base, items.len() as u8);
        Ok(d)
    }

    /// Appends the elements of the List in `t` to the list being built in
    /// `d` (`t` becomes a Slip).
    fn append_chunk(&mut self, d: Reg, t: Reg, span: Span) -> CResult<()> {
        self.emit_abc(Op::Slip, t, t, 0);
        self.append_value(d, t, span)
    }

    // ---- variables -----------------------------------------------------------------

    pub(crate) fn load_loc(&mut self, loc: Loc, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        match loc {
            Loc::Import(i) => {
                let target = self.alias_targets[i as usize].clone();
                let g = self.import_req(&target, span)?;
                self.load_loc(Loc::Global(g), dest, span)
            }
            Loc::Reg(r) => match dest {
                Some(d) if d != r => {
                    self.emit_abc(Op::Move, d, r, 0);
                    Ok(d)
                }
                _ => Ok(r),
            },
            Loc::Boxed(r) => {
                let d = self.target(dest, span)?;
                self.emit_abc(Op::GetBox, d, r, 0);
                Ok(d)
            }
            Loc::Global(g) => {
                let d = self.target(dest, span)?;
                self.emit_abx(Op::GetGlobal, d, g);
                Ok(d)
            }
            Loc::Const(k) => {
                let d = self.target(dest, span)?;
                self.emit_abx(Op::LoadK, d, k);
                Ok(d)
            }
            Loc::Up(u) => {
                let d = self.target(dest, span)?;
                self.emit_abc(Op::GetUpval, d, u as u8, 0);
                Ok(d)
            }
            Loc::UpBox(u) => {
                let d = self.target(dest, span)?;
                self.emit_abc(Op::GetUpBox, d, u as u8, 0);
                Ok(d)
            }
        }
    }

    pub(crate) fn store_loc(&mut self, loc: Loc, src: Reg, span: Span) -> CResult<()> {
        match loc {
            Loc::Import(i) => {
                let target = self.alias_targets[i as usize].clone();
                let g = self.import_req(&target, span)?;
                self.set_global(src, g);
            }
            Loc::Reg(r) => {
                if r != src {
                    self.emit_abc(Op::Move, r, src, 0);
                }
            }
            Loc::Boxed(r) => {
                self.emit_abc(Op::SetBox, r, src, 0);
            }
            Loc::Global(g) => {
                self.set_global(src, g);
            }
            Loc::UpBox(u) => {
                self.emit_abc(Op::SetUpBox, src, u as u8, 0);
            }
            Loc::Up(_) => {
                return Err(CompileError::at(
                    span,
                    "Cannot assign to a variable captured by value (internal error)",
                ))
            }
            Loc::Const(_) => {
                return Err(CompileError::at(
                    span,
                    "Cannot modify an immutable constant",
                ))
            }
        }
        Ok(())
    }

    fn undeclared(&self, name: &str, span: Span) -> CompileError {
        let mut m = String::from("Variable '");
        m.push_str(name);
        m.push_str("' is not declared");
        CompileError::at(span, m)
    }

    fn var(&mut self, v: &VarName, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        match v.twigil {
            Twigil::Attr => {
                let d = self.target(dest, span)?;
                let s = self.self_reg(span)?;
                if let Some((class, reg)) = self.mmio_attr(v) {
                    self.emit_mmio_read(d, s, &class, &reg, span)?;
                    return Ok(d);
                }
                let mut name = String::new();
                name.push(sigil_char(v.sigil));
                name.push_str(&v.name);
                self.check_attr(&name, span)?;
                let w = op::abc(Op::GetAttr, d, s, 0);
                self.emit_ext(w, &name, span)?;
                Ok(d)
            }
            Twigil::Public => {
                let d = self.target(dest, span)?;
                let s = self.self_reg(span)?;
                self.emit_abc(Op::Move, d, s, 0);
                self.method_simple(d, &v.name, span)?;
                Ok(d)
            }
            Twigil::CompileTime => {
                let d = self.target(dest, span)?;
                match &*v.name {
                    "FILE" => {
                        let f = self.source_name.clone();
                        self.load_str(d, &f, span)?
                    }
                    "LINE" => self.load_int(d, span.line as i64, span)?,
                    _ => return Err(CompileError::at(span, "unknown compile-time variable")),
                }
                Ok(d)
            }
            _ => {
                let name = lex_name(v);
                match self.resolve(&name) {
                    Some(loc) => self.load_loc(loc, dest, span),
                    None => {
                        if name == "$_" || name == "$/" {
                            let d = self.target(dest, span)?;
                            self.load_any(d, span)?;
                            return Ok(d);
                        }
                        let e = self.undeclared(&name, span);
                        Err(self.not_found(e.message, span))
                    }
                }
            }
        }
    }

    /// Register holding `self`.
    pub(crate) fn self_reg(&mut self, span: Span) -> CResult<Reg> {
        match self.resolve("self") {
            Some(loc) => self.load_loc(loc, None, span),
            None => Err(CompileError::at(span, "attribute access outside a method")),
        }
    }

    fn check_attr(&self, name: &str, span: Span) -> CResult<()> {
        if let Some(c) = self.class_stack.last() {
            if !c.attrs.iter().any(|a| a == name) && !c.attrs.is_empty() {
                // Attributes from parent classes or roles are resolved at
                // run time; only report obviously wrong names in classes
                // without parents we know of.
            }
        }
        let _ = span;
        Ok(())
    }

    fn ident(&mut self, n: &str, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let builtin_term = matches!(
            n,
            "True"
                | "False"
                | "Nil"
                | "Empty"
                | "Inf"
                | "∞"
                | "NaN"
                | "pi"
                | "π"
                | "tau"
                | "τ"
                | "e"
                | "𝑒"
        );
        if !builtin_term {
            if let Some(loc) = self.resolve(n) {
                return self.load_loc(loc, dest, span);
            }
            if self.invisible.is_some() {
                return Err(self.not_found(String::new(), span));
            }
        }
        let d = self.target(dest, span)?;
        match n {
            "True" => self.load_bool(d, true),
            "False" => self.load_bool(d, false),
            "Nil" => self.load_nil(d),
            "Empty" => self.load_const_word(d, bytecode::image::imm::EMPTY_SLIP, span)?,
            "Inf" | "∞" => self.load_num(d, f64::INFINITY, span)?,
            "NaN" => self.load_num(d, f64::NAN, span)?,
            "pi" | "π" => self.load_num(d, core::f64::consts::PI, span)?,
            "tau" | "τ" => self.load_num(d, core::f64::consts::TAU, span)?,
            "e" | "𝑒" => self.load_num(d, core::f64::consts::E, span)?,
            _ => {
                if let Some(g) = self.import(n) {
                    self.emit_abx(Op::GetGlobal, d, g);
                } else {
                    // A zero-argument call of a sub.
                    let mut amp = String::from("&");
                    amp.push_str(n);
                    if self.resolve(&amp).is_some() {
                        return self.call_named(n, &[], Some(d), span);
                    }
                    if crate::native::is_native_name(n) {
                        return Err(crate::native::native_as_value(n, span));
                    }
                    if self.is_module(n) {
                        let mut m = String::from("A module as a value (");
                        m.push_str(n);
                        m.push_str(") is not supported yet (PROFILE.md: Later); call its subs or use its classes");
                        return Err(CompileError::at(span, m));
                    }
                    let mut m = String::from("Undeclared name:\n    ");
                    m.push_str(n);
                    return Err(self.not_found(m, span));
                }
            }
        }
        Ok(d)
    }

    pub(crate) fn type_name(&mut self, name: &str, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        if name == "::?CLASS" {
            if let Some(r) = self.class_stack.last().and_then(|c| c.reg) {
                return self.load_loc(Loc::Reg(r), dest, span);
            }
        }
        // Native types are not type objects (ADR 0011): declarations
        // handle them before they get here.
        if crate::native::is_native_name(name) {
            return Err(crate::native::native_as_value(name, span));
        }
        let mapped = match name {
            "str" => "Str",
            other => other,
        };
        self.ident(mapped, dest, span)
    }

    // ---- operators -------------------------------------------------------------------

    fn prefix(&mut self, op: &PrefixOp, e: &Expr, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let code = match op {
            PrefixOp::Not | PrefixOp::LooseNot => Op::Not,
            PrefixOp::Num => Op::ToNum,
            PrefixOp::Neg => Op::Neg,
            PrefixOp::Str => Op::ToStr,
            PrefixOp::Bool | PrefixOp::So => Op::ToBool,
            PrefixOp::BitNot => Op::BitNot,
            PrefixOp::Slip => Op::Slip,
            PrefixOp::Upto => {
                let d = self.target(dest, span)?;
                let z = self.alloc(span)?;
                self.load_int(z, 0, span)?;
                let n = self.alloc(span)?;
                self.expr_to(e, n)?;
                self.emit_abc(Op::RangeExMax, d, z, n);
                return Ok(d);
            }
            PrefixOp::PreInc | PrefixOp::PreDec => {
                let o = if *op == PrefixOp::PreInc {
                    Op::Succ
                } else {
                    Op::Pred
                };
                return self.update(e, o, false, dest, span);
            }
            PrefixOp::Temp | PrefixOp::Let => {
                return Err(CompileError::at(span, "temp/let are not supported yet"))
            }
            PrefixOp::User(n) => {
                let mut name = String::from("prefix:<");
                name.push_str(n);
                name.push('>');
                return self.call_with_regs(&name, &[e], dest, span);
            }
        };
        let d = self.target(dest, span)?;
        let mark = self.mark();
        let v = self.expr(e, None)?;
        self.emit_abc(code, d, v, 0);
        self.release(mark);
        Ok(d)
    }

    fn postfix(&mut self, op: &PostfixOp, e: &Expr, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        match op {
            PostfixOp::Inc => self.update(e, Op::Succ, true, dest, span),
            PostfixOp::Dec => self.update(e, Op::Pred, true, dest, span),
            PostfixOp::User(n) => {
                let mut name = String::from("postfix:<");
                name.push_str(n);
                name.push('>');
                self.call_with_regs(&name, &[e], dest, span)
            }
        }
    }

    /// `++`/`--` (pre or post) on any lvalue.
    fn update(
        &mut self,
        target: &Expr,
        o: Op,
        post: bool,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        let lv = self.lvalue(target)?;
        let old = self.alloc(span)?;
        self.lv_load(&lv, old, span)?;
        let new = self.alloc(span)?;
        self.emit_abc(o, new, old, 0);
        // The successor of what a variable typed Int/Numeric/Real/Cool
        // holds is one too: no TYPEASSIGN (natives still wrap).
        self.check_store_of(target, &lv, new, true, span)?;
        self.lv_store(&lv, new, span)?;
        self.emit_abc(Op::Move, d, if post { old } else { new }, 0);
        if post {
            // Post-increment of an undefined value returns 0 (Raku: Any++
            // returns the undefined value; numerically 0).
            let j = self.jump(Op::JmpDef, d);
            self.emit_abc(Op::ToNum, d, d, 0);
            self.patch_here(j)?;
        }
        Ok(d)
    }

    fn infix(
        &mut self,
        op: &InfixOp,
        lhs: &Expr,
        rhs: &Expr,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        match op {
            InfixOp::Op(b) => self.binop(*b, lhs, rhs, dest, span),
            InfixOp::Not(inner) => {
                let d = self.infix(inner, lhs, rhs, dest, span)?;
                self.emit_abc(Op::Not, d, d, 0);
                Ok(d)
            }
            InfixOp::Reverse(inner) => self.infix(inner, rhs, lhs, dest, span),
            InfixOp::User(n) => {
                let mut name = String::from("infix:<");
                name.push_str(n);
                name.push('>');
                self.call_with_regs(&name, &[lhs, rhs], dest, span)
            }
            InfixOp::Zip(inner) | InfixOp::Cross(inner) => {
                let helper = if matches!(op, InfixOp::Zip(_)) {
                    "&__zip-with"
                } else {
                    "&__cross-with"
                };
                let items = [lhs.clone(), rhs.clone()];
                self.metaop_call(helper, inner, &items, dest, span)
            }
            InfixOp::Hyper { op: inner, .. } => {
                let items = [lhs.clone(), rhs.clone()];
                self.metaop_call("&__hyper", inner, &items, dest, span)
            }
        }
    }

    /// Loads the callable for an infix operator (`&infix:<+>`).
    pub(crate) fn op_callable(&mut self, op: &InfixOp, dest: Reg, span: Span) -> CResult<()> {
        let name = match op {
            InfixOp::Op(b) => {
                let mut s = String::from("&infix:<");
                s.push_str(b.symbol());
                s.push('>');
                s
            }
            InfixOp::User(n) => {
                let mut s = String::from("&infix:<");
                s.push_str(n);
                s.push('>');
                s
            }
            InfixOp::Reverse(inner) => {
                self.op_callable(inner, dest, span)?;
                let t = self.alloc_n(2, span)?;
                self.load_global(t, "&__reverse-op", span)?;
                self.emit_abc(Op::Move, t + 1, dest, 0);
                self.emit_abc(Op::Call, t, 1, 0);
                self.emit_abc(Op::Move, dest, t, 0);
                return Ok(());
            }
            InfixOp::Not(inner) => {
                self.op_callable(inner, dest, span)?;
                let t = self.alloc_n(2, span)?;
                self.load_global(t, "&__negate-op", span)?;
                self.emit_abc(Op::Move, t + 1, dest, 0);
                self.emit_abc(Op::Call, t, 1, 0);
                self.emit_abc(Op::Move, dest, t, 0);
                return Ok(());
            }
            _ => {
                return Err(CompileError::at(
                    span,
                    "nested metaoperators are not supported yet",
                ))
            }
        };
        match self.resolve(&name) {
            Some(loc) => {
                self.load_loc(loc, Some(dest), span)?;
                Ok(())
            }
            None => {
                let mut m = String::from("operator ");
                m.push_str(&name[1..]);
                m.push_str(" is not available as a function");
                Err(CompileError::at(span, m))
            }
        }
    }

    fn metaop_call(
        &mut self,
        helper: &str,
        inner: &InfixOp,
        items: &[Expr],
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        let base = self.alloc_n(2 + items.len(), span)?;
        self.load_global(base, helper, span)?;
        self.op_callable(inner, base + 1, span)?;
        for (i, it) in items.iter().enumerate() {
            self.list_elem(it, base + 2 + i as u8)?;
        }
        self.emit_abc(Op::Call, base, 1 + items.len() as u8, 0);
        self.emit_abc(Op::Move, d, base, 0);
        Ok(d)
    }

    pub(crate) fn binop(
        &mut self,
        b: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        use BinOp::*;
        match b {
            And | LooseAnd | Or | LooseOr | Dor => {
                let d = self.target(dest, span)?;
                self.expr_to(lhs, d)?;
                let j = match b {
                    And | LooseAnd => self.jump(Op::JmpFalse, d),
                    Or | LooseOr => self.jump(Op::JmpTrue, d),
                    _ => self.jump(Op::JmpDef, d),
                };
                self.expr_to(rhs, d)?;
                self.patch_here(j)?;
                return Ok(d);
            }
            AndThen | OrElse | NotAndThen => {
                // The right side sees the left value as $_.
                let d = self.target(dest, span)?;
                self.expr_to(lhs, d)?;
                let j = match b {
                    AndThen => self.jump(Op::JmpNotDef, d),
                    _ => self.jump(Op::JmpDef, d),
                };
                self.push_scope();
                let t = self.alloc(span)?;
                self.emit_abc(Op::Move, t, d, 0);
                self.declare("$_", Loc::Reg(t));
                self.expr_to(rhs, d)?;
                self.pop_scope();
                self.patch_here(j)?;
                return Ok(d);
            }
            Xor | LooseXor => {
                let items = [lhs.clone(), rhs.clone()];
                return self.call_with_regs(
                    "infix:<^^>",
                    &items.iter().collect::<Vec<_>>(),
                    dest,
                    span,
                );
            }
            Smartmatch | NotSmartmatch => {
                let d = self.target(dest, span)?;
                let mark = self.mark();
                let x = self.expr(lhs, None)?;
                let x = if x == d {
                    let t = self.alloc(span)?;
                    self.emit_abc(Op::Move, t, x, 0);
                    t
                } else {
                    x
                };
                let y = self.expr(rhs, None)?;
                self.emit_abc(Op::Smatch, d, x, y);
                self.emit_abc(if b == Smartmatch { Op::ToBool } else { Op::Not }, d, d, 0);
                self.release(mark);
                return Ok(d);
            }
            Comma => {
                return self.list(&[lhs.clone(), rhs.clone()], Op::NewList, dest, span);
            }
            JuncAll | JuncAny | JuncOne => {
                return Err(CompileError::at(span, "junctions are not supported yet"));
            }
            But | Does => return Err(CompileError::at(span, "'but'/'does' are not supported yet")),
            Assign => return Err(CompileError::at(span, "misplaced assignment metaoperator")),
            _ => {}
        }
        if let Some(r) = self.binop_imm(b, lhs, rhs, dest, span)? {
            return Ok(r);
        }
        if let Some(code) = binop_code(b) {
            let d = self.target(dest, span)?;
            let mark = self.mark();
            let x = self.expr(lhs, None)?;
            // Protect the left value if the right side might clobber it.
            let x = if x == d && !is_simple(rhs) {
                let t = self.alloc(span)?;
                self.emit_abc(Op::Move, t, x, 0);
                t
            } else {
                x
            };
            let y = self.expr(rhs, None)?;
            self.emit_abc(code, d, x, y);
            self.release(mark);
            return Ok(d);
        }
        // `xx` thunks its left side: `[0] xx 3` makes three Arrays and
        // `rand xx 3` three numbers (literals and plain variables need no
        // thunk; `scan` analyses the thunk as a closure too).
        if b == BinOp::ListRepeat && crate::scan::xx_thunked(lhs) {
            let thunk = Expr {
                kind: ExprKind::Block(alloc::boxed::Box::new(Block {
                    sig: None,
                    stmts: alloc::vec![Stmt {
                        kind: StmtKind::Expr(lhs.clone()),
                        labels: Vec::new(),
                        span: lhs.span,
                    }],
                    placeholders: Vec::new(),
                    implicit: false,
                    span: lhs.span,
                })),
                span: lhs.span,
            };
            return self.call_with_regs("__xx-thunk", &[&thunk, rhs], dest, span);
        }
        // Everything else goes through the operator's function.
        let mut name = String::from("infix:<");
        name.push_str(b.symbol());
        name.push('>');
        self.call_with_regs(&name, &[lhs, rhs], dest, span)
    }

    fn list_infix(
        &mut self,
        op: &InfixOp,
        items: &[Expr],
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let helper = match op {
            InfixOp::Op(BinOp::Zip) => "&__zip",
            InfixOp::Op(BinOp::Cross) => "&__cross",
            InfixOp::Op(BinOp::Seq) => "&__seq",
            InfixOp::Op(BinOp::SeqExMax) => "&__seq-exmax",
            InfixOp::Op(BinOp::MinMax) => "&__minmax",
            InfixOp::Op(BinOp::Xor) | InfixOp::Op(BinOp::LooseXor) => "&__xor",
            InfixOp::Op(BinOp::JuncAll | BinOp::JuncAny | BinOp::JuncOne) => {
                return Err(CompileError::at(span, "junctions are not supported yet"))
            }
            InfixOp::Zip(inner) => {
                return self.metaop_call("&__zip-with", inner, items, dest, span)
            }
            InfixOp::Cross(inner) => {
                return self.metaop_call("&__cross-with", inner, items, dest, span)
            }
            _ => {
                // Left-fold a list-associative operator.
                let d = self.target(dest, span)?;
                self.expr_to(&items[0], d)?;
                for it in &items[1..] {
                    let e = Expr {
                        kind: ExprKind::Infix {
                            op: op.clone(),
                            lhs: alloc::boxed::Box::new(Expr {
                                kind: ExprKind::Var(VarName {
                                    sigil: Sigil::Scalar,
                                    twigil: Twigil::None,
                                    name: "__acc".into(),
                                    span,
                                }),
                                span,
                            }),
                            rhs: alloc::boxed::Box::new(it.clone()),
                        },
                        span,
                    };
                    self.push_scope();
                    self.declare("$__acc", Loc::Reg(d));
                    self.expr_to(&e, d)?;
                    self.pop_scope();
                }
                return Ok(d);
            }
        };
        let d = self.target(dest, span)?;
        let base = self.alloc_n(1 + items.len(), span)?;
        self.load_global(base, helper, span)?;
        for (i, it) in items.iter().enumerate() {
            self.list_elem(it, base + 1 + i as u8)?;
        }
        self.emit_abc(Op::Call, base, items.len() as u8, 0);
        self.emit_abc(Op::Move, d, base, 0);
        Ok(d)
    }

    fn chain(
        &mut self,
        first: &Expr,
        rest: &[(InfixOp, Expr)],
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        let mut ends = Vec::new();
        let mut left = self.expr_tmp(first)?;
        for (op, e) in rest {
            let right = self.expr_tmp(e)?;
            match op {
                InfixOp::Op(b) if binop_code(*b).is_some() && !matches!(b, BinOp::Smartmatch) => {
                    let code = binop_code(*b).unwrap_or(Op::NumEq);
                    self.emit_abc(code, d, left, right);
                }
                InfixOp::Not(inner) if matches!(**inner, InfixOp::Op(b) if binop_code(b).is_some()) => {
                    if let InfixOp::Op(b) = **inner {
                        let code = binop_code(b).unwrap_or(Op::NumEq);
                        self.emit_abc(code, d, left, right);
                        self.emit_abc(Op::Not, d, d, 0);
                    }
                }
                _ => {
                    let l = Expr {
                        kind: ExprKind::Var(VarName {
                            sigil: Sigil::Scalar,
                            twigil: Twigil::None,
                            name: "__l".into(),
                            span,
                        }),
                        span,
                    };
                    let r = Expr {
                        kind: ExprKind::Var(VarName {
                            sigil: Sigil::Scalar,
                            twigil: Twigil::None,
                            name: "__r".into(),
                            span,
                        }),
                        span,
                    };
                    self.push_scope();
                    self.declare("$__l", Loc::Reg(left));
                    self.declare("$__r", Loc::Reg(right));
                    self.infix(op, &l, &r, Some(d), span)?;
                    self.pop_scope();
                }
            }
            ends.push(self.jump(Op::JmpFalse, d));
            left = right;
        }
        for j in ends {
            self.patch_here(j)?;
        }
        Ok(d)
    }

    fn reduce(
        &mut self,
        op: &InfixOp,
        triangle: bool,
        args: &[Arg],
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        // The list being reduced.
        let list = self.alloc(span)?;
        let pos: Vec<&Expr> = args
            .iter()
            .filter_map(|a| if let Arg::Pos(e) = a { Some(e) } else { None })
            .collect();
        if pos.len() == 1 {
            self.list_expr(pos[0], Some(list))?;
        } else {
            let base = self.alloc_n(pos.len(), span)?;
            for (i, e) in pos.iter().enumerate() {
                self.list_elem(e, base + i as u8)?;
            }
            self.emit_abc(Op::NewList, list, base, pos.len() as u8);
        }
        let inline = match op {
            InfixOp::Op(b) if !triangle => match b {
                BinOp::Add => Some((Op::Add, Some(0i64), None)),
                BinOp::Mul => Some((Op::Mul, Some(1), None)),
                BinOp::Sub => Some((Op::Sub, Some(0), None)),
                BinOp::Concat => Some((Op::Concat, None, Some(""))),
                BinOp::Min => Some((Op::Min, None, None)),
                BinOp::Max => Some((Op::Max, None, None)),
                BinOp::BitAnd => Some((Op::BitAnd, Some(-1), None)),
                BinOp::BitOr => Some((Op::BitOr, Some(0), None)),
                BinOp::Gcd => Some((Op::Gcd, Some(0), None)),
                BinOp::Lcm => Some((Op::Lcm, Some(1), None)),
                _ => None,
            },
            _ => None,
        };
        if let Some((code, int_id, str_id)) = inline {
            let it = self.alloc(span)?;
            self.emit_abc(Op::Iter, it, list, 0);
            self.emit_abc(Op::Next, d, it, 0);
            let empty = self.jump(Op::JmpEmpty, d);
            let x = self.alloc(span)?;
            let top = self.pc();
            self.emit_abc(Op::Next, x, it, 0);
            let done = self.jump(Op::JmpEmpty, x);
            self.emit_abc(code, d, d, x);
            self.jump_back(Op::Jmp, 0, top)?;
            self.patch_here(empty)?;
            match (int_id, str_id) {
                (Some(i), _) => self.load_int(d, i, span)?,
                (_, Some(s)) => self.load_str(d, s, span)?,
                _ => {
                    // [min]/[max] of nothing: +Inf / -Inf.
                    let v = if matches!(code, Op::Min) {
                        f64::INFINITY
                    } else {
                        f64::NEG_INFINITY
                    };
                    self.load_num(d, v, span)?;
                }
            }
            self.patch_here(done)?;
            return Ok(d);
        }
        let chaining = matches!(
            op,
            InfixOp::Op(
                BinOp::NumEq
                    | BinOp::NumNe
                    | BinOp::Lt
                    | BinOp::Le
                    | BinOp::Gt
                    | BinOp::Ge
                    | BinOp::StrEq
                    | BinOp::StrNe
                    | BinOp::StrLt
                    | BinOp::StrLe
                    | BinOp::StrGt
                    | BinOp::StrGe
                    | BinOp::Eqv
                    | BinOp::Identical
                    | BinOp::Before
                    | BinOp::After
            )
        );
        let helper = if triangle {
            "&__reduce-triangle"
        } else if chaining {
            "&__reduce-chain"
        } else {
            "&__reduce"
        };
        let base = self.alloc_n(3, span)?;
        self.load_global(base, helper, span)?;
        self.op_callable(op, base + 1, span)?;
        self.emit_abc(Op::Move, base + 2, list, 0);
        self.emit_abc(Op::Call, base, 2, 0);
        self.emit_abc(Op::Move, d, base, 0);
        Ok(d)
    }

    // ---- subscripts --------------------------------------------------------------------

    /// The index expression of a subscript, evaluating a WhateverCode index
    /// (`*-1`) against the target's element count.
    fn index_key(&mut self, ix: &Index, target: Reg, span: Span) -> CResult<Reg> {
        let Some(i) = &ix.index else {
            return Err(CompileError::at(span, "zen slice"));
        };
        if let ExprKind::WhateverCode { arity: 1, body } = &i.kind {
            let n = self.alloc(span)?;
            self.emit_abc(Op::Move, n, target, 0);
            self.method_simple(n, "elems", span)?;
            self.push_scope();
            self.declare("*0", Loc::Reg(n));
            let r = self.expr_tmp(body);
            self.pop_scope();
            return r;
        }
        self.expr_tmp(i)
    }

    fn index(&mut self, ix: &Index, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        let mark = self.mark();
        let t = self.expr_tmp(&ix.target)?;
        if ix.index.is_none() {
            // Zen slice: the container itself.
            self.emit_abc(Op::Decont, d, t, 0);
            self.release(mark);
            return Ok(d);
        }
        let k = self.index_key(ix, t, span)?;
        // Adverbs: :exists / :delete.
        for a in &ix.adverbs {
            if let Arg::Named { name, value, .. } = a {
                let truthy = !matches!(&value.kind, ExprKind::Ident(n) if &**n == "False");
                let m = match (&**name, ix.assoc) {
                    ("exists", true) => "EXISTS-KEY",
                    ("exists", false) => "EXISTS-POS",
                    ("delete", true) => "DELETE-KEY",
                    ("delete", false) => "DELETE-POS",
                    ("k" | "v" | "kv" | "p", _) => {
                        return Err(CompileError::at(
                            span,
                            "subscript adverbs :k :v :kv :p are not supported yet",
                        ))
                    }
                    _ => return Err(CompileError::at(span, "unknown subscript adverb")),
                };
                let base = self.alloc_n(2, span)?;
                self.emit_abc(Op::Move, base, t, 0);
                self.emit_abc(Op::Move, base + 1, k, 0);
                self.emit_ext(op::abc(Op::CallMethod, base, 1, 0), m, span)?;
                if !truthy {
                    self.emit_abc(Op::Not, base, base, 0);
                }
                self.emit_abc(Op::Move, d, base, 0);
                self.release(mark);
                return Ok(d);
            }
        }
        self.emit_abc(if ix.assoc { Op::Key } else { Op::Index }, d, t, k);
        self.release(mark);
        Ok(d)
    }

    // ---- assignment ------------------------------------------------------------------------

    fn assign(
        &mut self,
        target: &Expr,
        value: &Expr,
        op: Option<&InfixOp>,
        list: bool,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        if let ExprKind::VarDecl(d) = &target.kind {
            // `my $x = ...` parsed as an assignment to a declaration.
            let mut d2 = (**d).clone();
            d2.init = Some(VarInit::Assign(alloc::boxed::Box::new(value.clone())));
            return self.var_decl(&d2, dest, span);
        }
        if let ExprKind::List(items) = &target.kind {
            return self.list_assign(items, value, dest, span);
        }
        let d = self.target(dest, span)?;
        let lv = self.lvalue(target)?;
        match op {
            None => {
                let v = self.alloc(span)?;
                if let LValue::Attr(_, name) = &lv {
                    if name.starts_with(['@', '%']) {
                        // `@!items = ...`: list assignment into the
                        // attribute's Array or Hash, like a variable's.
                        self.list_elem(value, v)?;
                        let c = self.alloc(span)?;
                        self.lv_load(&lv, c, span)?;
                        self.emit_abc(Op::Store, c, v, 0);
                        self.emit_abc(Op::Move, d, c, 0);
                        return Ok(d);
                    }
                }
                if lv.is_container() || list {
                    if let LValue::Var(loc, sigil) = &lv {
                        if *sigil == '@' || *sigil == '%' {
                            // In-place list assignment into the container.
                            self.list_elem(value, v)?;
                            let c = self.load_loc(*loc, None, span)?;
                            self.emit_abc(Op::Store, c, v, 0);
                            self.emit_abc(Op::Move, d, c, 0);
                            return Ok(d);
                        }
                    }
                }
                if let ExprKind::Var(var) = &target.kind {
                    let n = crate::scan::lex_name(var);
                    if let Some(code) = self
                        .declared_type(&n)
                        .and_then(|t| bytecode::op::native::from_name(&t))
                    {
                        self.check_native_literal(code, value, &n, span)?;
                    }
                }
                self.expr_to(value, v)?;
                self.check_store(target, &lv, v, span)?;
                if lv.itemizes() {
                    // Itemize; Nil resets the container to its default.
                    self.emit_abc(Op::ItemAssign, v, v, 0);
                }
                self.lv_store(&lv, v, span)?;
                self.emit_abc(Op::Move, d, v, 0);
            }
            Some(o) => {
                let cur = self.alloc(span)?;
                self.lv_load(&lv, cur, span)?;
                let short = match o {
                    InfixOp::Op(BinOp::Dor) => Some(Op::JmpDef),
                    InfixOp::Op(BinOp::Or | BinOp::LooseOr) => Some(Op::JmpTrue),
                    InfixOp::Op(BinOp::And | BinOp::LooseAnd) => Some(Op::JmpFalse),
                    _ => None,
                };
                if let Some(j) = short {
                    let skip = self.jump(j, cur);
                    let v = self.alloc(span)?;
                    self.expr_to(value, v)?;
                    self.check_store(target, &lv, v, span)?;
                    self.lv_store(&lv, v, span)?;
                    self.emit_abc(Op::Move, cur, v, 0);
                    self.patch_here(skip)?;
                    self.emit_abc(Op::Move, d, cur, 0);
                    return Ok(d);
                }
                // `$x op= v` is `$x = $x op v`.
                let l = Expr {
                    kind: ExprKind::Var(VarName {
                        sigil: Sigil::Scalar,
                        twigil: Twigil::None,
                        name: "__cur".into(),
                        span,
                    }),
                    span,
                };
                let nv = self.alloc(span)?;
                self.push_scope();
                self.declare("$__cur", Loc::Reg(cur));
                let r = self.infix(o, &l, value, Some(nv), span);
                self.pop_scope();
                r?;
                if lv.is_container() {
                    if let LValue::Var(loc, _) = &lv {
                        let c = self.load_loc(*loc, None, span)?;
                        self.emit_abc(Op::Store, c, nv, 0);
                        self.emit_abc(Op::Move, d, c, 0);
                        return Ok(d);
                    }
                }
                // `$i += 1`: Int-literal arithmetic keeps a typed
                // numeric variable's type (or throws on overflow).
                let int_step = matches!(value.kind, ExprKind::Int(_))
                    && matches!(o, InfixOp::Op(BinOp::Add | BinOp::Sub | BinOp::Mul));
                self.check_store_of(target, &lv, nv, int_step, span)?;
                self.lv_store(&lv, nv, span)?;
                self.emit_abc(Op::Move, d, nv, 0);
            }
        }
        Ok(d)
    }

    /// Emits `TYPEASSIGN v, type` (the value in `v` assigned to variable
    /// `name` of declared type `ty`).
    pub(crate) fn emit_type_assign(
        &mut self,
        v: Reg,
        ty: &str,
        name: &str,
        span: Span,
    ) -> CResult<()> {
        if let Some(code) = crate::native::native_code(ty, span)? {
            return self.emit_ncoerce(v, code, name, span);
        }
        let mark = self.mark();
        let t = self.alloc(span)?;
        self.type_name(ty, Some(t), span)?;
        self.emit_abc(Op::TypeAssign, v, t, 0);
        let k = self.kstr(name, span)?;
        self.emit(op::ext(k, 0));
        self.release(mark);
        Ok(())
    }

    /// `($a, $b) = ...`
    fn list_assign(
        &mut self,
        targets: &[Expr],
        value: &Expr,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        let v = self.alloc(span)?;
        self.list_elem(value, v)?;
        let tmp = self.alloc(span)?;
        self.emit_abc(Op::NewArray, tmp, 0, 0);
        self.emit_abc(Op::Store, tmp, v, 0);
        for (i, t) in targets.iter().enumerate() {
            let lv = self.lvalue(t)?;
            let x = self.alloc(span)?;
            let k = self.alloc(span)?;
            self.load_int(k, i as i64, span)?;
            if let LValue::Var(loc, '@' | '%') = &lv {
                // A container target takes the rest.
                let rest = self.alloc_n(3, span)?;
                self.emit_abc(Op::Move, rest, tmp, 0);
                self.emit_abc(Op::Move, rest + 1, k, 0);
                self.emit_ext(op::abc(Op::CallMethod, rest, 1, 0), "__rest-from", span)?;
                let c = self.load_loc(*loc, None, span)?;
                self.emit_abc(Op::Store, c, rest, 0);
                break;
            }
            self.emit_abc(Op::Index, x, tmp, k);
            self.check_store(t, &lv, x, span)?;
            self.lv_store(&lv, x, span)?;
        }
        self.emit_abc(Op::Move, d, tmp, 0);
        Ok(d)
    }

    fn bind(&mut self, target: &Expr, value: &Expr, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        if let ExprKind::VarDecl(d) = &target.kind {
            let mut d2 = (**d).clone();
            d2.init = Some(VarInit::Bind(alloc::boxed::Box::new(value.clone())));
            return self.var_decl(&d2, dest, span);
        }
        let d = self.target(dest, span)?;
        let lv = self.lvalue(target)?;
        self.expr_to(value, d)?;
        self.lv_store(&lv, d, span)?;
        Ok(d)
    }

    // ---- lvalues ------------------------------------------------------------------------------

    /// Resolves an assignable expression.
    pub(crate) fn lvalue(&mut self, e: &Expr) -> CResult<LValue> {
        let span = e.span;
        match &e.kind {
            ExprKind::Var(v) => match v.twigil {
                Twigil::Attr => {
                    let s = self.self_reg(span)?;
                    if let Some(m) = self.mmio_attr(v) {
                        return Ok(LValue::Mmio(s, alloc::boxed::Box::new(m)));
                    }
                    let mut name = String::new();
                    name.push(sigil_char(v.sigil));
                    name.push_str(&v.name);
                    Ok(LValue::Attr(s, name))
                }
                Twigil::Public => Err(CompileError::at(
                    span,
                    "Cannot assign to $.attr (use $!attr inside the class)",
                )),
                _ => {
                    let name = lex_name(v);
                    if self.is_readonly(&name) {
                        // Rakudo: a run-time error when the assignment runs.
                        let mut m = String::from("Cannot assign to a readonly variable (");
                        m.push_str(&name);
                        m.push_str(") or a value");
                        let t = self.alloc(span)?;
                        self.load_str(t, &m, span)?;
                        self.emit_abc(Op::Throw, t, 0, 0);
                    }
                    match self.resolve(&name) {
                        Some(loc) => Ok(LValue::Var(loc, sigil_char(v.sigil))),
                        None => Err(self.undeclared(&name, span)),
                    }
                }
            },
            ExprKind::Ident(n) => match self.resolve(n) {
                Some(loc) => Ok(LValue::Var(loc, '\\')),
                None => Err(self.undeclared(n, span)),
            },
            ExprKind::Index(ix) => {
                if ix.index.is_none() {
                    return Err(CompileError::at(span, "Cannot assign to a zen slice"));
                }
                let c = self.container(&ix.target, ix.assoc)?;
                let k = self.index_key(ix, c, span)?;
                Ok(if ix.assoc {
                    LValue::Key(c, k)
                } else {
                    LValue::Elem(c, k)
                })
            }
            ExprKind::Contextualize { expr, .. } => self.lvalue(expr),
            ExprKind::MethodCall(m) if m.args.is_empty() && m.invocant.is_some() => {
                if let MethodName::Named(n) = &m.name {
                    let inv_e = m.invocant.as_ref().expect("invocant");
                    if m.kind == CallKind::Plain && !m.hyper {
                        if let Some((class, reg)) = self.mmio_static(inv_e, n) {
                            if !reg.rw {
                                let mut msg = String::from("Cannot modify ");
                                msg.push_str(&class.display(&reg));
                                msg.push_str(": the register is not declared 'is rw'");
                                return Err(CompileError::at(span, msg));
                            }
                            let inv = self.expr_tmp(inv_e)?;
                            return Ok(LValue::Mmio(inv, alloc::boxed::Box::new((class, reg))));
                        }
                    }
                    let inv = self.expr_tmp(inv_e)?;
                    let mut setter = String::from(&**n);
                    setter.push('=');
                    return Ok(LValue::Setter(inv, setter));
                }
                Err(CompileError::at(span, "Cannot modify an immutable value"))
            }
            _ => Err(CompileError::at(span, "Cannot modify an immutable value")),
        }
    }

    /// The container of an element assignment, vivifying nested levels
    /// (`%h<a><b> = 1`).
    fn container(&mut self, e: &Expr, assoc_child: bool) -> CResult<Reg> {
        if let ExprKind::Index(ix) = &e.kind {
            if ix.index.is_some() {
                let c = self.container(&ix.target, ix.assoc)?;
                let k = self.index_key(ix, c, e.span)?;
                let d = self.alloc(e.span)?;
                let mut flags = 0;
                if ix.assoc {
                    flags |= VIV_ASSOC;
                }
                if assoc_child {
                    flags |= VIV_HASH;
                }
                self.emit_abc(Op::Viv, d, c, k);
                self.emit(flags as u32);
                return Ok(d);
            }
        }
        self.expr_tmp(e)
    }

    /// The element `ix` names, replaced by a new Array (or Hash) when
    /// undefined.
    pub(crate) fn viv_elem(&mut self, ix: &Index, hash: bool, span: Span) -> CResult<Reg> {
        let c = self.container(&ix.target, ix.assoc)?;
        let k = self.index_key(ix, c, span)?;
        let d = self.alloc(span)?;
        let mut flags = 0;
        if ix.assoc {
            flags |= VIV_ASSOC;
        }
        if hash {
            flags |= VIV_HASH;
        }
        self.emit_abc(Op::Viv, d, c, k);
        self.emit(flags as u32);
        Ok(d)
    }

    pub(crate) fn lv_load(&mut self, lv: &LValue, dest: Reg, span: Span) -> CResult<()> {
        match lv {
            LValue::Var(loc, _) => {
                self.load_loc(*loc, Some(dest), span)?;
            }
            LValue::Elem(c, k) => {
                self.emit_abc(Op::Index, dest, *c, *k);
            }
            LValue::Key(c, k) => {
                self.emit_abc(Op::Key, dest, *c, *k);
            }
            LValue::Attr(s, name) => {
                let w = op::abc(Op::GetAttr, dest, *s, 0);
                let n = name.clone();
                self.emit_ext(w, &n, span)?;
            }
            LValue::Setter(inv, setter) => {
                let getter = String::from(&setter[..setter.len() - 1]);
                self.emit_abc(Op::Move, dest, *inv, 0);
                self.method_simple(dest, &getter, span)?;
            }
            LValue::Mmio(inv, m) => {
                let (class, reg) = &**m;
                self.emit_mmio_read(dest, *inv, class, reg, span)?;
            }
        }
        Ok(())
    }

    pub(crate) fn lv_store(&mut self, lv: &LValue, src: Reg, span: Span) -> CResult<()> {
        match lv {
            LValue::Var(loc, _) => self.store_loc(*loc, src, span),
            LValue::Elem(c, k) => {
                self.emit_abc(Op::SetIndex, *c, *k, src);
                Ok(())
            }
            LValue::Key(c, k) => {
                self.emit_abc(Op::SetKey, *c, *k, src);
                Ok(())
            }
            LValue::Attr(s, name) => {
                let w = op::abc(Op::SetAttr, *s, src, 0);
                let n = name.clone();
                self.emit_ext(w, &n, span)?;
                Ok(())
            }
            LValue::Setter(inv, setter) => {
                let base = self.alloc_n(2, span)?;
                self.emit_abc(Op::Move, base, *inv, 0);
                self.emit_abc(Op::Move, base + 1, src, 0);
                let s = setter.clone();
                self.emit_ext(op::abc(Op::CallMethod, base, 1, 0), &s, span)?;
                // The assignment's value is what the setter stored (a
                // native attribute's setter wraps). `src` is a temporary.
                self.emit_abc(Op::Move, src, base, 0);
                Ok(())
            }
            LValue::Mmio(inv, m) => {
                // `src` is always a temporary here: it becomes the value
                // written (the assignment's value; no read-back).
                let (class, reg) = &**m;
                self.emit_mmio_write(*inv, src, class, reg, span)
            }
        }
    }

    /// Emits a zero-argument method call on the value in `r` (result in
    /// `r`).
    pub(crate) fn method_simple(&mut self, r: Reg, name: &str, span: Span) -> CResult<()> {
        self.emit_ext(op::abc(Op::CallMethod, r, 0, 0), name, span)?;
        Ok(())
    }
}

/// An assignable place.
pub(crate) enum LValue {
    /// A variable (location, sigil).
    Var(Loc, char),
    /// `container[index]` (a slice when the index is a list or range at
    /// run time: SETINDEX dispatches)
    Elem(Reg, Reg),
    /// `container{key}`
    Key(Reg, Reg),
    /// An attribute of `self` (`$!x`).
    Attr(Reg, String),
    /// `$obj.name = v` through a `name=` setter method.
    Setter(Reg, String),
    /// A register of an MMIO class known at compile time (`$!x` in its
    /// methods, `SIO.x`, `self.x`): the invocant and the register.
    Mmio(
        Reg,
        alloc::boxed::Box<(crate::mmio::MmioClass, crate::mmio::MmioReg)>,
    ),
}

impl LValue {
    fn is_container(&self) -> bool {
        matches!(self, LValue::Var(_, '@' | '%'))
    }

    fn itemizes(&self) -> bool {
        matches!(self, LValue::Var(_, '$'))
    }
}

pub(crate) fn sigil_char(s: Sigil) -> char {
    match s {
        Sigil::Scalar => '$',
        Sigil::Array => '@',
        Sigil::Hash => '%',
        Sigil::Code => '&',
        Sigil::None => '\\',
    }
}

/// True for expressions whose evaluation cannot clobber registers other
/// than its own result (literals and plain variables).
fn is_simple(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Int(_)
            | ExprKind::Num(_)
            | ExprKind::Dec(_)
            | ExprKind::Str(_)
            | ExprKind::Var(_)
    )
}

/// A literal Int that fits a signed 8-bit immediate.
fn small_imm(e: &Expr) -> Option<i32> {
    match &e.kind {
        ExprKind::Int(l) => l.to_u64().filter(|&v| v <= 127).map(|v| v as i32),
        ExprKind::Prefix {
            op: PrefixOp::Neg,
            expr,
        } => match &expr.kind {
            ExprKind::Int(l) => l.to_u64().filter(|&v| v <= 128).map(|v| -(v as i32)),
            _ => None,
        },
        _ => None,
    }
}

impl Compiler<'_> {
    /// `x + 1`, `x - 1`, `x == 0`, `0 < x`, ...: the immediate forms.
    fn binop_imm(
        &mut self,
        b: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Option<Reg>> {
        use BinOp::*;
        let (x, c, op) = match (b, small_imm(lhs), small_imm(rhs)) {
            (Add, _, Some(c)) => (lhs, c, Op::AddI),
            (Add, Some(c), None) => (rhs, c, Op::AddI),
            (Sub, _, Some(c)) if c > -128 => (lhs, -c, Op::AddI),
            (NumEq, _, Some(c)) => (lhs, c, Op::NumEqI),
            (NumEq, Some(c), None) => (rhs, c, Op::NumEqI),
            (NumNe, _, Some(c)) => (lhs, c, Op::NumNeI),
            (NumNe, Some(c), None) => (rhs, c, Op::NumNeI),
            (Lt, _, Some(c)) => (lhs, c, Op::NumLtI),
            (Lt, Some(c), None) => (rhs, c, Op::NumGtI),
            (Le, _, Some(c)) => (lhs, c, Op::NumLeI),
            (Le, Some(c), None) => (rhs, c, Op::NumGeI),
            (Gt, _, Some(c)) => (lhs, c, Op::NumGtI),
            (Gt, Some(c), None) => (rhs, c, Op::NumLtI),
            (Ge, _, Some(c)) => (lhs, c, Op::NumGeI),
            (Ge, Some(c), None) => (rhs, c, Op::NumLeI),
            _ => return Ok(None),
        };
        let mark = self.mark();
        let v = self.expr(x, None)?;
        self.release(mark);
        let d = match dest {
            Some(d) => d,
            // Reuse the operand's temporary (not a variable's register).
            None if v as u16 >= mark => {
                self.f().free = v as u16 + 1;
                v
            }
            None => self.alloc(span)?,
        };
        self.emit(op::abc(op, d, v, c as i8 as u8));
        Ok(Some(d))
    }
}

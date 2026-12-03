//! Calls: named subs, calls of expressions, method calls, arguments.

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::op::{self, Op};
use parser::ast::*;

use crate::func::{Compiler, FuncKind, Loc, Reg};
use crate::{CResult, CompileError};

fn is_slip(e: &Expr) -> bool {
    matches!(
        &e.kind,
        ExprKind::Prefix {
            op: PrefixOp::Slip,
            ..
        }
    )
}

/// Positional and named arguments, with whether a slip forces the
/// flattening call form.
struct ArgList<'a> {
    pos: Vec<&'a Expr>,
    named: Vec<(&'a str, &'a Expr)>,
    flat: bool,
}

fn split_args(args: &[Arg]) -> ArgList<'_> {
    let mut a = ArgList {
        pos: Vec::new(),
        named: Vec::new(),
        flat: false,
    };
    for arg in args {
        match arg {
            Arg::Pos(e) => {
                if is_slip(e) {
                    a.flat = true;
                }
                a.pos.push(e);
            }
            Arg::Named { name, value, .. } => a.named.push((name, value)),
        }
    }
    if a.pos.len() > 120 || a.named.len() > 60 {
        a.flat = true;
    }
    a
}

impl Compiler<'_> {
    /// Calls the sub `name` with already-parsed expressions as positional
    /// arguments (operators implemented as functions).
    pub(crate) fn call_with_regs(
        &mut self,
        name: &str,
        args: &[&Expr],
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let mut amp = String::from("&");
        amp.push_str(name);
        let Some(loc) = self.resolve(&amp) else {
            let mut m = String::from("Undeclared routine:\n    ");
            m.push_str(name);
            return Err(self.not_found(m, span));
        };
        let d0 = dest;
        let base = self.alloc_n(1 + args.len(), span)?;
        self.load_loc(loc, Some(base), span)?;
        for (i, e) in args.iter().enumerate() {
            self.expr_to(e, base + 1 + i as u8)?;
        }
        self.at(span);
        self.emit_abc(Op::Call, base, args.len() as u8, 0);
        let d = self.place(d0, base);
        Ok(d)
    }

    /// `name(args)` / `name args`.
    pub(crate) fn call_named(
        &mut self,
        name: &str,
        args: &[Arg],
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        // Compiler-handled forms.
        match name {
            "die" if args.len() == 1 => {
                if let Arg::Pos(e) = &args[0] {
                    let d = self.target(dest, span)?;
                    self.expr_to(e, d)?;
                    self.at(span);
                    self.emit_abc(Op::Throw, d, 0, 0);
                    return Ok(d);
                }
            }
            "fail" => {
                let d = self.target(dest, span)?;
                self.call_callee(CalleeSrc::Global("&__fail"), args, Some(d), &[], span)?;
                if self.fr().kind == FuncKind::Main {
                    // Outside a routine the Failure is thrown at once (also
                    // inside `try`, which then catches it).
                    self.emit_abc(Op::Sink, d, 0, 0);
                }
                self.emit_abc(Op::Ret, d, 0, 0);
                return Ok(d);
            }
            "defined" if args.len() == 1 => {
                if let Arg::Pos(e) = &args[0] {
                    let d = self.target(dest, span)?;
                    let v = self.expr_tmp(e)?;
                    self.emit_abc(Op::Defined, d, v, 0);
                    return Ok(d);
                }
            }
            "item" if args.len() == 1 => {
                if let Arg::Pos(e) = &args[0] {
                    let d = self.target(dest, span)?;
                    self.expr_to(e, d)?;
                    self.emit_abc(Op::Item, d, d, 0);
                    return Ok(d);
                }
            }
            "require" => {
                return Err(CompileError::at(
                    span,
                    "require is not supported: MicroRaku links modules when the program is compiled; use `use` or `need` (PROFILE.md: Later)",
                ))
            }
            "EVAL" => {
                return Err(CompileError::at(
                    span,
                    "EVAL is not supported yet (PROFILE.md: Later)",

                ))
            }
            _ => {}
        }
        let mut amp = String::from("&");
        amp.push_str(name);
        if let Some(loc) = self.resolve(&amp) {
            // `is rw` parameters of a sub declared in this unit get the
            // variable's container (see `call_callee`).
            let rw = self.rw_subs.get(&amp).cloned().unwrap_or_default();
            return self.call_callee(CalleeSrc::Loc(loc), args, dest, &rw, span);
        }
        if self.invisible.is_some() {
            return Err(self.not_found(String::new(), span));
        }
        // A zero-argument call may be a term (constant, sigilless var).
        if args.is_empty() {
            if let Some(loc) = self.resolve(name) {
                return self.load_loc(loc, dest, span);
            }
        }
        // `Int($x)`: coercion through a type name.
        if name.starts_with(|c: char| c.is_ascii_uppercase())
            && args.len() == 1
            && self.import(name).is_some()
        {
            if let Arg::Pos(e) = &args[0] {
                let d = self.target(dest, span)?;
                self.expr_to(e, d)?;
                self.method_simple(d, name, span)?;
                return Ok(d);
            }
        }
        let mut m = String::from("Undeclared routine:\n    ");
        m.push_str(name);
        m.push_str(" used at line ");
        bytecode::verify::push_u32(&mut m, span.line);
        Err(self.not_found(m, span))
    }

    /// `$f(args)`, `{...}()`.
    pub(crate) fn call_expr(
        &mut self,
        callee: &Expr,
        args: &[Arg],
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        self.call_callee(CalleeSrc::Expr(callee), args, dest, &[], span)
    }

    /// Calls `callee`. `rw` lists the positions of `is rw` parameters (for
    /// a sub known at compile time): a `$` variable passed there is sent in
    /// a fresh Scalar box, and its value is copied back after the call
    /// (copy-in/copy-out, equivalent to passing the container).
    fn call_callee(
        &mut self,
        callee: CalleeSrc<'_>,
        args: &[Arg],
        dest: Option<Reg>,
        rw: &[usize],
        span: Span,
    ) -> CResult<Reg> {
        let d0 = dest;
        let a = split_args(args);
        if a.flat {
            let base = self.alloc_n(3, span)?;
            self.load_callee(&callee, base, span)?;
            self.flat_args(&a, None, base + 1, span)?;
            self.at(span);
            self.emit_abc(Op::CallFlat, base, base + 1, 0);
            let d = self.place(d0, base);
            return Ok(d);
        }
        let n = 1 + a.pos.len() + 2 * a.named.len();
        let base = self.alloc_n(n, span)?;
        self.load_callee(&callee, base, span)?;
        self.fill_args(&a, base + 1, span)?;
        let mut write_back = Vec::new();
        for &i in rw {
            if let Some(e) = a.pos.get(i) {
                if let ExprKind::Var(v) = &e.kind {
                    if v.sigil == Sigil::Scalar && matches!(v.twigil, Twigil::None | Twigil::Attr) {
                        let r = base + 1 + i as u8;
                        self.emit_abc(Op::NewBox, r, r, 0);
                        write_back.push((r, *e));
                    }
                }
            }
        }
        self.at(span);
        self.emit_abc(Op::Call, base, a.pos.len() as u8, a.named.len() as u8);
        for (r, e) in write_back {
            let lv = self.lvalue(e)?;
            let t = self.alloc(span)?;
            self.emit_abc(Op::GetBox, t, r, 0);
            // Coerced by the caller's variable (a native wraps, as Rakudo
            // does by the container: `sub f($a is rw) { $a = 300 }` on an
            // int8 leaves 44).
            self.check_store(e, &lv, t, span)?;
            self.emit_abc(Op::ItemAssign, t, t, 0);
            self.lv_store(&lv, t, span)?;
        }
        let d = self.place(d0, base);
        Ok(d)
    }

    fn load_callee(&mut self, c: &CalleeSrc<'_>, dest: Reg, span: Span) -> CResult<()> {
        match c {
            CalleeSrc::Loc(l) => {
                self.load_loc(*l, Some(dest), span)?;
            }
            CalleeSrc::Global(name) => self.load_global(dest, name, span)?,
            CalleeSrc::Expr(e) => self.expr_to(e, dest)?,
        }
        Ok(())
    }

    fn fill_args(&mut self, a: &ArgList<'_>, first: Reg, span: Span) -> CResult<()> {
        for (i, e) in a.pos.iter().enumerate() {
            self.expr_to(e, first + i as u8)?;
        }
        let nb = first + a.pos.len() as u8;
        for (j, (name, v)) in a.named.iter().enumerate() {
            self.load_str(nb + 2 * j as u8, name, span)?;
            self.expr_to(v, nb + 2 * j as u8 + 1)?;
        }
        Ok(())
    }

    /// Builds the positional list (into `at`) and the named hash (into
    /// `at + 1`) of a flattening call. `inv` is prepended to the list.
    fn flat_args(&mut self, a: &ArgList<'_>, inv: Option<Reg>, at: Reg, span: Span) -> CResult<()> {
        let mark = self.mark();
        let extra = inv.is_some() as usize;
        let base = self.alloc_n(a.pos.len() + extra, span)?;
        if let Some(i) = inv {
            self.emit_abc(Op::Move, base, i, 0);
        }
        // Slipped hashes become named arguments.
        let mut hash_slips = Vec::new();
        let mut n = extra;
        for e in a.pos.iter() {
            if let ExprKind::Prefix {
                op: PrefixOp::Slip,
                expr,
            } = &e.kind
            {
                if let ExprKind::Var(v) = &expr.kind {
                    if v.sigil == Sigil::Hash {
                        hash_slips.push(&**expr);
                        continue;
                    }
                }
            }
            self.expr_to(e, base + n as u8)?;
            n += 1;
        }
        self.emit_abc(Op::NewList, at, base, n as u8);
        if a.named.is_empty() && hash_slips.is_empty() {
            self.emit_abc(Op::LoadEmpty, at + 1, 0, 0);
        } else {
            let nb = self.alloc_n(a.named.len() + hash_slips.len(), span)?;
            for (j, (name, v)) in a.named.iter().enumerate() {
                let k = self.alloc(span)?;
                let x = self.alloc(span)?;
                self.load_str(k, name, span)?;
                self.expr_to(v, x)?;
                self.emit_abc(Op::NewPair, nb + j as u8, k, x);
            }
            for (j, h) in hash_slips.iter().enumerate() {
                self.expr_to(h, nb + (a.named.len() + j) as u8)?;
            }
            self.emit_abc(
                Op::NewHash,
                at + 1,
                nb,
                (a.named.len() + hash_slips.len()) as u8,
            );
        }
        self.release(mark);
        Ok(())
    }

    /// A method call expression.
    pub(crate) fn method_call(
        &mut self,
        m: &MethodCall,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        if m.hyper {
            return self.hyper_method(m, dest, span);
        }
        let d0 = dest;
        let a = split_args(&m.args);
        // `.&f(args)` / `.$f(args)`: call the code with the invocant first.
        if let MethodName::Code(code) = &m.name {
            let n = 2 + a.pos.len() + 2 * a.named.len();
            let base = self.alloc_n(n, span)?;
            self.expr_to(code, base)?;
            self.invocant(m, base + 1, span)?;
            let shifted = ArgList {
                pos: a.pos.clone(),
                named: a.named.clone(),
                flat: false,
            };
            self.fill_args(&shifted, base + 2, span)?;
            self.emit_abc(Op::Call, base, 1 + a.pos.len() as u8, a.named.len() as u8);
            let d = self.place(d0, base);
            return self.finish_mutate(m, d, span);
        }
        if let MethodName::Indirect(name_expr) = &m.name {
            // `."$name"(args)` through the runtime helper.
            let n = 3 + a.pos.len() + 2 * a.named.len();
            let base = self.alloc_n(n, span)?;
            self.load_global(base, "&__call-method", span)?;
            self.invocant(m, base + 1, span)?;
            self.expr_to(name_expr, base + 2)?;
            let fa = ArgList {
                pos: a.pos.clone(),
                named: a.named.clone(),
                flat: false,
            };
            self.fill_args(&fa, base + 3, span)?;
            self.emit_abc(Op::Call, base, 2 + a.pos.len() as u8, a.named.len() as u8);
            let d = self.place(d0, base);
            return self.finish_mutate(m, d, span);
        }
        let MethodName::Named(n) = &m.name else {
            return Err(CompileError::at(span, "bad method name"));
        };
        let name = match m.kind {
            CallKind::Plain => String::from(&**n),
            CallKind::Meta => {
                let mut s = String::from("^");
                s.push_str(n);
                s
            }
            CallKind::Private => {
                let mut s = String::from("!");
                s.push_str(n);
                s
            }
            CallKind::Maybe => {
                return self.maybe_method(m, n, dest, span);
            }
            CallKind::All | CallKind::Any => {
                return Err(CompileError::at(
                    span,
                    ".+ and .* method calls are not supported yet",
                ))
            }
        };
        if a.flat {
            let base = self.alloc_n(3, span)?;
            self.invocant(m, base, span)?;
            self.flat_args(&a, Some(base), base + 1, span)?;
            self.at(span);
            self.emit_ext(op::abc(Op::CallMethodFlat, base, base + 1, 0), &name, span)?;
            let d = self.place(d0, base);
            return self.finish_mutate(m, d, span);
        }
        if m.kind == CallKind::Plain && m.args.is_empty() && !m.mutate {
            if let Some(inv) = &m.invocant {
                if let Some((class, reg)) = self.mmio_static(inv, &name) {
                    // A register read: one MMIOREAD, no method call.
                    let d = self.target(d0, span)?;
                    let mark = self.mark();
                    let r = self.expr(inv, None)?;
                    self.at(span);
                    self.emit_mmio_read(d, r, &class, &reg, span)?;
                    self.release(mark);
                    return Ok(d);
                }
            }
        }
        let n = 1 + a.pos.len() + 2 * a.named.len();
        let base = self.alloc_n(n, span)?;
        self.invocant(m, base, span)?;
        self.fill_args(&a, base + 1, span)?;
        self.at(span);
        let w = op::abc(Op::CallMethod, base, a.pos.len() as u8, a.named.len() as u8);
        self.emit_ext(w, &name, span)?;
        let d = self.place(d0, base);
        self.finish_mutate(m, d, span)
    }

    fn invocant(&mut self, m: &MethodCall, dest: Reg, span: Span) -> CResult<()> {
        // `%h<k>.push(1)`: an undefined element becomes an Array first.
        if let (
            Some(Expr {
                kind: ExprKind::Index(ix),
                ..
            }),
            MethodName::Named(n),
        ) = (&m.invocant, &m.name)
        {
            if ix.index.is_some() && matches!(&**n, "push" | "append" | "unshift" | "prepend") {
                let r = self.viv_elem(ix, false, span)?;
                self.emit_abc(Op::Move, dest, r, 0);
                return Ok(());
            }
        }
        match &m.invocant {
            Some(e) => self.expr_to(e, dest),
            None => {
                let t = self.topic_reg(span)?;
                if t != dest {
                    self.emit_abc(Op::Move, dest, t, 0);
                }
                Ok(())
            }
        }
    }

    /// `.=`: store the result back into the invocant.
    fn finish_mutate(&mut self, m: &MethodCall, d: Reg, span: Span) -> CResult<Reg> {
        if !m.mutate {
            return Ok(d);
        }
        let target = match &m.invocant {
            Some(e) => e.clone(),
            None => Expr {
                kind: ExprKind::Var(VarName {
                    sigil: Sigil::Scalar,
                    twigil: Twigil::None,
                    name: "_".into(),
                    span,
                }),
                span,
            },
        };
        let lv = self.lvalue(&target)?;
        if let crate::expr::LValue::Var(loc, '@' | '%') = &lv {
            let c = self.load_loc(*loc, None, span)?;
            self.emit_abc(Op::Store, c, d, 0);
            return Ok(d);
        }
        self.check_store(&target, &lv, d, span)?;
        self.lv_store(&lv, d, span)?;
        Ok(d)
    }

    /// `.?name`: Nil when the method does not exist.
    fn maybe_method(
        &mut self,
        m: &MethodCall,
        n: &str,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        let a = split_args(&m.args);
        let total = 3 + a.pos.len() + 2 * a.named.len();
        let base = self.alloc_n(total, span)?;
        self.load_global(base, "&__call-method-maybe", span)?;
        self.invocant(m, base + 1, span)?;
        self.load_str(base + 2, n, span)?;
        let fa = ArgList {
            pos: a.pos.clone(),
            named: a.named.clone(),
            flat: false,
        };
        self.fill_args(&fa, base + 3, span)?;
        self.emit_abc(Op::Call, base, 2 + a.pos.len() as u8, a.named.len() as u8);
        self.emit_abc(Op::Move, d, base, 0);
        Ok(d)
    }

    /// `@list».method(args)`: map the method over the elements.
    fn hyper_method(&mut self, m: &MethodCall, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let MethodName::Named(n) = &m.name else {
            return Err(CompileError::at(
                span,
                "hyper method calls need a method name",
            ));
        };
        let d = self.target(dest, span)?;
        let a = split_args(&m.args);
        let total = 3 + a.pos.len();
        let base = self.alloc_n(total, span)?;
        self.load_global(base, "&__hyper-method", span)?;
        self.invocant(m, base + 1, span)?;
        self.load_str(base + 2, n, span)?;
        for (i, e) in a.pos.iter().enumerate() {
            self.expr_to(e, base + 3 + i as u8)?;
        }
        self.emit_abc(Op::Call, base, 2 + a.pos.len() as u8, 0);
        self.emit_abc(Op::Move, d, base, 0);
        Ok(d)
    }
}

enum CalleeSrc<'a> {
    Loc(Loc),
    Global(&'a str),
    Expr(&'a Expr),
}

impl Compiler<'_> {
    /// The register holding a call's result: the call base itself, or
    /// `dest` (with a move) when the caller asked for one.
    pub(crate) fn place(&mut self, dest: Option<Reg>, base: Reg) -> Reg {
        match dest {
            Some(d) if d != base => {
                self.emit_abc(Op::Move, d, base, 0);
                d
            }
            _ => base,
        }
    }
}

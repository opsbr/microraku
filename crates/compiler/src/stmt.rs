//! Statements, blocks and control flow.

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::op::Op;
use bytecode::ExcEntry;
use parser::ast::*;

use crate::func::{Compiler, Loc, LoopCtx, Reg, TopicCtx};
use crate::scan;
use crate::{CResult, CompileError};

/// True if evaluating `e` may produce a value that must be sunk: a
/// Failure (thrown), a lazy Seq (iterated for its side effects) or a
/// `start` Promise (reported if broken); see `SINK`.
fn may_fail(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Call { .. }
        | ExprKind::CallExpr { .. }
        | ExprKind::MethodCall(_)
        | ExprKind::Infix { .. }
        | ExprKind::Prefix { .. }
        | ExprKind::StmtPrefix { .. } => true,
        // `(gather { ... });`
        ExprKind::List(items) => items.len() == 1 && may_fail(&items[0]),
        _ => false,
    }
}

fn is_catch(s: &Stmt) -> Option<&Block> {
    if let StmtKind::Expr(e) = &s.kind {
        if let ExprKind::Phaser {
            kind: PhaserKind::Catch,
            body,
        } = &e.kind
        {
            return Some(body);
        }
    }
    None
}

impl Compiler<'_> {
    /// Compiles statements in the current scope (declarations are made in
    /// it); the value of the last statement goes to `dest`. Handles a
    /// `CATCH` phaser among them.
    pub(crate) fn stmts_value(
        &mut self,
        stmts: &[Stmt],
        dest: Option<Reg>,
        _unit: bool,
    ) -> CResult<()> {
        self.declare_block_decls(stmts)?;
        let catch: Option<&Block> = stmts.iter().find_map(is_catch);
        let Some(catch) = catch else {
            return self.stmt_list(stmts, dest);
        };
        // Protected region with a handler that runs the CATCH block.
        let e = self.alloc(catch.span)?;
        let start = self.pc();
        let body: Vec<&Stmt> = stmts.iter().filter(|s| is_catch(s).is_none()).collect();
        self.stmt_refs(&body, dest)?;
        let to_end = self.jump(Op::Jmp, 0);
        let handler = self.pc();
        self.f().exc.push(ExcEntry {
            start: start as u16,
            end: handler as u16,
            handler: handler as u16,
            reg: e,
        });
        self.at(catch.span);
        self.push_scope();
        self.declare("$_", Loc::Reg(e));
        self.set_error_var(e, catch.span)?;
        self.f().topics.push(TopicCtx {
            exits: Vec::new(),
            dest: None,
        });
        let mark = self.mark();
        self.stmts_value(&catch.stmts, None, false)?;
        self.release(mark);
        // No `when`/`default` matched: rethrow.
        self.emit_abc(Op::Throw, e, 0, 0);
        let t = self.f().topics.pop().expect("topic");
        for j in t.exits {
            self.patch_here(j)?;
        }
        self.pop_scope();
        if let Some(d) = dest {
            self.load_nil(d);
        }
        self.patch_here(to_end)?;
        Ok(())
    }

    fn stmt_refs(&mut self, stmts: &[&Stmt], dest: Option<Reg>) -> CResult<()> {
        if stmts.is_empty() {
            if let Some(d) = dest {
                self.load_nil(d);
            }
            return Ok(());
        }
        let n = stmts.len();
        for (i, s) in stmts.iter().enumerate() {
            let mark = self.mark();
            self.stmt(s, if i + 1 == n { dest } else { None })?;
            self.release(mark);
        }
        Ok(())
    }

    fn stmt_list(&mut self, stmts: &[Stmt], dest: Option<Reg>) -> CResult<()> {
        let refs: Vec<&Stmt> = stmts.iter().collect();
        self.stmt_refs(&refs, dest)
    }

    /// Records `e` as the routine's `$!` (after a caught exception).
    pub(crate) fn set_error_var(&mut self, e: Reg, span: Span) -> CResult<()> {
        if let Some(loc) = self.resolve_error_var(span)? {
            self.store_loc(loc, e, span)?;
        }
        Ok(())
    }

    /// Location of `$!` for the current routine (created on first use).
    pub(crate) fn resolve_error_var(&mut self, _span: Span) -> CResult<Option<Loc>> {
        if let Some(l) = self.resolve("$!") {
            return Ok(Some(l));
        }
        Ok(None)
    }

    /// A block inlined into the current routine: its own scope (unless
    /// implicit), its declarations, a `CATCH` in it.
    pub(crate) fn block_inline(&mut self, b: &Block, dest: Option<Reg>) -> CResult<()> {
        if b.implicit {
            return self.stmts_value(&b.stmts, dest, false);
        }
        self.push_scope();
        let r = self.stmts_value(&b.stmts, dest, false);
        self.pop_scope();
        r
    }

    pub(crate) fn stmt(&mut self, s: &Stmt, dest: Option<Reg>) -> CResult<()> {
        self.at(s.span);
        self.check(s.span)?;

        if !s.labels.is_empty() {
            return self.labeled(s, dest);
        }
        self.stmt_kind(s, Vec::new(), dest)
    }

    fn labeled(&mut self, s: &Stmt, dest: Option<Reg>) -> CResult<()> {
        let labels: Vec<String> = s.labels.iter().map(|l| String::from(&*l.name)).collect();
        self.stmt_kind(s, labels, dest)
    }

    fn stmt_kind(&mut self, s: &Stmt, labels: Vec<String>, dest: Option<Reg>) -> CResult<()> {
        match &s.kind {
            StmtKind::Expr(e) => {
                if let ExprKind::Phaser { kind, body } = &e.kind {
                    return self.phaser(*kind, body, dest, e.span);
                }
                let r = self.expr(e, dest)?;
                if dest.is_none() && may_fail(e) {
                    self.emit_abc(Op::Sink, r, 0, 0);
                }
                Ok(())
            }
            StmtKind::Block(b) => self.block_inline(b, dest),
            StmtKind::If(i) => self.if_stmt(i, dest),
            StmtKind::While(w) => self.while_stmt(w, false, labels, dest),
            StmtKind::Repeat(w) => self.while_stmt(w, true, labels, dest),
            StmtKind::Loop(l) => self.loop_stmt(l, labels, dest),
            StmtKind::For(eb) => self.for_stmt(&eb.expr, &eb.body, labels, dest),
            StmtKind::Given(eb) => self.given(
                &eb.expr,
                Some(&eb.body),
                |c, d| c.block_inline(&eb.body, d),
                dest,
            ),
            StmtKind::When(eb) => self.when(Some(&eb.expr), &eb.body, dest),
            StmtKind::Default(b) => self.when(None, b, dest),
            StmtKind::Whenever(eb) => self.whenever(eb, s.span, dest),
            StmtKind::Use(u) => self.use_stmt(u, s.span, dest),
            StmtKind::Also(_) => Err(CompileError::at(s.span, "'also' is not supported yet")),
            StmtKind::Modified(m) => self.modified(m, labels, dest),
        }
    }

    /// `whenever SOURCE BLOCK` inside a `react` or `supply` block:
    /// `&__whenever(state, SOURCE, BLOCK, LAST, QUIT)` (prelude), which
    /// taps the source. `LAST { }` and `QUIT { }` phasers written in the
    /// block are taken out of it and passed as closures (Nil without).
    fn whenever(&mut self, eb: &ExprBlock, span: Span, dest: Option<Reg>) -> CResult<()> {
        let Some(state) = self.react_state() else {
            return Err(CompileError::at(
                span,
                "Cannot have a 'whenever' block outside the scope of a 'supply' or 'react' block",
            ));
        };
        let mut body = eb.body.clone();
        let mut last = None;
        let mut quit = None;
        body.stmts.retain(|st| {
            if let StmtKind::Expr(e) = &st.kind {
                if let ExprKind::Phaser { kind, body: pb } = &e.kind {
                    match kind {
                        PhaserKind::Last => {
                            last = Some(pb.clone());
                            return false;
                        }
                        PhaserKind::Quit => {
                            quit = Some(pb.clone());
                            return false;
                        }
                        _ => {}
                    }
                }
            }
            true
        });
        let mark = self.mark();
        let base = self.alloc_n(6, span)?;
        self.load_global(base, "&__whenever", span)?;
        self.load_loc(state, Some(base + 1), span)?;
        self.expr_to(&eb.expr, base + 2)?;
        let closure = |c: &mut Self, b: Option<&Block>, r: Reg| -> CResult<()> {
            match b {
                Some(b) => {
                    let code = c.closure_block(b, None)?;
                    let k = c.kconst(code, span)?;
                    c.emit_abx(Op::Closure, r, k);
                }
                None => c.load_nil(r),
            }
            Ok(())
        };
        // Like CATCH, QUIT handles the exception only through a `when` or
        // `default` that matches (leaving the block); falling off its end
        // returns `__quit-unhandled()`, and the react dies.
        let quit = quit.map(|mut q| {
            let sp = q.span;
            q.stmts.push(Stmt {
                kind: StmtKind::Expr(Expr {
                    kind: ExprKind::Call {
                        name: "__quit-unhandled".into(),
                        args: Vec::new(),
                    },
                    span: sp,
                }),
                labels: Vec::new(),
                span: sp,
            });
            q
        });
        // `next` in the body ends this run of it (as in Rakudo).
        self.next_body_mode = crate::func::BODY_NEXT;
        closure(self, Some(&body), base + 3)?;
        closure(self, last.as_deref(), base + 4)?;
        closure(self, quit.as_deref(), base + 5)?;
        self.at(span);
        self.emit_abc(Op::Call, base, 5, 0);
        if let Some(d) = dest {
            self.load_nil(d);
        }
        self.release(mark);
        Ok(())
    }

    pub(crate) fn use_stmt(&mut self, u: &UseStmt, span: Span, dest: Option<Reg>) -> CResult<()> {
        if let Some(d) = dest {
            self.load_nil(d);
        }
        if u.is_version {
            return Ok(());
        }
        let m: &str = &u.module;
        match m {
            "lib" | "MONKEY-TYPING" | "MONKEY-SEE-NO-EVAL" | "MONKEY" | "strict" | "nqp" => {
                return Ok(())
            }
            _ => {}
        }
        if u.kind == UseKind::No {
            return Ok(());
        }
        self.import_module(m, span)
    }

    /// Imports a module's exports (globals named `<sigil>Module::name`) as
    /// lexical aliases: `use Test` makes `&ok` mean `&Test::ok`.
    pub(crate) fn import_module(&mut self, m: &str, span: Span) -> CResult<()> {
        let mut found = false;
        let mut aliases = Vec::new();
        for sigil in ["&", "$", "@", "%", ""] {
            let mut prefix = String::from(sigil);
            prefix.push_str(m);
            prefix.push_str("::");
            self.env.each_with_prefix(&prefix, &mut |g: &str| {
                let rest = &g[prefix.len()..];
                if rest.contains("::") {
                    return;
                }
                let mut alias = String::from(sigil);
                alias.push_str(rest);
                aliases.push((alias, String::from(g)));
                found = true;
            });
        }
        for (a, g) in aliases {
            self.aliases.insert(a, g);
        }
        if !found {

            let mut msg = String::from("Could not find ");
            msg.push_str(m);
            msg.push_str(
                " in the prelude (modules other than the prelude's are not supported yet)",
            );
            return Err(CompileError::at(span, msg));
        }
        Ok(())
    }

    fn phaser(
        &mut self,
        kind: PhaserKind,
        body: &Block,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<()> {
        match kind {
            PhaserKind::Catch => {
                // A CATCH not directly in a block's statements (handled by
                // `stmts_value`) has nothing to protect.
                if let Some(d) = dest {
                    self.load_nil(d);
                }
                Ok(())
            }
            PhaserKind::Begin | PhaserKind::Check | PhaserKind::Init => {
                let r = self.begin_block(body, span)?;
                if let Some(d) = dest {
                    self.emit_abc(Op::Move, d, r, 0);
                }
                Ok(())
            }
            PhaserKind::End => {
                // Registered when reached; the port runs END phasers at
                // program end (last registered first), also after `exit`
                // or an uncaught exception.
                let code = self.closure_block(body, Some(String::from("END")))?;
                let base = self.alloc_n(2, span)?;
                self.load_global(base, "&__end-phaser", span)?;
                let k = self.kconst(code, span)?;
                self.emit_abx(Op::Closure, base + 1, k);
                self.emit_abc(Op::Call, base, 1, 0);
                if let Some(d) = dest {
                    self.load_nil(d);
                }
                Ok(())
            }
            _ => Err(CompileError::at(span, "this phaser is not supported yet")),
        }
    }

    // ---- conditionals ---------------------------------------------------------

    fn if_stmt(&mut self, i: &IfStmt, dest: Option<Reg>) -> CResult<()> {
        let mut ends = Vec::new();
        for c in &i.clauses {
            self.at(c.span);
            let mark = self.mark();
            let v = self.expr(&c.cond, None)?;
            let skip = match c.kind {
                CondKind::If => self.jump(Op::JmpFalse, v),
                CondKind::Unless => self.jump(Op::JmpTrue, v),
                CondKind::With => self.jump(Op::JmpNotDef, v),
                CondKind::Without => self.jump(Op::JmpDef, v),
            };
            self.cond_body(
                &c.body,
                v,
                matches!(c.kind, CondKind::With | CondKind::Without),
                dest,
            )?;
            self.release(mark);
            ends.push(self.jump(Op::Jmp, 0));
            self.patch_here(skip)?;
        }
        match &i.otherwise {
            Some(o) => self.block_inline(o, dest)?,
            None => {
                if let Some(d) = dest {
                    self.load_nil(d);
                }
            }
        }
        for j in ends {
            self.patch_here(j)?;
        }
        Ok(())
    }

    /// The body of a conditional: a pointy body binds the condition value;
    /// `with` topicalizes it.
    fn cond_body(
        &mut self,
        body: &Block,
        v: Reg,
        topicalize: bool,
        dest: Option<Reg>,
    ) -> CResult<()> {
        let has_param = body
            .sig
            .as_ref()
            .map(|s| !s.params.is_empty())
            .unwrap_or(false);
        if !has_param && !topicalize {
            return self.block_inline(body, dest);
        }
        self.push_scope();
        let t = self.alloc(body.span)?;
        self.emit_abc(Op::Move, t, v, 0);
        if has_param {
            let sig = body.sig.as_ref().expect("sig");
            self.bind_loop_param(&sig.params[0], t)?;
        } else {
            self.declare("$_", Loc::Reg(t));
        }
        let r = self.stmts_value(&body.stmts, dest, false);
        self.pop_scope();
        r
    }

    // ---- loops ------------------------------------------------------------------

    fn push_loop(&mut self, labels: Vec<String>, redo: usize) {
        self.f().loops.push(LoopCtx {
            labels,
            breaks: Vec::new(),
            nexts: Vec::new(),
            redo,
        });
    }

    fn pop_loop(&mut self, cont: usize, end: usize) -> CResult<()> {
        let l = self.f().loops.pop().expect("loop");
        for j in l.nexts {
            self.patch(j, cont)?;
        }
        for j in l.breaks {
            self.patch(j, end)?;
        }
        Ok(())
    }

    fn while_stmt(
        &mut self,
        w: &WhileStmt,
        repeat: bool,
        labels: Vec<String>,
        dest: Option<Reg>,
    ) -> CResult<()> {
        let jump_out = if w.until { Op::JmpTrue } else { Op::JmpFalse };
        if repeat {
            let top = self.pc();
            self.push_loop(labels, top);
            self.loop_body(&w.body, None)?;
            let cont = self.pc();
            let mark = self.mark();
            let c = self.expr(&w.cond, None)?;
            self.release(mark);
            let out = self.jump(jump_out, c);
            self.jump_back(Op::Jmp, 0, top)?;
            self.patch_here(out)?;
            let end = self.pc();
            self.pop_loop(cont, end)?;
        } else {
            let top = self.pc();
            let mark = self.mark();
            let c = self.expr(&w.cond, None)?;
            self.release(mark);
            let out = self.jump(jump_out, c);
            let body_start = self.pc();
            self.push_loop(labels, body_start);
            // A pointy body receives the condition value.
            let has_param = w
                .body
                .sig
                .as_ref()
                .map(|s| !s.params.is_empty())
                .unwrap_or(false);
            if has_param {
                self.cond_body(&w.body, c, false, None)?;
            } else {
                self.loop_body(&w.body, None)?;
            }
            self.jump_back(Op::Jmp, 0, top)?;
            self.patch_here(out)?;
            let end = self.pc();
            self.pop_loop(top, end)?;
        }
        if let Some(d) = dest {
            self.load_nil(d);
        }
        Ok(())
    }

    fn loop_body(&mut self, b: &Block, dest: Option<Reg>) -> CResult<()> {
        let mark = self.mark();
        let r = self.block_inline(b, dest);
        self.release(mark);
        r
    }

    fn loop_stmt(&mut self, l: &LoopStmt, labels: Vec<String>, dest: Option<Reg>) -> CResult<()> {
        self.push_scope();
        self.declare_init_decls(l.init.as_ref())?;
        if let Some(init) = &l.init {
            let mark = self.mark();
            self.expr(init, None)?;
            self.release(mark);
        }
        let top = self.pc();
        let mut out = None;
        if let Some(c) = &l.cond {
            let mark = self.mark();
            let r = self.expr(c, None)?;
            self.release(mark);
            out = Some(self.jump(Op::JmpFalse, r));
        }
        let body_start = self.pc();
        self.push_loop(labels, body_start);
        self.loop_body(&l.body, None)?;
        let cont = self.pc();
        if let Some(s) = &l.step {
            let mark = self.mark();
            self.expr(s, None)?;
            self.release(mark);
        }
        self.jump_back(Op::Jmp, 0, top)?;
        if let Some(o) = out {
            self.patch_here(o)?;
        }
        let end = self.pc();
        self.pop_loop(cont, end)?;
        self.pop_scope();
        if let Some(d) = dest {
            self.load_nil(d);
        }
        Ok(())
    }

    /// Declares the variables of a `loop (my $i = 0; ...)` initialiser.
    fn declare_init_decls(&mut self, init: Option<&Expr>) -> CResult<()> {
        if let Some(e) = init {
            let stmt = Stmt {
                kind: StmtKind::Expr(e.clone()),
                labels: Vec::new(),
                span: e.span,
            };
            let stmts = [stmt];
            self.declare_block_decls(&stmts)?;
        }
        Ok(())
    }

    /// `for LIST -> params { body }`.
    pub(crate) fn for_stmt(
        &mut self,
        list: &Expr,
        body: &Block,
        labels: Vec<String>,
        dest: Option<Reg>,
    ) -> CResult<()> {
        let params: Vec<&Param> = body
            .sig
            .as_ref()
            .map(|s| s.params.iter().collect())
            .unwrap_or_default();
        let topic_loop = body.sig.is_none() && body.placeholders.is_empty();
        // Element aliasing: `for @a { $_ *= 2 }` / `for @a <-> $x { ... }`
        // writes back by index.
        let rw_param = params.len() == 1
            && params[0]
                .traits
                .iter()
                .any(|t| t.ty.as_ref().map(|ty| &*ty.name == "rw").unwrap_or(false));
        let alias_name = if topic_loop {
            Some(String::from("$_"))
        } else if rw_param {
            params[0].var.as_ref().map(scan::lex_name)
        } else {
            None
        };
        if let (Some(name), ExprKind::Var(v)) = (&alias_name, &list.kind) {
            if v.sigil == Sigil::Array && scan::assigns(&body.stmts, name) {
                return self.for_alias(list, body, name, labels, dest);
            }
        }
        self.push_scope();
        // Only `do for` collects the iteration values; a `for` statement
        // evaluates to Nil here (Rakudo returns them, rarely used).
        let collect = match (dest, core::mem::take(&mut self.collect_for)) {
            (Some(d), true) => {
                // `do for` evaluates to a List (Rakudo), not an Array.
                self.emit_abc(Op::NewList, d, 0, 0);
                Some(d)
            }
            (Some(d), false) => {
                self.load_nil(d);
                None
            }
            _ => None,
        };
        let mark = self.mark();
        let lv = self.list_expr(list, None)?;
        let it = self.alloc(list.span)?;
        self.emit_abc(Op::Iter, it, lv, 0);
        let _ = mark;
        // Parameter registers.
        let mut pregs = Vec::new();
        if topic_loop {
            pregs.push(self.alloc(body.span)?);
        } else if !params.is_empty() {
            for _ in &params {
                pregs.push(self.alloc(body.span)?);
            }
        } else {
            for _ in &body.placeholders {
                pregs.push(self.alloc(body.span)?);
            }
            if pregs.is_empty() {
                pregs.push(self.alloc(body.span)?);
            }
        }
        let top = self.pc();
        self.emit_abc(Op::Next, pregs[0], it, 0);
        let done = self.jump(Op::JmpEmpty, pregs[0]);
        for &p in &pregs[1..] {
            self.emit_abc(Op::Next, p, it, 0);
            let ok = self.jump(Op::JmpNotEmpty, p);
            self.load_any(p, body.span)?;
            self.patch_here(ok)?;
        }
        let body_start = self.pc();
        self.push_loop(labels, body_start);
        self.push_scope();
        let bmark = self.mark();
        // The per-iteration value (collected by `do for`); a successful
        // `when` in a topic loop stores its value there too.
        let val = match collect {
            Some(_) => Some(self.alloc(body.span)?),
            None => None,
        };
        if topic_loop {
            self.declare("$_", Loc::Reg(pregs[0]));
            self.f().topics.push(TopicCtx {
                exits: Vec::new(),
                dest: val,
            });
        } else if !params.is_empty() {
            for (p, &r) in params.iter().zip(&pregs) {
                self.bind_loop_param(p, r)?;
            }
        } else {
            for (v, &r) in body.placeholders.iter().zip(&pregs) {
                let n = scan::lex_name(v);
                self.declare_local_value(&n, r, v.span)?;
            }
        }
        self.stmts_value(&body.stmts, val, false)?;
        if topic_loop {
            // A successful `when` ends this iteration (after its value is
            // collected).
            if let Some(t) = self.f().topics.pop() {
                for j in t.exits {
                    self.patch_here(j)?;
                }
            }
        }
        if let (Some(c), Some(v)) = (collect, val) {
            self.append_value(c, v, body.span)?;
        }
        self.release(bmark);
        self.pop_scope();
        self.jump_back(Op::Jmp, 0, top)?;
        self.patch_here(done)?;
        let end = self.pc();
        self.pop_loop(top, end)?;
        self.pop_scope();
        Ok(())
    }

    /// Appends `v` to the Array in `arr` (Slips flatten).
    pub(crate) fn append_value(&mut self, arr: Reg, v: Reg, span: Span) -> CResult<()> {
        let base = self.alloc_n(2, span)?;
        self.emit_abc(Op::Move, base, arr, 0);
        self.emit_abc(Op::Move, base + 1, v, 0);
        let w = bytecode::op::abc(Op::CallMethod, base, 1, 0);
        self.emit_ext(w, "__push-slip", span)?;
        Ok(())
    }

    fn bind_loop_param(&mut self, p: &Param, r: Reg) -> CResult<()> {
        if let Some(ss) = p.sub_sig() {
            // Destructure: `-> ($a, $b)`.
            for (i, sp) in ss.params.iter().enumerate() {
                let t = self.alloc(sp.span)?;
                let k = self.alloc(sp.span)?;
                self.load_int(k, i as i64, sp.span)?;
                self.emit_abc(Op::Index, t, r, k);
                self.bind_loop_param(sp, t)?;
            }
            return Ok(());
        }
        let n = p.var.as_ref().map(scan::lex_name).unwrap_or_default();
        let sigil = p.var.as_ref().map(|v| v.sigil).unwrap_or(Sigil::Scalar);
        let span = p.var.as_ref().map(|v| v.span).unwrap_or(p.span);
        match sigil {
            Sigil::Array => self.emit_type_check(r, "Positional", &n, span)?,
            Sigil::Hash => self.emit_type_check(r, "Associative", &n, span)?,
            _ => {}
        }
        // The declared type, as for a routine parameter (decl.rs
        // `param_checks`): a native parameter is a store into a native
        // container, so it wraps (`for 254..257 -> uint8 $i` sees 254 255
        // 0 1); any other type is checked. `r` holds only this binding's
        // value, so NCOERCE may replace it in place.
        let ty = p.ty.as_ref().filter(|t| !t.capture);
        if let Some(t) = ty {
            match crate::native::native_code(&t.name, p.span)? {
                Some(_) if sigil != Sigil::Scalar => {
                    return Err(crate::native::native_container_error(&t.name, &n, p.span));
                }
                Some(code) => self.emit_ncoerce(r, code, &n, p.span)?,
                None if sigil == Sigil::Scalar && &*t.name != "Any" && &*t.name != "Mu" => {
                    self.emit_type_check(r, &t.name, &n, p.span)?
                }
                None => {}
            }
        }
        if p.var.is_some() {
            self.declare_local_value(&n, r, span)?;
            if sigil == Sigil::Scalar && n != "$_" {
                if !crate::decl::param_writable(p) {
                    self.set_readonly(&n);
                } else if let Some(t) = ty.filter(|t| &*t.name != "Any" && &*t.name != "Mu") {
                    // Later stores into an `is copy` parameter are checked
                    // (TYPEASSIGN, or NCOERCE for a native).
                    self.set_declared_type(&n, &t.name);
                }
            }
        }
        Ok(())
    }

    /// `given TOPIC -> $x { }`: the pointy block's parameter is bound to
    /// the topic (with its type, as `bind_loop_param`), and `$_` is not
    /// set (Rakudo calls the block with the topic as its argument), so a
    /// `when` inside matches the outer `$_`. `false` without a parameter.
    fn given_param(&mut self, body: Option<&Block>, t: Reg) -> CResult<bool> {
        let Some(p) = body
            .and_then(|b| b.sig.as_ref())
            .and_then(|s| s.params.first())
        else {
            return Ok(false);
        };
        self.bind_loop_param(p, t)?;
        Ok(true)
    }

    /// Index-based loop over an Array variable with write-back.
    fn for_alias(
        &mut self,
        list: &Expr,
        body: &Block,
        name: &str,
        labels: Vec<String>,
        dest: Option<Reg>,
    ) -> CResult<()> {
        self.push_scope();
        let arr = self.alloc(list.span)?;
        self.expr_to(list, arr)?;
        let i = self.alloc(list.span)?;
        self.load_int(i, 0, list.span)?;
        let n = self.alloc(list.span)?;
        let t = self.alloc(list.span)?;
        let p = self.alloc(list.span)?;
        let top = self.pc();
        // n = arr.elems
        let base = self.alloc_n(1, list.span)?;
        self.emit_abc(Op::Move, base, arr, 0);
        self.emit_ext(
            bytecode::op::abc(Op::CallMethod, base, 0, 0),
            "elems",
            list.span,
        )?;
        self.emit_abc(Op::Move, n, base, 0);
        self.release(base as u16);
        self.emit_abc(Op::NumLt, t, i, n);
        let out = self.jump(Op::JmpFalse, t);
        self.emit_abc(Op::Index, p, arr, i);
        let body_start = self.pc();
        self.push_loop(labels, body_start);
        self.push_scope();
        self.declare(name, Loc::Reg(p));
        if name == "$_" {
            self.f().topics.push(TopicCtx {
                exits: Vec::new(),
                dest: None,
            });
        }
        let bmark = self.mark();
        self.stmts_value(&body.stmts, None, false)?;
        self.release(bmark);
        if name == "$_" {
            let tc = self.f().topics.pop().expect("topic");
            let nexts = &mut self.f().loops.last_mut().expect("loop").nexts;
            nexts.extend(tc.exits);
        }
        self.pop_scope();
        let cont = self.pc();
        self.emit_abc(Op::SetIndex, arr, i, p);
        self.emit_abc(Op::Succ, i, i, 0);
        self.jump_back(Op::Jmp, 0, top)?;
        self.patch_here(out)?;
        let end = self.pc();
        self.pop_loop(cont, end)?;
        self.pop_scope();
        if let Some(d) = dest {
            self.load_nil(d);
        }
        Ok(())
    }

    // ---- given / when ------------------------------------------------------------

    pub(crate) fn given(
        &mut self,
        topic: &Expr,
        pointy: Option<&Block>,
        body: impl FnOnce(&mut Self, Option<Reg>) -> CResult<()>,
        dest: Option<Reg>,
    ) -> CResult<()> {
        self.push_scope();
        let t = self.alloc(topic.span)?;
        self.expr_to(topic, t)?;
        if !self.given_param(pointy, t)? {
            self.declare("$_", Loc::Reg(t));
        }
        self.f().topics.push(TopicCtx {
            exits: Vec::new(),
            dest,
        });
        body(self, dest)?;
        let tc = self.f().topics.pop().expect("topic");
        for j in tc.exits {
            self.patch_here(j)?;
        }
        self.pop_scope();
        Ok(())
    }

    /// `when EXPR { }` (or `default { }` with `None`).
    fn when(&mut self, cond: Option<&Expr>, body: &Block, dest: Option<Reg>) -> CResult<()> {
        let mut skip = None;
        if let Some(c) = cond {
            let topic = self.topic_reg(c.span)?;
            let mark = self.mark();
            let m = self.alloc(c.span)?;
            let x = self.expr(c, None)?;
            self.emit_abc(Op::Smatch, m, topic, x);
            skip = Some(self.jump(Op::JmpFalse, m));
            self.release(mark);
        }
        let in_topic = !self.fr().topics.is_empty();
        let mark = self.mark();
        // Where the body's value goes: the topicalizer's destination, else
        // this statement's; outside any topicalizer (a `when` in a closure
        // or routine body) the value is returned, so it always needs one.
        let tdest = match self.f().topics.last().and_then(|t| t.dest).or(dest) {
            Some(d) => Some(d),
            None if !in_topic => Some(self.alloc(body.span)?),
            None => None,
        };
        self.f().whens.push(Vec::new());
        let r = self
            .block_inline(body, tdest)
            .and_then(|_| self.succeed(body.span, tdest));
        let proceeds = self.f().whens.pop().unwrap_or_default();
        r?;
        self.release(mark);
        // `proceed` continues after this `when`, like a failed match.
        let falls_through = skip.is_some() || !proceeds.is_empty();
        for p in proceeds {
            self.patch_here(p)?;
        }
        if let Some(s) = skip {
            self.patch_here(s)?;
        }
        if falls_through {
            if let Some(d) = dest {
                self.load_nil(d);
            }
        }
        Ok(())
    }

    /// Leaves the innermost topicalizer after a successful `when`.
    fn succeed(&mut self, span: Span, value: Option<Reg>) -> CResult<()> {
        if self.fr().topics.is_empty() {
            // `when` directly in a routine or closure: leave it with the
            // `when` body's value (`.map({ when 2 { "two" }; $_ })`).
            let r = match value {
                Some(v) => v,
                None => {
                    let r = self.alloc(span)?;
                    self.load_nil(r);
                    r
                }
            };
            self.emit_abc(Op::Ret, r, 0, 0);
            return Ok(());
        }
        let j = self.jump(Op::Jmp, 0);
        self.f().topics.last_mut().expect("topic").exits.push(j);
        Ok(())
    }

    /// A register holding the current topic `$_`.
    pub(crate) fn topic_reg(&mut self, span: Span) -> CResult<Reg> {
        let v = Expr {
            kind: ExprKind::Var(VarName {
                sigil: Sigil::Scalar,
                twigil: Twigil::None,
                name: "_".into(),
                span,
            }),
            span,
        };
        self.expr(&v, None)
    }

    // ---- statement modifiers ---------------------------------------------------------

    fn modified(
        &mut self,
        m: &ModifiedStmt,
        labels: Vec<String>,
        dest: Option<Reg>,
    ) -> CResult<()> {
        match m.modifier {
            Modifier::If | Modifier::Unless => {
                let mark = self.mark();
                let c = self.expr(&m.expr, None)?;
                self.release(mark);
                let op = if m.modifier == Modifier::If {
                    Op::JmpFalse
                } else {
                    Op::JmpTrue
                };
                let skip = self.jump(op, c);
                self.stmt(&m.stmt, dest)?;
                if let Some(d) = dest {
                    let end = self.jump(Op::Jmp, 0);
                    self.patch_here(skip)?;
                    self.load_nil(d);
                    self.patch_here(end)?;
                } else {
                    self.patch_here(skip)?;
                }
                Ok(())
            }
            Modifier::With | Modifier::Without => {
                self.push_scope();
                let t = self.alloc(m.expr.span)?;
                self.expr_to(&m.expr, t)?;
                let op = if m.modifier == Modifier::With {
                    Op::JmpNotDef
                } else {
                    Op::JmpDef
                };
                let skip = self.jump(op, t);
                if m.modifier == Modifier::With {
                    self.declare("$_", Loc::Reg(t));
                }
                self.stmt(&m.stmt, dest)?;
                if let Some(d) = dest {
                    let end = self.jump(Op::Jmp, 0);
                    self.patch_here(skip)?;
                    self.load_nil(d);
                    self.patch_here(end)?;
                } else {
                    self.patch_here(skip)?;
                }
                self.pop_scope();
                Ok(())
            }
            Modifier::For => {
                let body = Block {
                    sig: None,
                    stmts: alloc::vec![m.stmt.clone()],
                    placeholders: Vec::new(),
                    implicit: false,
                    span: m.stmt.span,
                };
                self.for_stmt(&m.expr, &body, labels, dest)
            }
            Modifier::While | Modifier::Until => {
                let body = Block {
                    sig: None,
                    stmts: alloc::vec![m.stmt.clone()],
                    placeholders: Vec::new(),
                    implicit: true,
                    span: m.stmt.span,
                };
                let w = WhileStmt {
                    cond: m.expr.clone(),
                    body,
                    until: m.modifier == Modifier::Until,
                };
                // `do {...} while cond` runs the body first.
                let repeat = matches!(
                    &m.stmt.kind,
                    StmtKind::Expr(Expr {
                        kind: ExprKind::StmtPrefix {
                            prefix: StmtPrefix::Do,
                            ..
                        },
                        ..
                    })
                );
                self.while_stmt(&w, repeat, labels, dest)
            }
            Modifier::Given => {
                let stmt = &m.stmt;
                self.given(&m.expr, None, |c, d| c.stmt(stmt, d), dest)
            }
            Modifier::When => {
                let body = Block {
                    sig: None,
                    stmts: alloc::vec![m.stmt.clone()],
                    placeholders: Vec::new(),
                    implicit: true,
                    span: m.stmt.span,
                };
                self.when(Some(&m.expr), &body, dest)
            }
        }
    }

    // ---- control flow -------------------------------------------------------------------

    pub(crate) fn control(&mut self, c: &Control, span: Span, dest: Option<Reg>) -> CResult<Reg> {
        let d = match dest {
            Some(d) => d,
            None => self.alloc(span)?,
        };
        match c.kind {
            ControlKind::Return => {
                let r = self.alloc(span)?;
                match &c.value {
                    Some(v) => self.expr_to(v, r)?,
                    None => self.load_nil(r),
                }
                self.emit_abc(Op::Ret, r, 0, 0);
            }
            ControlKind::Last | ControlKind::Next | ControlKind::Redo => {
                let label = c.label.as_ref().map(|l| String::from(&*l.name));
                let idx = {
                    let loops = &self.fr().loops;
                    match &label {
                        Some(l) => loops.iter().rposition(|x| x.labels.iter().any(|n| n == l)),
                        None => {
                            if loops.is_empty() {
                                None
                            } else {
                                Some(loops.len() - 1)
                            }
                        }
                    }
                };
                let Some(i) = idx else {
                    let what = match c.kind {
                        ControlKind::Last => "last",
                        ControlKind::Next => "next",
                        _ => "redo",
                    };
                    let mut m = String::from(what);
                    m.push_str(if label.is_some() {
                        " with a label that is not on an enclosing loop of this routine"
                    } else {
                        " outside of a loop (or inside a closure called by a builtin, which is not supported yet)"
                    });
                    return Err(CompileError::at(span, m));
                };
                match c.kind {
                    ControlKind::Last => {
                        let j = self.jump(Op::Jmp, 0);
                        self.f().loops[i].breaks.push(j);
                    }
                    ControlKind::Next => {
                        let j = self.jump(Op::Jmp, 0);
                        self.f().loops[i].nexts.push(j);
                    }
                    _ => {
                        let t = self.fr().loops[i].redo;
                        self.jump_back(Op::Jmp, 0, t)?;
                    }
                }
            }
            ControlKind::Succeed => {
                let td = match self.fr().topics.last() {
                    Some(t) => t.dest,
                    None => Some(self.alloc(span)?),
                };
                match (&c.value, td) {
                    (Some(v), Some(td)) => self.expr_to(v, td)?,
                    (None, Some(td)) => self.load_nil(td),
                    _ => {}
                }
                self.succeed(span, td)?;
            }
            ControlKind::Proceed => {
                if self.fr().whens.is_empty() {
                    return Err(CompileError::at(
                        span,
                        "'proceed' used outside of a 'when' or 'default' block",
                    ));
                }
                let j = self.jump(Op::Jmp, 0);
                if let Some(w) = self.f().whens.last_mut() {
                    w.push(j);
                }
            }
            ControlKind::Take => {
                // `take` suspends the innermost generator in the dynamic
                // scope: a call of the native `&__take` (vm-core coro).
                let base = self.alloc_n(3, span)?;
                self.load_global(base, "&__take", span)?;
                if let Some(
                    v @ Expr {
                        kind:
                            ExprKind::Prefix {
                                op: PrefixOp::Slip, ..
                            },
                        ..
                    },
                ) = c.value.as_ref()
                {
                    // `take |@x`: the elements are the arguments (one is
                    // taken as it is, several as a List), as in Rakudo;
                    // `take slip(...)` passes a Slip, which flattens.
                    self.expr_to(v, base + 2)?;
                    self.emit_abc(Op::NewList, base + 1, base + 2, 1);
                    self.emit_abc(Op::LoadEmpty, base + 2, 0, 0);
                    self.at(span);
                    self.emit_abc(Op::CallFlat, base, base + 1, 0);
                } else {
                    match &c.value {
                        Some(v) => self.expr_to(v, base + 1)?,
                        None => self.load_nil(base + 1),
                    }
                    self.at(span);
                    self.emit_abc(Op::Call, base, 1, 0);
                }
                self.emit_abc(Op::Move, d, base, 0);
                return Ok(d);
            }
            ControlKind::Emit | ControlKind::Done => {
                // Inside a `react`/`supply` block: `&__emit(state, value)`
                // / `&__done(state)` (prelude); elsewhere a runtime error,
                // as in Rakudo ("emit without supply or react").
                let emit = c.kind == ControlKind::Emit;
                let base = self.alloc_n(3, span)?;
                let nargs = match self.react_state() {
                    Some(state) => {
                        self.load_global(base, if emit { "&__emit" } else { "&__done" }, span)?;
                        self.load_loc(state, Some(base + 1), span)?;
                        if emit {
                            match &c.value {
                                Some(v) => self.expr_to(v, base + 2)?,
                                None => self.load_nil(base + 2),
                            }
                            2
                        } else {
                            1
                        }
                    }
                    None => {
                        let f = if emit {
                            "&__emit-outside"
                        } else {
                            "&__done-outside"
                        };
                        self.load_global(base, f, span)?;
                        0
                    }
                };
                self.at(span);
                self.emit_abc(Op::Call, base, nargs, 0);
                self.emit_abc(Op::Move, d, base, 0);
                return Ok(d);
            }
        }
        self.load_nil(d);
        Ok(d)
    }
}

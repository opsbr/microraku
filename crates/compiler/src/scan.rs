//! AST pre-passes:
//!
//! * per routine, which names are captured by nested closures and which are
//!   mutated anywhere in the routine (the box decision of `docs/design.md`
//!   "Containers": a variable lives in a Scalar box only when both hold);
//! * per block, the declarations made directly in it (so their registers
//!   can be allocated at block entry);
//! * whether a block uses the topic `$_`.
//!
//! The analysis is name based and conservative: shadowing can only cause
//! an unnecessary box, never a missing one.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use parser::ast::*;

use crate::func::Compiler;

/// Events reported by [`walk_stmts`].
pub(crate) trait Visitor<'a> {
    /// A variable reference at closure depth `depth`.
    fn var(&mut self, _name: &str, _depth: u32) {}
    /// A rebinding/assignment of a variable.
    fn mutate(&mut self, _name: &str) {}
    /// A declaration at closure depth `depth` and inline-block depth `block`.
    fn decl(&mut self, _d: &'a VarDecl, _depth: u32, _block: u32) {}
    /// A named routine declaration.
    fn routine(&mut self, _r: &'a RoutineDecl, _depth: u32, _block: u32) {}
    /// A package (class, role, module) declaration.
    fn package(&mut self, _p: &'a PackageDecl, _depth: u32, _block: u32) {}
    /// Entering (`true`) or leaving the initialiser of declaration `d`.
    fn decl_init(&mut self, _d: &'a VarDecl, _depth: u32, _enter: bool) {}
    /// A `try` or `CATCH` (which set `$!`).
    fn uses_error(&mut self, _depth: u32) {}
    /// A use of the topic `$_` (also implicit: `.foo`, `when`).
    fn topic(&mut self, _depth: u32, _block: u32) {}
    /// A parameter or placeholder bound by a signature or block.
    fn param(&mut self, _name: &str) {}
}

pub(crate) struct Walk<'a, 'v> {
    v: &'v mut dyn Visitor<'a>,
    depth: u32,
    block: u32,
}

fn var_name(v: &VarName) -> String {
    let mut s = String::new();
    match v.sigil {
        Sigil::Scalar => s.push('$'),
        Sigil::Array => s.push('@'),
        Sigil::Hash => s.push('%'),
        Sigil::Code => s.push('&'),
        Sigil::None => {}
    }
    match v.twigil {
        Twigil::Attr => s.push('!'),
        Twigil::Public => s.push('.'),
        Twigil::Dynamic => s.push('*'),
        Twigil::CompileTime => s.push('?'),
        Twigil::Placeholder => s.push('^'),
        Twigil::NamedPlaceholder => s.push(':'),
        Twigil::None => {}
    }
    s.push_str(&v.name);
    s
}

/// The canonical lexical name of a variable: sigil plus name (placeholder
/// twigils dropped; attribute twigils kept).
pub(crate) fn lex_name(v: &VarName) -> String {
    let mut s = String::new();
    match v.sigil {
        Sigil::Scalar => s.push('$'),
        Sigil::Array => s.push('@'),
        Sigil::Hash => s.push('%'),
        Sigil::Code => s.push('&'),
        Sigil::None => {}
    }
    match v.twigil {
        Twigil::Attr => s.push('!'),
        Twigil::Public => s.push('.'),
        Twigil::Dynamic => s.push('*'),
        Twigil::CompileTime => s.push('?'),
        _ => {}
    }
    s.push_str(&v.name);
    s
}

impl<'a, 'v> Walk<'a, 'v> {
    pub(crate) fn new(v: &'v mut dyn Visitor<'a>) -> Self {
        Walk {
            v,
            depth: 0,
            block: 0,
        }
    }

    pub(crate) fn stmts(&mut self, s: &'a [Stmt]) {
        for st in s {
            self.stmt(st);
        }
    }

    fn inline_block(&mut self, b: &'a Block) {
        if b.implicit {
            self.sig_opt(b.sig.as_deref());
            self.stmts(&b.stmts);
            return;
        }
        self.block += 1;
        self.sig_opt(b.sig.as_deref());
        self.stmts(&b.stmts);
        self.block -= 1;
    }

    fn closure_block(&mut self, b: &'a Block) {
        let saved = self.block;
        self.depth += 1;
        self.block = 0;
        for p in &b.placeholders {
            self.v.var(&lex_name(p), self.depth);
            self.v.param(&lex_name(p));
        }
        self.sig_opt(b.sig.as_deref());
        self.stmts(&b.stmts);
        self.depth -= 1;
        self.block = saved;
    }

    fn sig_opt(&mut self, s: Option<&'a Signature>) {
        if let Some(s) = s {
            self.sig(s);
        }
    }

    fn sig(&mut self, s: &'a Signature) {
        for p in &s.params {
            if let Some(v) = &p.var {
                self.v.param(&lex_name(v));
            }
            if let Some(d) = p.default() {
                self.expr(d);
            }
            if let Some(c) = p.constraint() {
                self.expr(c);
            }
            if let Some(v) = p.value() {
                self.expr(v);
            }
            if let Some(ss) = p.sub_sig() {
                self.sig(ss);
            }
        }
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match &s.kind {
            StmtKind::Expr(e) => self.expr(e),
            StmtKind::Block(b) => self.inline_block(b),
            StmtKind::If(i) => {
                for c in &i.clauses {
                    self.expr(&c.cond);
                    if matches!(c.kind, CondKind::With | CondKind::Without) {
                        self.v.topic(self.depth, self.block + 1);
                    }
                    self.inline_block(&c.body);
                }
                if let Some(o) = &i.otherwise {
                    self.inline_block(o);
                }
            }
            StmtKind::While(w) | StmtKind::Repeat(w) => {
                self.expr(&w.cond);
                self.inline_block(&w.body);
            }
            StmtKind::Loop(l) => {
                if let Some(e) = &l.init {
                    self.expr(e);
                }
                if let Some(e) = &l.cond {
                    self.expr(e);
                }
                if let Some(e) = &l.step {
                    self.expr(e);
                }
                self.inline_block(&l.body);
            }
            StmtKind::For(eb) | StmtKind::Given(eb) => {
                self.expr(&eb.expr);
                self.inline_block(&eb.body);
            }
            StmtKind::When(eb) => {
                self.v.topic(self.depth, self.block);
                self.expr(&eb.expr);
                self.inline_block(&eb.body);
            }
            StmtKind::Whenever(eb) => {
                self.expr(&eb.expr);
                self.closure_block(&eb.body);
            }
            StmtKind::Default(b) => self.inline_block(b),
            StmtKind::Use(u) => {
                if let Some(a) = &u.args {
                    self.expr(a);
                }
            }
            StmtKind::Also(_) => {}
            StmtKind::Modified(m) => {
                self.expr(&m.expr);
                if matches!(m.modifier, Modifier::When) {
                    self.v.topic(self.depth, self.block);
                }
                self.stmt(&m.stmt);
            }
        }
    }

    fn args(&mut self, args: &'a [Arg]) {
        for a in args {
            match a {
                Arg::Pos(e) => self.expr(e),
                Arg::Named { value, .. } => self.expr(value),
            }
        }
    }

    fn mutation_target(&mut self, t: &'a Expr) {
        match &t.kind {
            ExprKind::Var(v) => self.v.mutate(&lex_name(v)),
            ExprKind::Ident(n) => self.v.mutate(n),
            ExprKind::List(items) => {
                for i in items {
                    self.mutation_target(i);
                }
            }
            ExprKind::VarDecl(d) => {
                if let DeclTarget::List(sig) = &d.target {
                    for p in &sig.params {
                        if let Some(v) = &p.var {
                            self.v.mutate(&lex_name(v));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn expr(&mut self, e: &'a Expr) {
        match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Num(_)
            | ExprKind::Dec(_)
            | ExprKind::Str(_)
            | ExprKind::Words(_)
            | ExprKind::AnonVar(_)
            | ExprKind::MatchPos(_)
            | ExprKind::MatchNamed(_)
            | ExprKind::SelfRef
            | ExprKind::Type(_)
            | ExprKind::Whatever
            | ExprKind::WhateverParam(_)
            | ExprKind::Stub(_) => {}
            ExprKind::Ident(n) => self.v.var(n, self.depth),
            ExprKind::Interp(parts) | ExprKind::InterpWords(parts) => {
                for p in parts {
                    if let StrPart::Expr(x) = p {
                        self.expr(x);
                    }
                }
            }
            ExprKind::Regex(r) => {
                self.v.topic(self.depth, self.block);
                if let Some(x) = &r.replacement {
                    self.expr(x);
                }
            }
            ExprKind::Var(v) => {
                let n = lex_name(v);
                if n == "$_" {
                    self.v.topic(self.depth, self.block);
                }
                self.v.var(&n, self.depth);
            }
            ExprKind::WhateverCode { body, .. } => {
                let saved = self.block;
                self.depth += 1;
                self.block = 0;
                self.expr(body);
                self.depth -= 1;
                self.block = saved;
            }
            ExprKind::Call { name, args } => {
                let mut n = String::from("&");
                n.push_str(name);
                self.v.var(&n, self.depth);
                // A bare name may also be a sigilless variable or constant.
                self.v.var(name, self.depth);
                self.args(args);
            }
            ExprKind::CallExpr { callee, args } => {
                self.expr(callee);
                self.args(args);
            }
            ExprKind::MethodCall(m) => {
                match &m.invocant {
                    Some(i) => self.expr(i),
                    None => {
                        self.v.topic(self.depth, self.block);
                        self.v.var("$_", self.depth);
                    }
                }
                if m.mutate {
                    match &m.invocant {
                        Some(i) => self.mutation_target(i),
                        None => self.v.mutate("$_"),
                    }
                }
                match &m.name {
                    MethodName::Named(_) => {}
                    MethodName::Indirect(x) | MethodName::Code(x) => self.expr(x),
                }
                self.args(&m.args);
            }
            ExprKind::Index(ix) => {
                self.expr(&ix.target);
                if let Some(i) = &ix.index {
                    self.expr(i);
                }
                self.args(&ix.adverbs);
            }
            ExprKind::Prefix { op, expr } => {
                if matches!(op, PrefixOp::PreInc | PrefixOp::PreDec) {
                    self.mutation_target(expr);
                }
                self.expr(expr);
            }
            ExprKind::Postfix { expr, .. } => {
                self.mutation_target(expr);
                self.expr(expr);
            }
            ExprKind::Infix {
                op: InfixOp::Op(BinOp::ListRepeat),
                lhs,
                rhs,
            } if xx_thunked(lhs) => {
                // The left side of `xx` is compiled as a closure.
                let saved = self.block;
                self.depth += 1;
                self.block = 0;
                self.expr(lhs);
                self.depth -= 1;
                self.block = saved;
                self.expr(rhs);
            }
            ExprKind::Infix { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::ListInfix { items, .. } | ExprKind::List(items) => {
                for i in items {
                    self.expr(i);
                }
            }
            ExprKind::Chain { first, rest } => {
                self.expr(first);
                for (_, x) in rest {
                    self.expr(x);
                }
            }
            ExprKind::Ternary {
                cond,
                then,
                otherwise,
            } => {
                self.expr(cond);
                self.expr(then);
                self.expr(otherwise);
            }
            ExprKind::Assign { target, value, .. } => {
                self.mutation_target(target);
                self.expr(target);
                self.expr(value);
            }
            ExprKind::Bind { target, value, .. } => {
                self.mutation_target(target);
                self.expr(target);
                self.expr(value);
            }
            ExprKind::Pair { key, value } => {
                self.expr(key);
                self.expr(value);
            }
            ExprKind::Array(x) | ExprKind::Hash(x) => {
                if let Some(x) = x {
                    self.expr(x);
                }
            }
            ExprKind::Contextualize { expr, .. } => self.expr(expr),
            ExprKind::Reduce { args, .. } => self.args(args),
            ExprKind::Block(b) => self.closure_block(b),
            ExprKind::Routine(r) => {
                self.v.routine(r, self.depth, self.block);
                let saved = self.block;
                self.depth += 1;
                self.block = 0;
                self.sig_opt(r.sig.as_deref());
                self.stmts(&r.body.stmts);
                self.depth -= 1;
                self.block = saved;
            }
            ExprKind::Package(p) => {
                self.v.package(p, self.depth, self.block);
                // The body runs inline once; methods inside are closures.
                self.block += 1;
                self.stmts(&p.body.stmts);
                self.block -= 1;
            }
            ExprKind::VarDecl(d) => {
                self.v.decl(d, self.depth, self.block);
                if let Some(init) = &d.init {
                    let is_attr = d.scope == Scope::Has;
                    if is_attr {
                        self.depth += 1;
                    }
                    self.v.decl_init(d, self.depth, true);
                    match init {
                        VarInit::Assign(x) | VarInit::Bind(x) | VarInit::DotAssign(x) => {
                            self.expr(x)
                        }
                    }
                    self.v.decl_init(d, self.depth, false);
                    if is_attr {
                        self.depth -= 1;
                    }
                }
                if let Some(s) = &d.shape {
                    self.expr(s);
                }
                if let DeclTarget::List(sig) = &d.target {
                    self.sig(sig);
                }
            }
            ExprKind::Enum(en) => self.expr(&en.values),
            ExprKind::Subset(s) => {
                if let Some(c) = &s.constraint {
                    self.depth += 1;
                    self.expr(c);
                    self.depth -= 1;
                }
            }
            ExprKind::RegexDecl(_) => {}
            ExprKind::StmtPrefix { prefix, body } => match prefix {
                StmtPrefix::Try => {
                    self.v.uses_error(self.depth);
                    self.inline_block(body)
                }
                StmtPrefix::Do
                | StmtPrefix::Eager
                | StmtPrefix::Sink
                | StmtPrefix::Quietly
                | StmtPrefix::Once => self.inline_block(body),
                _ => self.closure_block(body),
            },
            ExprKind::Phaser { kind, body } => match kind {
                PhaserKind::Catch | PhaserKind::Control => {
                    self.v.uses_error(self.depth);
                    self.v.topic(self.depth, self.block + 1);
                    self.inline_block(body)
                }
                _ => self.closure_block(body),
            },
            ExprKind::Control(c) => {
                if let Some(v) = &c.value {
                    self.expr(v);
                }
            }
        }
    }
}

// ---- routine analysis --------------------------------------------------------

struct CaptureScan {
    captured: BTreeSet<String>,
    mutated: BTreeSet<String>,
    subs: BTreeSet<String>,
    /// Declarations whose initialiser is being walked, with their depth.
    in_init: Vec<(Vec<String>, u32)>,
}

impl CaptureScan {
    fn new() -> Self {
        CaptureScan {
            captured: BTreeSet::new(),
            mutated: BTreeSet::new(),
            subs: BTreeSet::new(),
            in_init: Vec::new(),
        }
    }
}

fn decl_lex_names(d: &VarDecl) -> Vec<String> {
    match &d.target {
        DeclTarget::Var(v) => alloc::vec![lex_name(v)],
        DeclTarget::List(sig) => sig
            .params
            .iter()
            .filter_map(|p| p.var.as_ref().map(lex_name))
            .collect(),
    }
}

impl<'a> Visitor<'a> for CaptureScan {
    fn var(&mut self, name: &str, depth: u32) {
        if depth > 0 {
            self.captured.insert(String::from(name));
        }
        // A closure in a variable's own initialiser capturing it
        // (`my &f = -> $n { f($n - 1) }`) runs after the store: treat the
        // variable as mutated so it lives in a box the closure shares.
        if self
            .in_init
            .iter()
            .any(|(names, d)| depth > *d && names.iter().any(|n| n == name))
        {
            self.mutated.insert(String::from(name));
        }
    }
    fn decl_init(&mut self, d: &'a VarDecl, depth: u32, enter: bool) {
        if enter {
            self.in_init.push((decl_lex_names(d), depth));
        } else {
            self.in_init.pop();
        }
    }
    fn mutate(&mut self, name: &str) {
        self.mutated.insert(String::from(name));
    }
    fn routine(&mut self, r: &'a RoutineDecl, depth: u32, _block: u32) {
        if depth == 0 {
            if let Some(n) = &r.name {
                let mut s = String::from("&");
                s.push_str(&n.name);
                self.subs.insert(s);
            }
        }
    }
}

/// Fills `boxed`/`captured` of the innermost routine from its body (and
/// parameter defaults).
pub(crate) fn analyse_body(c: &mut Compiler<'_>, sig: Option<&Signature>, stmts: &[Stmt]) {
    let mut s = CaptureScan::new();
    {
        let mut w = Walk::new(&mut s);
        if let Some(sig) = sig {
            w.sig(sig);
        }
        w.stmts(stmts);
    }
    let f = c.f();
    for n in &s.captured {
        if s.mutated.contains(n) || s.subs.contains(n) {
            f.boxed.insert(n.clone());
        }
    }
    f.captured = s.captured;
}

/// Analysis of the unit's main body.
pub(crate) fn analyse_main(c: &mut Compiler<'_>, stmts: &[Stmt]) {
    analyse_body(c, None, stmts);
}

/// Analysis for a single expression body (WhateverCode, attribute defaults).
pub(crate) fn analyse_expr(c: &mut Compiler<'_>, e: &Expr) {
    let mut s = CaptureScan::new();
    {
        let mut w = Walk::new(&mut s);
        w.expr(e);
    }
    let f = c.f();
    for n in &s.captured {
        if s.mutated.contains(n) {
            f.boxed.insert(n.clone());
        }
    }
    f.captured = s.captured;
}

// ---- block declarations ---------------------------------------------------------

/// A declaration made directly in a block.
pub(crate) enum BlockDecl<'a> {
    /// `my`/`state`/`our` (and `constant`) declarations.
    Var(&'a VarDecl),
    /// A class, role or module.
    Package(&'a PackageDecl),
    /// A named routine.
    Routine(&'a RoutineDecl),
}

struct DeclScan<'a> {
    found: Vec<BlockDecl<'a>>,
}

impl<'a> Visitor<'a> for DeclScan<'a> {
    fn package(&mut self, p: &'a PackageDecl, depth: u32, block: u32) {
        if depth == 0 && block == 0 {
            self.found.push(BlockDecl::Package(p));
        }
    }
    fn decl(&mut self, d: &'a VarDecl, depth: u32, block: u32) {
        if depth == 0 && block == 0 {
            self.found.push(BlockDecl::Var(d));
        }
    }
    fn routine(&mut self, r: &'a RoutineDecl, depth: u32, block: u32) {
        if depth == 0 && block == 0 && r.name.is_some() {
            self.found.push(BlockDecl::Routine(r));
        }
    }
}

/// Declarations made directly in `stmts` (not in nested blocks or
/// closures), in source order.
pub(crate) fn block_decls(stmts: &[Stmt]) -> Vec<BlockDecl<'_>> {
    let mut s = DeclScan { found: Vec::new() };
    {
        let mut w = Walk::new(&mut s);
        w.stmts(stmts);
    }
    s.found
}

struct TopicScan {
    used: bool,
}

impl<'a> Visitor<'a> for TopicScan {
    fn topic(&mut self, depth: u32, _block: u32) {
        if depth == 0 {
            self.used = true;
        }
    }
}

/// True if the statements use `$_` (not counting nested closures, which
/// have their own).
pub(crate) fn uses_topic(stmts: &[Stmt]) -> bool {
    let mut s = TopicScan { used: false };
    {
        let mut w = Walk::new(&mut s);
        w.stmts(stmts);
    }
    s.used
}

struct AssignScan<'n> {
    name: &'n str,
    hit: bool,
}

impl<'a> Visitor<'a> for AssignScan<'_> {
    fn mutate(&mut self, name: &str) {
        if name == self.name {
            self.hit = true;
        }
    }
}

/// True if `name` is assigned or modified anywhere in `stmts`.
pub(crate) fn assigns(stmts: &[Stmt], name: &str) -> bool {
    let mut s = AssignScan { name, hit: false };
    {
        let mut w = Walk::new(&mut s);
        w.stmts(stmts);
    }
    s.hit
}

#[allow(dead_code)]
pub(crate) fn full_var_name(v: &VarName) -> String {
    var_name(v)
}

struct ErrScan {
    used: bool,
}

impl<'a> Visitor<'a> for ErrScan {
    fn var(&mut self, name: &str, depth: u32) {
        if depth == 0 && name == "$!" {
            self.used = true;
        }
    }
    fn uses_error(&mut self, depth: u32) {
        if depth == 0 {
            self.used = true;
        }
    }
}

/// True if the statements use `$!` directly or through `try`/`CATCH`
/// (not counting nested closures).
pub(crate) fn uses_error_var(stmts: &[Stmt]) -> bool {
    let mut s = ErrScan { used: false };
    {
        let mut w = Walk::new(&mut s);
        w.stmts(stmts);
    }
    s.used
}

/// True if the left side `e` of `xx` is re-evaluated per repetition (a
/// thunk compiled as a closure): anything but literals and plain names.
pub(crate) fn xx_thunked(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Num(_)
        | ExprKind::Dec(_)
        | ExprKind::Str(_)
        | ExprKind::Words(_)
        | ExprKind::Var(_)
        | ExprKind::Type(_)
        | ExprKind::Whatever => false,
        // A bare word may be a term like `rand` or `now`.
        ExprKind::Ident(n) => !matches!(
            &**n,
            "True" | "False" | "Nil" | "Empty" | "Inf" | "NaN" | "pi" | "e" | "tau"
        ),
        _ => true,
    }
}

// ---- what compile-time code names (ADR 0016 D6) -----------------------------------

/// The names code refers to that it does not declare itself (its own
/// `my`s, subs, parameters and placeholders, the topic): what compile-time
/// code needs from the unit. Name based and conservative: a name both
/// declared inside and used counts as the code's own.
#[derive(Default)]
struct DepScan {
    refs: Vec<String>,
    /// A few names: a vector (no set code of its own in the firmware).
    locals: Vec<String>,
}

impl DepScan {
    fn local(&mut self, name: String) {
        if !self.locals.contains(&name) {
            self.locals.push(name);
        }
    }
}

impl<'a> Visitor<'a> for DepScan {
    fn var(&mut self, name: &str, _depth: u32) {
        if !self.refs.iter().any(|r| r == name) {
            self.refs.push(String::from(name));
        }
    }
    fn decl(&mut self, d: &'a VarDecl, _depth: u32, _block: u32) {
        for n in decl_lex_names(d) {
            self.local(n);
        }
    }
    fn routine(&mut self, r: &'a RoutineDecl, _depth: u32, _block: u32) {
        if let Some(n) = &r.name {
            let mut s = String::from("&");
            s.push_str(&n.name);
            self.local(s);
        }
    }
    fn param(&mut self, name: &str) {
        self.local(String::from(name));
    }
}

impl DepScan {
    fn free(self) -> Vec<String> {
        let locals = self.locals;
        self.refs
            .into_iter()
            .filter(|n| !locals.contains(n) && !is_special(n))
            .collect()
    }
}

/// Names compile-time code never takes from the unit: the topic and the
/// match and error variables, `self`, and twigilled (dynamic,
/// compile-time, attribute, placeholder) names.
fn is_special(n: &str) -> bool {
    matches!(n, "$_" | "$/" | "$!" | "@_" | "%_" | "self" | "")
        || n
            .trim_start_matches(['$', '@', '%', '&'])
            .starts_with(['*', '?', '!', '.', '^', ':'])
}

/// Finds a `constant` declaration anywhere.
struct ConstScan(bool);

impl<'a> Visitor<'a> for ConstScan {
    fn decl(&mut self, d: &'a VarDecl, _depth: u32, _block: u32) {
        self.0 |= d.constant;
    }
}

/// True if the statements declare a `constant` anywhere (in nested blocks
/// and routines too).
pub(crate) fn has_constant(stmts: &[Stmt]) -> bool {
    let mut c = ConstScan(false);
    Walk::new(&mut c).stmts(stmts);
    c.0
}

/// The free names of statements ([`DepScan`]), in order of first use.
pub(crate) fn free_names(stmts: &[Stmt]) -> Vec<String> {
    let mut d = DepScan::default();
    Walk::new(&mut d).stmts(stmts);
    d.free()
}

/// The free names of a routine's signature and body.
pub(crate) fn routine_free_names(r: &RoutineDecl) -> Vec<String> {
    let mut d = DepScan::default();
    {
        let mut w = Walk::new(&mut d);
        w.sig_opt(r.sig.as_deref());
        w.stmts(&r.body.stmts);
    }
    d.free()
}

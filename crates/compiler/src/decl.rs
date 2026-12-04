//! Declarations: variables, constants, subs and methods (signatures and
//! closures), multi candidates, classes and roles, `BEGIN`.

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::code as cflags;
use bytecode::image::global;
use bytecode::op::{self, Op, ARGCHECK_ANY_NAMED, ARGCHECK_UNLIMITED};
use parser::ast::*;

use crate::expr::sigil_char;
use crate::func::{ClassCtx, Compiler, Func, FuncKind, Loc, Reg};
use crate::scan::{self, lex_name, BlockDecl};
use crate::module::export_tags;
use crate::{CResult, CompileError, CompileOptions, ConstVal, EvalError, UnitKind};

/// A parameter, from a signature, placeholders or an implicit topic.
pub(crate) struct ParamSpec<'a> {
    name: Option<String>,
    kind: PKind,
    optional: bool,
    default: Option<&'a Expr>,
    /// Default to the enclosing `$_` (bare blocks).
    outer_topic: bool,
    ty: Option<&'a TypeRef>,
    constraint: Option<&'a Expr>,
    value: Option<&'a Expr>,
    sub_sig: Option<&'a Signature>,
    sigil: char,
    /// `is rw` or `is copy`: assignable inside the routine.
    writable: bool,
    /// `is rw`: bound to the caller's container.
    rw: bool,
    span: Span,
}

#[derive(Clone, PartialEq, Eq)]
enum PKind {
    Pos,
    Named(Vec<String>),
    Slurpy,
    Rest,
    /// `+@`: the single-argument rule.
    OneArg,
    SlurpyHash,
}

/// What a compiled body is.
pub(crate) enum Body<'a> {
    Stmts(&'a [Stmt]),
    Expr(&'a Expr),
}

fn param_specs<'a>(sig: &'a Signature) -> CResult<Vec<ParamSpec<'a>>> {
    let mut out = Vec::new();
    for p in &sig.params {
        let kind = match p.kind {
            ParamKind::Positional => PKind::Pos,
            ParamKind::Named => PKind::Named(p.names.iter().map(|n| String::from(&**n)).collect()),
            ParamKind::SlurpyFlat => PKind::Slurpy,
            ParamKind::SlurpyOneArg => PKind::OneArg,
            ParamKind::SlurpyLol => PKind::Rest,
            ParamKind::SlurpyHash => PKind::SlurpyHash,
            ParamKind::Capture => {
                return Err(CompileError::at(
                    p.span,
                    "capture parameters (|c) are not supported yet",
                ))
            }
        };
        out.push(ParamSpec {
            name: p.var.as_ref().map(lex_name),
            kind,
            optional: p.optional,
            default: p.default(),
            outer_topic: false,
            ty: p.ty.as_ref(),
            constraint: p.constraint(),
            value: p.value(),
            sub_sig: p.sub_sig(),
            sigil: p.var.as_ref().map(|v| sigil_char(v.sigil)).unwrap_or('$'),
            writable: param_writable(p),
            rw: param_rw(p),
            span: p.span,
        });
    }
    Ok(out)
}

fn simple_param(name: String, span: Span) -> ParamSpec<'static> {
    ParamSpec {
        name: Some(name),
        kind: PKind::Pos,
        optional: false,
        default: None,
        outer_topic: false,
        ty: None,
        constraint: None,
        value: None,
        sub_sig: None,
        sigil: '$',
        writable: true,
        rw: false,
        span,
    }
}

/// True for a parameter with `is rw`.
pub(crate) fn param_rw(p: &Param) -> bool {
    p.traits.iter().any(|t| {
        t.verb == TraitVerb::Is && t.ty.as_ref().map(|ty| &*ty.name == "rw").unwrap_or(false)
    })
}

/// True for a parameter with `is rw` or `is copy`.
pub(crate) fn param_writable(p: &Param) -> bool {
    p.traits.iter().any(|t| {
        t.verb == TraitVerb::Is
            && t.ty
                .as_ref()
                .map(|ty| matches!(&*ty.name, "rw" | "copy"))
                .unwrap_or(false)
    })
}

/// The type a declaration gives the `$` variable `name`, when stores into
/// it are checked (`my Int $x`, `my (int8 $a, $b)`, `my int8 ($a, $b)`);
/// the same rule as `var_decl` and `list_decl`.
fn decl_scalar_type<'a>(d: &'a VarDecl, name: &str) -> Option<&'a str> {
    if !name.starts_with('$') {
        return None;
    }
    let ty = match &d.target {
        DeclTarget::Var(_) => d.ty.as_ref(),
        DeclTarget::List(sig) => sig
            .params
            .iter()
            .find(|p| p.var.as_ref().is_some_and(|v| lex_name(v) == name))
            .and_then(|p| p.ty.as_ref().or(d.ty.as_ref())),
    }?;
    (!ty.capture && &*ty.name != "Any" && &*ty.name != "Mu").then_some(&*ty.name)
}

fn decl_names(d: &VarDecl) -> Vec<(String, u32, Span)> {
    match &d.target {
        DeclTarget::Var(v) => alloc::vec![(lex_name(v), v.span.start, v.span)],
        DeclTarget::List(sig) => sig
            .params
            .iter()
            .filter_map(|p| p.var.as_ref().map(|v| (lex_name(v), v.span.start, v.span)))
            .collect(),
    }
}

/// The name of a hidden (unexported) image global for `what` of variable
/// `name` declared at source offset `key` (unique within the unit).
fn hidden_name(what: &str, name: &str, key: u32) -> String {
    let mut s = String::from("!");
    s.push_str(what);
    s.push(':');
    s.push_str(name);
    s.push(':');
    bytecode::verify::push_u32(&mut s, key);
    s
}

/// The first global an evaluation image defines that the program would
/// need (not a hidden `!` or metadata `?` one): `$q` for `constant C = do
/// { our $q = 1; 2 }`.
fn defined_global(image: &[u8]) -> Option<String> {
    let view = bytecode::Image::from_bytes(image).ok()?;
    (0..view.global_count()).find_map(|i| {
        let g = view.global(i);
        (g.flags & global::DEFINE != 0 && !g.name.starts_with(['!', '?']))
            .then(|| String::from(g.name))
    })
}

/// The initialiser of constant `name` wrapped in its sigil's coercion
/// (ADR 0016 D4): `&__const-positional` for `@`, `&__const-associative`
/// for `%`; `None` for `$` and sigilless constants (no coercion).
fn coerced_init(name: &str, init: &Expr) -> Option<Expr> {
    let sub = match name.as_bytes().first() {
        Some(b'@') => "__const-positional",
        Some(b'%') => "__const-associative",
        _ => return None,
    };
    Some(Expr {
        kind: ExprKind::Call {
            name: sub.into(),
            args: alloc::vec![Arg::Pos(init.clone())],
        },
        span: init.span,
    })
}

/// The expression compile-time code evaluates for constant `name`: the
/// initialiser coerced for its sigil, made eager by `&__const-prep` (ADR
/// 0016 D6: pending finite lazy lists are reified, so they can be stored).
fn evaluated_init(name: &str, init: &Expr) -> Expr {
    let e = coerced_init(name, init).unwrap_or_else(|| init.clone());
    let span = e.span;
    Expr {
        kind: ExprKind::Call {
            name: "__const-prep".into(),
            args: alloc::vec![Arg::Pos(e)],
        },
        span,
    }
}

/// Narrowness score of a multi candidate (higher is tried first).
fn narrowness(sig: Option<&Signature>) -> i32 {
    let Some(sig) = sig else { return 0 };
    let mut s = 0;
    for p in &sig.params {
        if p.value().is_some() {
            s += 3;
        } else if let Some(t) = &p.ty {
            if &*t.name != "Any" && &*t.name != "Mu" {
                s += 2;
            }
        } else if p
            .var
            .as_ref()
            .map(|v| v.sigil != Sigil::Scalar)
            .unwrap_or(false)
        {
            s += 1;
        }
        if p.constraint().is_some() {
            s += 1;
        }
    }
    s
}

impl Compiler<'_> {
    // ---- block entry ----------------------------------------------------------

    /// Declares (and allocates registers for) everything declared directly
    /// in `stmts`; hoists top-level subs. The block's `use` statements come
    /// first: their imports apply to the whole block (ADR 0013).
    pub(crate) fn declare_block_decls(&mut self, stmts: &[Stmt]) -> CResult<()> {
        self.block_uses(stmts)?;
        let decls = scan::block_decls(stmts);
        if self.eval.is_some() && self.at_top() {
            self.note_top_decls(stmts, &decls);
        }
        // Multi candidates (and protos) are grouped per name.
        let mut multis: Vec<(String, Vec<&RoutineDecl>)> = Vec::new();
        let mut protos: Vec<&RoutineDecl> = Vec::new();
        let mut hoisted: Vec<(u16, &RoutineDecl)> = Vec::new();
        for d in &decls {
            match d {
                BlockDecl::Var(vd) => self.predeclare_var(vd)?,
                BlockDecl::Package(p)
                    if matches!(p.kind, PackageKind::Module | PackageKind::Package)
                        && !p.unit =>
                {
                    self.predeclare_package(p)?;
                }
                BlockDecl::Package(p) => {
                    if let Some(n) = &p.name {
                        if matches!(p.kind, PackageKind::Class | PackageKind::Role)
                            && !self.is_augment(&n.name)
                        {
                            let name = String::from(&*n.name);
                            self.check_redeclare(&name, n.span)?;
                            let tags = export_tags(&p.traits)
                                .map_err(|m| CompileError::at(n.span, m))?;
                            let our = p.scope != Some(Scope::My);
                            let explicit = p.scope == Some(Scope::Our);
                            // A class of a module is the global
                            // `Module::Name` (`use Module` aliases the
                            // short name), so it never clashes with a
                            // program's own class.
                            let package_level =
                                self.at_top() || (self.module.is_some() && our) || tags.is_some();
                            match package_level {
                                true => match self.sym_globals(
                                    &name,
                                    our,
                                    explicit,
                                    tags.as_deref(),
                                    true,
                                    n.span,
                                )? {
                                    Some((g, names)) => {
                                        self.declare(&name, Loc::Global(g));
                                        self.record_info(
                                            &names,
                                            crate::SymInfo::Class(crate::ClassInfo(None)),
                                        );
                                        self.class_globals.push((name.clone(), names));
                                    }
                                    None => {
                                        let r = self.alloc(n.span)?;
                                        self.f().prealloc.insert(n.span.start, r);
                                        self.declare(&name, Loc::Reg(r));
                                    }
                                },
                                false => {
                                    let r = self.alloc(n.span)?;
                                    self.f().prealloc.insert(n.span.start, r);
                                    self.declare(&name, Loc::Reg(r));
                                }
                            }
                        }
                    }
                }
                BlockDecl::Routine(r) => {
                    if r.kind != RoutineKind::Sub {
                        if export_tags(&r.traits).ok().flatten().is_some() {
                            let span = r.name.as_ref().map(|n| n.span).unwrap_or(self.span);
                            return Err(CompileError::at(
                                span,
                                "is export on a method is not supported yet (PROFILE.md: Later); export a sub",
                            ));
                        }
                        continue;
                    }
                    let n = r.name.as_ref().expect("named");
                    let mut name = String::from("&");
                    name.push_str(&n.name);
                    if r.multi == Multi::Multi {
                        match multis.iter_mut().find(|(m, _)| *m == name) {
                            Some((_, v)) => v.push(r),
                            None => multis.push((name, alloc::vec![*r])),
                        }
                        continue;
                    }
                    if r.multi == Multi::Proto {
                        protos.push(r);
                        continue;
                    }
                    self.check_redeclare(&name, n.span)?;
                    let rw: Vec<usize> = r
                        .sig
                        .as_ref()
                        .map(|s| {
                            s.params
                                .iter()
                                .filter(|p| p.kind == ParamKind::Positional)
                                .enumerate()
                                .filter(|(_, p)| param_rw(p))
                                .map(|(i, _)| i)
                                .collect()
                        })
                        .unwrap_or_default();
                    if rw.is_empty() {
                        self.rw_subs.remove(&name);
                    } else {
                        self.rw_subs.insert(name.clone(), rw.clone());
                    }
                    if let Some((g, names)) = self.predeclare_sub(&name, r)? {
                        self.record_info(&names, crate::SymInfo::Sub { rw, multi: false });
                        hoisted.push((g, *r));
                    }
                }
            }
        }
        // Every name is declared before any hoisted body is compiled, so
        // subs may call each other regardless of order.
        let mut multi_locs = Vec::new();
        for (name, cands) in &multis {
            let proto = protos
                .iter()
                .find(|p| p.name.as_ref().is_some_and(|n| *n.name == name[1..]));
            multi_locs.push(self.declare_multi_name(name, cands, proto.copied())?);
        }
        for (g, r) in hoisted {
            self.hoist_sub(g, r)?;
        }
        for ((name, cands), loc) in multis.iter().zip(multi_locs) {
            self.declare_multi(name, cands, loc)?;
        }
        Ok(())
    }

    /// Reserves the globals of the `our` symbols (subs, variables, classes
    /// and roles) of a nested `module`/`package` block, and of the
    /// packages inside it, before any hoisted sub body of the enclosing
    /// block is compiled: those bodies may call `Outer::f()` although the
    /// package's statement comes later. The package's own compile defines
    /// the names and takes the reserved slots over
    /// ([`Compiler::define_global`]).
    fn predeclare_package(&mut self, p: &PackageDecl) -> CResult<()> {
        let Some(n) = &p.name else { return Ok(()) };
        let saved = self.module.clone();
        self.module = Some(self.qualified(&n.name));
        let r = self.predeclare_package_body(&p.body.stmts, n.span);
        self.module = saved;
        r
    }

    fn predeclare_package_body(&mut self, stmts: &[Stmt], span: Span) -> CResult<()> {
        for d in scan::block_decls(stmts) {
            let names: Vec<String> = match d {
                BlockDecl::Routine(r)
                    if r.kind == RoutineKind::Sub
                        && r.scope == Some(Scope::Our)
                        && matches!(r.multi, Multi::None | Multi::Only) =>
                {
                    let Some(n) = &r.name else { continue };
                    let mut s = String::from("&");
                    s.push_str(&n.name);
                    alloc::vec![s]
                }
                BlockDecl::Var(vd) if vd.scope == Scope::Our && !vd.constant => {
                    decl_names(vd).into_iter().map(|(n, _, _)| n).collect()
                }
                BlockDecl::Package(p)
                    if matches!(p.kind, PackageKind::Module | PackageKind::Package)
                        && !p.unit =>
                {
                    self.predeclare_package(p)?;
                    continue;
                }
                BlockDecl::Package(p)
                    if matches!(p.kind, PackageKind::Class | PackageKind::Role)
                        && !p.unit
                        && p.scope != Some(Scope::My) =>
                {
                    let Some(n) = &p.name else { continue };
                    alloc::vec![String::from(&*n.name)]
                }
                _ => continue,
            };
            for name in names {
                let q = self.qualified(&name);
                if self.is_predeclared(&q) || self.unit_defs.contains_key(&q) {
                    continue;
                }
                let i = self
                    .b
                    .add_global(&q, global::DEFINE | global::EXPORT)
                    .map_err(|e| CompileError::at(span, e.as_str()))?;
                self.imports.insert(q.clone(), i);
                self.defined.insert(q.clone());
                self.predeclared.push((q, i));
            }
        }
        Ok(())
    }

    /// Every reserved nested-package global was defined by its package
    /// (checked at the end of a unit).
    pub(crate) fn check_predeclared(&self, span: Span) -> CResult<()> {
        match self.predeclared.first().map(|(n, _)| n) {
            None => Ok(()),
            Some(n) => {
                let mut m = String::from("Internal: the package symbol ");
                m.push_str(n);
                m.push_str(" was reserved but never declared");
                Err(CompileError::at(span, m))
            }
        }
    }

    fn is_augment(&self, name: &str) -> bool {
        self.kind == UnitKind::Library
            && self.env.knows(name)
            && self.module.is_none()
            && self.unit_module.is_none()
    }

    fn predeclare_var(&mut self, vd: &VarDecl) -> CResult<()> {
        if vd.scope == Scope::Has {
            return Ok(());
        }
        let tags = export_tags(&vd.traits).map_err(|m| CompileError::at(self.span, m))?;
        for (name, key, span) in decl_names(vd) {
            self.check_redeclare(&name, span)?;
            if vd.constant {
                if self.at_top() || tags.is_some() {
                    // Top-level constants are declared before any hoisted
                    // sub body is compiled, so subs can use them.
                    self.predeclare_constant(vd, &name, key, tags.as_deref(), span)?;
                }
                // Others are declared where they are (`constant`).
                continue;
            }
            match vd.scope {
                Scope::Our => {
                    let (g, _) = self
                        .sym_globals(&name, true, true, tags.as_deref(), false, span)?
                        .expect("an our variable is a global");
                    self.declare(&name, Loc::Global(g));
                }
                Scope::State if !self.at_top() && self.fr().kind == FuncKind::Main => {
                    if tags.is_some() {
                        return Err(CompileError::at(span, "Can't apply trait 'is export' on a my scoped variable. Only our scoped variables are supported."));
                    }
                    // A `state` variable in a block of the mainline: the
                    // mainline runs once, so a hidden global (initialised
                    // once, see `main_state_decl`) has the same semantics.
                    let g = self.define_global(&hidden_name("state", &name, key), false, span)?;
                    self.declare(&name, Loc::Global(g));
                }
                Scope::My | Scope::State | Scope::Anon => {
                    if tags.is_some() {
                        return Err(CompileError::at(span, "Can't apply trait 'is export' on a my scoped variable. Only our scoped variables are supported."));
                    }
                    if self.at_top() {
                        let (g, _) = self
                            .sym_globals(&name, false, false, None, false, span)?
                            .expect("a top-level variable is a global");
                        self.declare(&name, Loc::Global(g));
                    } else {
                        let r = self.alloc(span)?;
                        self.f().prealloc.insert(key, r);
                        let state = vd.scope == Scope::State;
                        if state {
                            self.declare(&name, Loc::Boxed(r));
                        } else if self.fr().boxed.contains(&name) {
                            self.load_any(r, span)?;
                            self.emit_abc(Op::NewBox, r, r, 0);
                            self.declare(&name, Loc::Boxed(r));
                        } else {
                            self.declare(&name, Loc::Reg(r));
                        }
                    }
                }
                Scope::Has => {}
            }
            // The declared type is known from here on, before any hoisted
            // sub body is compiled: `my uint8 $a; sub h { $a += 300 }`
            // must wrap in `h` too (var_decl records it again).
            if let Some(ty) = decl_scalar_type(vd, &name) {
                self.set_declared_type(&name, ty);
            }
        }
        Ok(())
    }

    /// The global name of an `our`/exported symbol inside a package
    /// (`&Foo::Bar::baz`, `Foo::Bar::Point`). A name whose first part is
    /// the first part of the package (`Foo::Error` inside `Foo`) is taken
    /// as written, as Rakudo finds the outer package by that name.
    pub(crate) fn qualified(&self, name: &str) -> String {
        match &self.module {
            Some(m) => {
                let (sigil, rest) = match name.chars().next() {
                    Some(c) if "$@%&".contains(c) => (&name[..1], &name[1..]),
                    _ => ("", name),
                };
                let first = m.split("::").next().unwrap_or(m);
                if rest == first
                    || (rest.starts_with(first) && rest[first.len()..].starts_with("::"))
                {
                    return String::from(name);
                }
                let mut s = String::from(sigil);
                s.push_str(m);
                s.push_str("::");
                s.push_str(rest);
                s
            }
            None => String::from(name),
        }
    }

    /// Declares a named sub; package-level subs (top-level, `our` or
    /// exported) become globals and are hoisted (the caller compiles them
    /// once every name is declared).
    fn predeclare_sub(&mut self, name: &str, r: &RoutineDecl) -> CResult<Option<(u16, Vec<String>)>> {
        let n = r.name.as_ref().expect("named");
        let tags = export_tags(&r.traits).map_err(|m| CompileError::at(n.span, m))?;
        let our = r.scope == Some(Scope::Our);
        if self.at_top() || our || tags.is_some() {
            if let Some((g, names)) =
                self.sym_globals(name, our, our, tags.as_deref(), true, n.span)?
            {
                self.declare(name, Loc::Global(g));
                self.f().prealloc.insert(n.span.start, u8::MAX);
                if tags.is_some() {
                    self.operator_meta(&name[1..], &r.traits, n.span)?;
                }
                return Ok(Some((g, names)));
            }
        }
        let reg = self.alloc(n.span)?;
        self.f().prealloc.insert(n.span.start, reg);
        if self.fr().boxed.contains(name) {
            self.load_any(reg, n.span)?;
            self.emit_abc(Op::NewBox, reg, reg, 0);
            self.declare(name, Loc::Boxed(reg));
        } else {
            self.declare(name, Loc::Reg(reg));
        }
        Ok(None)
    }

    /// Compiles a hoisted top-level sub into its global.
    fn hoist_sub(&mut self, g: u16, r: &RoutineDecl) -> CResult<()> {
        let span = r.name.as_ref().map(|n| n.span).unwrap_or(self.span);
        let code = self.compile_routine(r)?;
        let t = self.alloc(span)?;
        let k = self.kconst(code, span)?;
        self.emit_abx(Op::Closure, t, k);
        self.set_global(t, g);
        self.release(t as u16);
        Ok(())
    }

    /// Declares a multi sub: compiles every candidate and a matcher for
    /// each (same signature, body `True`), and binds the name to a
    /// dispatcher that tries them narrowest first (prelude
    /// `&__multi-dispatch`). `is export` on the proto or on any candidate
    /// exports the dispatcher under the union of their tags.
    fn declare_multi_name(
        &mut self,
        name: &str,
        cands: &[&RoutineDecl],
        proto: Option<&RoutineDecl>,
    ) -> CResult<Loc> {
        let span = cands[0].name.as_ref().map(|n| n.span).unwrap_or(self.span);
        self.check_redeclare(name, span)?;
        let mut tags: Option<Vec<String>> = None;
        let mut our = false;
        for r in cands.iter().copied().chain(proto) {
            if let Some(t) = export_tags(&r.traits).map_err(|m| CompileError::at(span, m))? {
                let v = tags.get_or_insert_with(Vec::new);
                v.extend(t);
                v.sort();
                v.dedup();
            }
            our |= r.scope == Some(Scope::Our);
        }
        let global = if self.at_top() || our || tags.is_some() {
            self.sym_globals(name, our, our, tags.as_deref(), true, span)?
        } else {
            None
        };
        let loc = match global {
            Some((g, names)) => {
                self.record_info(
                    &names,
                    crate::SymInfo::Sub {
                        rw: Vec::new(),
                        multi: true,
                    },
                );
                Loc::Global(g)
            }
            None => {
                let r = self.alloc(span)?;
                self.load_any(r, span)?;
                self.emit_abc(Op::NewBox, r, r, 0);
                Loc::Boxed(r)
            }
        };
        self.declare(name, loc);
        Ok(loc)
    }

    fn declare_multi(&mut self, name: &str, cands: &[&RoutineDecl], loc: Loc) -> CResult<()> {
        let span = cands[0].name.as_ref().map(|n| n.span).unwrap_or(self.span);
        let mut order: Vec<&RoutineDecl> = cands.to_vec();
        order.sort_by_key(|r| -narrowness(r.sig.as_deref()));
        let mark = self.mark();
        let n = order.len();
        let cand_regs = self.alloc_n(n, span)?;
        let match_regs = self.alloc_n(n, span)?;
        let true_body = [Stmt {
            kind: StmtKind::Expr(Expr {
                kind: ExprKind::Ident("True".into()),
                span,
            }),
            labels: Vec::new(),
            span,
        }];
        for (i, r) in order.iter().enumerate() {
            let code = self.compile_routine(r)?;
            let k = self.kconst(code, span)?;
            self.emit_abx(Op::Closure, cand_regs + i as u8, k);
            let mcode = self.compile_function(
                FuncKind::Routine,
                Some(String::from("matcher")),
                r.sig.as_deref(),
                &r.body.placeholders,
                false,
                Body::Stmts(&true_body),
                span,
            )?;
            let k = self.kconst(mcode, span)?;
            self.emit_abx(Op::Closure, match_regs + i as u8, k);
        }
        let lists = self.alloc_n(2, span)?;
        self.emit_abc(Op::NewList, lists, cand_regs, n as u8);
        self.emit_abc(Op::NewList, lists + 1, match_regs, n as u8);
        // The dispatcher: sub (**@pos, *%named) { __multi-dispatch(cands,
        // matchers, @pos, %named, name) }.
        let disp = self.alloc(span)?;
        let base = self.alloc_n(3, span)?;
        self.load_global(base, "&__multi-new", span)?;
        self.emit_abc(Op::Move, base + 1, lists, 0);
        self.emit_abc(Op::Move, base + 2, lists + 1, 0);
        let nm = self.alloc(span)?;
        self.load_str(nm, &name[1..], span)?;
        self.emit_abc(Op::Call, base, 3, 0);
        self.emit_abc(Op::Move, disp, base, 0);
        self.store_loc(loc, disp, span)?;
        self.release(mark);
        // Mark the candidates as already compiled.
        for r in cands {
            if let Some(n) = &r.name {
                self.f().prealloc.insert(n.span.start, u8::MAX);
            }
        }
        Ok(())
    }

    /// Declares `name` bound to the value already in register `r` (loop
    /// and pointy-block parameters); boxes it when needed.
    pub(crate) fn declare_local_value(&mut self, name: &str, r: Reg, span: Span) -> CResult<()> {
        if self.fr().boxed.contains(name) {
            let b = self.alloc(span)?;
            self.emit_abc(Op::NewBox, b, r, 0);
            self.declare(name, Loc::Boxed(b));
        } else {
            self.declare(name, Loc::Reg(r));
        }
        Ok(())
    }

    // ---- variables ---------------------------------------------------------------

    fn decl_loc(&mut self, name: &str, key: u32, span: Span) -> CResult<Loc> {
        if let Some(&r) = self.fr().prealloc.get(&key) {
            if let Some(loc) = self.find_local(name) {
                return Ok(loc);
            }
            return Ok(Loc::Reg(r));
        }
        match self.resolve(name) {
            Some(l) => Ok(l),
            None => {
                // Declared outside a pre-scanned block (e.g. in a statement
                // modifier): allocate now.
                let r = self.alloc(span)?;
                self.declare(name, Loc::Reg(r));
                Ok(Loc::Reg(r))
            }
        }
    }

    fn find_local(&self, name: &str) -> Option<Loc> {
        for s in self.fr().scopes.iter().rev() {
            // Imported names are not declarations of the scope.
            if let Some((_, l)) = s
                .vars
                .iter()
                .rev()
                .find(|(n, l)| n == name && !matches!(l, Loc::Import(_)))
            {
                return Some(*l);
            }
        }
        None
    }

    /// The initial value of a declared variable without initialiser.
    fn default_value(
        &mut self,
        sigil: char,
        ty: Option<&TypeRef>,
        dest: Reg,
        span: Span,
    ) -> CResult<()> {
        match sigil {
            '@' => {
                self.emit_abc(Op::NewArray, dest, 0, 0);
            }
            '%' => {
                self.emit_abc(Op::NewHash, dest, 0, 0);
            }
            _ => match ty {
                Some(t) => {
                    if let Some(code) = crate::native::native_code(&t.name, span)? {
                        // Natives have no undefined value (ADR 0011).
                        self.load_native_default(code, dest, span)?;
                    } else if &*t.name == "str" {
                        self.load_str(dest, "", span)?;
                    } else {
                        self.type_name(&t.name, Some(dest), span)?;
                    }
                }
                None => self.load_any(dest, span)?,
            },
        }
        Ok(())
    }

    pub(crate) fn var_decl(&mut self, d: &VarDecl, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        if d.scope == Scope::Has {
            return self.attribute(d, dest, span);
        }
        if d.constant {
            return self.constant(d, dest, span);
        }
        if let DeclTarget::List(sig) = &d.target {
            return self.list_decl(d, sig, dest, span);
        }
        let DeclTarget::Var(v) = &d.target else {
            unreachable!()
        };
        let name = lex_name(v);
        let sigil = sigil_char(v.sigil);
        self.check_native_decl(d, &name, sigil, span)?;
        let loc = self.decl_loc(&name, v.span.start, span)?;
        if let Some(t) = &d.ty {
            if sigil == '$' && !t.capture && &*t.name != "Any" && &*t.name != "Mu" {
                self.set_declared_type(&name, &t.name);
            }
        }
        let dst = self.target(dest, span)?;
        if d.scope == Scope::State {
            match loc {
                Loc::Global(g) if !self.at_top() => {
                    return self.main_state_decl(d, &name, v.span.start, sigil, g, dst, span)
                }
                Loc::Global(_) => {}
                _ => return self.state_decl(d, &name, sigil, loc, dst, span),
            }
        }
        let v = self.alloc(span)?;
        self.decl_init(d, sigil, v, span)?;
        if let Loc::Boxed(r) = loc {
            self.emit_abc(Op::SetBox, r, v, 0);
        } else {
            self.store_loc(loc, v, span)?;
        }
        self.emit_abc(Op::Move, dst, v, 0);
        Ok(dst)
    }

    /// Computes a declaration's initial value into `v`.
    fn decl_init(&mut self, d: &VarDecl, sigil: char, v: Reg, span: Span) -> CResult<()> {
        match &d.init {
            None => self.default_value(sigil, d.ty.as_ref(), v, span)?,
            Some(VarInit::Assign(x)) => match sigil {
                '@' | '%' => {
                    let t = self.alloc(span)?;
                    self.list_elem(x, t)?;
                    self.default_value(sigil, None, v, span)?;
                    self.emit_abc(Op::Store, v, t, 0);
                }
                '$' => {
                    if let (Some(t), DeclTarget::Var(var)) = (&d.ty, &d.target) {
                        if let Some(code) = bytecode::op::native::from_name(&t.name) {
                            self.check_native_literal(code, x, &lex_name(var), span)?;
                        }
                    }
                    self.expr_to(x, v)?;
                    if let (Some(t), DeclTarget::Var(var)) = (&d.ty, &d.target) {
                        if !t.capture && &*t.name != "Any" && &*t.name != "Mu" {
                            let n = lex_name(var);
                            self.emit_type_assign(v, &t.name, &n, span)?;
                        }
                    }
                    self.emit_abc(Op::ItemAssign, v, v, 0);
                }
                _ => self.expr_to(x, v)?,
            },
            Some(VarInit::Bind(x)) => self.expr_to(x, v)?,
            Some(VarInit::DotAssign(x)) => {
                // `my Foo $x .= new(...)`: call on the declared type.
                let ExprKind::MethodCall(m) = &x.kind else {
                    return Err(CompileError::at(span, "bad .= initialiser"));
                };
                let ty = d.ty.as_ref().ok_or_else(|| {
                    CompileError::at(span, ".= initialiser needs a declared type")
                })?;
                let inv = Expr {
                    kind: ExprKind::Ident(ty.name.clone()),
                    span,
                };
                let mut m2 = (**m).clone();
                m2.invocant = Some(inv);
                m2.mutate = false;
                self.method_call(&m2, Some(v), span)?;
            }
        }
        Ok(())
    }

    /// A `state` variable in a block of the mainline (hidden global `g`):
    /// initialised the first time the declaration runs, guarded by a
    /// second hidden global.
    #[allow(clippy::too_many_arguments)]
    fn main_state_decl(
        &mut self,
        d: &VarDecl,
        name: &str,
        key: u32,
        sigil: char,
        g: u16,
        dst: Reg,
        span: Span,
    ) -> CResult<Reg> {
        let guard = self.define_global(&hidden_name("state-init", name, key), false, span)?;
        let t = self.alloc(span)?;
        self.emit_abx(Op::GetGlobal, t, guard);
        let done = self.jump(Op::JmpTrue, t);
        self.load_bool(t, true);
        self.emit_abx(Op::SetGlobal, t, guard);
        let v = self.alloc(span)?;
        self.decl_init(d, sigil, v, span)?;
        self.emit_abx(Op::SetGlobal, v, g);
        self.patch_here(done)?;
        self.emit_abx(Op::GetGlobal, dst, g);
        Ok(dst)
    }

    fn state_decl(
        &mut self,
        d: &VarDecl,
        name: &str,
        sigil: char,
        loc: Loc,
        dst: Reg,
        span: Span,
    ) -> CResult<Reg> {
        let Loc::Boxed(r) = loc else {
            return Err(CompileError::at(span, "internal: state variable location"));
        };
        let _ = name;
        if self.fr().kind == FuncKind::Main {
            return Err(CompileError::at(span, "internal: state in main"));
        }
        let s = self.f().nstates;
        self.f().nstates += 1;
        self.emit_abc(Op::GetState, r, s as u8, 0);
        let done = self.jump(Op::JmpNotEmpty, r);
        let v = self.alloc(span)?;
        self.decl_init(d, sigil, v, span)?;
        self.emit_abc(Op::NewBox, r, v, 0);
        self.emit_abc(Op::SetState, r, s as u8, 0);
        self.patch_here(done)?;
        self.emit_abc(Op::GetBox, dst, r, 0);
        Ok(dst)
    }

    /// `my ($a, $b) = ...`
    fn list_decl(
        &mut self,
        d: &VarDecl,
        sig: &Signature,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let dst = self.target(dest, span)?;
        let tmp = self.alloc(span)?;
        self.emit_abc(Op::NewArray, tmp, 0, 0);
        if let Some(VarInit::Assign(x) | VarInit::Bind(x)) = &d.init {
            let v = self.alloc(span)?;
            self.list_elem(x, v)?;
            self.emit_abc(Op::Store, tmp, v, 0);
        }
        for (i, p) in sig.params.iter().enumerate() {
            let Some(var) = &p.var else { continue };
            let name = lex_name(var);
            let loc = self.decl_loc(&name, var.span.start, span)?;
            // `my (int8 $a, $b)` or `my int8 ($a, $b)`.
            let ty = p.ty.as_ref().or(d.ty.as_ref());
            let typed = ty.filter(|t| {
                var.sigil == Sigil::Scalar && !t.capture && &*t.name != "Any" && &*t.name != "Mu"
            });
            if let Some(t) = typed {
                crate::native::reject_native_args(t)?;
                if crate::native::native_code(&t.name, span)?.is_some() && d.scope == Scope::Our {
                    return Err(CompileError::at(
                        span,
                        "Native variables cannot be 'our' (use my)",
                    ));
                }
                self.set_declared_type(&name, &t.name);
            }
            let x = self.alloc(span)?;
            let k = self.alloc(span)?;
            self.load_int(k, i as i64, span)?;
            match var.sigil {
                Sigil::Array | Sigil::Hash => {
                    let rest = self.alloc_n(2, span)?;
                    self.emit_abc(Op::Move, rest, tmp, 0);
                    self.emit_abc(Op::Move, rest + 1, k, 0);
                    self.emit_ext(op::abc(Op::CallMethod, rest, 1, 0), "__rest-from", span)?;
                    self.default_value(sigil_char(var.sigil), None, x, span)?;
                    self.emit_abc(Op::Store, x, rest, 0);
                }
                _ => {
                    self.emit_abc(Op::Index, x, tmp, k);
                    if let Some(t) = typed {
                        if d.init.is_some() {
                            self.emit_type_assign(x, &t.name, &name, span)?;
                        } else {
                            self.default_value('$', Some(t), x, span)?;
                        }
                    }
                }
            }
            if let Loc::Boxed(r) = loc {
                self.emit_abc(Op::SetBox, r, x, 0);
            } else {
                self.store_loc(loc, x, span)?;
            }
        }
        self.emit_abc(Op::Move, dst, tmp, 0);
        Ok(dst)
    }

    /// The compile-time value of the initialiser of constant `name`
    /// (folded, a literal, or run through the evaluator), if it has one.
    /// An `@` or `%` constant's value is coerced (ADR 0016 D4); a container
    /// is a [`ConstVal::Word`] of this image (D7).
    #[inline(never)]
    fn constant_value(
        &mut self,
        name: &str,
        init: &Expr,
        site: u32,
        span: Span,
    ) -> CResult<Option<ConstVal>> {
        if !name.starts_with(['@', '%']) {
            if let Some(v) = self.fold(init).or_else(|| self.const_literal(init)) {
                return Ok(Some(v));
            }
        }
        if self.eval.is_none() {
            return Ok(None);
        }
        let stmt = Stmt {
            kind: StmtKind::Expr(evaluated_init(name, init)),
            labels: Vec::new(),
            span,
        };
        match self.evaluate(core::slice::from_ref(&stmt), site, span)? {
            Ok(v) => Ok(Some(v)),
            Err(why) => {
                // `--disasm` says why (ADR 0016 D6).
                let mut note = String::from("constant ");
                note.push_str(name);
                note.push_str(" at run time: ");
                note.push_str(&why);
                if let Some(ev) = self.eval.as_deref_mut() {
                    ev.note(&note);
                }
                Ok(None)
            }
        }
    }

    /// Declares a compile-time constant `name` with value `c`; `false` if
    /// the value has no constant-table form. A mutable container (an Array
    /// or Hash, ADR 0016 D5) is not declared here (see
    /// [`mutable_constant`](Self::mutable_constant)).
    fn declare_constval(&mut self, name: &str, c: &ConstVal, span: Span) -> CResult<bool> {
        if c.is_mutable() {
            return Ok(false);
        }
        let Some(w) = self.const_word_checked(c, span)? else {
            return Ok(false);
        };
        let k = self.kconst(w, span)?;
        self.declare_constant(name, Loc::Const(k));
        self.consts.insert(String::from(name), c.clone());
        if let Some(bare) = name.strip_prefix('$') {
            self.consts.insert(String::from(bare), c.clone());
        }
        Ok(true)
    }

    /// Emits `dst = &__const-copy(word)`: the heap copy of a mutable
    /// container constant (its Arrays and Hashes, and the Lists, Maps and
    /// Pairs on the way to them; ADR 0016 D5).
    fn emit_const_copy(&mut self, word: u32, dst: Reg, span: Span) -> CResult<()> {
        let Some(f) = self.resolve("&__const-copy") else {
            return Err(CompileError::at(
                span,
                "Internal: the runtime does not provide '&__const-copy'",
            ));
        };
        let base = self.alloc_n(2, span)?;
        self.load_loc(f, Some(base), span)?;
        let k = self.kconst(word, span)?;
        self.emit_abx(Op::LoadK, base + 1, k);
        self.at(span);
        self.emit_abc(Op::Call, base, 1, 0);
        self.emit_abc(Op::Move, dst, base, 0);
        self.release(base as u16);
        Ok(())
    }

    /// A constant whose value holds an Array or a Hash (ADR 0016 D5): its
    /// content is in the image, and a global holds the one heap copy the
    /// program uses. At the top (the declaration pre-pass) the global is
    /// the constant's own (`our`, exported, a REPL line's) and is set at
    /// the start of the unit's main code; inside a block or a routine it
    /// is hidden and set the first time the declaration runs. Returns the
    /// global.
    fn mutable_constant(
        &mut self,
        name: &str,
        c: &ConstVal,
        key: u32,
        top: Option<(bool, Option<&[String]>)>,
        span: Span,
    ) -> CResult<u16> {
        let word = self.const_word_checked(c, span)?.unwrap_or(0);
        let what = self.mutable_kind(c);
        self.mutable_consts.push((String::from(name), what));
        let t = self.alloc(span)?;
        let g = match top {
            Some((our, tags)) => {
                let globals = self.sym_globals(name, our, false, tags, false, span)?;
                let (g, names) = match globals {
                    Some(x) => x,
                    None => {
                        let n = hidden_name("const", name, key);
                        let g = self.define_global(&n, false, span)?;
                        (g, alloc::vec![n])
                    }
                };
                self.record_info(&names, crate::SymInfo::Const(ConstVal::Runtime));
                self.emit_const_copy(word, t, span)?;
                self.set_global(t, g);
                g
            }
            None => {
                let g = self.define_global(&hidden_name("const", name, key), false, span)?;
                let guard =
                    self.define_global(&hidden_name("const-init", name, key), false, span)?;
                self.emit_abx(Op::GetGlobal, t, guard);
                let done = self.jump(Op::JmpTrue, t);
                self.emit_const_copy(word, t, span)?;
                self.emit_abx(Op::SetGlobal, t, g);
                self.load_bool(t, true);
                self.emit_abx(Op::SetGlobal, t, guard);
                self.patch_here(done)?;
                g
            }
        };
        self.release(t as u16);
        self.declare_constant(name, Loc::Global(g));
        Ok(g)
    }

    /// Pre-pass part of a top-level `constant`: computes and declares it
    /// (or defines its global, for a value only known at run time).
    fn predeclare_constant(
        &mut self,
        d: &VarDecl,
        name: &str,
        key: u32,
        tags: Option<&[String]>,
        span: Span,
    ) -> CResult<()> {
        let Some(VarInit::Assign(x) | VarInit::Bind(x)) = &d.init else {
            return Ok(());
        };
        let our = d.scope == Scope::Our;
        if let Some(c) = self.constant_value(name, x, key, span)? {
            if c.is_mutable() {
                self.mutable_constant(name, &c, key, Some((our, tags)), span)?;
                self.early_consts.insert(key, Some(c));
                return Ok(());
            }
            if self.declare_constval(name, &c, span)? {
                // A module's `our` or exported constant, or a REPL line's,
                // also gets its globals (qualified access, importers, later
                // lines, the board).
                self.constant_globals(name, &c, our, tags, span)?;
                self.early_consts.insert(key, Some(c));
                return Ok(());
            }
        }
        let (g, names) = match self.sym_globals(name, our, false, tags, false, span)? {
            Some(x) => x,
            None => return Ok(()),
        };
        if self.kind == UnitKind::Repl {
            // Later lines know the name is a constant (never itemized).
            self.record_info(&names, crate::SymInfo::Const(ConstVal::Runtime));
        }
        self.declare_constant(name, Loc::Global(g));
        self.early_consts.insert(key, None);
        Ok(())
    }

    /// Evaluates a constant's initialiser at run time into `dst`, coerced
    /// for its sigil (ADR 0016 D4).
    #[inline(never)]
    fn constant_init(&mut self, name: &str, init: &Expr, dst: Reg) -> CResult<()> {
        match coerced_init(name, init) {
            Some(e) => self.expr_to(&e, dst),
            None => self.expr_to(init, dst),
        }
    }

    /// `constant NAME = expr` (also `my constant`).
    fn constant(&mut self, d: &VarDecl, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let DeclTarget::Var(v) = &d.target else {
            return Err(CompileError::at(span, "constant needs a single name"));
        };
        let name = lex_name(v);
        let init = match &d.init {
            Some(VarInit::Assign(x) | VarInit::Bind(x)) => &**x,
            _ => return Err(CompileError::at(span, "constant needs an initializer")),
        };
        let dst = self.target(dest, span)?;
        let key = v.span.start;
        match self.early_consts.get(&key).cloned() {
            Some(Some(c)) if c.is_mutable() => {
                // The pre-pass made its global.
                if let Some(loc) = self.resolve(&name) {
                    self.load_loc(loc, Some(dst), span)?;
                    return Ok(dst);
                }
            }
            Some(Some(c)) => {
                // Declared by the pre-pass.
                self.load_constval(&c, Some(dst), span)?;
                return Ok(dst);
            }
            Some(None) => {
                // Pre-declared global: evaluate in program order.
                if let Some(loc) = self.resolve(&name) {
                    self.constant_init(&name, init, dst)?;
                    self.store_loc(loc, dst, span)?;
                    return Ok(dst);
                }
            }
            None => {}
        }
        let val = self.constant_value(&name, init, key, span)?;
        if let Some(c) = &val {
            if c.is_mutable() {
                let g = self.mutable_constant(&name, c, key, None, span)?;
                self.emit_abx(Op::GetGlobal, dst, g);
                return Ok(dst);
            }
            if self.declare_constval(&name, c, span)? {
                self.load_constval(c, Some(dst), span)?;
                return Ok(dst);
            }
        }
        // Evaluated at run time, in program order.
        if self.at_top() {
            let (g, _) = self
                .sym_globals(&name, d.scope == Scope::Our, false, None, false, span)?
                .expect("a top-level constant is a global");
            self.constant_init(&name, init, dst)?;
            self.store_loc(Loc::Global(g), dst, span)?;
            self.declare_constant(&name, Loc::Global(g));
            return Ok(dst);
        }
        // Inside a block, a loop or a routine: once per run (F10), in a
        // hidden global behind a once-guard (a constant may be Nil, so the
        // guard is a flag of its own, set when the initialiser finished).
        let g = self.define_global(&hidden_name("const", &name, key), false, span)?;
        let guard = self.define_global(&hidden_name("const-init", &name, key), false, span)?;
        let t = self.alloc(span)?;
        self.emit_abx(Op::GetGlobal, t, guard);
        let done = self.jump(Op::JmpTrue, t);
        self.constant_init(&name, init, dst)?;
        self.emit_abx(Op::SetGlobal, dst, g);
        self.load_bool(t, true);
        self.emit_abx(Op::SetGlobal, t, guard);
        self.patch_here(done)?;
        self.emit_abx(Op::GetGlobal, dst, g);
        self.release(t as u16);
        self.declare_constant(&name, Loc::Global(g));
        Ok(dst)
    }

    fn const_literal(&self, e: &Expr) -> Option<ConstVal> {
        match &e.kind {
            ExprKind::Int(l) => crate::fold::int_lit(l).map(ConstVal::Int),
            ExprKind::Num(t) | ExprKind::Dec(t) => Some(ConstVal::Num(num_value(t))),
            ExprKind::Str(s) => Some(ConstVal::Str(String::from(&**s))),
            _ => None,
        }
    }

    /// The constant-table word of a constant (`None` for `Runtime`, and
    /// for a container written into another image's builder; see
    /// [`const_word_checked`](Self::const_word_checked)).
    pub(crate) fn const_word(&mut self, c: &ConstVal) -> Option<u32> {
        use bytecode::image::imm;
        Some(match c {
            ConstVal::Nil => imm::NIL,
            ConstVal::Bool(true) => imm::TRUE,
            ConstVal::Bool(false) => imm::FALSE,
            ConstVal::Int(i) => self.b.add_int(*i),
            ConstVal::Num(f) => self.b.add_num(*f),
            ConstVal::Str(s) => self.b.add_str(s),
            ConstVal::Word { word, builder, .. } if *builder == self.b.id() => *word,
            ConstVal::Word { .. } | ConstVal::Runtime => return None,
        })
    }

    /// [`const_word`](Self::const_word), with a container of another
    /// builder a compile error: its word is an offset in another image,
    /// never something to load here (ADR 0016 D7).
    pub(crate) fn const_word_checked(&mut self, c: &ConstVal, span: Span) -> CResult<Option<u32>> {
        if let ConstVal::Word { builder, .. } = c {
            if *builder != self.b.id() {
                return Err(CompileError::at(
                    span,
                    "Internal: a constant container of another image",
                ));
            }
        }
        Ok(self.const_word(c))
    }

    /// Runs compile-time code (at source offset `site`) through the
    /// evaluator, with the unit's earlier constants and subs it names (ADR
    /// 0016 D6). `Err` with the reason when it runs in place instead: it
    /// names something compile-time code cannot see, cannot be compiled
    /// alone, the evaluator cannot load it, or its value cannot be stored
    /// (never `Ok(Runtime)`). `span` is the declaration's (`constant`,
    /// `BEGIN`): its errors are reported there (a top-level `constant` is
    /// evaluated by the pre-pass, before any statement set the compiler's
    /// current position).
    fn evaluate(
        &mut self,
        stmts: &[Stmt],
        site: u32,
        span: Span,
    ) -> CResult<Result<ConstVal, String>> {
        if self.eval.is_none() {
            return Ok(Err(String::from("no evaluator")));
        }
        let deps = match self.eval_deps(stmts, site) {
            Ok(d) => d,
            Err(why) => return Ok(Err(why)),
        };
        let opts = CompileOptions {
            source_name: self.opts.source_name.clone(),
            kind: UnitKind::Program,
            imports: self.opts.imports.clone(),
            module: None,
            abort: self.opts.abort,
            abi: None,
            // Compile-time code never has MMIO access, and its image never
            // leaves the compiler: chip-neutral, so the evaluator's VM (the
            // host's, whatever chip the program is for) loads it.
            chip: None,
            image_lists: self.opts.image_lists,
        };
        let seed_loaded = self.known_loaded();
        // A detached evaluator's VM has its own globals (ADR 0016 D8).
        let env = self.eval_globals();
        let mut child = Compiler::new(env, &opts, None);
        child.seed_loaded = seed_loaded;
        child.seed_imports = deps.imports;
        // The earlier constants it names: scalars and mirrored containers.
        let mut mirror: Vec<(u32, u32)> = Vec::new();
        for (name, k) in &deps.consts {
            let w = self.b.constant(*k);
            let w2 = child
                .b
                .copy_from_mirrored(&self.b, w, Some(&mut mirror))
                .map_err(|e| CompileError::at(span, e.as_str()))?;
            let scalar = self.consts.get(name).filter(|c| c.is_scalar()).cloned();
            child.seeds.push((name.clone(), w2, scalar));
        }
        let wrapped;
        let body: &[Stmt] = if deps.subs.is_empty() {
            stmts
        } else {
            wrapped = self.with_subs(&deps.subs, stmts, span);
            core::slice::from_ref(&wrapped)
        };
        let image = match child.compile_stmts(body, span) {
            // Its effects must exist where the program runs (ADR 0016 D8).
            Ok(i) if self.eval.as_deref().is_some_and(|e| e.detached()) => {
                if let Some(g) = defined_global(&i) {
                    let mut why = String::from("defines ");
                    why.push_str(&g);
                    return Ok(Err(why));
                }
                i
            }
            Ok(i) => i,
            Err(e) => {
                // Out of memory or stopped by the embedder: that is the
                // compile's error. Anything else runs in place.
                self.check(span)?;
                let mut why = String::from("cannot be compiled alone: ");
                // One line (`Undeclared routine:\n    m`).
                for (i, w) in e.message.split_whitespace().enumerate() {
                    if i > 0 {
                        why.push(' ');
                    }
                    why.push_str(w);
                }
                return Ok(Err(why));
            }
        };
        let Some(ev) = self.eval.take() else {
            return Ok(Err(String::from("no evaluator")));
        };
        let r = ev.eval(image, &mut self.b, &mirror);
        let unstorable = match r {
            Ok(ConstVal::Runtime) => ev.unstorable(),
            _ => None,
        };
        self.eval = Some(ev);
        match r {
            Ok(ConstVal::Runtime) => Ok(Err(
                unstorable.unwrap_or_else(|| String::from("value cannot be stored"))
            )),
            Ok(v) => {
                // A container must be of this image (ADR 0016 D7).
                self.const_word_checked(&v, span)?;
                Ok(Ok(v))
            }
            Err(EvalError::Unavailable(m)) => {
                let mut why = String::from("evaluator unavailable: ");
                why.push_str(&m);
                Ok(Err(why))
            }
            Err(EvalError::Died(m)) => {
                let mut msg =
                    String::from("An exception occurred while evaluating a constant or BEGIN: ");
                msg.push_str(&m);
                Err(CompileError::at(span, msg))
            }
        }
    }

    /// `BEGIN { ... }`: evaluated at compile time when an evaluator is
    /// available, otherwise in place.
    /// `stmt`: in statement position, where a detached evaluator leaves
    /// it in place (only a `BEGIN` whose value is used is computed there,
    /// ADR 0016 D8).
    pub(crate) fn begin_block(&mut self, body: &Block, stmt: bool, span: Span) -> CResult<Reg> {
        let d = self.alloc(span)?;
        let detached = self.eval.as_deref().is_some_and(|e| e.detached());
        if self.eval.is_some() && !(stmt && detached) {
            match self.evaluate(&body.stmts, span.start, span)?.ok() {
                Some(ConstVal::Runtime) | None => {}
                Some(v) if v.is_mutable() => {
                    // One heap copy per run, as one object in Rakudo.
                    let key = span.start;
                    let word = self.const_word_checked(&v, span)?.unwrap_or(0);
                    let g = self.define_global(&hidden_name("begin", "", key), false, span)?;
                    let guard = self.define_global(&hidden_name("begin-init", "", key), false, span)?;
                    let t = self.alloc(span)?;
                    self.emit_abx(Op::GetGlobal, t, guard);
                    let done = self.jump(Op::JmpTrue, t);
                    self.emit_const_copy(word, d, span)?;
                    self.emit_abx(Op::SetGlobal, d, g);
                    self.load_bool(t, true);
                    self.emit_abx(Op::SetGlobal, t, guard);
                    self.patch_here(done)?;
                    self.emit_abx(Op::GetGlobal, d, g);
                    self.release(t as u16);
                    return Ok(d);
                }
                Some(v) => {
                    self.load_constval(&v, Some(d), span)?;
                    return Ok(d);
                }
            }
        }
        self.block_inline(body, Some(d))?;
        Ok(d)
    }

    // ---- routines and closures ---------------------------------------------------------

    /// Compiles a routine declaration's code object.
    pub(crate) fn compile_routine(&mut self, r: &RoutineDecl) -> CResult<u32> {
        crate::native::reject_native_multi(r)?;
        let kind = match r.kind {
            RoutineKind::Sub => FuncKind::Routine,
            _ => FuncKind::Method,
        };
        let name = r.name.as_ref().map(|n| String::from(&*n.name));
        let span = r.body.span;
        self.compile_function(
            kind,
            name,
            r.sig.as_deref(),
            &r.body.placeholders,
            false,
            Body::Stmts(&r.body.stmts),
            span,
        )
    }

    /// Compiles a closure from a block (pointy or bare).
    pub(crate) fn closure_block(&mut self, b: &Block, name: Option<String>) -> CResult<u32> {
        let implicit_topic = b.sig.is_none() && b.placeholders.is_empty();
        self.compile_function(
            FuncKind::Block,
            name,
            b.sig.as_deref(),
            &b.placeholders,
            implicit_topic,
            Body::Stmts(&b.stmts),
            b.span,
        )
    }

    /// Compiles a WhateverCode (`* + 1`).
    pub(crate) fn whatever_code(&mut self, arity: u32, body: &Expr, span: Span) -> CResult<u32> {
        let mut params = Vec::new();
        for i in 0..arity {
            let mut n = String::from("*");
            bytecode::verify::push_u32(&mut n, i);
            params.push(simple_param(n, span));
        }
        self.next_code_flags = cflags::F_WHATEVER;
        self.compile_with_params(FuncKind::Block, None, params, Body::Expr(body), None, span)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compile_function(
        &mut self,
        kind: FuncKind,
        name: Option<String>,
        sig: Option<&Signature>,
        placeholders: &[VarName],
        implicit_topic: bool,
        body: Body<'_>,
        span: Span,
    ) -> CResult<u32> {
        let mut params: Vec<ParamSpec<'_>> = Vec::new();
        if let Some(s) = sig {
            params = param_specs(s)?;
        } else if !placeholders.is_empty() {
            for v in placeholders {
                let n = lex_name(v);
                let mut p = simple_param(n, v.span);
                if v.twigil == Twigil::NamedPlaceholder {
                    p.kind = PKind::Named(alloc::vec![String::from(&*v.name)]);
                    p.optional = false;
                }
                p.sigil = sigil_char(v.sigil);
                params.push(p);
            }
        } else if implicit_topic {
            let mut p = simple_param(String::from("$_"), span);
            p.optional = true;
            p.outer_topic = true;
            params.push(p);
        }
        self.compile_with_params(kind, name, params, body, sig, span)
    }

    fn compile_with_params(
        &mut self,
        kind: FuncKind,
        name: Option<String>,
        mut params: Vec<ParamSpec<'_>>,
        body: Body<'_>,
        sig: Option<&Signature>,
        span: Span,
    ) -> CResult<u32> {
        // Methods: `self` is the first positional (explicit invocant or
        // implicit).
        if kind == FuncKind::Method {
            let explicit = sig
                .map(|s| s.params.first().map(|p| p.invocant).unwrap_or(false))
                .unwrap_or(false);
            if explicit {
                // The explicit invocant is already params[0]; also call it
                // `self`.
            } else {
                params.insert(0, simple_param(String::from("self"), span));
            }
        }
        // Resolve the outer topic before the new routine shadows it.
        let outer_topic = if params.iter().any(|p| p.outer_topic) {
            self.find_outer_topic()
        } else {
            false
        };
        let extra = core::mem::take(&mut self.next_code_flags);
        let body_mode = core::mem::take(&mut self.next_body_mode);
        let depth = self.funcs.len();
        self.funcs.push(Func::new(kind, name));
        let r = self.compile_pushed(
            kind,
            &params,
            body,
            sig,
            outer_topic,
            extra,
            body_mode,
            span,
        );
        if r.is_err() {
            // Drop the half-built routine so the enclosing one's scopes stay
            // balanced for whoever handles the error.
            self.funcs.truncate(depth);
        }
        r
    }

    /// The rest of [`compile_with_params`] once the routine's [`Func`] is
    /// pushed.
    #[allow(clippy::too_many_arguments)]
    fn compile_pushed(
        &mut self,
        kind: FuncKind,
        params: &[ParamSpec<'_>],
        body: Body<'_>,
        sig: Option<&Signature>,
        outer_topic: bool,
        extra_flags: u8,
        body_mode: u8,
        span: Span,
    ) -> CResult<u32> {
        match &body {
            Body::Stmts(s) => scan::analyse_body(self, sig, s),
            Body::Expr(e) => scan::analyse_expr(self, e),
        }
        let explicit_invocant = kind == FuncKind::Method
            && sig
                .map(|s| s.params.first().map(|p| p.invocant).unwrap_or(false))
                .unwrap_or(false);
        let info = self.bind_params(
            params,
            kind == FuncKind::Method,
            outer_topic,
            explicit_invocant,
            span,
        )?;
        // Routines have their own `$_` and `$!`.
        let stmts: &[Stmt] = match &body {
            Body::Stmts(s) => s,
            Body::Expr(_) => &[],
        };
        let has_topic_param = params.iter().any(|p| p.name.as_deref() == Some("$_"));
        if kind != FuncKind::Block && !has_topic_param && scan::uses_topic(stmts) {
            let r = self.alloc(span)?;
            self.load_any(r, span)?;
            self.declare_local_value("$_", r, span)?;
        }
        if scan::uses_error_var(stmts) && kind != FuncKind::Main {
            let r = self.alloc(span)?;
            self.load_nil(r);
            self.declare_local_value("$!", r, span)?;
        }
        let dest = self.alloc(span)?;
        if body_mode & crate::func::BODY_NEXT != 0 {
            let redo = self.pc();
            self.f().loops.push(crate::func::LoopCtx {
                labels: Vec::new(),
                breaks: Vec::new(),
                nexts: Vec::new(),
                redo,
            });
        }
        match body {
            Body::Stmts(s) if body_mode & crate::func::BODY_SINK != 0 => {
                self.stmts_value(s, None, false)?;
                self.load_nil(dest);
            }
            Body::Stmts(s) => self.stmts_value(s, Some(dest), false)?,
            Body::Expr(e) => self.expr_to(e, dest)?,
        }
        if body_mode & crate::func::BODY_NEXT != 0 {
            let ctx = self.f().loops.pop().expect("body loop");
            if !ctx.breaks.is_empty() {
                return Err(CompileError::at(
                    span,
                    "'last' inside a whenever block is not supported (use 'done' or 'next')",
                ));
            }
            if !ctx.nexts.is_empty() {
                // `next` ends this run of the body with Nil.
                let skip = self.jump(Op::Jmp, 0);
                for j in ctx.nexts {
                    self.patch_here(j)?;
                }
                self.load_nil(dest);
                self.patch_here(skip)?;
            }
        }
        self.emit_abc(Op::Ret, dest, 0, 0);
        let f = self.funcs.pop().expect("function");
        let mut flags = extra_flags;
        if info.simple {
            flags |= cflags::F_SIMPLE;
        }
        if info.slurpy {
            flags |= cflags::F_SLURPY;
        }
        self.finish_desc(f, info.nreq, info.nopt, flags, span)
    }

    fn find_outer_topic(&mut self) -> bool {
        self.resolve("$_")
            .map(|l| !matches!(l, Loc::Global(_)))
            .unwrap_or(false)
            || self.import("$_").is_some()
    }

    /// Binds parameters in the new routine's prologue.
    fn bind_params(
        &mut self,
        params: &[ParamSpec<'_>],
        is_method: bool,
        outer_topic: bool,
        _explicit_invocant: bool,
        span: Span,
    ) -> CResult<SigInfo> {
        let simple = params.iter().all(|p| p.kind == PKind::Pos) && params.len() < 200;
        let mut nreq = 0u8;
        let mut nopt = 0u8;
        let mut slurpy = false;
        let regs: Vec<Reg>;
        if simple {
            regs = (0..params.len()).map(|i| i as Reg).collect();
            for _ in params {
                self.alloc(span)?;
            }
            for p in params {
                if p.optional {
                    nopt += 1;
                } else {
                    nreq = nreq.saturating_add(1);
                }
            }
        } else {
            let _args = self.alloc(span)?; // R0: the argument object
            let mut rs = Vec::new();
            for _ in params {
                rs.push(self.alloc(span)?);
            }
            regs = rs;
            let mut pos_i = 0u8;
            let mut max_pos = 0u8;
            let mut min_pos = 0u8;
            let mut any_named = is_method;
            for (p, &r) in params.iter().zip(&regs) {
                match &p.kind {
                    PKind::Pos => {
                        self.emit_abc(Op::ArgPos, r, pos_i, 0);
                        pos_i += 1;
                        max_pos = pos_i;
                        if !p.optional {
                            min_pos = pos_i;
                        }
                    }
                    PKind::Named(names) => {
                        let mut skips = Vec::new();
                        for (i, n) in names.iter().enumerate() {
                            let k = self.kstr(n, p.span)?;
                            self.emit_abx(Op::ArgNamed, r, k);
                            if i + 1 < names.len() {
                                skips.push(self.jump(Op::JmpNotEmpty, r));
                            }
                        }
                        for j in skips {
                            self.patch_here(j)?;
                        }
                    }
                    PKind::Slurpy => {
                        self.emit_abc(Op::ArgSlurpy, r, pos_i, 0);
                        slurpy = true;
                    }
                    PKind::OneArg => {
                        // `+@`: the remaining arguments, or the elements of
                        // a single non-itemized iterable one (`&__one-arg`).
                        self.emit_abc(Op::ArgRest, r, pos_i, 0);
                        let base = self.alloc_n(2, span)?;
                        self.load_global(base, "&__one-arg", span)?;
                        self.emit_abc(Op::Move, base + 1, r, 0);
                        self.emit_abc(Op::Call, base, 1, 0);
                        self.emit_abc(Op::Move, r, base, 0);
                        slurpy = true;
                    }
                    PKind::Rest => {
                        self.emit_abc(Op::ArgRest, r, pos_i, 0);
                        slurpy = true;
                    }
                    PKind::SlurpyHash => {
                        any_named = true;
                    }
                }
            }
            // The slurpy hash takes what no named parameter bound.
            for (p, &r) in params.iter().zip(&regs) {
                if p.kind == PKind::SlurpyHash {
                    self.emit_abc(Op::ArgSlurpyHash, r, 0, 0);
                }
            }
            let max = if slurpy { ARGCHECK_UNLIMITED } else { max_pos };
            let flags = if any_named { ARGCHECK_ANY_NAMED } else { 0 };
            self.emit(op::abc(Op::ArgCheck, min_pos, max, flags));
            nreq = min_pos;
        }
        // Defaults, checks and declarations, in order.
        for (p, &r) in params.iter().zip(&regs) {
            self.at(p.span);
            let required_named = matches!(p.kind, PKind::Named(_)) && !p.optional;
            if p.optional || matches!(p.kind, PKind::Named(_)) {
                let have = self.jump(Op::JmpNotEmpty, r);
                if required_named {
                    let mut m = String::from("Required named parameter '");
                    if let PKind::Named(n) = &p.kind {
                        m.push_str(n.first().map(|s| s.as_str()).unwrap_or("?"));
                    }
                    m.push_str("' not passed");
                    self.load_str(r, &m, p.span)?;
                    self.emit_abc(Op::Throw, r, 0, 0);
                } else if let Some(d) = p.default {
                    self.expr_to(d, r)?;
                } else if p.outer_topic && outer_topic {
                    // Default to the enclosing `$_`.
                    let l = self.resolve("$_");
                    match l {
                        Some(loc) => {
                            self.load_loc(loc, Some(r), p.span)?;
                        }
                        None => self.load_any(r, p.span)?,
                    }
                } else {
                    let sigil = if matches!(p.kind, PKind::Named(_)) {
                        p.sigil
                    } else {
                        p.sigil
                    };
                    self.default_value(sigil, p.ty, r, p.span)?;
                }
                self.patch_here(have)?;
            }
            if p.rw && p.sigil == '$' {
                // `is rw`: the caller passes a Scalar container.
                let k = self.kstr(p.name.as_deref().unwrap_or("<anon>"), p.span)?;
                self.emit_abc(Op::RwParam, r, r, 0);
                self.emit(op::ext(k, 0));
                if let Some(n) = &p.name {
                    self.declare(n, Loc::Boxed(r));
                }
                continue;
            }
            self.param_checks(p, r)?;
            if let Some(ss) = p.sub_sig {
                for (i, sp) in ss.params.iter().enumerate() {
                    let t = self.alloc(sp.span)?;
                    let k = self.alloc(sp.span)?;
                    self.load_int(k, i as i64, sp.span)?;
                    self.emit_abc(Op::Index, t, r, k);
                    if let Some(v) = &sp.var {
                        let n = lex_name(v);
                        self.declare_local_value(&n, t, v.span)?;
                    }
                }
            }
            if let Some(n) = &p.name {
                self.declare_local_value(n, r, p.span)?;
                if p.sigil == '$' && !p.writable && n != "$_" && n.starts_with('$') {
                    self.set_readonly(n);
                }
                // Later stores into an `is copy` parameter are checked
                // (TYPEASSIGN, or NCOERCE for a native).
                if p.writable && !p.rw && p.sigil == '$' {
                    if let Some(t) = p.ty.filter(|t| !t.capture) {
                        if &*t.name != "Any" && &*t.name != "Mu" {
                            self.set_declared_type(n, &t.name);
                        }
                    }
                }
            }
            if is_method && r == regs[0] && p.name.as_deref() != Some("self") {
                self.declare("self", Loc::Reg(r));
            }
        }
        Ok(SigInfo {
            nreq,
            nopt,
            simple,
            slurpy,
        })
    }

    /// Type, value and `where` constraints of a parameter.
    fn param_checks(&mut self, p: &ParamSpec<'_>, r: Reg) -> CResult<()> {
        let implied = match (p.sigil, &p.kind) {
            ('@', PKind::Pos) => Some("Positional"),
            ('%', PKind::Pos) => Some("Associative"),
            ('&', PKind::Pos) => Some("Callable"),
            _ => None,
        };
        let ty_name = match p.ty {
            Some(t) if !t.capture => Some(String::from(&*t.name)),
            _ => implied.map(String::from),
        };
        let name_for_check = p.name.clone().unwrap_or_default();
        if let Some(t) = p.ty {
            crate::native::reject_native_args(t)?;
        }
        if let Some(tn) = ty_name {
            if let Some(code) = crate::native::native_code(&tn, p.span)? {
                if p.sigil != '$' {
                    // `sub f(uint8 @a)`: a native array parameter.
                    let mut shown = String::new();
                    shown.push(p.sigil);
                    shown.push_str(name_for_check.trim_start_matches(['@', '%', '$']));
                    return Err(crate::native::native_container_error(&tn, &shown, p.span));
                }
                // A native parameter: the argument is stored into it (it
                // wraps; `sub f(uint8 $x)` called with 300 sees 44).
                self.emit_ncoerce(r, code, &name_for_check, p.span)?;
            } else if tn != "Any" && tn != "Mu" {
                self.emit_type_check(r, &tn, &name_for_check, p.span)?;
            }
        }
        let name = p.name.clone().unwrap_or_default();
        if let Some(v) = p.value {
            let t = self.alloc(p.span)?;
            let x = self.expr_tmp(v)?;
            self.emit_abc(Op::Smatch, t, r, x);
            self.bind_failure(t, &name, p.span)?;
        }
        if let Some(c) = p.constraint {
            // `where` may refer to the parameter itself.
            self.push_scope();
            if let Some(n) = &p.name {
                self.declare(n, Loc::Reg(r));
            }
            let t = self.alloc(p.span)?;
            let x = self.expr_tmp(c)?;
            self.emit_abc(Op::Smatch, t, r, x);
            self.pop_scope();
            self.bind_failure(t, &name, p.span)?;
        }
        Ok(())
    }

    /// Emits `TYPECHECK r, type` for parameter `name`. For `Positional` and
    /// `Associative` (the implied types of `@` and `%` parameters) the VM
    /// also accepts a Seq for `@` and strips the item flag, as binding does.
    pub(crate) fn emit_type_check(
        &mut self,
        r: Reg,
        type_name: &str,
        name: &str,
        span: Span,
    ) -> CResult<()> {
        let mark = self.mark();
        let t = self.alloc(span)?;
        self.type_name(type_name, Some(t), span)?;
        self.emit_abc(Op::TypeCheck, r, t, 0);
        let k = self.kstr(if name.is_empty() { "<anon>" } else { name }, span)?;
        self.emit(op::ext(k, 0));
        self.release(mark);
        Ok(())
    }

    fn bind_failure(&mut self, t: Reg, name: &str, span: Span) -> CResult<()> {
        let ok = self.jump(Op::JmpTrue, t);
        let mut m = String::from("Constraint type check failed in binding to parameter '");
        m.push_str(name);
        m.push('\'');
        self.load_str(t, &m, span)?;
        let base = self.alloc_n(2, span)?;
        self.load_global(base, "&__bind-failure", span)?;
        self.emit_abc(Op::Move, base + 1, t, 0);
        self.emit_abc(Op::Call, base, 1, 0);
        self.emit_abc(Op::Throw, base, 0, 0);
        self.patch_here(ok)
    }

    /// A routine declaration in expression position (named subs were
    /// pre-declared; methods go to the enclosing class).
    pub(crate) fn routine_decl(
        &mut self,
        r: &RoutineDecl,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        if matches!(r.kind, RoutineKind::Method | RoutineKind::Submethod) {
            return self.method_decl(r, d, span);
        }
        let Some(n) = &r.name else {
            let code = self.compile_routine(r)?;
            let k = self.kconst(code, span)?;
            self.emit_abx(Op::Closure, d, k);
            return Ok(d);
        };
        let mut name = String::from("&");
        name.push_str(&n.name);
        match self.fr().prealloc.get(&n.span.start).copied() {
            Some(u8::MAX) => {
                // Hoisted or a multi: already bound.
                match self.resolve(&name) {
                    Some(loc) => {
                        self.load_loc(loc, Some(d), span)?;
                    }
                    None => self.load_nil(d),
                }
            }
            Some(_) | None => {
                if r.multi == Multi::Proto {
                    self.load_nil(d);
                    return Ok(d);
                }
                let code = self.compile_routine(r)?;
                let k = self.kconst(code, span)?;
                self.emit_abx(Op::Closure, d, k);
                let loc = match self.find_local(&name) {
                    Some(l) => l,
                    None => {
                        let reg = self.alloc(span)?;
                        self.declare(&name, Loc::Reg(reg));
                        Loc::Reg(reg)
                    }
                };
                self.store_loc(loc, d, span)?;
            }
        }
        Ok(d)
    }

    fn method_decl(&mut self, r: &RoutineDecl, d: Reg, span: Span) -> CResult<Reg> {
        let Some(cls) = self.class_stack.last().and_then(|c| c.reg) else {
            return Err(CompileError::at(span, "method declared outside a class"));
        };
        let Some(n) = &r.name else {
            let code = self.compile_routine(r)?;
            let k = self.kconst(code, span)?;
            self.emit_abx(Op::Closure, d, k);
            return Ok(d);
        };
        let mut name = String::new();
        if r.private {
            name.push('!');
        }
        if r.meta {
            name.push('^');
        }
        name.push_str(&n.name);
        let code = self.compile_routine(r)?;
        let base = self.alloc_n(4, span)?;
        self.load_global(base, "&__class-method", span)?;
        self.emit_abc(Op::Move, base + 1, cls, 0);
        self.load_str(base + 2, &name, span)?;
        let k = self.kconst(code, span)?;
        self.emit_abx(Op::Closure, base + 3, k);
        self.emit_abc(Op::Call, base, 3, 0);
        self.emit_abc(Op::Move, d, base + 3, 0);
        Ok(d)
    }

    // ---- classes ---------------------------------------------------------------------------

    pub(crate) fn package_decl(
        &mut self,
        p: &PackageDecl,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        match p.kind {
            PackageKind::Module | PackageKind::Package => {
                let saved = self.module.clone();
                if let Some(n) = &p.name {
                    let q = self.qualified(&n.name);
                    self.check_unit_package(&q, n.span)?;
                    if p.unit && self.at_top() && self.kind == UnitKind::Library {
                        // The prelude's `unit module Test`: module rules.
                        self.unit_module = Some(q.clone());
                        self.meta(
                            "?mod ",
                            &q,
                            bytecode::image::global::DEFINE | bytecode::image::global::EXPORT,
                            n.span,
                        )?;
                    }
                    self.declared_pkgs.insert(q.clone());
                    self.module = Some(q);
                }
                if p.body.implicit {
                    self.stmts_value(&p.body.stmts, Some(d), false)?;
                } else {
                    self.push_scope();
                    let r = self.stmts_value(&p.body.stmts, Some(d), false);
                    self.pop_scope();
                    r?;
                }
                if !p.unit {
                    self.module = saved;
                }
                return Ok(d);
            }
            PackageKind::Grammar => {
                return Err(CompileError::at(span, "grammars are not supported yet"))
            }
            PackageKind::Class | PackageKind::Role => {}
        }
        let name = p
            .name
            .as_ref()
            .map(|n| String::from(&*n.name))
            .unwrap_or_else(|| String::from("<anon>"));
        let augment = p.name.is_some() && self.is_augment(&name);
        // Classes in a package are named after it (`.^name` is
        // `Foo::Point`, also for a `my class`).
        let qname = if self.module.is_some() || self.at_top() {
            self.qualified(&name)
        } else {
            name.clone()
        };
        if let Some(n) = &p.name {
            if p.scope != Some(Scope::My) && (self.module.is_some() || self.at_top()) {
                self.check_unit_package(&qname, n.span)?;
            }
        }
        let layout = self.mmio_layout(p, &qname)?;
        if layout.is_some() && augment {
            return Err(CompileError::at(span, "MMIO classes cannot be augmented"));
        }
        let cls = self.alloc(span)?;
        if augment {
            self.load_global(cls, &name, span)?;
        } else {
            let base = self.alloc_n(3, span)?;
            self.load_global(base, "&__class-new", span)?;
            self.load_str(base + 1, &qname, span)?;
            self.load_bool(base + 2, p.kind == PackageKind::Role);
            self.emit_abc(Op::Call, base, 2, 0);
            self.emit_abc(Op::Move, cls, base, 0);
            if let Some(n) = &p.name {
                // Bind the name now so methods can refer to the class.
                let loc = match self.find_local(&name) {
                    Some(l) => l,
                    None => match self.resolve(&name) {
                        Some(l @ Loc::Global(_)) if self.at_top() => l,
                        _ => {
                            let r = self.fr().prealloc.get(&n.span.start).copied();
                            match r {
                                Some(r) => Loc::Reg(r),
                                None => {
                                    let r = self.alloc(span)?;
                                    self.declare(&name, Loc::Reg(r));
                                    Loc::Reg(r)
                                }
                            }
                        }
                    },
                };
                self.store_loc(loc, cls, span)?;
            }
            for t in &p.traits {
                let Some(ty) = &t.ty else { continue };
                let helper = match t.verb {
                    TraitVerb::Is => "&__class-parent",
                    TraitVerb::Does => "&__class-role",
                    _ => continue,
                };
                if t.verb == TraitVerb::Is
                    && matches!(&*ty.name, "export" | "rw" | "repr" | "address")
                {
                    continue;
                }
                let base = self.alloc_n(3, span)?;
                self.load_global(base, helper, span)?;
                self.emit_abc(Op::Move, base + 1, cls, 0);
                self.type_name(&ty.name, Some(base + 2), t.span)?;
                self.emit_abc(Op::Call, base, 2, 0);
            }
        }
        let mmio = match &layout {
            Some((class, address)) => {
                self.emit_mmio_class(cls, class, *address, span)?;
                // Known from here on: `SIO.x` compiles to MMIOREAD.
                self.mmio_classes.insert(name.clone(), class.clone());
                if let Some(names) = self.class_globals.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()) {
                    self.record_info(
                        &names,
                        crate::SymInfo::Class(crate::ClassInfo(Some(class.clone()))),
                    );
                }
                Some(class.clone())
            }
            None => None,
        };
        self.class_stack.push(ClassCtx {
            reg: Some(cls),
            attrs: Vec::new(),
            natives: Vec::new(),
            mmio,
        });
        // `unit class Foo;` is the package of the rest of the file: its
        // `our` and exported subs are `&Foo::name`.
        let saved = self.module.clone();
        if p.unit && p.name.is_some() {
            self.module = Some(qname.clone());
        }
        self.push_scope();
        let r = self.class_body(&p.body.stmts);
        self.pop_scope();
        if !p.unit {
            self.module = saved;
        }
        self.class_stack.pop();
        r?;
        if !augment {
            let base = self.alloc_n(2, span)?;
            self.load_global(base, "&__class-compose", span)?;
            self.emit_abc(Op::Move, base + 1, cls, 0);
            self.emit_abc(Op::Call, base, 1, 0);
        }
        self.emit_abc(Op::Move, d, cls, 0);
        Ok(d)
    }

    fn class_body(&mut self, stmts: &[Stmt]) -> CResult<()> {
        self.declare_block_decls(stmts)?;
        for s in stmts {
            let mark = self.mark();
            self.stmt(s, None)?;
            self.release(mark);
        }
        Ok(())
    }

    /// `has $.x = default`: registers the attribute, its default (a
    /// method-like closure called with `self`) and accessors.
    fn attribute(&mut self, d: &VarDecl, dest: Option<Reg>, span: Span) -> CResult<Reg> {
        let dst = self.target(dest, span)?;
        let Some(cls) = self.class_stack.last().and_then(|c| c.reg) else {
            return Err(CompileError::at(span, "'has' outside a class"));
        };
        let DeclTarget::Var(v) = &d.target else {
            return Err(CompileError::at(span, "'has' needs a single attribute"));
        };
        if self.class_stack.last().is_some_and(|c| c.mmio.is_some()) {
            // A register of a `repr('MMIO')` class (registered up front).
            let _ = (cls, v);
            self.load_nil(dst);
            return Ok(dst);
        }
        let mut aname = String::new();
        aname.push(sigil_char(v.sigil));
        aname.push_str(&v.name);
        let public = v.twigil == Twigil::Public;
        let rw = d.traits.iter().any(|t| {
            t.verb == TraitVerb::Is && t.ty.as_ref().map(|x| &*x.name == "rw").unwrap_or(false)
        });
        // As written, for messages: `@.buf`, `$!x`.
        let mut shown = String::new();
        shown.push(sigil_char(v.sigil));
        shown.push(if public { '.' } else { '!' });
        shown.push_str(&v.name);
        if let Some(t) = d.traits.iter().find(|t| {
            t.verb == TraitVerb::Is && t.ty.as_ref().is_some_and(|x| &*x.name == "offset")
        }) {
            return Err(CompileError::at(
                t.span,
                "'is offset' needs 'is repr('MMIO')' on the class",
            ));
        }
        crate::native::reject_native_of(&d.traits, "has", &shown)?;
        if let Some(t) = &d.ty {
            crate::native::reject_native_args(t)?;
        }
        let native = match &d.ty {
            Some(t) => crate::native::native_code(&t.name, span)?,
            None => None,
        };
        if let Some(code) = native {
            if v.sigil != Sigil::Scalar {
                let ty = d.ty.as_ref().map(|t| &*t.name).unwrap_or("");
                return Err(crate::native::native_container_error_in(
                    "has", ty, &shown, span,
                ));
            }
            if d.traits.iter().any(|t| {
                t.verb == TraitVerb::Is && t.ty.as_ref().is_some_and(|x| &*x.name == "default")
            }) {
                return Err(CompileError::at(
                    span,
                    "Can't use trait 'is default' on a native.",
                ));
            }
            if let Some(c) = self.class_stack.last_mut() {
                c.natives.push((aname.clone(), code));
            }
        }
        if let Some(c) = self.class_stack.last_mut() {
            c.attrs.push(aname.clone());
        }
        let base = self.alloc_n(7, span)?;
        self.load_global(base, "&__class-attr", span)?;
        self.emit_abc(Op::Move, base + 1, cls, 0);
        self.load_str(base + 2, &aname, span)?;
        self.load_bool(base + 3, public);
        match &d.init {
            Some(VarInit::Assign(x) | VarInit::Bind(x)) => {
                let code = self.compile_with_params(
                    FuncKind::Method,
                    Some(String::from("attribute default")),
                    Vec::new(),
                    Body::Expr(x),
                    None,
                    span,
                )?;
                let k = self.kconst(code, span)?;
                self.emit_abx(Op::Closure, base + 4, k);
            }
            _ => self.load_nil(base + 4),
        }
        match (&d.ty, native) {
            // The type of a native attribute is its Raku counterpart.
            (Some(_), Some(code)) => {
                let t = if bytecode::op::native::is_num(code) {
                    "Num"
                } else {
                    "Int"
                };
                self.load_global(base + 5, t, span)?;
            }
            (Some(t), None) => {
                self.type_name(&t.name, Some(base + 5), span)?;
            }
            (None, _) => self.load_nil(base + 5),
        }
        match native {
            Some(code) => self.load_int(base + 6, code as i64, span)?,
            None => self.load_nil(base + 6),
        }
        self.emit_abc(Op::Call, base, 6, 0);
        if public {
            self.accessor(cls, &aname, &v.name, None, span)?;
            if rw {
                self.accessor(cls, &aname, &v.name, Some(native), span)?;
            }
        }
        self.load_nil(dst);
        Ok(dst)
    }

    /// Synthesises `method name { $!attr }`, or with `setter` the `name=`
    /// setter (`Some(native code)` for a native attribute, whose stores
    /// wrap).
    fn accessor(
        &mut self,
        cls: Reg,
        aname: &str,
        name: &str,
        setter: Option<Option<u8>>,
        span: Span,
    ) -> CResult<()> {
        let native = setter.flatten();
        let setter = setter.is_some();
        let mut f = Func::new(FuncKind::Method, Some(String::from(name)));
        f.free = if setter { 2 } else { 1 };
        f.max = 3;
        self.funcs.push(f);
        if setter {
            if let Some(code) = native {
                let mut shown = String::from("$!");
                shown.push_str(name);
                self.emit_ncoerce(1, code, &shown, span)?;
            }
            let w = op::abc(Op::SetAttr, 0, 1, 0);
            self.emit_ext(w, aname, span)?;
            self.emit_abc(Op::Ret, 1, 0, 0);
        } else {
            let w = op::abc(Op::GetAttr, 1, 0, 0);
            self.emit_ext(w, aname, span)?;
            self.emit_abc(Op::Ret, 1, 0, 0);
        }
        let f = self.funcs.pop().expect("accessor");
        let nreq = if setter { 2 } else { 1 };
        let code = self.finish_desc(f, nreq, 0, cflags::F_SIMPLE, span)?;
        let base = self.alloc_n(4, span)?;
        self.load_global(base, "&__class-method", span)?;
        self.emit_abc(Op::Move, base + 1, cls, 0);
        let mut mname = String::from(name);
        if setter {
            mname.push('=');
        }
        self.load_str(base + 2, &mname, span)?;
        let k = self.kconst(code, span)?;
        self.emit_abx(Op::Closure, base + 3, k);
        self.emit_abc(Op::Call, base, 3, 0);
        self.release(base as u16);
        Ok(())
    }

    /// `enum Name <a b c>`: the values become Int constants 0, 1, 2, ...
    pub(crate) fn enum_decl(
        &mut self,
        en: &EnumDecl,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        let names: Vec<String> = match &en.values.kind {
            ExprKind::Words(ws) => ws.iter().map(|w| String::from(&**w)).collect(),
            ExprKind::Str(s) => alloc::vec![String::from(&**s)],
            _ => {
                return Err(CompileError::at(
                    span,
                    "only enum <a b c> word lists are supported",
                ))
            }
        };
        let tags = export_tags(&en.traits).map_err(|m| CompileError::at(span, m))?;
        let our = en.scope != Some(Scope::My);
        for (i, n) in names.iter().enumerate() {
            let c = ConstVal::Int(i as i64);
            let w = self.const_word(&c).unwrap_or(1);
            let k = self.kconst(w, span)?;
            self.declare(n, Loc::Const(k));
            self.consts.insert(n.clone(), c.clone());
            // A module's enum values are `our` constants (`Foo::Red`)
            // and exported with the enum.
            self.constant_globals(n, &c, our, tags.as_deref(), span)?;
            if let Some(en_name) = &en.name {
                let mut q = String::from(&*en_name.name);
                q.push_str("::");
                q.push_str(n);
                self.declare(&q, Loc::Const(k));
                self.consts.insert(q.clone(), c.clone());
                // `Foo::Color::Red` (our), and exported with the enum as
                // `Color::Red`, so an importer reaches the value through
                // the enum (Rakudo).
                if (self.module.is_some() && our) || tags.is_some() {
                    self.constant_globals(&q, &c, our, tags.as_deref(), span)?;
                }
            }
        }
        self.load_nil(d);
        Ok(d)
    }

    // ---- statement prefixes -------------------------------------------------------------------

    pub(crate) fn stmt_prefix(
        &mut self,
        prefix: StmtPrefix,
        body: &Block,
        dest: Option<Reg>,
        span: Span,
    ) -> CResult<Reg> {
        let d = self.target(dest, span)?;
        match prefix {
            StmtPrefix::Gather | StmtPrefix::Start | StmtPrefix::Lazy => {
                // The block becomes the body of a coroutine: a lazy Seq's
                // generator (`&__gather`, its last statement sunk) or a
                // task (`&__start`, whose result is the block's value);
                // `lazy EXPR` is a thunk run when the first element is
                // read (`&__lazy-thunk`).
                if prefix == StmtPrefix::Gather {
                    self.next_body_mode = crate::func::BODY_SINK;
                }
                let code = self.closure_block(body, None)?;
                let base = self.alloc_n(2, span)?;
                let f = match prefix {
                    StmtPrefix::Gather => "&__gather",
                    StmtPrefix::Start => "&__start",
                    _ => "&__lazy-thunk",
                };
                self.load_global(base, f, span)?;
                let k = self.kconst(code, span)?;
                self.emit_abx(Op::Closure, base + 1, k);
                self.at(span);
                self.emit_abc(Op::Call, base, 1, 0);
                self.emit_abc(Op::Move, d, base, 0);
            }
            StmtPrefix::Do
            | StmtPrefix::Eager
            | StmtPrefix::Sink
            | StmtPrefix::Quietly
            | StmtPrefix::Once => {
                // `do for ...` collects the loop's values.
                let single_for = body.stmts.len() == 1
                    && match &body.stmts[0].kind {
                        StmtKind::For(_) => true,
                        StmtKind::Modified(m) => m.modifier == Modifier::For,
                        _ => false,
                    };
                self.collect_for = single_for;
                let r = self.block_inline(body, Some(d));
                self.collect_for = false;
                r?;
                if prefix == StmtPrefix::Eager {
                    self.at(span);
                    self.method_simple(d, "eager", span)?;
                }
            }
            StmtPrefix::Try => {
                let e = self.alloc(span)?;
                let start = self.pc();
                self.block_inline(body, Some(d))?;
                // A Failure as the value of the block is thrown (and so
                // caught here: `try @a.pop` sets `$!`).
                self.emit_abc(Op::Sink, d, 0, 0);
                let t = self.alloc(span)?;
                self.load_nil(t);
                self.set_error_var(t, span)?;
                let to_end = self.jump(Op::Jmp, 0);
                let handler = self.pc();
                self.f().exc.push(bytecode::ExcEntry {
                    start: start as u16,
                    end: handler as u16,
                    handler: handler as u16,
                    reg: e,
                });
                self.set_error_var(e, span)?;
                self.load_nil(d);
                self.patch_here(to_end)?;
            }
            StmtPrefix::React | StmtPrefix::Supply => {
                // `react BLOCK` is `&__react(-> $¢react { BLOCK })` and
                // `supply BLOCK` `&__supply(...)` (prelude): the block gets
                // the react/supply state as a hidden parameter, which the
                // `whenever`, `emit` and `done` written inside it find
                // lexically (`Compiler::react_state`).
                let params = alloc::vec![simple_param(String::from(REACT_STATE), span)];
                let code = self.compile_with_params(
                    FuncKind::Block,
                    None,
                    params,
                    Body::Stmts(&body.stmts),
                    None,
                    span,
                )?;
                let base = self.alloc_n(2, span)?;
                let f = if prefix == StmtPrefix::React {
                    "&__react"
                } else {
                    "&__supply"
                };
                self.load_global(base, f, span)?;
                let k = self.kconst(code, span)?;
                self.emit_abx(Op::Closure, base + 1, k);
                self.at(span);
                self.emit_abc(Op::Call, base, 1, 0);
                self.emit_abc(Op::Move, d, base, 0);
            }
        }
        Ok(d)
    }

    /// The state of the innermost `react` or `supply` block lexically
    /// around the code being compiled (its hidden parameter), if any.
    pub(crate) fn react_state(&mut self) -> Option<Loc> {
        match self.resolve(REACT_STATE) {
            Some(Loc::Global(_)) | None => None,
            l => l,
        }
    }
}

/// The hidden parameter of a `react`/`supply` block's closure: the state
/// its `whenever`, `emit` and `done` use. Not a name Raku code can write.
pub(crate) const REACT_STATE: &str = "$¢react";

struct SigInfo {
    nreq: u8,
    nopt: u8,
    simple: bool,
    slurpy: bool,
}

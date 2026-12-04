//! Modules (ADR 0013): import arguments and canonical `use` specs, export
//! tags, the export table of a parsed module, `use`/`need`/`import`,
//! visibility of qualified names, and compiling a program together with the
//! modules it uses into **one image** ([`compile_linked`]).
//!
//! # Names
//!
//! U is the module's use-name, P the package a symbol is declared in:
//!
//! | What | Global | Flags |
//! | --- | --- | --- |
//! | `our` symbol | `<sigil>P::name` | DEFINE, EXPORT |
//! | exported sub, class, constant | `<sigil>U::EXPORT::<tags>::name`, holding the value (a copy when it is also `our`) | DEFINE, EXPORT |
//! | exported `our` variable | `<sigil>U::EXPORT::<tags>::name`, a marker; the value lives in `<sigil>U::name` (one container) | DEFINE, EXPORT |
//! | private top-level lexical of a module | `!U!<sigil>name` | DEFINE |
//! | metadata | `?mod U` (DEFINE, EXPORT), `?use <spec>`, `?src <offset> <file>`, `?dist <identity> sha256:<hex>` (DEFINE) | |
//!
//! `<tags>` is the symbol's tag set, sorted and joined with `,`. Importing
//! scans `<sigil>U::EXPORT::` for every sigil, so the prelude's modules,
//! modules linked into the image and modules an earlier REPL line loaded
//! are imported by one code path, on the host and on a board (which only
//! knows names, through [`crate::Globals`]).

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::global;
use bytecode::op::Op;
use parser::ast::*;

use crate::func::{Compiler, Func, FuncKind, Loc, Reg};
use crate::scan;
use crate::{
    CResult, CompileError, CompileOptions, ConstVal, Evaluator, Globals, SymInfo, UnitKind,
};

/// Pragmas: `use`/`no` of these load nothing.
pub const PRAGMAS: &[&str] = &[
    "lib",
    "MONKEY-TYPING",
    "MONKEY-SEE-NO-EVAL",
    "MONKEY",
    "strict",
    "nqp",
    "precompilation",
];

const MANDATORY: &str = "MANDATORY";
const DEFAULT: &str = "DEFAULT";
const ALL: &str = "ALL";

/// What a `use`/`import` asks for (ADR 0013, "Exports").
#[derive(Clone, PartialEq, Eq, Default)]
#[cfg_attr(test, derive(Debug))]
pub struct ImportArgs {
    /// Tags requested explicitly (`:a`, `:ALL`), deduplicated, in order.
    pub tags: Vec<String>,
    /// No argument list: the `DEFAULT` tag, which never reports "no such
    /// tag" (a module may export nothing by default).
    pub default: bool,
}

impl ImportArgs {
    /// `use M` (no arguments).
    pub fn default_tags() -> Self {
        ImportArgs {
            tags: Vec::new(),
            default: true,
        }
    }

    /// True if a symbol exported with `sym_tags` is imported (`MANDATORY`
    /// always is).
    pub fn selects(&self, sym_tags: &[String]) -> bool {
        sym_tags.iter().any(|t| t == MANDATORY)
            || (self.default && sym_tags.iter().any(|t| t == DEFAULT))
            || self.tags.iter().any(|t| t == ALL || sym_tags.contains(t))
    }
}

/// The import arguments of a `use`/`import` statement: none (`DEFAULT`),
/// `()` or a positional list (only `MANDATORY`, as Rakudo does for a
/// module without `sub EXPORT`), or colonpairs `:a, :b` / `:a :b`.
pub fn import_args(args: Option<&Expr>) -> Result<ImportArgs, String> {
    let Some(e) = args else {
        return Ok(ImportArgs::default_tags());
    };
    let mut out = ImportArgs::default();
    let items: Vec<&Expr> = match &e.kind {
        ExprKind::List(items) => items.iter().collect(),
        _ => alloc::vec![e],
    };
    let mut positional = false;
    for it in items {
        match &it.kind {
            ExprKind::Pair { key, value } => {
                let ExprKind::Str(k) = &key.kind else {
                    return Err(bad_args());
                };
                match &value.kind {
                    ExprKind::Ident(t) if &**t == "True" => {}
                    ExprKind::Ident(f) if &**f == "False" => {
                        let mut m = String::from("Import tags are positive (`:");
                        m.push_str(k);
                        m.push_str("`); `:!");
                        m.push_str(k);
                        m.push_str("` is not supported");
                        return Err(m);
                    }
                    _ => return Err(bad_args()),
                }
                if !out.tags.iter().any(|t| t == &**k) {
                    out.tags.push(String::from(&**k));
                }
            }
            ExprKind::Str(_) | ExprKind::Words(_) => positional = true,
            _ => return Err(bad_args()),
        }
    }
    if positional && !out.tags.is_empty() {
        return Err(bad_args());
    }
    Ok(out)
}

fn bad_args() -> String {
    String::from(
        "MicroRaku takes import tags (`use M :a, :b`), `()` or a word list after a module name",
    )
}

/// The canonical form of a top-level `use`/`need`/`import` (what a REPL
/// keeps for later lines and a program image records as `?use <spec>`):
/// `Name`, `Name :a :b`, `Name ()` (MANDATORY only), or `need Name`.
/// `None` for pragmas, versions and `no`.
pub fn canonical_use(u: &UseStmt) -> Option<String> {
    if u.is_version || u.kind == UseKind::No || PRAGMAS.contains(&&*u.module) {
        return None;
    }
    let mut s = String::new();
    if u.kind == UseKind::Need {
        s.push_str("need ");
        s.push_str(&u.module);
        return Some(s);
    }
    s.push_str(&u.module);
    if let Ok(a) = import_args(u.args.as_ref()) {
        if !a.default {
            if a.tags.is_empty() {
                s.push_str(" ()");
            }
            for t in &a.tags {
                s.push_str(" :");
                s.push_str(t);
            }
        }
    }
    Some(s)
}

/// Parses a canonical spec ([`canonical_use`]): (is it `need`, module
/// name, import arguments).
pub fn parse_spec(spec: &str) -> (bool, &str, ImportArgs) {
    let (need, rest) = match spec.strip_prefix("need ") {
        Some(r) => (true, r),
        None => (false, spec),
    };
    let mut words = rest.split(' ').filter(|w| !w.is_empty());
    let name = words.next().unwrap_or("");
    let mut args = ImportArgs::default_tags();
    for w in words {
        args.default = false;
        if let Some(t) = w.strip_prefix(':') {
            if !args.tags.iter().any(|x| x == t) {
                args.tags.push(String::from(t));
            }
        }
    }
    (need, name, args)
}

/// The tags of an `is export` trait among `traits`: `None` when not
/// exported; `is export` alone is `DEFAULT`. Sorted, deduplicated.
pub fn export_tags(traits: &[Trait]) -> Result<Option<Vec<String>>, String> {
    let Some(t) = traits.iter().find(|t| {
        t.verb == TraitVerb::Is && t.ty.as_ref().is_some_and(|ty| &*ty.name == "export")
    }) else {
        return Ok(None);
    };
    let mut tags: Vec<String> = Vec::new();
    match t.arg.as_deref() {
        None => tags.push(String::from(DEFAULT)),
        Some(a) => {
            let items: Vec<&Expr> = match &a.kind {
                ExprKind::List(items) => items.iter().collect(),
                _ => alloc::vec![a],
            };
            for it in items {
                let ExprKind::Pair { key, value } = &it.kind else {
                    return Err(String::from(
                        "is export takes tags as colonpairs: is export(:a, :b)",
                    ));
                };
                let (ExprKind::Str(k), ExprKind::Ident(v)) = (&key.kind, &value.kind) else {
                    return Err(String::from(
                        "is export takes tags as colonpairs: is export(:a, :b)",
                    ));
                };
                if &**v != "True" {
                    return Err(String::from("is export takes positive tags (:a), not :!a"));
                }
                tags.push(String::from(&**k));
            }
            if tags.is_empty() {
                tags.push(String::from(DEFAULT));
            }
        }
    }
    tags.sort();
    tags.dedup();
    Ok(Some(tags))
}

/// The global name of an export entry: `<sigil>U::EXPORT::<tags>::name`.
pub(crate) fn export_name(sigil: &str, owner: &str, tags: &[String], name: &str) -> String {
    let mut s = String::from(sigil);
    s.push_str(owner);
    s.push_str("::EXPORT::");
    for (i, t) in tags.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(t);
    }
    s.push_str("::");
    s.push_str(name);
    s
}

/// Splits `&name` into (`&`, `name`); sigilless names give (``, name).
pub(crate) fn split_sigil(name: &str) -> (&str, &str) {
    match name.as_bytes().first() {
        Some(b'$' | b'@' | b'%' | b'&') => (&name[..1], &name[1..]),
        _ => ("", name),
    }
}

/// One exported symbol of a parsed module ([`module_exports`]): what a
/// parser needs to parse the importer (terms, operators) and its tags.
#[derive(Clone)]
pub struct ExportSym {
    /// The name with its sigil (`&hello`, `$counter`, `Point`, `ANSWER`,
    /// `&infix:<+++>`).
    pub name: String,
    /// Its tags (sorted).
    pub tags: Vec<String>,
    /// A sigilless constant or enum value: parses as a term.
    pub term: bool,
    /// An operator sub: its routine name (`infix:<+++>`) and traits
    /// (`is tighter(...)`).
    pub operator: Option<(String, Vec<Trait>)>,
}

/// The export table of a parsed module, from its declarations (so the
/// parser and the compiler agree): every `is export` sub, multi or proto,
/// class or role, constant, `our` variable and enum value, also in nested
/// packages (they export to the unit's table, as in Rakudo). Errors (bad
/// tags) are left to the compiler.
pub fn module_exports(unit: &CompUnit) -> Vec<ExportSym> {
    let mut out: Vec<ExportSym> = Vec::new();
    exports_in(&unit.stmts, &mut out);
    out
}

fn push_export(out: &mut Vec<ExportSym>, sym: ExportSym) {
    // A multi's candidates export one dispatcher under the union of
    // their tags.
    if let Some(e) = out.iter_mut().find(|e| e.name == sym.name) {
        for t in sym.tags {
            if !e.tags.contains(&t) {
                e.tags.push(t);
            }
        }
        e.tags.sort();
        if e.operator.is_none() {
            e.operator = sym.operator;
        }
        return;
    }
    out.push(sym);
}

fn exports_in(stmts: &[Stmt], out: &mut Vec<ExportSym>) {
    for s in stmts {
        let StmtKind::Expr(e) = &s.kind else { continue };
        match &e.kind {
            ExprKind::Routine(r) if r.kind == RoutineKind::Sub => {
                let Some(n) = &r.name else { continue };
                let Ok(Some(tags)) = export_tags(&r.traits) else {
                    continue;
                };
                let op = ["infix:<", "prefix:<", "postfix:<"]
                    .iter()
                    .any(|p| n.name.starts_with(p))
                    .then(|| (String::from(&*n.name), r.traits.clone()));
                let mut name = String::from("&");
                name.push_str(&n.name);
                push_export(
                    out,
                    ExportSym {
                        name,
                        tags,
                        term: false,
                        operator: op,
                    },
                );
            }
            ExprKind::VarDecl(d) => {
                let Ok(Some(tags)) = export_tags(&d.traits) else {
                    continue;
                };
                let DeclTarget::Var(v) = &d.target else { continue };
                let name = scan::lex_name(v);
                let term = v.sigil == Sigil::None;
                push_export(
                    out,
                    ExportSym {
                        name,
                        tags,
                        term,
                        operator: None,
                    },
                );
            }
            ExprKind::Package(p) => {
                if matches!(p.kind, PackageKind::Class | PackageKind::Role) {
                    if let (Some(n), Ok(Some(tags))) = (&p.name, export_tags(&p.traits)) {
                        push_export(
                            out,
                            ExportSym {
                                name: String::from(&*n.name),
                                tags,
                                term: false,
                                operator: None,
                            },
                        );
                    }
                }
                exports_in(&p.body.stmts, out);
            }
            ExprKind::Enum(en) => {
                let Ok(Some(tags)) = export_tags(&en.traits) else {
                    continue;
                };
                for v in enum_names(en) {
                    push_export(
                        out,
                        ExportSym {
                            name: v,
                            tags: tags.clone(),
                            term: true,
                            operator: None,
                        },
                    );
                }
            }
            _ => {}
        }
    }
}

/// The value names of `enum E <a b c>` (other forms: none).
pub(crate) fn enum_names(en: &EnumDecl) -> Vec<String> {
    match &en.values.kind {
        ExprKind::Words(ws) => ws.iter().map(|w| String::from(&**w)).collect(),
        ExprKind::Str(s) => alloc::vec![String::from(&**s)],
        _ => Vec::new(),
    }
}

/// A module to link into an image ([`compile_linked`]).
pub struct LinkUnit<'u> {
    /// The parsed module.
    pub unit: &'u CompUnit,
    /// Its use-name (`Foo::Bar`).
    pub module: String,
    /// Its source name for messages, backtraces and `$?FILE` (never an
    /// absolute host path: `lib/Foo/Bar.rakumod`, or `<provides path>
    /// (<identity>)` for a package).
    pub source_name: String,
    /// `<identity> sha256:<hex>` of the package it comes from, recorded
    /// as a `?dist` global (once per package).
    pub dist: Option<String>,
}

/// A linked image and what the compiler knows about the module globals it
/// defines (for [`crate::Env::add_info`]).
pub struct Linked {
    /// The image.
    pub image: Vec<u8>,
    /// [`SymInfo`] of the module globals the image defines.
    pub info: Vec<(String, SymInfo)>,
}

/// A link failed: the error and the module it is in (`None`: the program).
#[cfg_attr(test, derive(Debug))]
pub struct LinkError {
    /// Index into the `modules` given to [`compile_linked`], or `None` for
    /// the program.
    pub unit: Option<usize>,
    /// The error.
    pub error: CompileError,
}

/// Compiles `modules` (in init order: each one's dependencies come before
/// it) and the program (`None`: a *module bundle*, for a REPL that loads
/// new modules) into one image. Each module's mainline becomes an init
/// routine; the image's main code calls every init once, in order, then
/// runs the program (ADR 0013, "Compiling and linking").
pub fn compile_linked<'a>(
    modules: &[LinkUnit<'_>],
    program: Option<&CompUnit>,
    env: &'a dyn Globals,
    opts: &'a CompileOptions,
    eval: Option<&'a mut dyn Evaluator>,
) -> Result<Linked, LinkError> {
    let mut c = Compiler::new(env, opts, eval);
    let prog = |e: CompileError| LinkError {
        unit: None,
        error: e,
    };
    let span = program.map(|p| p.span).unwrap_or_default();
    c.b.set_source(&opts.source_name);
    for m in modules {
        c.linked_modules.insert(m.module.clone());
    }
    let mut dists: Vec<&str> = Vec::new();
    for m in modules {
        if let Some(d) = m.dist.as_deref() {
            if !dists.contains(&d) {
                dists.push(d);
            }
        }
    }
    for d in dists {
        c.meta("?dist ", d, global::DEFINE, span).map_err(prog)?;
    }
    let mut inits = Vec::new();
    for (i, m) in modules.iter().enumerate() {
        let err = |e: CompileError| LinkError {
            unit: Some(i),
            error: e,
        };
        c.unit_src(&m.source_name, span).map_err(err)?;
        c.begin_unit(UnitKind::Module, &m.source_name, Some(&m.module));
        let code = c
            .compile_module_init(&m.unit.stmts, m.unit.span)
            .map_err(err)?;
        inits.push(code);
    }
    if !modules.is_empty() {
        c.unit_src(&opts.source_name, span).map_err(prog)?;
    }
    c.begin_unit(opts.kind, &opts.source_name, opts.module.as_deref());
    let empty: [Stmt; 0] = [];
    let stmts: &[Stmt] = program.map(|p| &p.stmts[..]).unwrap_or(&empty);
    c.finish_main(stmts, span, &inits).map_err(prog)
}

impl Compiler<'_> {
    /// Resets the per-unit state before compiling the next unit of a
    /// linked image: no unit can reach another's private names.
    pub(crate) fn begin_unit(&mut self, kind: UnitKind, source: &str, module: Option<&str>) {
        // A later unit may not repeat the earlier units' definitions.
        let done = core::mem::take(&mut self.source_name);
        self.unit_sources.push(done);
        self.predeclared.clear();
        self.kind = kind;
        self.source_name = String::from(source);
        self.unit_module = match kind {
            UnitKind::Module => module.map(String::from),
            _ => None,
        };
        self.module = None;
        self.implicit_pkg = false;
        self.class_stack.clear();
        self.consts.clear();
        self.early_consts.clear();
        self.collect_for = false;
        self.next_code_flags = 0;
        self.next_body_mode = 0;
        self.rw_subs.clear();
        self.mmio_classes.clear();
        self.done_uses.clear();
        self.declared_pkgs.clear();
        self.invisible = None;
        self.class_globals.clear();
    }

    /// Adds a metadata global (`?use ...`, `?dist ...`).
    pub(crate) fn meta(&mut self, kind: &str, text: &str, flags: u32, span: Span) -> CResult<()> {
        let mut n = String::from(kind);
        n.push_str(text);
        self.b
            .add_global(&n, flags)
            .map_err(|e| CompileError::at(span, e.as_str()))?;
        Ok(())
    }

    /// `?src <offset> <name>`: the unit compiled next starts at the data
    /// area's current end (its code objects all come after it).
    fn unit_src(&mut self, name: &str, span: Span) -> CResult<()> {
        let mut t = String::new();
        bytecode::verify::push_u32(&mut t, self.b.data_end());
        t.push(' ');
        t.push_str(name);
        self.meta("?src ", &t, global::DEFINE, span)
    }

    /// Compiles a module's mainline into its init code object (the unit's
    /// checks first: the package it must declare, no `sub EXPORT`).
    fn compile_module_init(&mut self, stmts: &[Stmt], span: Span) -> CResult<u32> {
        self.check_module_unit(stmts)?;
        let u = self.unit_module.clone().unwrap_or_default();
        self.meta("?mod ", &u, global::DEFINE | global::EXPORT, span)?;
        self.defined_insert_mod(&u);
        self.funcs.push(Func::new(FuncKind::Main, None));
        scan::analyse_main(self, stmts);
        let dest = self.alloc(span)?;
        self.stmts_value(stmts, Some(dest), true)?;
        self.check_predeclared(span)?;
        self.emit_abc(Op::Ret, dest, 0, 0);
        self.check(span)?;
        self.finish_func(span)
    }

    fn defined_insert_mod(&mut self, u: &str) {
        let mut n = String::from("?mod ");
        n.push_str(u);
        self.defined.insert(n);
    }

    /// The image's main code: the program's statements after calling every
    /// module init; then the image is finished.
    pub(crate) fn finish_main(
        mut self,
        stmts: &[Stmt],
        span: Span,
        inits: &[u32],
    ) -> CResult<crate::Linked> {
        if self.kind == UnitKind::Library {
            self.b.set_flags(bytecode::image::FLAG_LIBRARY);
        }
        if self.kind == UnitKind::Module {
            self.check_module_unit(stmts)?;
            let u = self.unit_module.clone().unwrap_or_default();
            if !u.is_empty() {
                self.meta("?mod ", &u, global::DEFINE | global::EXPORT, span)?;
                self.defined_insert_mod(&u);
            }
        }
        if self.kind == UnitKind::Program {
            // The board's REPL continues a program's session with its
            // imports (ADR 0012 R10).
            for spec in crate::used_specs(stmts) {
                self.meta("?use ", &spec, global::DEFINE, span)?;
            }
        }
        self.funcs.push(Func::new(FuncKind::Main, None));
        self.declare_seeds(span)?;
        scan::analyse_main(&mut self, stmts);
        let dest = self.alloc(span)?;
        let opts = self.opts;
        for spec in &opts.imports {
            // A module an earlier REPL line used; it may have gone (a
            // fresh VM), then it is simply not imported.
            let _ = self.import_spec(spec, false, span);
        }
        // A module mainline that dies shows the program's first `use` in
        // the backtrace (the init calls run before its first statement).
        if let Some(s) = stmts.iter().find(|s| matches!(s.kind, StmtKind::Use(_))) {
            self.at(s.span);
        } else if stmts.is_empty() && !inits.is_empty() {
            // A module bundle (the modules of a REPL line, run before it):
            // its backtrace line is the input's first line.
            self.span = Span {
                line: 1,
                col: 1,
                ..Span::default()
            };
        }
        for &code in inits {
            let r = self.alloc(span)?;
            let k = self.kconst(code, span)?;
            self.emit_abx(Op::Closure, r, k);
            self.emit_abc(Op::Call, r, 0, 0);
            self.release(r as u16);
        }
        self.stmts_value(stmts, Some(dest), true)?;
        self.check_predeclared(span)?;
        self.emit_abc(Op::Ret, dest, 0, 0);
        self.check(span)?;
        let main = self.finish_func(span)?;
        self.b.set_main(main);
        // ADR 0014 D7: what the program was compiled against, and the
        // chip whose registers it uses.
        if self.kind == UnitKind::Program {
            if let Some(abi) = opts.abi {
                self.meta(bytecode::meta::ABI, &abi.text(), global::DEFINE, span)?;
            }
        }
        if self.uses_mmio {
            if let Some(chip) = opts.chip {
                self.meta(bytecode::meta::MMIO, chip, global::DEFINE, span)?;
            }
        }
        self.b
            .add_caches(self.ncache)
            .map_err(|e| CompileError::at(span, e.as_str()))?;
        let info: Vec<(String, SymInfo)> = core::mem::take(&mut self.info).into_iter().collect();
        let image = self
            .b
            .finish()
            .map_err(|e| CompileError::at(span, e.as_str()))?;
        Ok(crate::Linked { image, info })
    }

    /// Checks a module unit before compiling it: every top-level package
    /// is named as the module was used (U) or inside it (`U::...`), U
    /// itself is declared when the file declares any package, and there is
    /// no `sub EXPORT`. A file without a package declarator is the package
    /// U (`our` declarations need `unit module U;`).
    fn check_module_unit(&mut self, stmts: &[Stmt]) -> CResult<()> {
        let Some(u) = self.unit_module.clone() else {
            return Ok(());
        };
        let mut declared_u = false;
        let mut any = false;
        let mut first: Option<(String, Span)> = None;
        for s in stmts {
            let StmtKind::Expr(e) = &s.kind else { continue };
            if let ExprKind::Package(p) = &e.kind {
                let Some(n) = &p.name else { continue };
                any = true;
                let name: &str = &n.name;
                if name == u {
                    declared_u = true;
                } else if !name.starts_with(&*u) || !name[u.len()..].starts_with("::") {
                    return Err(CompileError::at(n.span, self.wrong_package(name)));
                }
                if first.is_none() {
                    first = Some((String::from(name), n.span));
                }
                if p.unit {
                    self.check_no_sub_export(&p.body.stmts)?;
                }
            }
        }
        self.check_no_sub_export(stmts)?;
        if any && !declared_u {
            let (name, span) = first.unwrap_or_default();
            return Err(CompileError::at(span, self.wrong_package(&name)));
        }
        if !any {
            // A file without a package declarator is the package U.
            self.module = Some(u);
            self.implicit_pkg = true;
        }
        Ok(())
    }

    /// A package a module file declares, by its final qualified name `q`,
    /// is the module's package U or inside it (`U::...`): a module never
    /// defines symbols of another package (Rakudo would merge them;
    /// MicroRaku links one package per module name).
    pub(crate) fn check_unit_package(&self, q: &str, span: Span) -> CResult<()> {
        if self.kind != UnitKind::Module {
            return Ok(());
        }
        let Some(u) = self.unit_module.as_deref() else {
            return Ok(());
        };
        if q == u || (q.starts_with(u) && q[u.len()..].starts_with("::")) {
            return Ok(());
        }
        Err(CompileError::at(span, self.wrong_package(q)))
    }

    fn wrong_package(&self, name: &str) -> String {
        let mut m = self.source_name.clone();
        m.push_str(" declares ");
        m.push_str(name);
        m.push_str(", but was loaded as ");
        m.push_str(self.unit_module.as_deref().unwrap_or(""));
        m.push_str(
            ": MicroRaku needs a module to declare the package it is used as (and packages inside it)",
        );
        m
    }

    fn check_no_sub_export(&self, stmts: &[Stmt]) -> CResult<()> {
        for s in stmts {
            if let StmtKind::Expr(e) = &s.kind {
                if let ExprKind::Routine(r) = &e.kind {
                    if r.kind == RoutineKind::Sub
                        && r.name.as_ref().is_some_and(|n| &*n.name == "EXPORT")
                    {
                        return Err(CompileError::at(
                            e.span,
                            "sub EXPORT is not supported yet; use is export (PROFILE.md: Later)",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    // ---- use, need, import ---------------------------------------------------

    /// A `use`/`need`/`import`/`no` statement. The block's pre-pass
    /// ([`Compiler::block_uses`]) has normally handled it already.
    pub(crate) fn use_stmt(&mut self, u: &UseStmt, span: Span, dest: Option<Reg>) -> CResult<()> {
        if let Some(d) = dest {
            self.load_nil(d);
        }
        if self.done_uses.contains(&span.start) {
            return Ok(());
        }
        self.done_uses.push(span.start);
        self.use_now(u, span)
    }

    /// Handles the `use` statements among `stmts` before anything else in
    /// the block: a block's imports apply to the whole block, statements
    /// before the `use` included, and the last import of a name wins
    /// (Rakudo). `import` of a package this unit declares waits for its
    /// statement (the package's globals are defined when it is compiled).
    pub(crate) fn block_uses(&mut self, stmts: &[Stmt]) -> CResult<()> {
        for s in stmts {
            let StmtKind::Use(u) = &s.kind else { continue };
            if u.kind == UseKind::Import && !self.loaded_here(&u.module) && !self.is_module(&u.module)
            {
                continue;
            }
            if !self.done_uses.contains(&s.span.start) {
                self.done_uses.push(s.span.start);
                self.at(s.span);
                self.use_now(u, s.span)?;
            }
        }
        Ok(())
    }

    fn use_now(&mut self, u: &UseStmt, span: Span) -> CResult<()> {
        if u.is_version {
            return Ok(());
        }
        let m: &str = &u.module;
        if PRAGMAS.contains(&m) {
            if m == "lib" && u.kind != UseKind::No && self.kind == UnitKind::Module {
                return Err(CompileError::at(
                    span,
                    "use lib is only allowed in the program; a package declares its dependencies in META6.json",
                ));
            }
            return Ok(());
        }
        if u.kind == UseKind::No {
            let mut msg = String::from("Don't know how to 'no ");
            msg.push_str(m);
            msg.push_str("' just yet");
            return Err(CompileError::at(span, msg));
        }
        for a in &u.adverbs {
            match (&*a.name, &a.value) {
                ("ver" | "auth" | "api", Some(_)) => {}
                ("ver" | "auth" | "api", None) => {
                    let mut msg = String::from("The :");
                    msg.push_str(&a.name);
                    msg.push_str(" adverb of use takes a literal: :");
                    msg.push_str(&a.name);
                    msg.push_str("<...>");
                    return Err(CompileError::at(a.span, msg));
                }
                _ => {
                    let mut msg = String::from("The :");
                    msg.push_str(&a.name);
                    msg.push_str(
                        " adverb is not supported: MicroRaku links Raku modules (ver, auth and api adverbs only)",
                    );
                    return Err(CompileError::at(a.span, msg));
                }
            }
        }
        match u.kind {
            UseKind::Need => {
                self.check_available(m, span)?;
                self.mark_loaded(m);
                Ok(())
            }
            UseKind::Use => {
                let args = import_args(u.args.as_ref()).map_err(|e| CompileError::at(span, e))?;
                self.check_available(m, span)?;
                self.mark_loaded(m);
                self.import_from(m, &args, true, span)
            }
            UseKind::Import => {
                let args = import_args(u.args.as_ref()).map_err(|e| CompileError::at(span, e))?;
                if !self.loaded_here(m) && !self.declared_pkgs.contains(m) {
                    let mut msg = String::from("import ");
                    msg.push_str(m);
                    msg.push_str(": ");
                    msg.push_str(m);
                    msg.push_str(" is not loaded here (use or need it first)");
                    return Err(CompileError::at(span, msg));
                }
                self.import_from(m, &args, true, span)
            }
            UseKind::No => Ok(()),
        }
    }

    /// A canonical spec from [`crate::CompileOptions::imports`] (an
    /// earlier REPL line's `use`): imported into the top scope.
    pub(crate) fn import_spec(&mut self, spec: &str, record: bool, span: Span) -> CResult<()> {
        let (need, m, args) = parse_spec(spec);
        let m = String::from(m);
        self.check_available(&m, span)?;
        self.mark_loaded(&m);
        if need {
            return Ok(());
        }
        self.import_from(&m, &args, record, span)
    }

    /// True if module `m` is known: linked into this image or provided by
    /// the VM (`?mod m`), or it exports something.
    pub(crate) fn is_module(&self, m: &str) -> bool {
        self.linked_modules.contains(m) || self.env.is_module(m) || {
            let mut n = String::from("?mod ");
            n.push_str(m);
            self.defined.contains(&n)
        }
    }

    fn check_available(&mut self, m: &str, span: Span) -> CResult<()> {
        if self.is_module(m) || !self.export_entries(m).is_empty() {
            return Ok(());
        }
        let mut msg = String::from("Could not find ");
        msg.push_str(m);
        msg.push_str(" (it is not linked into this program)");
        Err(CompileError::at(span, msg))
    }

    fn mark_loaded(&mut self, m: &str) {
        let s = self.f().scopes.last_mut().expect("scope");
        if !s.loaded.iter().any(|x| x == m) {
            s.loaded.push(String::from(m));
        }
    }

    /// True if module `m` was loaded (`use`/`need`) in an enclosing scope,
    /// or `m` is (inside) the module being compiled.
    pub(crate) fn loaded_here(&self, m: &str) -> bool {
        if let Some(u) = &self.unit_module {
            if u == m || (u.starts_with(m) && u[m.len()..].starts_with("::")) {
                return true;
            }
        }
        self.funcs
            .iter()
            .any(|f| f.scopes.iter().any(|s| s.loaded.iter().any(|x| x == m)))
    }

    /// Every export entry of module `m`: (sigil, tags, name, global).
    fn export_entries(&self, m: &str) -> Vec<(&'static str, Vec<String>, String, String)> {
        let mut out = Vec::new();
        for sigil in ["&", "$", "@", "%", ""] {
            let mut prefix = String::from(sigil);
            prefix.push_str(m);
            prefix.push_str("::EXPORT::");
            for g in self.names_with_prefix(&prefix) {
                let rest = &g[prefix.len()..];
                let Some((tags, name)) = rest.split_once("::") else {
                    continue;
                };
                let tags: Vec<String> = tags.split(',').map(String::from).collect();
                out.push((sigil, tags, String::from(name), g.clone()));
            }
        }
        out
    }

    /// Names known to the VM or defined by this compile, with `prefix`.
    pub(crate) fn names_with_prefix(&self, prefix: &str) -> Vec<String> {
        let mut set = Vec::new();
        self.env
            .each_with_prefix(prefix, &mut |n: &str| {
                set.push(String::from(n));
            });
        for n in self
            .defined
            .range::<str, _>((core::ops::Bound::Included(prefix), core::ops::Bound::Unbounded))
            .take_while(|n| n.starts_with(prefix))
        {
            if !set.contains(n) {
                set.push(n.clone());
            }
        }
        set
    }

    /// What the compiler knows about global `name` (this compile's, else
    /// the environment's).
    pub(crate) fn sym_info(&self, name: &str) -> Option<SymInfo> {
        match self.info.iter().find(|(n, _)| n == name) {
            Some((_, i)) => Some(i.clone()),
            None => self.env.info(name),
        }
    }

    /// Imports `m`'s exports selected by `args` into the current scope as
    /// lexical aliases. `record`: the names count as declared by this
    /// scope (a declaration of the same name is a redeclaration); false for
    /// a REPL's earlier imports.
    pub(crate) fn import_from(
        &mut self,
        m: &str,
        args: &ImportArgs,
        record: bool,
        span: Span,
    ) -> CResult<()> {
        let entries = self.export_entries(m);
        for t in &args.tags {
            let ok = if t == ALL {
                !entries.is_empty()
            } else {
                entries.iter().any(|(_, tags, _, _)| tags.contains(t))
            };
            if !ok {
                let mut msg = String::from("Error while importing from '");
                msg.push_str(m);
                msg.push_str("': no such tag '");
                msg.push_str(t);
                msg.push('\'');
                return Err(CompileError::at(span, msg));
            }
        }
        for (sigil, tags, name, entry) in entries {
            if !args.selects(&tags) {
                continue;
            }
            let mut alias = String::from(sigil);
            alias.push_str(&name);
            // An exported variable is one container: the alias is the
            // `our` global itself.
            let target = if matches!(sigil, "$" | "@" | "%") {
                let mut q = String::from(sigil);
                q.push_str(m);
                q.push_str("::");
                q.push_str(&name);
                if self.env.knows(&q) || self.defined.contains(&q) {
                    q
                } else {
                    entry.clone()
                }
            } else {
                entry.clone()
            };
            let info = self.sym_info(&target);
            let constant = match &info {
                Some(SymInfo::Const(c)) => self.const_word(c).map(|w| (w, c.clone())),
                _ => None,
            };
            let loc = match &constant {
                Some((w, _)) => Loc::Const(self.kconst(*w, span)?),
                None => {
                    if !self.env.knows(&target) && !self.defined.contains(&target) {
                        continue;
                    }
                    self.alias_loc(&target)
                }
            };
            // A class, constant or variable this scope imported from
            // another symbol: Rakudo's "Redeclaration" (only `&` subs
            // follow "the later import wins"). The same symbol again is
            // fine.
            let here = self.fr().scopes.last().expect("scope");
            if record && !alias.starts_with('&') {
                if let Some((_, t)) = here.imported.iter().rev().find(|(a, _)| *a == alias) {
                    if *t != target {
                        return Err(redeclaration(&alias, span));
                    }
                    continue;
                }
            }
            // The same symbol imported again (`use M` twice, a REPL line
            // repeating an earlier line's `use`): nothing to do.
            if here.vars.iter().rev().find(|(n, _)| *n == alias).map(|(_, l)| *l) == Some(loc) {
                continue;
            }
            if record {
                self.check_import_redeclare(&alias, span)?;
            }
            if let Some(SymInfo::Sub { multi: true, .. }) = &info {
                self.check_multi_import(&alias, m, &target, span)?;
            }
            self.declare(&alias, loc);
            if let Some((_, c)) = constant {
                self.consts.insert(alias.clone(), c);
            }
            match info {
                Some(SymInfo::Sub { rw, .. }) if !rw.is_empty() => {
                    self.rw_subs.insert(alias.clone(), rw);
                }
                Some(SymInfo::Class(crate::ClassInfo(Some(mm)))) => {
                    self.mmio_classes.insert(alias.clone(), mm);
                }
                _ => {}
            }
            if record {
                let s = self.f().scopes.last_mut().expect("scope");
                s.imported.push((alias, target));
            }
        }
        Ok(())
    }

    /// Importing `alias` where this scope declared it is a redeclaration
    /// (Rakudo, both orders).
    fn check_import_redeclare(&self, alias: &str, span: Span) -> CResult<()> {
        let s = self.fr().scopes.last().expect("scope");
        if s.vars.iter().any(|(n, _)| n == alias) && !s.imported.iter().any(|(n, _)| n == alias) {
            return Err(redeclaration(alias, span));
        }
        Ok(())
    }

    /// **(Simplified)** An imported multi does not merge with another
    /// multi of the same name (a builtin, an earlier import, a local
    /// multi): that is an error instead of silently hiding candidates.
    fn check_multi_import(&mut self, alias: &str, m: &str, target: &str, span: Span) -> CResult<()> {
        let existing = self.resolve_quiet(alias);
        let builtin = existing.is_none() && self.env.knows(alias);
        let clash = match existing {
            Some(Loc::Import(i)) => self.alias_targets[i as usize] != target,
            Some(Loc::Global(g)) => self.imports.get(target).copied() != Some(g),
            Some(_) => true,
            None => builtin,
        };
        if clash {
            let mut msg = String::from("Cannot import multi ");
            msg.push_str(alias);
            msg.push_str(" from ");
            msg.push_str(m);
            msg.push_str(": a ");
            msg.push_str(alias);
            msg.push_str(
                " is already visible here, and MicroRaku does not merge multi candidates from several places yet (PROFILE.md: Simplified); rename one or call it qualified",
            );
            return Err(CompileError::at(span, msg));
        }
        Ok(())
    }

    /// The [`Loc::Import`] of global `target` (one index per target).
    fn alias_loc(&mut self, target: &str) -> Loc {
        let i = match self.alias_targets.iter().position(|t| t == target) {
            Some(i) => i,
            None => {
                self.alias_targets.push(String::from(target));
                self.alias_targets.len() - 1
            }
        };
        Loc::Import(i as u16)
    }

    /// A declaration of `name` in a scope that imported it is a
    /// redeclaration.
    pub(crate) fn check_redeclare(&self, name: &str, span: Span) -> CResult<()> {
        let s = self.fr().scopes.last().expect("scope");
        if s.imported.iter().any(|(n, _)| n == name) {
            return Err(redeclaration(name, span));
        }
        Ok(())
    }

    /// For a qualified `name` under a module that is not loaded here (nor
    /// the module being compiled): Rakudo's message. `None` when visible.
    pub(crate) fn hidden_qualified(&self, name: &str) -> Option<String> {
        let (sigil, bare) = split_sigil(name);
        if !bare.contains("::") {
            return None;
        }
        let parts: Vec<&str> = bare.split("::").collect();
        let mut module: Option<String> = None;
        let mut prefix = String::new();
        for p in &parts[..parts.len() - 1] {
            if !prefix.is_empty() {
                prefix.push_str("::");
            }
            prefix.push_str(p);
            if self.is_module(&prefix) {
                module = Some(prefix.clone());
            }
        }
        let m = module?;
        if self.loaded_here(&m) {
            return None;
        }
        let pkg = parts[..parts.len() - 1].join("::");
        let mut msg = String::from("Could not find symbol '");
        msg.push_str(sigil);
        msg.push_str(parts[parts.len() - 1]);
        msg.push_str("' in '");
        msg.push_str(&pkg);
        msg.push('\'');
        Some(msg)
    }

    /// Rakudo's message for a qualified `name` under a module that is
    /// loaded here but has no such symbol (`Could not find symbol '&x' in
    /// 'Foo'`): `None` for names under no module.
    pub(crate) fn missing_qualified(&self, name: &str) -> Option<String> {
        let (sigil, bare) = split_sigil(name);
        let (pkg, last) = bare.rsplit_once("::")?;
        let mut prefix = String::new();
        let mut under = false;
        for p in pkg.split("::") {
            if !prefix.is_empty() {
                prefix.push_str("::");
            }
            prefix.push_str(p);
            under |= self.is_module(&prefix);
        }
        if !under {
            return None;
        }
        let mut msg = String::from("Could not find symbol '");
        msg.push_str(sigil);
        msg.push_str(last);
        msg.push_str("' in '");
        msg.push_str(pkg);
        msg.push('\'');
        Some(msg)
    }

    // ---- naming --------------------------------------------------------------

    /// The package export entries of the current unit belong to: the
    /// module (a module unit), else the innermost declared package.
    fn export_owner(&self) -> Option<String> {
        self.unit_module.clone().or_else(|| self.module.clone())
    }

    /// Defines the globals of a package-level symbol `sym` (`&f`, `$x`,
    /// `Point`, `ANSWER`) and returns the home global (where its value
    /// lives; `None`: a register of the current routine) with every name
    /// defined for it. `our`: declared (or implicitly) `our`; `tags`: its
    /// `is export` tags; `top_export`: export a plain top-level name of a
    /// program/library (subs and classes).
    pub(crate) fn sym_globals(
        &mut self,
        sym: &str,
        our: bool,
        explicit_our: bool,
        tags: Option<&[String]>,
        top_export: bool,
        span: Span,
    ) -> CResult<Option<(u16, Vec<String>)>> {
        let (sigil, bare) = split_sigil(sym);
        let is_var = matches!(sigil, "$" | "@" | "%");
        if explicit_our && self.implicit_pkg {
            let mut m = String::from("declare `unit module ");
            m.push_str(self.unit_module.as_deref().unwrap_or(""));
            m.push_str(";` to use `our`");
            return Err(CompileError::at(span, m));
        }
        if let (Some(tags), Some(owner)) = (tags, self.export_owner()) {
            let entry = export_name(sigil, &owner, tags, bare);
            if is_var && !our {
                return Err(CompileError::at(
                    span,
                    "Can't apply trait 'is export' on a my scoped variable. Only our scoped variables are supported.",
                ));
            }
            if our {
                let home_name = self.qualified(sym);
                let home = self.define_global(&home_name, true, span)?;
                let e = self.define_global(&entry, true, span)?;
                if !is_var {
                    self.mirrors.push((home, e));
                }
                return Ok(Some((home, alloc::vec![home_name, entry])));
            }
            let home = self.define_global(&entry, true, span)?;
            return Ok(Some((home, alloc::vec![entry])));
        }
        if tags.is_some() && is_var && !our {
            return Err(CompileError::at(
                span,
                "Can't apply trait 'is export' on a my scoped variable. Only our scoped variables are supported.",
            ));
        }
        if our && (self.module.is_some() || explicit_our || self.at_top()) {
            let home_name = self.qualified(sym);
            let flags_export = true;
            let home = self.define_global(&home_name, flags_export, span)?;
            return Ok(Some((home, alloc::vec![home_name])));
        }
        if !self.at_top() {
            return Ok(None);
        }
        if let Some(u) = self.unit_module.clone() {
            let mut n = String::from("!");
            n.push_str(&u);
            n.push('!');
            n.push_str(sym);
            let g = self.define_global(&n, false, span)?;
            return Ok(Some((g, alloc::vec![n])));
        }
        let export = self.export_top(top_export) || tags.is_some();
        let n = String::from(sym);
        let g = self.define_global(&n, export, span)?;
        Ok(Some((g, alloc::vec![n])))
    }

    /// Records [`SymInfo`] for module globals (exported or `our`), and
    /// for a REPL line's constants (ADR 0016 D9).
    pub(crate) fn record_info(&mut self, names: &[String], info: SymInfo) {
        let repl_const = self.kind == UnitKind::Repl && matches!(info, SymInfo::Const(_));
        if self.unit_module.is_none() && self.module.is_none() && !repl_const {
            return;
        }
        for n in names {
            if !n.starts_with('!') {
                self.info.retain(|(x, _)| x != n);
                self.info.push((n.clone(), info.clone()));
            }
        }
    }

    /// Stores register `v` into global `g` and its mirrors.
    pub(crate) fn set_global(&mut self, v: Reg, g: u16) {
        self.emit_abx(Op::SetGlobal, v, g);
        let n = self.mirrors.len();
        for i in 0..n {
            let (home, m) = self.mirrors[i];
            if home == g {
                self.emit_abx(Op::SetGlobal, v, m);
            }
        }
    }

    /// A compile-time constant of a module that is `our` or exported:
    /// its globals get the value now (the init's pre-pass), and importers
    /// on the host fold it.
    pub(crate) fn constant_globals(
        &mut self,
        name: &str,
        c: &ConstVal,
        our: bool,
        tags: Option<&[String]>,
        span: Span,
    ) -> CResult<()> {
        // A REPL line's constants are globals for later lines (ADR 0016
        // D9), set at the start of the line.
        if tags.is_none() && !(our && self.module.is_some()) && self.kind != UnitKind::Repl {
            return Ok(());
        }
        let Some((g, names)) = self.sym_globals(name, our, false, tags, false, span)? else {
            return Ok(());
        };
        let r = self.alloc(span)?;
        self.load_constval(c, Some(r), span)?;
        self.set_global(r, g);
        self.release(r as u16);
        // Importers and later lines fold scalars; a container's word is
        // this image's, so they read the global (ADR 0016 D9).
        let info = match c.is_scalar() {
            true => c.clone(),
            false => ConstVal::Runtime,
        };
        self.record_info(&names, SymInfo::Const(info));
        Ok(())
    }
}

fn redeclaration(name: &str, span: Span) -> CompileError {
    let mut m = String::from("Redeclaration of symbol '");
    m.push_str(name);
    m.push_str("'.");
    CompileError::at(span, m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn use_of(src: &str) -> UseStmt {
        let u = parser::parse(src).ok().expect("parses");
        match &u.stmts[0].kind {
            StmtKind::Use(u) => (**u).clone(),
            _ => panic!("not a use"),
        }
    }

    #[test]
    fn import_args_forms() {
        let a = |s: &str| import_args(use_of(s).args.as_ref());
        assert_eq!(a("use M;"), Ok(ImportArgs::default_tags()));
        assert_eq!(a("use M ();"), Ok(ImportArgs::default()));
        assert_eq!(a("use M <x y>;"), Ok(ImportArgs::default()));
        assert_eq!(a("use M 'x';"), Ok(ImportArgs::default()));
        let t = a("use M :a :b, :a;").unwrap();
        assert_eq!(t.tags, ["a", "b"]);
        assert!(!t.default);
        assert!(a("use M :!a;").unwrap_err().contains(":!a"));
        assert!(a("use M 1 + 2;").is_err());
    }

    #[test]
    fn selection() {
        let s = |v: &[&str]| v.iter().map(|x| String::from(*x)).collect::<Vec<_>>();
        let d = ImportArgs::default_tags();
        assert!(d.selects(&s(&["DEFAULT"])));
        assert!(d.selects(&s(&["MANDATORY"])));
        assert!(!d.selects(&s(&["debug"])));
        let none = ImportArgs::default();
        assert!(none.selects(&s(&["MANDATORY"])));
        assert!(!none.selects(&s(&["DEFAULT"])));
        let all = parse_spec("M :ALL").2;
        assert!(all.selects(&s(&["debug"])));
        let dbg = parse_spec("M :debug").2;
        assert!(dbg.selects(&s(&["DEFAULT", "debug"])));
        assert!(!dbg.selects(&s(&["DEFAULT"])));
    }

    #[test]
    fn canonical_specs_round_trip() {
        for (src, spec) in [
            ("use Foo::Bar;", Some("Foo::Bar")),
            ("use Foo :b :a;", Some("Foo :b :a")),
            ("use Foo ();", Some("Foo ()")),
            ("use Foo <x>;", Some("Foo ()")),
            ("need Foo;", Some("need Foo")),
            ("import Foo :x;", Some("Foo :x")),
            ("use lib 'lib';", None),
            ("no precompilation;", None),
            ("use v6.d;", None),
        ] {
            let got = canonical_use(&use_of(src));
            assert_eq!(got.as_deref(), spec, "{src}");
            if let Some(spec) = spec {
                let (need, name, args) = parse_spec(spec);
                assert_eq!(need, src.starts_with("need"));
                assert!(src.contains(name));
                let u = use_of(src);
                if !need {
                    let want = import_args(u.args.as_ref()).unwrap();
                    assert_eq!(args.default, want.default, "{src}");
                    assert_eq!(args.tags, want.tags, "{src}");
                }
            }
        }
    }

    #[test]
    fn export_tag_sets() {
        let unit = parser::parse(
            "sub a is export {}\nsub b is export(:x, :DEFAULT) {}\nsub c {}\nmulti sub m(Int) is export(:p) {}\nmulti sub m(Str) is export(:q) {}\nconstant K is export(:MANDATORY) = 1;\nour $v is export = 2;\nclass P is export {}\nenum E is export <e1 e2>;\nsub infix:<+++>($a, $b) is export is tighter(&infix:<*>) {}\nmodule Inner { our sub deep is export {} }",
        )
        .ok()
        .unwrap();
        let ex = module_exports(&unit);
        let show: Vec<String> = ex
            .iter()
            .map(|e| {
                let mut s = e.name.clone();
                s.push('=');
                s.push_str(&e.tags.join(","));
                if e.term {
                    s.push_str(" term");
                }
                if e.operator.is_some() {
                    s.push_str(" op");
                }
                s
            })
            .collect();
        assert_eq!(
            show,
            [
                "&a=DEFAULT",
                "&b=DEFAULT,x",
                "&m=p,q",
                "K=MANDATORY term",
                "$v=DEFAULT",
                "P=DEFAULT",
                "e1=DEFAULT term",
                "e2=DEFAULT term",
                "&infix:<+++>=DEFAULT op",
                "&deep=DEFAULT",
            ]
        );
        assert_eq!(
            export_name("&", "Foo::Bar", &["DEFAULT".into(), "x".into()], "b"),
            "&Foo::Bar::EXPORT::DEFAULT,x::b"
        );
    }
}

impl Compiler<'_> {
    /// `?op <U> <operator> [<equiv|tighter|looser> <other>]` (DEFINE,
    /// EXPORT) for an exported operator sub: a board's REPL, which knows
    /// names only, declares the operator with its precedence from it
    /// instead of misparsing `1 ~~~ 2` as `1 ~~ ~2` (ADR 0013).
    pub(crate) fn operator_meta(&mut self, name: &str, traits: &[Trait], span: Span) -> CResult<()> {
        if !["infix:<", "prefix:<", "postfix:<"].iter().any(|p| name.starts_with(p)) {
            return Ok(());
        }
        let Some(owner) = self.export_owner() else {
            return Ok(());
        };
        let mut text = owner;
        text.push(' ');
        text.push_str(name);
        for t in traits {
            let (Some(ty), Some(arg)) = (&t.ty, &t.arg) else { continue };
            if !matches!(&*ty.name, "equiv" | "tighter" | "looser") {
                continue;
            }
            if let ExprKind::Var(v) = &arg.kind {
                text.push(' ');
                text.push_str(&ty.name);
                text.push(' ');
                text.push_str(&v.name);
                break;
            }
        }
        self.meta("?op ", &text, global::DEFINE | global::EXPORT, span)
    }
}

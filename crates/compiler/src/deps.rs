//! What compile-time code sees of the unit (ADR 0016 D6).
//!
//! A `constant` initialiser or a `BEGIN` block is compiled into an
//! evaluation image of its own. Besides the prelude and the builtins (and
//! an earlier REPL line's globals), it sees the unit's **textually earlier**
//! constants and top-level subs:
//!
//! * a scalar constant is a constant of the evaluation image (and folds
//!   there);
//! * a container constant (a List, Map or Pair in the image being compiled)
//!   is **mirrored**: its object graph is copied into the evaluation image,
//!   and the writer maps every copied container back to its word
//!   ([`Evaluator::eval`](crate::Evaluator::eval)'s `mirror`), so the
//!   initialiser runs once and identity holds;
//! * a top-level `sub` declared before it, and the subs those call, are
//!   compiled into the evaluation image as lexical subs (with their own
//!   `state`).
//!
//! Anything else of the unit (its variables, a later sub or constant, an
//! Array or Hash constant, a constant computed at run time, a nested or
//! multi sub, a module's names) makes the code run in place at run time,
//! with a reason that `--disasm` prints.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use parser::ast::*;

use crate::func::{Compiler, Loc};
use crate::scan::{self, BlockDecl};
use crate::ConstVal;

/// A unit's top-level sub, for compile-time code.
pub(crate) struct TopSub {
    /// `&name`.
    pub(crate) name: String,
    /// Source offset of its name.
    pub(crate) start: u32,
    /// The declaration, when compile-time code may use it (a plain `sub`);
    /// `None` for a multi or proto.
    pub(crate) decl: Option<RoutineDecl>,
}

/// What an evaluation needs from the unit.
pub(crate) struct Deps {
    /// Constants by name, with their constant-table index here.
    pub(crate) consts: Vec<(String, u16)>,
    /// Indexes into [`Compiler::top_subs`], in source order.
    pub(crate) subs: Vec<usize>,
    /// Names imported from modules the evaluating VM has (the prelude's
    /// `Board` and `Test`, an earlier REPL line's): name and global.
    pub(crate) imports: Vec<(String, String)>,
}

/// True for a statement that is a `BEGIN`, or a declaration or assignment
/// whose value is one (`my @t = BEGIN ...`); nested ones are not looked
/// for (they then cannot call the unit's subs at compile time).
fn has_begin(s: &Stmt) -> bool {
    fn begin(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Phaser { kind, .. } => *kind == PhaserKind::Begin,
            ExprKind::VarDecl(d) => match &d.init {
                Some(VarInit::Assign(x) | VarInit::Bind(x)) => begin(x),
                _ => false,
            },
            ExprKind::Infix { rhs, .. } => begin(rhs),
            _ => false,
        }
    }
    matches!(&s.kind, StmtKind::Expr(e) if begin(e))
}

/// `a`/`an` and a class name.
fn with_article(s: &mut String, name: &str) {
    let vowel = name.starts_with(['A', 'E', 'I', 'O', 'U', 'a', 'e', 'i', 'o', 'u']);
    s.push_str(if vowel { "an " } else { "a " });
    s.push_str(name);
}

impl Compiler<'_> {
    /// Records the top-level declarations compile-time code may name
    /// (called by the declaration pre-pass of the unit's top-level block,
    /// when there is an evaluator).
    pub(crate) fn note_top_decls(&mut self, stmts: &[Stmt], decls: &[BlockDecl<'_>]) {
        // A linked image compiles several units with one compiler.
        self.top_names.clear();
        self.top_subs.clear();
        // Only a unit with compile-time code needs them (a board REPL line
        // without it copies no sub).
        if !stmts.iter().any(has_begin) && !scan::has_constant(stmts) {
            return;
        }
        for d in decls {
            match d {
                BlockDecl::Var(vd) => {
                    if let DeclTarget::Var(v) = &vd.target {
                        self.top_names.push((scan::lex_name(v), v.span.start));
                    }
                }
                BlockDecl::Routine(r) if r.kind == RoutineKind::Sub => {
                    let Some(n) = &r.name else { continue };
                    let mut name = String::from("&");
                    name.push_str(&n.name);
                    let plain = matches!(r.multi, Multi::None | Multi::Only);
                    self.top_subs.push(TopSub {
                        name,
                        start: n.span.start,
                        decl: plain.then(|| (*r).clone()),
                    });
                }
                _ => {}
            }
        }
    }

    /// The globals compile-time code is compiled against: the evaluator's
    /// own ([`Evaluator::env`](crate::Evaluator::env), a tethered compile)
    /// or the unit's.
    pub(crate) fn eval_globals(&self) -> &dyn crate::Globals {
        self.eval.as_deref().and_then(|e| e.env()).unwrap_or(self.env)
    }

    /// True for a global of the unit's environment that the evaluator's
    /// own does not have, or that an earlier REPL line defined: the
    /// computer's VM never ran that line (ADR 0016 D8).
    fn earlier_line_only(&self, name: &str) -> bool {
        let Some(own) = self.eval.as_deref().and_then(|e| e.env()) else {
            return false;
        };
        self.env.redefinable(name) || (self.env.knows(name) && !own.knows(name))
    }

    /// Where `name` is declared in this unit's scopes (not globals or
    /// imports the image already has).
    fn unit_loc(&self, name: &str) -> Option<Loc> {
        (0..self.funcs.len())
            .rev()
            .find_map(|fi| self.find_in(fi, name))
    }

    /// The unit's constants and subs `stmts` (compile-time code at source
    /// offset `site`) needs, or why it cannot run at compile time.
    pub(crate) fn eval_deps(&self, stmts: &[Stmt], site: u32) -> Result<Deps, String> {
        let mut deps = Deps {
            consts: Vec::new(),
            subs: Vec::new(),
            imports: Vec::new(),
        };
        let mut names = scan::free_names(stmts);
        let mut i = 0;
        while i < names.len() {
            let name = names[i].clone();
            i += 1;
            let Some(loc) = self.unit_loc(&name) else {
                // Not (yet) declared here: a prelude name, the code's own,
                // or one the unit declares later.
                let later = self.top_names.iter().any(|(n, s)| *n == name && *s > site)
                    || self
                        .top_subs
                        .iter()
                        .any(|t| t.name == name && t.start > site);
                // Multis are declared after the pre-pass's constants.
                let multi = self
                    .top_subs
                    .iter()
                    .any(|t| t.name == name && t.decl.is_none());
                if later || multi {
                    let mut why = String::from("uses ");
                    why.push_str(&name);
                    why.push_str(if later {
                        " (declared later)"
                    } else {
                        " (a multi sub)"
                    });
                    return Err(why);
                }
                if self.earlier_line_only(&name) {
                    let mut why = String::from("uses ");
                    why.push_str(&name);
                    why.push_str(" (from an earlier line)");
                    return Err(why);
                }
                continue;
            };
            let mut why = String::from("uses ");
            why.push_str(&name);
            if let Loc::Import(a) = loc {
                // A module the evaluating VM has (the prelude's): the same
                // name there; another (a file module, linked into this
                // image only) is not loaded at compile time (ADR 0013).
                let target = &self.alias_targets[a as usize];
                if self.eval_globals().knows(target) {
                    if !deps.imports.iter().any(|(n, _)| *n == name) {
                        deps.imports.push((name, target.clone()));
                    }
                    continue;
                }
                why.push_str(" (from a module)");
                return Err(why);
            }
            if self.is_constant(&name) {
                match loc {
                    Loc::Const(k) => {
                        if !deps.consts.iter().any(|(n, _)| *n == name) {
                            deps.consts.push((name, k));
                        }
                        continue;
                    }
                    _ => {
                        let what = self
                            .mutable_consts
                            .iter()
                            .find(|(n, _)| *n == name)
                            .map(|(_, w)| *w)
                            .unwrap_or("computed at run time");
                        why.push_str(" (");
                        why.push_str(what);
                        why.push(')');
                        return Err(why);
                    }
                }
            }
            if name.starts_with('&') {
                match self.top_subs.iter().position(|t| t.name == name) {
                    Some(t) if self.top_subs[t].start > site => {
                        why.push_str(" (declared later)");
                        return Err(why);
                    }
                    Some(t) => match &self.top_subs[t].decl {
                        Some(r) => {
                            if !deps.subs.contains(&t) {
                                // In source order (top_subs is).
                                let at = deps.subs.partition_point(|&u| u < t);
                                deps.subs.insert(at, t);
                                for n in scan::routine_free_names(r) {
                                    if !names.contains(&n) {
                                        names.push(n);
                                    }
                                }
                            }
                            continue;
                        }
                        None => {
                            why.push_str(" (a multi sub)");
                            return Err(why);
                        }
                    },
                    None => return Err(why),
                }
            }
            return Err(why);
        }
        Ok(deps)
    }

    /// `do { sub ...; stmts }`: the evaluation's statements with the subs
    /// it uses, compiled as lexical subs of the evaluation image (it
    /// defines no global of them).
    pub(crate) fn with_subs(&self, subs: &[usize], stmts: &[Stmt], span: Span) -> Stmt {
        let mut body: Vec<Stmt> = Vec::new();
        for &t in subs {
            let Some(r) = &self.top_subs[t].decl else {
                continue;
            };
            let mut r = r.clone();
            r.scope = None;
            r.traits.retain(|t| {
                !(t.verb == TraitVerb::Is && t.ty.as_ref().is_some_and(|ty| &*ty.name == "export"))
            });
            body.push(Stmt {
                kind: StmtKind::Expr(Expr {
                    kind: ExprKind::Routine(Box::new(r)),
                    span,
                }),
                labels: Vec::new(),
                span,
            });
        }
        body.extend(stmts.iter().cloned());
        Stmt {
            kind: StmtKind::Expr(Expr {
                kind: ExprKind::StmtPrefix {
                    prefix: StmtPrefix::Do,
                    body: Box::new(Block {
                        sig: None,
                        stmts: body,
                        placeholders: Vec::new(),
                        implicit: false,
                        span,
                    }),
                },
                span,
            }),
            labels: Vec::new(),
            span,
        }
    }

    /// Declares the constants an evaluation image was given
    /// ([`Compiler::seeds`]) in its main scope.
    pub(crate) fn declare_seeds(&mut self, span: Span) -> crate::CResult<()> {
        for m in core::mem::take(&mut self.seed_loaded) {
            if let Some(s) = self.f().scopes.last_mut() {
                s.loaded.push(m);
            }
        }
        for (name, target) in core::mem::take(&mut self.seed_imports) {
            let i = self.alias_targets.len() as u16;
            self.alias_targets.push(target);
            self.declare(&name, Loc::Import(i));
        }
        let seeds = core::mem::take(&mut self.seeds);
        for (name, word, scalar) in seeds {
            let k = self.kconst(word, span)?;
            self.declare_constant(&name, Loc::Const(k));
            if let Some(c) = scalar {
                if let Some(bare) = name.strip_prefix('$') {
                    self.consts.insert(String::from(bare), c.clone());
                }
                self.consts.insert(name, c);
            }
        }
        Ok(())
    }

    /// The modules loaded where compile-time code runs that the
    /// evaluating VM has (`?mod NAME` is one of its globals): their
    /// qualified names are visible to the code too (`Board::chip()`).
    pub(crate) fn known_loaded(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for f in &self.funcs {
            for s in &f.scopes {
                for m in &s.loaded {
                    let mut g = String::from("?mod ");
                    g.push_str(m);
                    if self.eval_globals().knows(&g) && !out.contains(m) {
                        out.push(m.clone());
                    }
                }
            }
        }
        out
    }

    /// Why an Array or Hash constant `c` is not given to compile-time code
    /// (`an Array constant`, ...), from its image object.
    pub(crate) fn mutable_kind(&self, c: &ConstVal) -> &'static str {
        use bytecode::image::{kind, list, map};
        let ConstVal::Word { word, .. } = c else {
            return "a mutable constant";
        };
        match self.b.container_flags(*word) {
            Some((kind::LIST, f)) if f & list::ARRAY != 0 => "an Array constant",
            Some((kind::MAP, f)) if f & map::HASH != 0 => "a Hash constant",
            _ => "a constant holding an Array or Hash",
        }
    }
}

/// `value is a Point (unstorable)`.
pub fn unstorable_reason(class: &str, lazy: bool) -> String {
    let mut s = String::from("value is ");
    if lazy {
        s.push_str("a lazy ");
        s.push_str(class);
    } else {
        with_article(&mut s, class);
    }
    s.push_str(" (unstorable)");
    s
}

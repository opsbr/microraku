//! `compiler`: AST (`parser` crate) → bytecode image (`bytecode` crate).
//!
//! * [`compile`] turns a [`parser::CompUnit`] into a verified-format image
//!   (bytes). Images are position independent and run unchanged on the host
//!   or a board.
//! * [`Env`] is what the compiler knows about the world outside the unit:
//!   the names of globals the VM will provide at link time (builtin types,
//!   natives, prelude subs, earlier REPL lines) and module export tables. A
//!   REPL keeps one `Env` and adds each line's exported definitions, so
//!   top-level lexicals persist across lines.
//! * [`Evaluator`] runs code at compile time (`BEGIN`, non-foldable
//!   `constant` initialisers). The compiler never depends on the VM: the
//!   port injects one (`port-host` wraps `vm-core`).
//!
//! # Code generation model
//!
//! * One code object per routine/closure; registers are allocated per code
//!   object: locals at block entry (declarations are pre-scanned), temporaries
//!   stack-like above them.
//! * Top-level lexicals of a unit (`my` at file scope, top-level subs and
//!   classes) are *globals*: image global-table entries the VM links by
//!   name, so later REPL lines and the subs of the unit see them.
//! * Closures capture by value (flat closures). A variable that is both
//!   captured by an inner closure and mutated somewhere in its declaring
//!   routine (or is a captured named sub, for mutual recursion) lives in a
//!   Scalar box instead — decided at compile time by [`scan`], per
//!   `docs/design.md` "Containers".
//! * Control structures (`if`, loops, `given`, `try`, bare blocks) are
//!   inlined into their routine; only closures create code objects.
//! * Method calls carry a per-call-site inline-cache slot (RAM side table).
#![no_std]
#![warn(missing_docs)]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod call;
mod decl;
mod deps;
mod expr;
mod fold;
mod func;
#[cfg(feature = "image-lists")]
mod imagelit;
mod mmio;
mod module;
mod native;
mod scan;
mod stmt;

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use parser::ast::{CompUnit, Span};

pub use func::Compiler;
pub use module::{
    canonical_use, compile_linked, export_tags, import_args, module_exports, parse_spec, ExportSym,
    ImportArgs, LinkError, LinkUnit, Linked, PRAGMAS,
};

/// What kind of unit is compiled.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    /// A program: top-level definitions are exported (so a REPL or the
    /// evaluator can see them).
    Program,
    /// One REPL input: like a program; its definitions persist.
    Repl,
    /// The prelude: only subs, classes and `our`/`is export` symbols are
    /// exported; `class Int { ... }` augments a builtin class. A library
    /// that declares `unit module M` (the prelude's `Test` and `Board`)
    /// follows the module rules below for its names.
    Library,
    /// A module (ADR 0013): its top-level lexicals are private
    /// (`!M!&name`), `our` symbols are `<sigil>M::name`, exported symbols
    /// `<sigil>M::EXPORT::<tags>::name`; its mainline is an init routine
    /// of the image it is linked into ([`compile_linked`]).
    Module,
}

/// Compilation options.
#[derive(Clone)]
pub struct CompileOptions {
    /// Name recorded in the image and used in messages.
    pub source_name: String,
    /// Unit kind.
    pub kind: UnitKind,
    /// What the unit starts out importing, as if it began with these `use`
    /// statements (canonical specs, [`used_modules`]: `Test`, `Foo :a`,
    /// `Foo ()`, `need Foo`): a REPL passes what earlier lines used, so
    /// `use Test` on one line makes `ok` visible on the next (as in
    /// Rakudo's REPL), and a board's REPL that continues after the
    /// installed program passes the program's `?use` specs. A module that
    /// is gone (a fresh VM) is skipped silently.
    pub imports: Vec<String>,
    /// The use-name of a [`UnitKind::Module`] unit (`Foo::Bar` for `use
    /// Foo::Bar`); `None`: the unit's `unit module` name.
    pub module: Option<String>,
    /// Polled at every statement and expression (and passed to the code
    /// that compiles compile-time code): `Some(reason)` stops the compile
    /// with that message. A board uses it to stop a compile that is
    /// running out of Rust heap or stack (ADR 0012). The parser has the
    /// same hook ([`parser::ParseOptions::abort`]).
    pub abort: Option<parser::AbortHook>,
    /// The builtins and prelude a program is compiled against (ADR 0014
    /// D7): written into a [`UnitKind::Program`] image as the metadata
    /// global `?abi <build id> <prelude CRC>` ([`bytecode::meta`]), so a
    /// failed link or a board's banner can say what it was compiled for.
    /// Set for images that outlive the session (`--board` runs and
    /// installs, `--compile -o`); the VM never refuses an image for it.
    pub abi: Option<bytecode::meta::Abi>,
    /// The chip whose registers the image is for (`rp2350`, `rp2040`), when
    /// the caller knows it (the tethered host from `HELLO`, a board's own
    /// REPL, `--compile --chip`): an image that declares an MMIO class or
    /// accesses registers gets `?mmio <chip>`, and a VM on another chip
    /// refuses it at load (ADR 0014 D7). `None`: chip-neutral.
    pub chip: Option<&'static str>,
    /// Image-object stress mode (ADR 0016 D10, `MICRORAKU_IMAGE_LISTS=1`):
    /// in rvalue positions every list literal whose elements are all
    /// literals (`(1, 2, 3)`, `<a b c>`, nested, `$(...)` of one), every
    /// literal Pair and every `.Map` of a literal list of Pairs becomes an
    /// image `LIST`, `PAIR` or `MAP` constant, so the spec suite and the
    /// difftests exercise the VM's image paths. A test aid: a literal
    /// evaluated twice is then the same object for `===`.
    /// Only with the `image-lists` feature (the host tools); without it
    /// the flag does nothing.
    pub image_lists: bool,
}

impl Default for CompileOptions {
    fn default() -> Self {
        CompileOptions {
            source_name: String::from("-e"),
            kind: UnitKind::Program,
            imports: Vec::new(),
            module: None,
            abort: None,
            abi: None,
            chip: None,
            image_lists: false,
        }
    }
}

/// What the compiler asks about the world outside the unit: the globals
/// the VM will provide at link time. [`Env`] is a standalone set of names
/// (the host and the tethered front end); a board implements it over its
/// session VM's own global table, so the compile environment costs no RAM
/// (ADR 0012).
pub trait Globals {
    /// True if the VM provides `name`.
    fn knows(&self, name: &str) -> bool;
    /// Calls `f` with every known name that starts with `prefix`, in
    /// sorted order.
    fn each_with_prefix(&self, prefix: &str, f: &mut dyn FnMut(&str));
    /// True if `name` was defined by an earlier REPL line (a redeclaration
    /// reuses its slot).
    fn redefinable(&self, name: &str) -> bool;
    /// What the compiler knew about the global `name` when it compiled
    /// it ([`SymInfo`]): a host keeps it for the modules it loaded, so an
    /// importer folds their constants and passes containers to their
    /// `is rw` parameters. A board knows names only (`None`).
    fn info(&self, name: &str) -> Option<SymInfo> {
        let _ = name;
        None
    }
    /// True if `name` is a module the VM provides (its image defined the
    /// global `?mod <name>`): qualified names under it are visible only
    /// where it was loaded (ADR 0013).
    fn is_module(&self, name: &str) -> bool {
        let mut n = String::from("?mod ");
        n.push_str(name);
        self.knows(&n)
    }
}

impl Globals for Env {
    fn knows(&self, name: &str) -> bool {
        Env::knows(self, name)
    }

    fn each_with_prefix(&self, prefix: &str, f: &mut dyn FnMut(&str)) {
        for n in self.with_prefix(prefix) {
            f(n);
        }
    }

    fn redefinable(&self, name: &str) -> bool {
        Env::redefinable(self, name)
    }

    fn info(&self, name: &str) -> Option<SymInfo> {
        self.info.get(name).cloned()
    }
}

/// What the compiler knows about a module's global beyond its name, kept by
/// a host ([`Env::add_info`]) for the modules it loaded.
#[derive(Clone)]
pub enum SymInfo {
    /// A sub: the positions of its `is rw` parameters, and whether it is a
    /// multi dispatcher.
    Sub {
        /// `is rw` positional parameters.
        rw: Vec<usize>,
        /// A multi's dispatcher.
        multi: bool,
    },
    /// A constant with a compile-time value (an importer folds it).
    Const(ConstVal),
    /// A class (with its register map when it is `repr('MMIO')`).
    Class(ClassInfo),
    /// Nothing to know: a REPL line redeclared the global (what an
    /// earlier line recorded about it, a constant's value, is stale).
    Plain,
}

/// A class's compile-time facts ([`SymInfo::Class`]).
#[derive(Clone)]
pub struct ClassInfo(pub(crate) Option<mmio::MmioClass>);

/// The message of a compile stopped because a buffer could not grow.
pub const OUT_OF_MEMORY: &str = "Out of memory while compiling";

/// The compiler's view of the globals the VM will provide.
#[derive(Clone, Default)]
pub struct Env {
    known: BTreeSet<String>,
    /// Globals defined by earlier REPL lines: a REPL line redeclaring one
    /// reuses its slot instead of defining a new one (so a long REPL
    /// session does not keep every shadowed value alive).
    redefinable: BTreeSet<String>,
    /// [`SymInfo`] of module globals (host only).
    info: alloc::collections::BTreeMap<String, SymInfo>,
}

impl Env {
    /// An empty environment.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a global name (`&say`, `$x`, `Int`, `&Test::ok`).
    pub fn add(&mut self, name: &str) {
        self.known.insert(String::from(name));
    }

    /// True if the VM provides `name`.
    pub fn knows(&self, name: &str) -> bool {
        self.known.contains(name)
    }

    /// Every known name with the given prefix.
    pub fn with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.known
            .range::<str, _>((
                core::ops::Bound::Included(prefix),
                core::ops::Bound::Unbounded,
            ))
            .take_while(move |n| n.starts_with(prefix))
            .map(|s| s.as_str())
    }

    /// Like [`add_exports`](Self::add_exports) for a REPL line: its globals
    /// may be redeclared by later lines, which then reuse the same slot.
    pub fn add_repl_exports(&mut self, image: &[u8]) {
        if let Ok(view) = bytecode::Image::from_bytes(image) {
            for i in 0..view.global_count() {
                let g = view.global(i);
                if g.flags & bytecode::image::global::EXPORT != 0 {
                    self.add(g.name);
                    self.redefinable.insert(String::from(g.name));
                }
            }
        }
    }

    /// Records what the compiler knew about a module global (from
    /// [`Linked::info`]).
    pub fn add_info(&mut self, name: &str, info: SymInfo) {
        self.info.insert(String::from(name), info);
    }

    /// True if `name` was defined by an earlier REPL line.
    pub fn redefinable(&self, name: &str) -> bool {
        self.redefinable.contains(name)
    }

    /// Records the exported globals of a compiled image (call after the VM
    /// loaded it).
    pub fn add_exports(&mut self, image: &[u8]) {
        if let Ok(view) = bytecode::Image::from_bytes(image) {
            for i in 0..view.global_count() {
                let g = view.global(i);
                if g.flags & bytecode::image::global::EXPORT != 0 {
                    self.add(g.name);
                }
            }
        }
    }
}

/// A compile-time constant value (the result of an [`Evaluator`]).
#[derive(Clone, PartialEq)]
#[cfg_attr(test, derive(Debug))]
pub enum ConstVal {
    /// Nil
    Nil,
    /// A Bool.
    Bool(bool),
    /// An Int.
    Int(i64),
    /// A Num.
    Num(f64),
    /// A Str.
    Str(String),
    /// A container (List, Seq, Map, Pair; an Array or a Hash as content)
    /// already written into an image being compiled (ADR 0016 D7): its
    /// constant-table word there. Valid only in that image's builder.
    Word {
        /// The constant-table word (C set, I clear).
        word: u32,
        /// It is or holds an Array or a Hash: the program copies it into
        /// the heap once, into a global (ADR 0016 D5).
        mutable: bool,
        /// The [`ImageBuilder::id`](bytecode::image::ImageBuilder::id) of
        /// the builder the word belongs to.
        builder: u32,
    },
    /// The code ran, but its value (an object, a Range, a lazy list ...)
    /// cannot be stored in an image: the compiler evaluates the expression
    /// at run time instead.
    Runtime,
}

impl ConstVal {
    /// True for a value with a constant-table word of its own in any
    /// image (not a container [`Word`](ConstVal::Word), not `Runtime`):
    /// what another unit may fold.
    pub fn is_scalar(&self) -> bool {
        !matches!(self, ConstVal::Word { .. } | ConstVal::Runtime)
    }

    /// True for a container holding an Array or a Hash (ADR 0016 D5).
    pub fn is_mutable(&self) -> bool {
        matches!(self, ConstVal::Word { mutable: true, .. })
    }
}

/// Why an [`Evaluator`] returned no value.
#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
pub enum EvalError {
    /// The evaluator could not load or link the image (a name it does not
    /// have): the constant runs at run time, with this reason.
    Unavailable(String),
    /// The evaluation died: a compile error.
    Died(String),
}

/// Runs code at compile time (`BEGIN`, `constant`).
pub trait Evaluator {
    /// Loads and runs `image` (compiled in the same [`Env`]) and returns
    /// the value of its main code: scalars as [`ConstVal`]s, containers
    /// written into `out` (the image being compiled) as
    /// [`ConstVal::Word`]. `mirror` maps containers of `image` that were
    /// copied from `out` to their words in `out`, sorted by offset
    /// (ADR 0016 D6, D7).
    fn eval(
        &mut self,
        image: Vec<u8>,
        out: &mut bytecode::image::ImageBuilder,
        mirror: &[(u32, u32)],
    ) -> Result<ConstVal, EvalError>;

    /// Why the last [`eval`](Self::eval) returned [`ConstVal::Runtime`]
    /// (`value is a Point (unstorable)`), if the evaluator knows.
    fn unstorable(&mut self) -> Option<String> {
        None
    }

    /// A note for `microraku --disasm`: why a constant runs at run time
    /// (`constant @T at run time: uses $v`, ADR 0016 D6). Dropped by
    /// default.
    fn note(&mut self, _note: &str) {}

    /// The globals of the evaluator's VM, when they are not the unit's
    /// environment: a tethered compile evaluates on the computer, whose VM
    /// has the prelude but never ran the session's earlier lines (ADR 0016
    /// D8). Evaluation images are then compiled against these, and code
    /// that names a global only the unit's environment has (or one an
    /// earlier REPL line redefined) runs in place. `None`: the unit's.
    fn env(&self) -> Option<&dyn Globals> {
        None
    }

    /// The evaluator's VM is not the one that runs the program (a tethered
    /// compile, ADR 0016 D8): a `BEGIN` in statement position, and code
    /// whose evaluation image defines globals, run in place, where their
    /// effects must exist; only values are computed here.
    fn detached(&self) -> bool {
        false
    }
}

pub use deps::unstorable_reason;

/// A compile error with its location.
#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
pub struct CompileError {
    /// The message (Rakudo-like where practical).
    pub message: String,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub col: u32,
}

impl CompileError {
    pub(crate) fn at(span: Span, message: impl Into<String>) -> Self {
        CompileError {
            message: message.into(),
            line: span.line,
            col: span.col,
        }
    }

    /// `"line:col: message"`.
    pub fn render(&self) -> String {
        let mut s = String::new();
        bytecode::verify::push_u32(&mut s, self.line);
        s.push(':');
        bytecode::verify::push_u32(&mut s, self.col);
        s.push_str(": ");
        s.push_str(&self.message);
        s
    }
}

pub(crate) type CResult<T> = Result<T, CompileError>;

/// Compiles a unit to image bytes. `eval` is used for `BEGIN` blocks and
/// constants that cannot be folded; without it they are evaluated at run
/// time in program order.
pub fn compile<'a>(
    unit: &CompUnit,
    env: &'a dyn Globals,
    opts: &'a CompileOptions,
    eval: Option<&'a mut dyn Evaluator>,
) -> Result<Vec<u8>, CompileError> {
    Compiler::new(env, opts, eval).compile_unit(unit)
}

/// Like [`compile`], also returning what the compiler knows about the
/// globals the image defines ([`Linked::info`]): a REPL keeps it for later
/// lines (a constant's value or that the name is a constant, ADR 0016 D9).
/// Not inlined: the compiler's state stays in this frame, not in the
/// caller's (a board's REPL loop).
#[inline(never)]
pub fn compile_with_info<'a>(
    unit: &CompUnit,
    env: &'a dyn Globals,
    opts: &'a CompileOptions,
    eval: Option<&'a mut dyn Evaluator>,
) -> Result<Linked, CompileError> {
    Compiler::new(env, opts, eval).compile_unit_linked(unit)
}

/// The modules a unit `use`s, `need`s or `import`s at its top level, in
/// order, as canonical specs ([`canonical_use`]: `Test`, `Foo :a :b`,
/// `Foo ()`, `need Foo`; pragmas, versions and `no` excluded). A REPL
/// remembers them and passes them to later lines as
/// [`CompileOptions::imports`], so a `use` lasts for the session; a
/// program image records them as `?use <spec>` globals (ADR 0013).
pub fn used_modules(unit: &CompUnit) -> Vec<String> {
    used_specs(&unit.stmts)
}

pub(crate) fn used_specs(stmts: &[parser::ast::Stmt]) -> Vec<String> {
    use parser::ast::StmtKind;
    let mut v: Vec<String> = Vec::new();
    for s in stmts {
        if let StmtKind::Use(u) = &s.kind {
            if let Some(spec) = canonical_use(u) {
                if !v.contains(&spec) {
                    v.push(spec);
                }
            }
        }
    }
    v
}

/// Parses and compiles source text (convenience for tools and tests).

pub fn compile_str<'a>(
    src: &str,
    env: &'a dyn Globals,
    opts: &'a CompileOptions,
    eval: Option<&'a mut dyn Evaluator>,
) -> Result<Vec<u8>, CompileError> {

    let unit = parser::parse(src).map_err(|e| CompileError {
        message: e.message,
        line: e.span.line,
        col: e.span.col,
    })?;
    compile(&unit, env, opts, eval)
}

#[cfg(test)]
mod tests;

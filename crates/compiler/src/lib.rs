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
mod expr;
mod fold;
mod func;
mod mmio;
mod native;
mod scan;
mod stmt;

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use parser::ast::{CompUnit, Span};

pub use func::Compiler;

/// What kind of unit is compiled.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    /// A program: top-level definitions are exported (so a REPL or the
    /// evaluator can see them).
    Program,
    /// One REPL input: like a program; its definitions persist.
    Repl,
    /// The prelude or a module: only subs, classes and `our`/`is export`
    /// symbols are exported; `class Int { ... }` augments a builtin class.
    Library,
}

/// Compilation options.
#[derive(Clone)]
pub struct CompileOptions {
    /// Name recorded in the image and used in messages.
    pub source_name: String,
    /// Unit kind.
    pub kind: UnitKind,
}

impl Default for CompileOptions {
    fn default() -> Self {
        CompileOptions {
            source_name: String::from("-e"),
            kind: UnitKind::Program,
        }
    }
}

/// The compiler's view of the globals the VM will provide.
#[derive(Clone, Default)]
pub struct Env {
    known: BTreeSet<String>,
    /// Globals defined by earlier REPL lines: a REPL line redeclaring one
    /// reuses its slot instead of defining a new one (so a long REPL
    /// session does not keep every shadowed value alive).
    redefinable: BTreeSet<String>,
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
    /// A List of constants.
    List(Vec<ConstVal>),
    /// The code ran, but its value (a Pair, a Hash, an object ...) cannot be
    /// stored in an image: the compiler evaluates the expression at run
    /// time instead.
    Runtime,
}

/// Runs code at compile time (`BEGIN`, `constant`).
pub trait Evaluator {
    /// Loads and runs an image compiled in the same [`Env`]; returns the
    /// value of its main code, or an error message.
    fn eval(&mut self, image: Vec<u8>) -> Result<ConstVal, String>;
}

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
    env: &'a Env,
    opts: &'a CompileOptions,
    eval: Option<&'a mut dyn Evaluator>,
) -> Result<Vec<u8>, CompileError> {
    Compiler::new(env, opts, eval).compile_unit(unit)
}

/// Parses and compiles source text (convenience for tools and tests).
pub fn compile_str<'a>(
    src: &str,
    env: &'a Env,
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

//! `parser`: a `no_std` Pratt parser for microraku's Raku subset (the Pico
//! profile, see `PROFILE.md`), producing the AST in [`ast`].
//!
//! Entry points:
//!
//! * [`parse`]: a whole program or module.
//! * [`parse_repl`]: one REPL input, telling "needs more input" apart from a
//!   real syntax error.
//! * [`parse_regex`]: a standalone regex pattern.
//! * [`ParseContext`]: the same three with state that outlives one call
//!   (declared terms and user-defined operators, for a REPL session or for
//!   names imported from the prelude and `use`d modules) and with
//!   [`ParseOptions`] (the nesting limit that bounds stack use).
//!
//! The AST contract and the main decisions are documented in
//! `docs/adr/0004-parser-and-ast.md`. With the `dump` feature (always on in
//! tests) the `dump` module renders the AST as S-expressions.
#![no_std]
#![warn(missing_docs)]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod ast;
mod cursor;
mod decl;
#[cfg(any(test, feature = "dump"))]
pub mod dump;
pub mod error;
mod expr;
mod quote;
pub mod regex;
mod sig;
mod stmt;
mod term;

#[cfg(test)]
mod tests;

use alloc::vec::Vec;

pub use ast::CompUnit;
pub use error::{ErrorKind, ParseError};
pub use regex::{parse_regex, RxFlags};

use ast::{Name, Regex, Span, Trait, UseStmt};
use cursor::{PResult, Parser, UserOp};

/// A hook the parser and the compiler poll while they work (see
/// [`ParseOptions::abort`]): `Some(reason)` stops them. A plain function
/// pointer, so it costs nothing to carry and is target-neutral; it reads
/// whatever state the embedder keeps (a board's allocation guard and stack
/// floor).
pub type AbortHook = fn() -> Option<&'static str>;

/// The message of an [`ErrorKind::Aborted`] error when a list whose length
/// follows the input could not grow.
pub const OUT_OF_MEMORY: &str = "Out of memory while parsing";

/// Limits for parsing.
#[derive(Clone, Copy)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct ParseOptions {
    /// Maximum nesting depth. Input nested deeper fails with "Nesting too
    /// deep" instead of overflowing the stack. One level is one nested
    /// bracket, block, signature, regex group or prefix operator, or one
    /// node of a left-nested operator/postfix chain (`a + b + c` uses two);
    /// some expensive constructs (argument lists, string interpolation)
    /// count more than one. The parser's stack use grows linearly with this
    /// value: see `docs/adr/0004-parser-and-ast.md` for the measured cost
    /// per level. The returned AST is never nested deeper than this, so
    /// recursive passes over it are bounded by the same number.
    pub max_depth: u32,
    /// Polled at every nesting step and statement; when it returns
    /// `Some(reason)` the parse stops with an [`ErrorKind::Aborted`] error
    /// carrying the reason. A board uses it to turn "the Rust heap is
    /// nearly full" or "the stack is nearly used up" into an error instead
    /// of a crash (ADR 0012). `None` (the default): never polled.
    pub abort: Option<AbortHook>,
}

impl ParseOptions {
    /// The default nesting limit (the host's).
    pub const DEFAULT_MAX_DEPTH: u32 = 48;

    /// The defaults with another nesting limit.
    pub fn with_max_depth(max_depth: u32) -> Self {
        ParseOptions {
            max_depth,
            ..Self::default()
        }
    }
}


impl Default for ParseOptions {
    fn default() -> Self {
        ParseOptions {
            max_depth: Self::DEFAULT_MAX_DEPTH,
            abort: None,
        }
    }
}

/// What a [`UseHook`] declares for the rest of the importing parse: the
/// imported names that parse as terms (sigilless exported constants and
/// variables, enum values) and the imported operators with their
/// precedence traits (`is tighter(&infix:<+>)`), exactly as their
/// declarations in the module read.
#[derive(Clone, Default)]
pub struct UseDecls {
    /// Names to declare as terms.
    pub terms: Vec<alloc::string::String>,
    /// Operators: the full routine name (`infix:<+++>`) and its traits.
    pub operators: Vec<(alloc::string::String, Vec<Trait>)>,
}

/// Called by the parser after each `use`, `need`, `import` and `no`
/// statement (ADR 0013, "The `use` hook"). A host loads the module there,
/// while parsing, as Rakudo does, so its exported terms and operators parse
/// in the rest of the importing unit. An `Err(message)` stops the parse
/// with a syntax error at the statement.
pub trait UseHook {
    /// The statement `u` (at `span`) was parsed.
    fn used(&mut self, u: &UseStmt, span: Span) -> Result<UseDecls, alloc::string::String>;
}

/// Parser state that persists across parses: names declared as terms
/// (constants, enum values, sigilless variables, types) and user-declared
/// operators (`sub infix:<+++>`). A REPL keeps one context for the session
/// so a declaration on one line is visible on the next; a compiler seeds one
/// with the prelude's and imported modules' terms and operators before
/// parsing a program.
///
/// A parse adds the declarations it sees to the context only when it
/// succeeds ([`ReplParse::Complete`] for [`ParseContext::parse_repl`]);
/// a failed or incomplete parse leaves the context unchanged.
#[derive(Clone, Default)]
pub struct ParseContext {
    terms: Vec<Name>,
    user_ops: Vec<UserOp>,
    /// Options for every parse through this context.
    pub options: ParseOptions,
}

impl ParseContext {
    /// An empty context with default options.
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty context with the given options.
    pub fn with_options(options: ParseOptions) -> Self {
        ParseContext {
            options,
            ..Self::default()
        }
    }

    /// Declare `name` as a term: a bare `name` then parses as
    /// [`ast::ExprKind::Ident`] instead of a listop call (`name + 1` is an
    /// addition, not `name(+1)`).
    pub fn declare_term(&mut self, name: &str) {
        if !self.is_term(name) {
            self.terms.push(name.into());
        }
    }

    /// True if `name` was declared as a term in this context.
    pub fn is_term(&self, name: &str) -> bool {
        self.terms.iter().any(|t| &**t == name)
    }

    /// Declare an operator from a routine name and its traits, exactly as a
    /// `sub` declaration in the source would: `name` is the full name
    /// (`infix:<+++>`, `prefix:<√>`, `postfix:<!>`) and `traits` may hold
    /// `is equiv/tighter/looser(&infix:<op>)`. Returns false (and does
    /// nothing) if `name` is not an operator name.
    pub fn declare_operator(&mut self, name: &str, traits: &[Trait]) -> bool {
        let mut p = Parser::new(
            "",
            core::mem::take(&mut self.terms),
            core::mem::take(&mut self.user_ops),
            self.options,
        );
        let ok = p.register_operator(name, traits);
        self.terms = p.terms;
        self.user_ops = p.user_ops;
        ok
    }

    /// Parse a complete program or module.
    pub fn parse(&mut self, src: &str) -> Result<CompUnit, ParseError> {
        self.parse_hooked(src, None)
    }

    /// Parse a complete program or module, calling `hook` after each
    /// `use`/`need`/`import`/`no` statement (ADR 0013).
    pub fn parse_with_hook<'a>(
        &mut self,
        src: &'a str,
        hook: &'a mut dyn UseHook,
    ) -> Result<CompUnit, ParseError> {
        self.parse_hooked(src, Some(hook))
    }

    fn parse_hooked<'a>(
        &mut self,
        src: &'a str,
        hook: Option<&'a mut dyn UseHook>,
    ) -> Result<CompUnit, ParseError> {
        self.run(src, hook, |p| {
            p.placeholders.push(Vec::new());
            let stmts = p.parse_statements(None, 0)?;
            if let Some((start, what)) = p.unterminated {
                return Err(p.unterminated(start, what));
            }
            Ok(CompUnit {
                stmts,
                span: p.span_range(0, src.len()),
            })
        })
    }

    /// Parse one REPL input (possibly several accumulated lines). Only
    /// [`ErrorKind::Incomplete`] asks for more input: "Nesting too deep"
    /// and an aborted parse are errors however the input ends.
    pub fn parse_repl(&mut self, src: &str) -> ReplParse {
        Self::repl_result(self.parse(src))
    }

    /// [`parse_repl`](Self::parse_repl) with a [`UseHook`].
    pub fn parse_repl_with_hook<'a>(&mut self, src: &'a str, hook: &'a mut dyn UseHook) -> ReplParse {
        Self::repl_result(self.parse_with_hook(src, hook))
    }

    fn repl_result(r: Result<CompUnit, ParseError>) -> ReplParse {
        match r {
            Ok(u) => ReplParse::Complete(u),
            Err(e) if e.is_incomplete() => ReplParse::Incomplete(e),
            Err(e) => ReplParse::Error(e),
        }
    }


    /// Parse a standalone regex pattern (see [`parse_regex`]); code blocks
    /// inside it see this context's terms and operators.
    pub fn parse_regex(&mut self, src: &str, flags: RxFlags) -> Result<Regex, ParseError> {
        self.run(src, None, |p| p.parse_regex_until('\0', flags))
    }

    /// Run `f` on a parser over `src` that owns this context's registries,
    /// then take them back, dropping what `f` added if it failed.
    fn run<'s, T>(
        &mut self,
        src: &'s str,
        hook: Option<&'s mut dyn UseHook>,
        f: impl FnOnce(&mut Parser<'s>) -> PResult<T>,
    ) -> PResult<T> {
        let (n_terms, n_ops) = (self.terms.len(), self.user_ops.len());
        let mut p = Parser::new(
            src,
            core::mem::take(&mut self.terms),
            core::mem::take(&mut self.user_ops),
            self.options,
        );
        p.hook = hook;
        let r = f(&mut p);
        self.terms = p.terms;
        self.user_ops = p.user_ops;
        if r.is_err() {
            self.terms.truncate(n_terms);
            self.user_ops.truncate(n_ops);
        }
        r
    }
}

/// Parse a complete program or module with a fresh [`ParseContext`].
pub fn parse(src: &str) -> Result<CompUnit, ParseError> {
    ParseContext::new().parse(src)
}

/// The outcome of parsing one REPL input.
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum ReplParse {
    /// The input is a complete program.
    Complete(CompUnit),
    /// The input ends inside an unfinished construct; read another line,
    /// append it (with a newline) and parse again.
    Incomplete(ParseError),
    /// The input is malformed.
    Error(ParseError),
}

/// Parse one REPL input with a fresh [`ParseContext`]. A REPL should keep
/// one context for the session and call [`ParseContext::parse_repl`], so
/// that operators and terms declared on earlier lines stay visible.
pub fn parse_repl(src: &str) -> ReplParse {
    ParseContext::new().parse_repl(src)
}

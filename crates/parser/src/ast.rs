//! The abstract syntax tree produced by the parser.
//!
//! This is the contract between `parser` and `compiler` (see
//! `docs/adr/0004-parser-and-ast.md`). Conventions:
//!
//! * Every node carries a [`Span`]: byte offsets into the source plus the
//!   1-based line and column (in codepoints) of its first character. That
//!   includes regex nodes ([`RxNode`]), variables ([`VarName`]) and declared
//!   names and labels ([`SpannedName`]).
//! * Large or rarely used parts are boxed ([`StmtKind`] control variants,
//!   [`ParamExtra`]) to keep nodes small; the unit tests pin the sizes.
//! * Nesting is bounded: the parser rejects input nested deeper than
//!   [`crate::ParseOptions::max_depth`], so recursive passes over the tree
//!   (and its `Drop`) are bounded too.
//! * Names are owned `Box<str>` ([`Name`]); package-qualified names keep their
//!   `::` separators (`X::AdHoc`).
//! * Declarations (`my`, `sub`, `class`, ...) are *expressions*, because Raku
//!   lets them appear anywhere a term can (`my $x = 1`, `my &f = sub {...}`).
//!   Control-flow statements (`if`, `for`, ...) are [`StmtKind`] variants.
//! * The parser resolves the purely syntactic questions the compiler cannot
//!   answer later: item vs. list assignment, named vs. positional arguments,
//!   block vs. hash composer, WhateverCode currying, regex sigspace and
//!   placeholder parameters. Everything that needs symbol or type knowledge is
//!   left to the compiler.

use alloc::boxed::Box;
use alloc::vec::Vec;

/// An identifier or package-qualified name (`foo`, `is-prime`, `X::AdHoc`).
pub type Name = Box<str>;

/// A name together with where it was written (declared names, labels).
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct SpannedName {
    /// The name.
    pub name: Name,
    /// Where it appears in the source.
    pub span: Span,
}

/// A source location: byte range plus the line/column of `start` (1-based,
/// column counted in codepoints).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Span {
    /// Byte offset of the first character.
    pub start: u32,
    /// Byte offset one past the last character.
    pub end: u32,
    /// 1-based line of `start`.
    pub line: u32,
    /// 1-based column (codepoints) of `start`.
    pub col: u32,
}

// ---------------------------------------------------------------------------
// Compilation unit and statements
// ---------------------------------------------------------------------------

/// A whole source file (or one REPL input).
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct CompUnit {
    /// Top-level statements in order.
    pub stmts: Vec<Stmt>,
    /// Span of the whole input.
    pub span: Span,
}

/// One statement.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Stmt {
    /// What the statement is.
    pub kind: StmtKind,
    /// Labels in front of the statement (`OUTER: for ...`), outermost first.
    pub labels: Vec<SpannedName>,
    /// Source span (without the terminating `;`).
    pub span: Span,
}

/// Statement kinds.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum StmtKind {
    /// An expression statement, including declarations.
    Expr(Expr),
    /// A bare block at statement level: runs immediately, once.
    Block(Block),
    /// `if`/`unless`/`with`/`without` with optional `elsif`/`orwith`/`else`.
    If(Box<IfStmt>),
    /// `while cond {...}` (`until` when [`WhileStmt::until`]). The body may
    /// be a pointy block receiving the condition value.
    While(Box<WhileStmt>),
    /// `repeat {...} while cond` / `repeat while cond {...}`: like
    /// [`StmtKind::While`] but the body runs before the first test.
    Repeat(Box<WhileStmt>),
    /// `loop (init; cond; step) {...}`, or bare `loop {...}` (all `None`).
    Loop(Box<LoopStmt>),
    /// `for LIST {...}` / `for LIST -> $a, $b {...}`. `expr` is the iterated
    /// expression (possibly a comma list); the body's signature (if any)
    /// binds the iteration values.
    For(Box<ExprBlock>),
    /// `given EXPR {...}`: `expr` becomes the topic `$_`.
    Given(Box<ExprBlock>),
    /// `when EXPR {...}`: smartmatch `$_` against `expr`, then `succeed`.
    When(Box<ExprBlock>),
    /// `default {...}`.
    Default(Block),
    /// `whenever SUPPLY -> $v {...}` inside `react`/`supply`; `expr` is the
    /// supply/promise/channel.
    Whenever(Box<ExprBlock>),
    /// `use`/`need`/`no`/`import`.
    Use(Box<UseStmt>),
    /// `also is Parent;` / `also does Role;` inside a package body.
    Also(Vec<Trait>),
    /// A statement with a trailing modifier: `say $_ for @a`.
    /// Multiple modifiers nest, innermost first.
    Modified(Box<ModifiedStmt>),
}

/// `while`/`until`/`repeat` loops.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct WhileStmt {
    /// Loop condition.
    pub cond: Expr,
    /// Loop body.
    pub body: Block,
    /// `until` instead of `while` (loop while the condition is false).
    pub until: bool,
}

/// A statement-control head expression with its body (`for`, `given`,
/// `when`, `whenever`; the [`StmtKind`] variant says what `expr` means).
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct ExprBlock {
    /// The head expression.
    pub expr: Expr,
    /// The body.
    pub body: Block,
}

/// A statement with a trailing modifier.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct ModifiedStmt {
    /// The modified statement.
    pub stmt: Stmt,
    /// Which modifier.
    pub modifier: Modifier,
    /// The modifier's expression (condition, list or topic).
    pub expr: Expr,
}

/// Statement modifier keywords.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Modifier {
    /// `stmt if cond`
    If,
    /// `stmt unless cond`
    Unless,
    /// `stmt with expr` (runs with `$_` set if defined)
    With,
    /// `stmt without expr`
    Without,
    /// `stmt while cond`
    While,
    /// `stmt until cond`
    Until,
    /// `stmt for list` (topicalises `$_`)
    For,
    /// `stmt given expr` (topicalises `$_`)
    Given,
    /// `stmt when matcher`
    When,
}

/// `if`/`unless`/`with`/`without` chains.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct IfStmt {
    /// The first clause and any `elsif`/`orwith` clauses, in order.
    pub clauses: Vec<CondClause>,
    /// The `else` block. Not allowed after `unless`/`without`.
    pub otherwise: Option<Block>,
}

/// One clause of an [`IfStmt`].
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct CondClause {
    /// Clause kind (`elsif` is [`CondKind::If`], `orwith` is [`CondKind::With`]).
    pub kind: CondKind,
    /// Condition.
    pub cond: Expr,
    /// Body; a pointy body receives the condition value.
    pub body: Block,
    /// Span from the keyword to the end of the body.
    pub span: Span,
}

/// Kind of a conditional clause.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum CondKind {
    /// Truthiness.
    If,
    /// Falsiness.
    Unless,
    /// Definedness (topicalises).
    With,
    /// Undefinedness.
    Without,
}

/// C-style or bare `loop`.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct LoopStmt {
    /// Initialiser.
    pub init: Option<Expr>,
    /// Condition (absent = forever).
    pub cond: Option<Expr>,
    /// Step expression.
    pub step: Option<Expr>,
    /// Body.
    pub body: Block,
}

/// `use`, `need`, `no`, `import`.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct UseStmt {
    /// Which keyword.
    pub kind: UseKind,
    /// Module name (`Test`, `Board::Pins`), or a version (`v6.d`).
    pub module: Name,
    /// True when `module` is a language version (`use v6.d`).
    pub is_version: bool,
    /// Import arguments (`use Foo <a b>`, `use lib 'x'`).
    pub args: Option<Expr>,
    /// Adverbs on the module name (`use Foo:ver<1.2+>:auth<zef:x>`), in
    /// source order (ADR 0013).
    pub adverbs: Vec<UseAdverb>,
}

/// One adverb on a `use`d module name: `:ver<1.2+>`, `:auth<zef:alice>`,
/// `:api<1>`, `:from<...>`.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct UseAdverb {
    /// The key (`ver`, `auth`, `api`, ...).
    pub name: Name,
    /// The value when it is a literal string or a one-word `<...>` list;
    /// `None` for any other value (`:ver(1.2)`, `:!ver`), which the
    /// compiler reports.
    pub value: Option<Name>,
    /// Where the adverb is.
    pub span: Span,
}

/// Module-loading keyword.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum UseKind {
    /// `use`: load and import.
    Use,
    /// `need`: load only.
    Need,
    /// `import`: import only.
    Import,
    /// `no`: pragma off.
    No,
}

/// A block: `{ ... }`, a pointy block `-> $x { ... }` or `<-> $x { ... }`.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Block {
    /// Explicit signature of a pointy block (`Some` with zero params for
    /// `-> { }`, which takes no arguments). `None` for a bare block, which
    /// takes an optional `$_` (or its placeholders).
    pub sig: Option<Box<Signature>>,
    /// Statements.
    pub stmts: Vec<Stmt>,
    /// Placeholder variables used directly in this block, in binding order:
    /// positional `$^x` sorted by name, then named `$:x` sorted by name.
    /// Each [`VarName::span`] is the first use.
    pub placeholders: Vec<VarName>,
    /// True when the block was synthesised around a single statement (a
    /// statement-prefix argument such as `try foo()`); it introduces no
    /// lexical scope of its own.
    pub implicit: bool,
    /// Span including the braces (and the `->` of a pointy block).
    pub span: Span,
}

// ---------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------

/// An expression node.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Expr {
    /// What the expression is.
    pub kind: ExprKind,
    /// Source span.
    pub span: Span,
}

/// Expression kinds.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum ExprKind {
    // ----- literals -----
    /// Integer literal.
    Int(IntLit),
    /// Floating literal with an exponent (`1e3`, `1.5e-3`): digits without
    /// underscores; parse with [`num_value`].
    Num(Box<str>),
    /// Decimal literal without exponent (`1.5`): a Rat in Raku. Digits
    /// without underscores.
    Dec(Box<str>),
    /// A string with no interpolation (escapes already processed).
    Str(Box<str>),
    /// An interpolating string: concatenate the stringified parts.
    Interp(Vec<StrPart>),
    /// `<a b c>` / `qw<...>`: a list of words. A single word (`<a>`) is a
    /// single value, not a one-element list (as in Raku). The compiler
    /// decides allomorphs (`<1>` is an IntStr).
    Words(Vec<Box<str>>),
    /// `« a $x »` / `<<...>>` / `qqw`: interpolate then split on whitespace.
    InterpWords(Vec<StrPart>),
    /// A regex literal (`/.../`, `rx`, `m`, `s`, `S`).
    Regex(Box<RegexLit>),

    // ----- names and variables -----
    /// A variable (`$x`, `@a`, `%h`, `&f`, `$!attr`, `$.attr`, `$*DYN`,
    /// `$?FILE`, `$^a`, `$:name`, `$_`, `$/`, `$!`). Sigilless variables
    /// declared with `\x` appear as [`ExprKind::Ident`].
    Var(VarName),
    /// An anonymous state variable (`$`, `@`, `%` used as a term).
    AnonVar(Sigil),
    /// A positional match capture (`$0`, `$1`).
    MatchPos(u32),
    /// A named match capture (`$<name>`).
    MatchNamed(Name),
    /// `self`.
    SelfRef,
    /// A bare name used as a term: a type (`Int`, `X::AdHoc`, `int8`), a
    /// constant, an enum value, a sigilless variable, or a term-like builtin
    /// (`now`, `time`, `rand`, `pi`, `e`, `Inf`, `NaN`, `Nil`, `True`,
    /// `False`, `Empty`). The parser emits this for capitalised names, native
    /// type names, known term builtins and names declared earlier as
    /// constants/enum values/sigilless variables/types; any other bare name
    /// becomes a zero-argument [`ExprKind::Call`], which the compiler must also
    /// resolve against terms.
    Ident(Name),
    /// A type with a smiley, parameters or coercion used as a term
    /// (`Int:D`, `Array[Int]`).
    Type(Box<TypeRef>),
    /// `*` (Whatever) where no currying applies (`1..*`, `foo(*)`).
    Whatever,
    /// A WhateverCode closure built from `*` operands (`* + 1`, `*.abs`).
    /// `body` contains `arity` [`ExprKind::WhateverParam`] nodes, numbered
    /// 0.. left to right.
    WhateverCode {
        /// Number of parameters.
        arity: u32,
        /// The closure body.
        body: Box<Expr>,
    },
    /// Parameter `n` of the enclosing [`ExprKind::WhateverCode`].
    WhateverParam(u32),
    /// A stub term `...`, `!!!` or `???`.
    Stub(StubKind),

    // ----- calls -----
    /// A call of a named sub: `foo(1)`, `foo 1, 2`, `foo`.
    Call {
        /// Sub name (may be `infix:<+>` style).
        name: Name,
        /// Arguments.
        args: Vec<Arg>,
    },
    /// A call of an expression: `$f(1)`, `&f(2)`, `$x.()`, `{...}()`, `.(1)`
    /// (calls the topic).
    CallExpr {
        /// Callee.
        callee: Box<Expr>,
        /// Arguments.
        args: Vec<Arg>,
    },
    /// A method call (`$x.foo`, `.foo`, `$x!priv`, `@a».foo`, `$x.=foo`).
    MethodCall(Box<MethodCall>),
    /// A postcircumfix subscript (`@a[1]`, `%h{'k'}`, `%h<k>`, `@a[]`).
    Index(Box<Index>),

    // ----- operators -----
    /// Prefix operator.
    Prefix {
        /// Operator.
        op: PrefixOp,
        /// Operand.
        expr: Box<Expr>,
    },
    /// Postfix operator (`$i++`).
    Postfix {
        /// Operator.
        op: PostfixOp,
        /// Operand.
        expr: Box<Expr>,
    },
    /// Binary infix operator (left/right/non-associative operators).
    Infix {
        /// Operator (possibly a metaoperator).
        op: InfixOp,
        /// Left operand.
        lhs: Box<Expr>,
        /// Right operand.
        rhs: Box<Expr>,
    },
    /// A list-associative operator applied to all operands at once
    /// (`1|2|3`, `@a Z @b Z @c`, `1, 2 ... 10`, `a ^^ b`). Always ≥ 2 items.
    ListInfix {
        /// Operator.
        op: InfixOp,
        /// Operands, left to right.
        items: Vec<Expr>,
    },
    /// Chained comparisons with ≥ 2 operators (`1 < $x <= 10`). Each middle
    /// operand is evaluated once. A single comparison is an [`ExprKind::Infix`].
    Chain {
        /// First operand.
        first: Box<Expr>,
        /// `(operator, operand)` pairs.
        rest: Vec<(InfixOp, Expr)>,
    },
    /// `cond ?? a !! b`.
    Ternary {
        /// Condition.
        cond: Box<Expr>,
        /// Value if true.
        then: Box<Expr>,
        /// Value if false.
        otherwise: Box<Expr>,
    },
    /// Assignment `=` or an assignment metaop (`+=`, `//=`, `max=` ...).
    Assign {
        /// Target.
        target: Box<Expr>,
        /// Value.
        value: Box<Expr>,
        /// The operator for `op=`; `None` for plain `=`.
        op: Option<InfixOp>,
        /// List assignment (left side has an `@`/`%` sigil or is
        /// parenthesised); the right side was parsed at list precedence.
        list: bool,
    },
    /// Binding `:=` (or read-only binding `::=`).
    Bind {
        /// Target.
        target: Box<Expr>,
        /// Value.
        value: Box<Expr>,
        /// `::=`.
        readonly: bool,
    },
    /// A pair: `key => value`, `:key(value)`, `:key`, `:!key`, `:$key`.
    Pair {
        /// Key (a [`ExprKind::Str`] for identifier keys and colonpairs).
        key: Box<Expr>,
        /// Value (`True`/`False` idents for `:key` / `:!key`).
        value: Box<Expr>,
    },
    /// A comma list `a, b, c` or `()`. `(x)` is just `x`.
    List(Vec<Expr>),
    /// `[ ... ]` array composer; the contents follow the single-argument rule.
    Array(Option<Box<Expr>>),
    /// `{ ... }` hash composer (by Raku's block/hash rules) or `%( ... )`.
    Hash(Option<Box<Expr>>),
    /// A contextualiser: `$(...)`, `@(...)`, `@$x`, `$@a`, `%$h`.
    /// (`%( ... )` is an [`ExprKind::Hash`].)
    Contextualize {
        /// Target sigil.
        sigil: Sigil,
        /// Operand.
        expr: Box<Expr>,
    },
    /// Reduction metaoperator: `[+] @a`, `[\+] @a`, `[+](1, 2)`.
    Reduce {
        /// The reduced infix operator.
        op: InfixOp,
        /// `[\op]`: produce intermediate results.
        triangle: bool,
        /// Arguments.
        args: Vec<Arg>,
    },

    // ----- code and declarations -----
    /// A closure value: a bare block in term position that is not a hash
    /// composer, or a pointy block.
    Block(Box<Block>),
    /// A sub/method/submethod declaration (named or anonymous).
    Routine(Box<RoutineDecl>),
    /// A class/role/grammar/module/package declaration.
    Package(Box<PackageDecl>),
    /// A variable/attribute/constant declaration.
    VarDecl(Box<VarDecl>),
    /// An `enum` declaration.
    Enum(Box<EnumDecl>),
    /// A `subset` declaration.
    Subset(Box<SubsetDecl>),
    /// A `token`/`rule`/`regex` declaration (in a grammar or standalone).
    RegexDecl(Box<RegexDecl>),
    /// A statement prefix applied to a block or statement (`do`, `try`,
    /// `gather`, `start`, `react`, `supply`, ...).
    StmtPrefix {
        /// Which prefix.
        prefix: StmtPrefix,
        /// The block (an `implicit` block wraps a lone statement).
        body: Box<Block>,
    },
    /// A phaser (`BEGIN {...}`, `END {...}`, `CATCH {...}`, `LEAVE ...`).
    Phaser {
        /// Which phaser.
        kind: PhaserKind,
        /// The block (an `implicit` block wraps a lone statement).
        body: Box<Block>,
    },
    /// Control flow: `return`, `take`, `emit`, `done`, `last`, `next`,
    /// `redo`, `succeed`, `proceed`.
    Control(Box<Control>),
}

/// Literal integer: radix and digits (underscores removed).
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct IntLit {
    /// 2, 8, 10 or 16.
    pub radix: u8,
    /// Digits in that radix, without prefix or underscores.
    pub digits: Box<str>,
}

impl IntLit {
    /// The value, or `None` if it does not fit in a `u64` (the compiler then
    /// needs bignum support or reports an overflow).
    pub fn to_u64(&self) -> Option<u64> {
        let mut v: u64 = 0;
        for c in self.digits.chars() {
            let d = c.to_digit(self.radix as u32)? as u64;
            v = v.checked_mul(self.radix as u64)?.checked_add(d)?;
        }
        Some(v)
    }
}

/// Parse the text of a [`ExprKind::Num`] or [`ExprKind::Dec`] literal.
pub fn num_value(text: &str) -> f64 {
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// One piece of an interpolating string.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum StrPart {
    /// Literal text (escapes processed).
    Lit(Box<str>),
    /// An interpolated expression, stringified with `~`. `{ code }` blocks
    /// appear as a `do` [`ExprKind::StmtPrefix`].
    Expr(Expr),
}

/// Stub terms.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum StubKind {
    /// `...` (fail with "Stub code executed").
    Fail,
    /// `!!!` (die).
    Die,
    /// `???` (warn).
    Warn,
}

/// Variable sigils.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Sigil {
    /// `$`
    Scalar,
    /// `@`
    Array,
    /// `%`
    Hash,
    /// `&`
    Code,
    /// Sigilless (`\x` parameters, `my \x`).
    None,
}

/// Variable twigils.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Twigil {
    /// No twigil.
    None,
    /// `$!x`: attribute storage.
    Attr,
    /// `$.x`: public attribute (accessor call on `self`).
    Public,
    /// `$*X`: dynamic variable.
    Dynamic,
    /// `$?X`: compile-time variable.
    CompileTime,
    /// `$^x`: positional placeholder.
    Placeholder,
    /// `$:x`: named placeholder.
    NamedPlaceholder,
}

/// A variable name: sigil, twigil and identifier (`_`, `/`, `!` for the
/// special variables `$_`, `$/`, `$!`; `infix:<+>` for `&infix:<+>`).
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct VarName {
    /// Sigil.
    pub sigil: Sigil,
    /// Twigil.
    pub twigil: Twigil,
    /// Name without sigil or twigil.
    pub name: Name,
    /// Where the variable is written (sigil through name). For the implicit
    /// topic of `.[0]` / `.<k>` this is the empty span at the dot.
    pub span: Span,
}

/// A call argument.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Arg {
    /// Positional argument (including parenthesised pairs and `|slips`).
    Pos(Expr),
    /// Named argument from `name => v` or a colonpair `:name(v)`.
    Named {
        /// Argument name.
        name: Name,
        /// Value.
        value: Expr,
        /// Span of the whole pair.
        span: Span,
    },
}

/// A method call.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct MethodCall {
    /// Invocant; `None` means the topic `$_` (`.foo`).
    pub invocant: Option<Expr>,
    /// The method.
    pub name: MethodName,
    /// Call form.
    pub kind: CallKind,
    /// `».foo` / `>>.foo`: call on each element.
    pub hyper: bool,
    /// `.=foo`: assign the result back to the invocant (for
    /// [`VarInit::DotAssign`] the invocant is the declared type).
    pub mutate: bool,
    /// Arguments.
    pub args: Vec<Arg>,
}

/// How a method is named.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum MethodName {
    /// `.foo` (possibly qualified: `.Foo::bar`).
    Named(Name),
    /// `."$name"()`: method name computed at run time.
    Indirect(Box<Expr>),
    /// `.$code(...)` / `.&sub(...)`: call the code object with the invocant
    /// as first argument.
    Code(Box<Expr>),
}

/// Method call forms.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum CallKind {
    /// `.foo`
    Plain,
    /// `.?foo`: Nil if no such method.
    Maybe,
    /// `.+foo`: all candidates, at least one.
    All,
    /// `.*foo`: all candidates, maybe none.
    Any,
    /// `.^foo`: metamethod.
    Meta,
    /// `!foo`: private method.
    Private,
}

/// A subscript.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Index {
    /// The subscripted expression. For a topic subscript (`.[0]`, `.<k>`)
    /// it is `$_` with an empty span at the dot.
    pub target: Expr,
    /// The index (a list for slices); `None` for the zen slice `[]` / `{}`.
    pub index: Option<Expr>,
    /// `{}`/`<>` (associative) rather than `[]` (positional).
    pub assoc: bool,
    /// Subscript adverbs (`:exists`, `:delete`, `:k`, `:v`, `:kv`, `:p`).
    pub adverbs: Vec<Arg>,
}

/// Prefix operators.
#[derive(Clone, PartialEq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum PrefixOp {
    /// `!` boolean negation.
    Not,
    /// `+` numeric context.
    Num,
    /// `-` negation.
    Neg,
    /// `~` string context.
    Str,
    /// `?` boolean context.
    Bool,
    /// `+^` integer bitwise negation.
    BitNot,
    /// `^` upto (`^5` is `0..^5`).
    Upto,
    /// `|` slip / flatten into arguments.
    Slip,
    /// `++` pre-increment.
    PreInc,
    /// `--` pre-decrement.
    PreDec,
    /// `so` (loose boolean).
    So,
    /// `not` (loose negation).
    LooseNot,
    /// `temp`.
    Temp,
    /// `let`.
    Let,
    /// A user-declared `prefix:<...>`.
    User(Name),
}

/// Postfix operators.
#[derive(Clone, PartialEq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum PostfixOp {
    /// `++`
    Inc,
    /// `--`
    Dec,
    /// A user-declared `postfix:<...>`.
    User(Name),
}

/// An infix operator, possibly wrapped in metaoperators.
#[derive(Clone, PartialEq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum InfixOp {
    /// A builtin operator.
    Op(BinOp),
    /// A user-declared `infix:<...>`.
    User(Name),
    /// `!op`: negated (`!==`, `!eq`, `!~~` is [`BinOp::NotSmartmatch`]).
    Not(Box<InfixOp>),
    /// `Rop`: reversed operands.
    Reverse(Box<InfixOp>),
    /// `Zop`: zip with op (plain `Z` is [`BinOp::Zip`]).
    Zip(Box<InfixOp>),
    /// `Xop`: cross with op (plain `X` is [`BinOp::Cross`]).
    Cross(Box<InfixOp>),
    /// Hyper `»op«`, `»op»`, `«op«`, `«op»`; a `dwim` side is extended.
    Hyper {
        /// The element operator.
        op: Box<InfixOp>,
        /// The left side is extended to fit (`«` on the left).
        dwim_left: bool,
        /// The right side is extended to fit (`»` on the right).
        dwim_right: bool,
    },
}

/// Builtin infix operators.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
#[allow(missing_docs)]
pub enum BinOp {
    // exponentiation
    Pow,
    // multiplicative
    Mul,
    Div,
    IntDiv,
    Mod,
    IntMod,
    Divisible,
    BitAnd,
    ShiftLeft,
    ShiftRight,
    Gcd,
    Lcm,
    // additive
    Add,
    Sub,
    BitOr,
    BitXor,
    // replication
    Repeat,
    ListRepeat,
    // concatenation
    Concat,
    // junctive
    JuncAll,
    JuncAny,
    JuncOne,
    // structural
    NumCmp,
    Cmp,
    Leg,
    Range,
    RangeExMin,
    RangeExMax,
    RangeExBoth,
    But,
    Does,
    // chaining
    NumEq,
    NumNe,
    Lt,
    Le,
    Gt,
    Ge,
    StrEq,
    StrNe,
    StrLt,
    StrLe,
    StrGt,
    StrGe,
    Identical,
    Eqv,
    Smartmatch,
    NotSmartmatch,
    Approx,
    ContainerIdentity,
    Before,
    After,
    Elem,
    NotElem,
    Cont,
    // tight and/or
    And,
    Or,
    Xor,
    Dor,
    Min,
    Max,
    // list infix
    Seq,
    SeqExMax,
    Zip,
    Cross,
    MinMax,
    // loose and/or
    LooseAnd,
    AndThen,
    NotAndThen,
    LooseOr,
    LooseXor,
    OrElse,
    /// `=>` (only as a metaop operand, e.g. `Z=>`; plain `=>` is a Pair).
    Pair,
    /// `,` (only as a metaop operand, e.g. `X,`/`Z,`).
    Comma,
    /// `=` (only as a metaop operand, e.g. `Z=`; plain `=` is an
    /// [`ExprKind::Assign`]).
    Assign,
}

impl BinOp {
    /// The operator's source symbol (ASCII form).
    pub fn symbol(self) -> &'static str {
        use BinOp::*;
        match self {
            Pow => "**",
            Mul => "*",
            Div => "/",
            IntDiv => "div",
            Mod => "%",
            IntMod => "mod",
            Divisible => "%%",
            BitAnd => "+&",
            ShiftLeft => "+<",
            ShiftRight => "+>",
            Gcd => "gcd",
            Lcm => "lcm",
            Add => "+",
            Sub => "-",
            BitOr => "+|",
            BitXor => "+^",
            Repeat => "x",
            ListRepeat => "xx",
            Concat => "~",
            JuncAll => "&",
            JuncAny => "|",
            JuncOne => "^",
            NumCmp => "<=>",
            Cmp => "cmp",
            Leg => "leg",
            Range => "..",
            RangeExMin => "^..",
            RangeExMax => "..^",
            RangeExBoth => "^..^",
            But => "but",
            Does => "does",
            NumEq => "==",
            NumNe => "!=",
            Lt => "<",
            Le => "<=",
            Gt => ">",
            Ge => ">=",
            StrEq => "eq",
            StrNe => "ne",
            StrLt => "lt",
            StrLe => "le",
            StrGt => "gt",
            StrGe => "ge",
            Identical => "===",
            Eqv => "eqv",
            Smartmatch => "~~",
            NotSmartmatch => "!~~",
            Approx => "=~=",
            ContainerIdentity => "=:=",
            Before => "before",
            After => "after",
            Elem => "(elem)",
            NotElem => "∉",
            Cont => "(cont)",
            And => "&&",
            Or => "||",
            Xor => "^^",
            Dor => "//",
            Min => "min",
            Max => "max",
            Seq => "...",
            SeqExMax => "...^",
            Zip => "Z",
            Cross => "X",
            MinMax => "minmax",
            LooseAnd => "and",
            AndThen => "andthen",
            NotAndThen => "notandthen",
            LooseOr => "or",
            LooseXor => "xor",
            OrElse => "orelse",
            Pair => "=>",
            Comma => ",",
            Assign => "=",
        }
    }

    /// True for operators that short-circuit or otherwise thunk their right
    /// operand (`&&`, `||`, `^^`, `//`, `and`, `or`, `xor`, `andthen`,
    /// `orelse`, `notandthen`).
    pub fn is_short_circuit(self) -> bool {
        use BinOp::*;
        matches!(
            self,
            And | Or | Xor | Dor | LooseAnd | LooseOr | LooseXor | AndThen | OrElse | NotAndThen
        )
    }
}

/// Statement prefixes that take a block or a statement.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
#[allow(missing_docs)]
pub enum StmtPrefix {
    Do,
    Try,
    Gather,
    Start,
    React,
    Supply,
    Lazy,
    Eager,
    Sink,
    Quietly,
    Once,
}

/// Phasers.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
#[allow(missing_docs)]
pub enum PhaserKind {
    Begin,
    Check,
    Init,
    End,
    Enter,
    Leave,
    Keep,
    Undo,
    First,
    Next,
    Last,
    Pre,
    Post,
    Catch,
    Control,
    Quit,
    Close,
}

/// A control-flow term.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Control {
    /// Which control operation.
    pub kind: ControlKind,
    /// Loop label for `last`/`next`/`redo`.
    pub label: Option<SpannedName>,
    /// Value (`return 1, 2` gives a [`ExprKind::List`]).
    pub value: Option<Expr>,
}

/// Control-flow operations.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
#[allow(missing_docs)]
pub enum ControlKind {
    Return,
    Take,
    Emit,
    Done,
    Last,
    Next,
    Redo,
    Succeed,
    Proceed,
}

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

/// Declarator scopes.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Scope {
    /// `my`
    My,
    /// `our`
    Our,
    /// `state`
    State,
    /// `has` (attribute)
    Has,
    /// `anon`
    Anon,
}

/// A type reference in a declaration, signature, trait or term.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct TypeRef {
    /// Type name (`Int`, `int8`, `X::AdHoc`), or the captured name for `::T`.
    pub name: Name,
    /// Type parameters (`Array[Int]`, `Positional[Str]`).
    pub params: Vec<TypeRef>,
    /// Definiteness smiley.
    pub smiley: Smiley,
    /// Coercion source: `Int(Str)` gives `Str`; `Int()` gives `Any`.
    pub coerce_from: Option<Box<TypeRef>>,
    /// `::T`: a type capture in a signature.
    pub capture: bool,
    /// Source span.
    pub span: Span,
}

/// Type smileys.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Smiley {
    /// None written.
    None,
    /// `:D` (defined).
    Defined,
    /// `:U` (undefined/type object).
    Undefined,
    /// `:_` (either).
    Any,
}

/// A trait (`is rw`, `is repr('MMIO')`, `does Role`, `returns Int`,
/// `handles <a b>`).
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Trait {
    /// The trait verb.
    pub verb: TraitVerb,
    /// For `is`: the trait name (`rw`, `repr`, `export`) or parent class; for
    /// `does`: the role; for `returns`/`of`: the type. `None` for `handles`.
    pub ty: Option<TypeRef>,
    /// Argument: `is repr('MMIO')` gives `'MMIO'`, `is default(0)` gives `0`,
    /// `handles <a b>` gives the word list.
    pub arg: Option<Box<Expr>>,
    /// Source span.
    pub span: Span,
}

/// Trait verbs.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
#[allow(missing_docs)]
pub enum TraitVerb {
    Is,
    Does,
    Returns,
    Of,
    Handles,
    Hides,
}

/// A variable, attribute or constant declaration.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct VarDecl {
    /// Scope declarator (`constant` without a scope is [`Scope::Our`]).
    pub scope: Scope,
    /// `constant`.
    pub constant: bool,
    /// Declared type (`my Int $x`, `has uint32 $.cpuid`).
    pub ty: Option<TypeRef>,
    /// What is declared.
    pub target: DeclTarget,
    /// Shape of a shaped array (`my int8 @buf[16]`).
    pub shape: Option<Box<Expr>>,
    /// Traits (`is rw`, `is default(0)`, `is required`).
    pub traits: Vec<Trait>,
    /// `where` constraint (`has $.r where * > 0`).
    pub constraint: Option<Box<Expr>>,
    /// Initialiser. For `has` it is the attribute default (evaluated per
    /// object); for `state` it runs once; for `constant` at compile time.
    pub init: Option<VarInit>,
}

/// The target of a [`VarDecl`].
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum DeclTarget {
    /// One variable (`$x`, `@a`, `$.attr`, sigilless `x`, or a constant's
    /// bare name with [`Sigil::None`]). Empty name for an anonymous `$`.
    Var(VarName),
    /// `my ($a, @b)`: a signature-like list.
    List(Box<Signature>),
}

/// Declaration initialisers.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum VarInit {
    /// `= value` (item or list assignment, by the target's sigil).
    Assign(Box<Expr>),
    /// `:= value`.
    Bind(Box<Expr>),
    /// `.= method(...)`: the value is a [`MethodCall`] with `mutate` set and
    /// no invocant; call it on the declared type (`my Foo $x .= new`).
    DotAssign(Box<Expr>),
}

/// Routine kinds.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
#[allow(missing_docs)]
pub enum RoutineKind {
    Sub,
    Method,
    Submethod,
}

/// Multi-dispatch declarators.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Multi {
    /// No declarator.
    None,
    /// `only`.
    Only,
    /// `multi`.
    Multi,
    /// `proto`.
    Proto,
}

/// A sub/method/submethod declaration.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct RoutineDecl {
    /// Sub, method or submethod.
    pub kind: RoutineKind,
    /// Explicit scope (`my sub`, `our sub`); `None` is the default (lexical
    /// for subs, `has` for methods).
    pub scope: Option<Scope>,
    /// `multi`/`proto`/`only`.
    pub multi: Multi,
    /// Name; `None` for anonymous routines. Operator subs keep their full
    /// name (`infix:<+>`).
    pub name: Option<SpannedName>,
    /// `method !foo`: private method.
    pub private: bool,
    /// `method ^foo`: metamethod.
    pub meta: bool,
    /// Signature; `None` when no parens were written (subs then take
    /// placeholders/`@_`/`%_`, methods take nothing).
    pub sig: Option<Box<Signature>>,
    /// Traits.
    pub traits: Vec<Trait>,
    /// Body.
    pub body: Block,
    /// `proto ... {*}`: the body only redispatches to the candidates.
    pub onlystar: bool,
}

/// Package declarators.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
#[allow(missing_docs)]
pub enum PackageKind {
    Class,
    Role,
    Grammar,
    Module,
    Package,
}

/// A class/role/grammar/module/package declaration.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct PackageDecl {
    /// Declarator.
    pub kind: PackageKind,
    /// Explicit scope (`my class`, `our class`).
    pub scope: Option<Scope>,
    /// Name; `None` for anonymous classes.
    pub name: Option<SpannedName>,
    /// Role parameters (`role R[::T, $x]`).
    pub params: Option<Box<Signature>>,
    /// Traits (`is Parent`, `does Role`, `is repr('MMIO')`,
    /// `is address(0xD000_0000)`).
    pub traits: Vec<Trait>,
    /// Body statements (`has`, `method`, ...). For `unit class Foo;` this
    /// holds the rest of the file.
    pub body: Block,
    /// Declared with `unit`.
    pub unit: bool,
}

/// An `enum` declaration.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct EnumDecl {
    /// Explicit scope.
    pub scope: Option<Scope>,
    /// Name; `None` for anonymous enums.
    pub name: Option<SpannedName>,
    /// Base type (`enum E of uint8 <...>`).
    pub base: Option<TypeRef>,
    /// Traits.
    pub traits: Vec<Trait>,
    /// The values: a word list or a list of names/pairs.
    pub values: Expr,
}

/// A `subset` declaration.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct SubsetDecl {
    /// Explicit scope.
    pub scope: Option<Scope>,
    /// Name.
    pub name: SpannedName,
    /// Refined type (`of Int`).
    pub of: Option<TypeRef>,
    /// `where` constraint.
    pub constraint: Option<Expr>,
    /// Traits.
    pub traits: Vec<Trait>,
}

/// Regex declarators.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum RegexDeclKind {
    /// `token`: ratchet.
    Token,
    /// `rule`: ratchet + sigspace.
    Rule,
    /// `regex`: backtracking.
    Regex,
}

/// A named regex (`token`, `rule`, `regex`).
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct RegexDecl {
    /// Declarator.
    pub kind: RegexDeclKind,
    /// Explicit scope.
    pub scope: Option<Scope>,
    /// `multi`/`proto`.
    pub multi: Multi,
    /// Name, including a `:sym<...>` extension (`term:sym<+>`).
    pub name: SpannedName,
    /// The `:sym<...>` value, if any.
    pub sym: Option<Box<str>>,
    /// Signature.
    pub sig: Option<Box<Signature>>,
    /// Traits.
    pub traits: Vec<Trait>,
    /// Body; `None` for `proto token foo {*}`.
    pub body: Option<Regex>,
}

// ---------------------------------------------------------------------------
// Signatures
// ---------------------------------------------------------------------------

/// A signature.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Signature {
    /// Parameters in order (an explicit invocant first, flagged).
    pub params: Vec<Param>,
    /// Return type (`--> Int`).
    pub returns: Option<TypeRef>,
    /// Source span.
    pub span: Span,
}

/// Parameter kinds.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum ParamKind {
    /// Positional.
    Positional,
    /// Named (`:$x`, `:x($y)`); names in [`Param::names`].
    Named,
    /// `*@a`: flattening slurpy.
    SlurpyFlat,
    /// `**@a`: non-flattening slurpy.
    SlurpyLol,
    /// `+@a` / `+a`: single-argument-rule slurpy.
    SlurpyOneArg,
    /// `*%h`: slurpy named.
    SlurpyHash,
    /// `|c`: capture of the remaining arguments.
    Capture,
}

/// One parameter.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Param {
    /// Kind.
    pub kind: ParamKind,
    /// Bound variable; `None` for anonymous (`$`, `Int`, `|`). Sigilless
    /// `\x` has [`Sigil::None`].
    pub var: Option<VarName>,
    /// Names for a named parameter (`:x(:y($z))` gives `x`, `y`).
    pub names: Vec<Name>,
    /// Type constraint (`Int`, `Int:D`, `Int(Str)`, `::T`, `::?CLASS`).
    pub ty: Option<TypeRef>,
    /// Resolved optionality (`?`, default value, named without `!`).
    pub optional: bool,
    /// Traits (`is rw`, `is copy`, `is raw`); `<->` blocks add `is rw`.
    pub traits: Vec<Trait>,
    /// This is the explicit invocant (`$self:`).
    pub invocant: bool,
    /// The less common parts (value constraint, default, `where`,
    /// sub-signature), `None` when none is present. Read them through
    /// [`Param::value`], [`Param::default`], [`Param::constraint`] and
    /// [`Param::sub_sig`].
    pub extra: Option<Box<ParamExtra>>,
    /// Source span.
    pub span: Span,
}

/// The rarely used parts of a [`Param`], kept out of line.
#[derive(Clone, Default)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct ParamExtra {
    /// Literal value constraint (`multi f(0)`).
    pub value: Option<Expr>,
    /// Default value.
    pub default: Option<Expr>,
    /// `where` constraint (several `where` clauses are joined with `&&`).
    pub constraint: Option<Expr>,
    /// Destructuring sub-signature (`[$a, $b]`, `(:$x, :$y)`); for a `&`
    /// parameter written `&cb:(Int --> Str)` it is the required signature of
    /// the callable.
    pub sub_sig: Option<Signature>,
}

impl Param {
    /// Literal value constraint (`multi f(0)`).
    pub fn value(&self) -> Option<&Expr> {
        self.extra.as_ref()?.value.as_ref()
    }

    /// Default value.
    pub fn default(&self) -> Option<&Expr> {
        self.extra.as_ref()?.default.as_ref()
    }

    /// `where` constraint.
    pub fn constraint(&self) -> Option<&Expr> {
        self.extra.as_ref()?.constraint.as_ref()
    }

    /// Destructuring or callable sub-signature.
    pub fn sub_sig(&self) -> Option<&Signature> {
        self.extra.as_ref()?.sub_sig.as_ref()
    }

    /// The out-of-line parts, allocated on first use.
    pub fn extra_mut(&mut self) -> &mut ParamExtra {
        self.extra.get_or_insert_with(Default::default)
    }
}

// ---------------------------------------------------------------------------
// Regexes
// ---------------------------------------------------------------------------

/// Regex literal forms.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum RegexLitKind {
    /// `/.../`, `rx/.../`: a Regex object.
    Rx,
    /// `m/.../`: match against `$_` immediately (or the smartmatch topic).
    Match,
    /// `s/.../.../`: substitute in place.
    Subst,
    /// `S/.../.../`: non-destructive substitution (returns the new string).
    SubstCopy,
}

/// A regex literal.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct RegexLit {
    /// Form.
    pub kind: RegexLitKind,
    /// Adverbs other than the ones the parser applied (`:g`, `:x(2)`,
    /// `:nth(2)`, `:ov`, `:ex`, `:c(0)`, `:p(0)`). `:i`, `:s`, `:r` are also
    /// kept here for information but are already applied to [`Self::regex`].
    pub adverbs: Vec<Arg>,
    /// The pattern.
    pub regex: Regex,
    /// For `s`/`S`: the replacement (a string, or any expression for
    /// `s{...} = expr`).
    pub replacement: Option<Expr>,
}

/// A parsed regex.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Regex {
    /// The top node.
    pub node: RxNode,
    /// Ratchet mode was on at the top level (`token`, `rule`, `:r`).
    pub ratchet: bool,
    /// Source span of the pattern (between the delimiters).
    pub span: Span,
}

/// A regex node with its source span.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct RxNode {
    /// What the node matches.
    pub kind: RxKind,
    /// Source span. A [`RxKind::Quant`] spans the atom through the
    /// quantifier and separator; a `<.ws>` inserted by sigspace spans the
    /// whitespace it stands for.
    pub span: Span,
}

/// Regex node kinds.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum RxKind {
    /// Matches the empty string.
    Empty,
    /// A literal string.
    Literal {
        /// Text.
        text: Box<str>,
        /// Case-insensitive (`:i`).
        icase: bool,
    },
    /// `.`: any character.
    Any,
    /// A backslash class (`\d`, `\W`, `\N`, ...).
    Builtin {
        /// The class.
        class: BuiltinClass,
        /// Upper-case (complemented) form.
        negated: bool,
    },
    /// A character class `<[a..z]>`, `<-[\d]>`, `<alpha + [_]>`, `<:L>`.
    Class {
        /// The combined class.
        class: CharClass,
        /// Case-insensitive.
        icase: bool,
    },
    /// An anchor.
    Anchor(RxAnchor),
    /// A sequence.
    Seq(Vec<RxNode>),
    /// `a | b`: longest-token alternation.
    Alt(Vec<RxNode>),
    /// `a || b`: sequential alternation (first match wins).
    AltSeq(Vec<RxNode>),
    /// `a & b`: conjunction.
    Conj(Vec<RxNode>),
    /// `a && b`: sequential conjunction.
    ConjSeq(Vec<RxNode>),
    /// `[ ... ]`: non-capturing group.
    Group(Box<RxNode>),
    /// `( ... )`: positional capture.
    Capture(Box<RxNode>),
    /// A quantified atom.
    Quant(Box<RxQuant>),
    /// `$<name>=atom` / `<name=...>`: named capture of an atom.
    Named {
        /// Capture name.
        name: Name,
        /// Captured node.
        node: Box<RxNode>,
    },
    /// A subrule call or zero-width assertion (`<name>`, `<.ws>`,
    /// `<?before x>`, `<!alpha>`, `<foo(1)>`, `<sym>`).
    Subrule(Box<Subrule>),
    /// `<?{ code }>` / `<!{ code }>`.
    CodeAssert {
        /// The code block.
        code: Box<Block>,
        /// `<!{ }>`.
        negated: bool,
    },
    /// `{ code }`: run code (the result is the match's `.made` if `make`).
    Code(Box<Block>),
    /// `:my $x = ...;` inside a regex.
    Decl(Box<Stmt>),
    /// An interpolated variable or code (`$x`, `@a`, `<$x>`, `<@a>`, `<{ }>`).
    Interp {
        /// The expression.
        expr: Box<Expr>,
        /// Match as a regex (`<$x>`) rather than as a literal string (`$x`).
        as_regex: bool,
        /// Case-insensitive.
        icase: bool,
    },
    /// `$0` / `$<name>`: match the text of an earlier capture.
    Backref(Backref),
    /// `<(`: start of the reported match.
    CaptureStart,
    /// `)>`: end of the reported match.
    CaptureEnd,
    /// `<?>`: always succeeds.
    Pass,
    /// `<!>`: always fails.
    Fail,
}

/// Quantifier data.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct RxQuant {
    /// Quantified atom.
    pub atom: RxNode,
    /// Minimum count.
    pub min: u32,
    /// Maximum count (`None` = unbounded).
    pub max: Option<u32>,
    /// Backtracking behaviour.
    pub greed: Greed,
    /// Separator: `atom+ % sep`.
    pub sep: Option<RxNode>,
    /// `%%`: a trailing separator is allowed.
    pub trailing_sep: bool,
}

/// Quantifier backtracking.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Greed {
    /// Greedy with backtracking (default in `regex`, or `!`).
    Greedy,
    /// Frugal (`?`).
    Frugal,
    /// No backtracking (`:`, default under ratchet).
    Possessive,
}

/// Backslash character classes.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum BuiltinClass {
    /// `\d`
    Digit,
    /// `\w`
    Word,
    /// `\s`
    Space,
    /// `\h`
    HSpace,
    /// `\v`
    VSpace,
    /// `\n` (logical newline; `\N` is "not newline")
    Newline,
    /// `\t`
    Tab,
    /// `\r`
    Return,
    /// `\e`
    Escape,
    /// `\f`
    FormFeed,
}

/// A character class: terms combined left to right. The first term's sign
/// says whether to start from that set (`+`) or from "any character" minus it
/// (`-`, as in `<-[a]>`).
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct CharClass {
    /// `(subtract, set)` terms.
    pub terms: Vec<(bool, ClassSet)>,
}

/// One set in a [`CharClass`].
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum ClassSet {
    /// `[...]`: inclusive ranges plus backslash classes (`(class, negated)`).
    Chars {
        /// Inclusive codepoint ranges.
        ranges: Vec<(char, char)>,
        /// Backslash classes inside the brackets.
        classes: Vec<(BuiltinClass, bool)>,
    },
    /// A named class rule (`alpha`, `digit`, `upper`, `ws`...).
    Named(Name),
    /// A Unicode property `:L`, `:!Lu` (`(name, negated)`).
    Prop(Name, bool),
}

/// Regex anchors.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum RxAnchor {
    /// `^`
    Start,
    /// `$`
    End,
    /// `^^`
    LineStart,
    /// `$$`
    LineEnd,
    /// `<<` / `«`
    WordStart,
    /// `>>` / `»`
    WordEnd,
    /// `<|w>`
    WordBoundary,
    /// `<!|w>`
    NotWordBoundary,
}

/// A backreference.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub enum Backref {
    /// `$0`
    Pos(u32),
    /// `$<name>`
    Named(Name),
}

/// A subrule call or lookaround.
#[derive(Clone)]
#[cfg_attr(any(test, feature = "dump"), derive(Debug))]
pub struct Subrule {
    /// Rule name (`ws`, `alpha`, `before`, `Foo::bar`, `sym`).
    pub name: Name,
    /// Capture the result under `alias` or `name` (`<name>` yes, `<.name>`
    /// and zero-width forms no).
    pub capture: bool,
    /// `<alias=name>`.
    pub alias: Option<Name>,
    /// `<&name>`: call a lexical regex.
    pub lexical: bool,
    /// Zero-width: `Some(false)` for `<?name>`, `Some(true)` for `<!name>`.
    pub zero_width: Option<bool>,
    /// Arguments `<name(1, 2)>`.
    pub args: Vec<Arg>,
    /// Regex argument (`<before \d>`, `<?after x>`).
    pub regex_arg: Option<RxNode>,
}

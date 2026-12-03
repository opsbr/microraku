# ADR 0004: Parser and AST

Status: accepted (2026-12-02); amended by ADR 0012 (2026-12-03): the board
compiles with `max_depth` 32, and closures, `try` blocks and anonymous
classes cost more stack per level than the table below (measured there)

## Context

The design doc picks our own `no_std` Pratt parser (open question: own parser
vs. mutsu's front end). The AST is the contract between `parser` and
`compiler`, and it must cover the whole Pico profile (`PROFILE.md`) so the
compiler never waits on parser changes for in-profile features. The parser
must also run on the board later (on-device REPL), so it has to be small,
`no_std + alloc`, dependency-free and bounded in stack use.

## Decision

**Shape of the parser.** A hand-written, scannerless recursive-descent parser
with a Pratt loop for operators (`crates/parser`). There is no separate lexer:
Raku decides what a character means from context (term vs. infix position,
whitespace before a postfix, `{` as block or hash, `/` as regex or division,
`<` as quote-words or less-than), so every function reads the source through
one byte cursor. Functions skip whitespace *before* what they parse, never
after, so a node's span ends at its last character.

**Entry points.** `parse(&str) -> Result<CompUnit, ParseError>`;
`parse_repl(&str) -> ReplParse { Complete, Incomplete, Error }`, where
*incomplete* means the input ended inside an unfinished construct (open
bracket/block/string/regex/heredoc/embedded comment, dangling operator) and a
REPL should read a continuation line; `parse_regex(&str, RxFlags)` for
standalone patterns (e.g. host-side compilation of `<$var>`).

The same three exist as methods of `ParseContext`, which carries the state
that must outlive one call: names declared as terms (constants, enum values,
sigilless variables, types) and user-declared operators (`sub infix:<+++>`).
A REPL keeps one context per session, so `say 1 +++ 2` after a line that
declared `infix:<+++>` parses as the user operator. A compiler seeds a
context from the prelude and from `use`d modules with
`declare_term(name)` and `declare_operator("infix:<op>", &traits)` (the
traits carry `is equiv/tighter/looser`). A parse commits its declarations
to the context only when it succeeds (`Complete` for `parse_repl`).
`parse`/`parse_repl`/`parse_regex` are wrappers over a fresh context.
`ParseContext` also holds `ParseOptions { max_depth }` (see *Stack*
below).

**Errors.** `ParseError { kind: Syntax | Incomplete, message, span }` with
1-based line and codepoint column. Messages follow Rakudo where practical
("Two terms in a row", "Strange text after block (missing semicolon or
comma?)", "Please use 'elsif'"). The first error aborts; no recovery. Messages
are built without `core::fmt` (`ParseError::render`); a `Display` impl exists
for host use.

**AST conventions** (`parser::ast`, fully documented in the source):

- Every node has a `Span { start, end, line, col }`, including regex nodes
  (`RxNode { kind: RxKind, span }`), variables (`VarName.span`; the implicit
  topic of `.[0]` has an empty span at the dot) and declared names and labels
  (`SpannedName { name, span }` for `Stmt.labels`, `Control.label` and the
  names of routines, packages, enums, subsets and named regexes). Names are
  `Box<str>` (no interning), qualified names keep `::`.
- `CompUnit { stmts }`; `Stmt { kind, labels, span }`. `StmtKind` holds only
  statement-control forms: `If` (with `elsif`/`orwith`/`else`), `While`,
  `Repeat` (both `WhileStmt`), `Loop`, `For`, `Given`, `When`, `Whenever`
  (all `ExprBlock { expr, body }`), `Default`, `Use`, `Also`, bare `Block`,
  `Modified` (statement modifiers, nested innermost first) and `Expr`. The
  large variants are boxed, so `Stmt` is 128 bytes on x86_64 (was 200).
- `Param` keeps the common parts inline (kind, variable, names, type,
  optionality, traits, invocant flag) and the rare ones (value constraint,
  default, `where`, sub-signature) in `extra: Option<Box<ParamExtra>>`, read
  through `Param::value()/default()/constraint()/sub_sig()`; 192 bytes on
  x86_64 (was 392). A unit test pins the node sizes.
- Declarations are expressions (`ExprKind::VarDecl`, `Routine`, `Package`,
  `Enum`, `Subset`, `RegexDecl`), because Raku allows them anywhere a term
  goes. Initialisers are folded into `VarDecl.init` (`=`, `:=`, `.=`), so the
  compiler sees `state`/`has`/`constant` initialisers in one place.
- Statement prefixes (`do try gather start react supply lazy eager sink
  quietly once`) and phasers are expressions holding a `Block`; a lone
  statement argument is wrapped in a block with `implicit = true` (no new
  scope). `return take emit done last next redo succeed proceed` are
  `ExprKind::Control`.
- Operators: `Infix` (binary), `ListInfix` (list-associative: junctions,
  `^^`, `xor`, `Z`, `X`, `...`, `minmax`), `Chain` (two or more chained
  comparisons; the middle operands are evaluated once), `Prefix`, `Postfix`,
  `Ternary`, `Assign { op, list }`, `Bind`, `Pair`, `List`, `Reduce`.
  `InfixOp` is `Op(BinOp)` or `User(name)` wrapped by metaoperators `Not`,
  `Reverse`, `Zip`, `Cross`, `Hyper { dwim_left, dwim_right }`; `op=` is
  `Assign { op: Some(..) }` for builtin, user and reversed operators
  (`+=`, `max=`, `+++=`, `R-=`). Zip/cross assignment `Z=`/`X=` is
  `Zip(Op(BinOp::Assign))` (`BinOp::Assign`, like `Pair` and `Comma`, only
  appears as a metaop operand); `Z+=` is not supported.
- Calls: `Call { name, args }` for named subs (including listop calls without
  parens), `CallExpr` for calling an expression, `MethodCall` (kinds `.`,
  `.?`, `.+`, `.*`, `.^`, `!`; flags `hyper`, `mutate`; names plain, indirect
  `."$n"()` or code `.&f`/`.$f`), `Index` (positional/associative, zen slices,
  adverbs like `:exists`). Topic forms: `.foo` is a `MethodCall` without an
  invocant; `.[0]`, `.<k>`, `.{$k}`, `.«a b»` are `Index` and `.(...)` is
  `CallExpr`, each on an explicit `$_`. Arguments are `Arg::Pos` /
  `Arg::Named`; colonpairs may follow each other without commas
  (`foo(:a :b)`).
- Literals: `Int(IntLit { radix, digits })` (the compiler decides small int
  vs. bignum vs. overflow), `Num` and `Dec` keep their text (`num_value`
  parses it), `Str`, `Interp(Vec<StrPart>)`, `Words`, `InterpWords`,
  `Regex(RegexLit)`.
- Regexes are parsed into `RxNode` trees in the parser: literals, `.`,
  backslash classes, composed character classes (`<[a..z] - [x]>`,
  `<alpha + [_]>`, `<:L>`), anchors, `|`/`||`/`&`/`&&`, groups, captures,
  quantifiers with greed (`?`/`!`/`:` after the quantifier, or right after
  `**` as in `**?2..5`) and `%`/`%%` separators, named captures, subrules
  and lookarounds, code blocks and assertions, interpolation, backreferences,
  `<(`/`)>`, `:my` declarations. Alternations are read flat (sequences and
  separators) and grouped by precedence afterwards, so a nested group costs
  one recursion, not one per precedence level.
- Types: `::?CLASS`, `::?ROLE`, `::?PACKAGE`, `::?MODULE` are type names in
  signatures (`method m(::?CLASS:D: $x)`) and terms.

**Syntactic questions the parser settles** (the compiler cannot recover them
from the AST):

- *Item vs. list assignment*: the leftmost sigil decides, as in Rakudo's
  `$*LEFTSIGIL` (`@a = 1, 2`, `%h<k> = 1, 2`, `my ($a, $b) = ...`,
  `($a, $b) = ...` are list assignments and their right side is parsed at
  list precedence); `Assign.list` records it.
- *Named vs. positional arguments*: `name => v` (bare identifier key) and
  colonpairs are named unless parenthesised; string-keyed pairs are positional.
- *Block vs. hash composer* in term position: `{}` is a hash; a block whose
  only statement starts with a pair or a `%` variable and that uses neither
  `$_` nor placeholders is a hash; everything else is a closure.
- *WhateverCode*: `*` operands curry into `WhateverCode { arity, body }` with
  `WhateverParam(n)` numbered left to right, matching Rakudo: `&&`, `||`,
  `//`, `and`, `or`, `xor`, `andthen`, `orelse`, `notandthen`, `...`, `,`
  and assignment do not curry; ranges, `~~`/`!~~` and `xx` curry
  WhateverCode operands but not a bare `*` (Rakudo's `%curried` value 1:
  `1..*` stays a Range, `5 ~~ *` is a smartmatch, `1 xx *` an infinite
  list, but `*.abs ~~ Int` and `*.abs xx 2` are WhateverCodes).
- *Placeholders*: each block lists the `$^x`/`$:x` it uses directly, in
  binding order (positional sorted by name, then named).
- *Sigspace and ratchet* in regexes: `<.ws>` nodes are inserted where
  whitespace follows an atom; ratchet makes quantifiers possessive.
- *Terms vs. listops*: a bare identifier is a listop call (`foo 1, 2`,
  `foo + 1` is `foo(+1)` as in Raku) unless it is a known term: capitalised
  names (types, `X::AdHoc`), native type names (`int8`..`uint64`, `num32`,
  `num64`, ...), term builtins (`now`, `time`, `rand`, `pi`, `e`, `self`,
  `Inf`, `Nil`, ...) and names declared earlier as constants, enum values,
  sigilless variables or types (in this input or, through `ParseContext`,
  in an earlier one). The declared-term set is not lexically scoped. A
  zero-argument `Call` may still resolve to a term in the compiler. After a
  listop name, a declared term wins over a same-named word infix
  (`my \x = 3; say x - 1` is `say(x - 1)`), and `&[+]` is an operator
  reference, not `&` followed by a reduction.
- *User-defined operators*: after `sub infix:<op>` / `prefix:<op>` /
  `postfix:<op>` the symbol parses as an operator (default precedence additive
  / symbolic unary / autoincrement; `is equiv/tighter/looser(&infix:<x>)`
  honoured).

**Whitespace rules implemented.** Postfixes need no preceding whitespace
(`$a<b>` subscript vs. `$a < b`; `foo(1)` call vs. `foo (1)` listop with a
parenthesised argument; `%h{x}`); unspace `\ ` joins them anyway; `.method`
after whitespace is the dotty infix (multi-line method chains); a `}` that
ends a line ends the statement (outside brackets); in a statement-control
condition, `{` after whitespace starts the body. `#` comments, embedded
`` #`(...) `` comments (any bracket, nested, repeated), `#|`/`#=` declarator
comments, POD (`=begin`/`=end`, paragraph blocks, `=finish`) and heredoc
bodies are whitespace.

**Size and safety.** No dependencies, no derived `Debug` outside tests and
the `dump` feature, no `format!` in the parser. The S-expression
pretty-printer (`parser::dump`) is behind the `dump` feature (off by default;
tests enable it).

**Stack.** Parsing is recursive, so stack use grows with nesting. One budget,
`ParseOptions::max_depth` (default 48), bounds it; input nested deeper fails
with "Nesting too deep" at the point where the limit is hit, never with a
stack overflow. The budget counts:

- every recursive step: an expression operand, a statement, a block, a
  signature, a type parameter, a named-parameter alias, a regex atom or
  assertion; there is no recursive path without a check;
- paths with large frames several times, so that one level costs about the
  same stack everywhere: argument lists, parentheses, array composers,
  pointy blocks, statement-control bodies and interpolated blocks count 2,
  signatures 2, `do`-style statement arguments 3, subscripts 3, string
  interpolation 3, regex atoms 2;
- every node a loop wraps around an earlier one: a left-associative operator
  chain (`a + b + c` uses two), postfix chains (`$x.a.b`, `$x[0][1]`),
  statement modifiers and `where` chains. These cost no parser stack, but
  they bound the depth of the returned tree, so the compiler, the dumper and
  `Drop` can recurse over any AST the parser returns.

Real programs need far less than the default: every file under `t/`, the
prelude and the parser corpus parses with `max_depth` 19 or less. A single
expression with more than about 45 chained binary operators (`a ~ b ~ c ~
...`) needs parentheses, a list or a larger limit.

Measured stack (the smallest stack on which every pathological input of
`examples/stack.rs` still ends in "Nesting too deep"; the inputs cover every
recursive path and every tree-building loop):

| Build | per level | at `max_depth` 48 |
| --- | --- | --- |
| Cortex-M33, `thumbv8m.main-none-eabihf`, release (`opt-level = "z"`, LTO), QEMU `mps2-an505`, stack painted | 0.40–0.70 KiB | ≤ 34 KiB |
| x86_64, release (`opt-level = "z"`), `examples/stack.rs` | 0.9–1.2 KiB | ≤ 56 KiB |

So a port should give the parser `2 KiB + 0.72 KiB × max_depth` of stack on
Cortex-M33 (about 36 KiB at the default), or lower `max_depth` for a small
REPL task: 24 levels need about 19 KiB. Before this budget the worst path
cost 2.3 KiB per level on Cortex-M33 (3.7 KiB on x86_64), and four paths
(sub-signatures, `&c:(...)`, `where` chains, regex `$<a>=` chains) had no
check at all. Getting there took: guards on every recursive path; boxing
`ParamExtra` lazily; splitting the Pratt loop's infix forms into
out-of-line functions and marking other bulky bodies `#[inline(never)]`,
so the frames that stay on the stack during recursion are small; reading
regex alternations flat; and the multi-level charges above.
`cargo run --release -p parser --example stack [DEPTH]`
re-measures on the host; a unit test runs the same inputs at depth 32 on a
64 KiB thread (256 KiB in builds with debug assertions) and asserts that each
fails cleanly. The Cortex-M33 numbers come from a throwaway firmware based
on `ports/qemu` that paints the stack, parses each input with `max_depth`
24 and 48, and reports the high-water mark; rerun it when the parser's
recursive paths change.

## Consequences

- The compiler gets a complete AST for the profile now; new syntax inside the
  profile is a parser change plus a compiler change, never an AST redesign.
- Unsupported syntax gets a clear error: capture literals `\(...)`,
  `::(...)` indirect names, numeric colonpairs (`:2nd`, `:16<FF>`), `**`
  HyperWhatever, colon-form subrule args (`<name: ...>`), backtracking
  control (`:`, `::`) in regexes, `qx`, multi-dimensional `;` subscripts, hyper
  subscripts (`@a».[0]`), shaped-array declarations with more than one
  dimension, `ff`/`fff` flip-flops, feed operators (`==>`), slangs and macros.
- Declared terms are global for the rest of the input (and for later inputs
  through the same `ParseContext`); a lexically scoped constant can make a
  later same-named sub call parse as a term. The compiler should treat a
  zero-argument `Call` and an `Ident` alike when resolving. The compiler must
  also seed the context with the terms and operators that the prelude and
  each `use`d module export before parsing code that uses them.
- Stack use is bounded by `max_depth` but not small: about 36 KiB on
  Cortex-M33 at the default. Ports must size the stack of whatever task runs
  the parser (on-device REPL, compiler) accordingly, or lower `max_depth`.
- Very long operator chains (more than about 45 binary operators in one
  expression) hit the nesting limit, because they also bound the AST depth.
- Line/column for each node costs a binary search over line starts plus a
  scan of the line prefix; fine for source files, quadratic only for very long
  single lines.
- Error recovery (reporting several errors at once) is not implemented.

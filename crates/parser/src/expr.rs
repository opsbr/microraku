//! Expressions: the operator-precedence (Pratt) parser over Raku's
//! precedence table, postfix operators, argument lists and WhateverCode
//! currying.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::ast::*;
use crate::cursor::{OpCategory, PResult, Parser};

/// Precedence levels, loosest first (larger binds tighter).
pub(crate) mod prec {
    pub const LOWEST: u8 = 0;
    pub const LOOSE_OR: u8 = 2;
    pub const LOOSE_AND: u8 = 3;
    pub const LIST_PREFIX: u8 = 4;
    pub const LIST_INFIX: u8 = 5;
    pub const COMMA: u8 = 6;
    pub const LOOSE_UNARY: u8 = 7;
    pub const ITEM_ASSIGN: u8 = 8;
    pub const CONDITIONAL: u8 = 9;
    pub const TIGHT_OR: u8 = 10;
    pub const TIGHT_AND: u8 = 11;
    pub const CHAINING: u8 = 12;
    pub const STRUCTURAL: u8 = 13;
    pub const NAMED_UNARY: u8 = 14;
    pub const JUNC_OR: u8 = 15;
    pub const JUNC_AND: u8 = 16;
    pub const CONCAT: u8 = 17;
    pub const REPLICATION: u8 = 18;
    pub const ADDITIVE: u8 = 19;
    pub const MULTIPLICATIVE: u8 = 20;
    pub const DOTTY: u8 = 21;
    pub const SYMBOLIC_UNARY: u8 = 22;
    pub const EXPONENT: u8 = 23;
    pub const AUTOINC: u8 = 24;
}
use prec::*;

/// Syntactic facts about a parsed expression that the AST does not keep.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    /// Anything else.
    Plain,
    /// A parenthesised expression with no operator applied afterwards
    /// (list assignment target, positional pair argument).
    Paren,
    /// An `ident => v` pair or colonpair (a named argument in arg lists).
    NamedPair,
}

pub(crate) type Parsed = (Expr, Shape);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assoc {
    Left,
    Right,
    Non,
    Chain,
    List,
}

/// An infix token found in infix position.
enum Tok {
    Op(InfixOp),
    Assign(Option<InfixOp>),
    Bind(bool),
    Comma,
    Ternary,
    FatArrow,
    /// `.method` after whitespace.
    Dot,
    /// `.=` method mutator.
    DotAssign,
}

struct Scanned {
    tok: Tok,
    len: usize,
}

#[derive(Clone, Copy)]
enum SymOp {
    Bin(BinOp),
    Comma,
    Ternary,
    Fat,
    Assign,
    Bind,
    BindRo,
    DotAssign,
}

/// Symbolic infix operators. Matching picks the longest entry.
const SYM_OPS: &[(&str, SymOp)] = {
    use BinOp::*;
    use SymOp::Bin;
    &[
        ("^..^", Bin(RangeExBoth)),
        ("...^", Bin(SeqExMax)),
        ("…^", Bin(SeqExMax)),
        ("::=", SymOp::BindRo),
        ("<=>", Bin(NumCmp)),
        ("===", Bin(Identical)),
        ("=~=", Bin(Approx)),
        ("=:=", Bin(ContainerIdentity)),
        ("!~~", Bin(NotSmartmatch)),
        ("(elem)", Bin(Elem)),
        ("(cont)", Bin(Cont)),
        ("^..", Bin(RangeExMin)),
        ("..^", Bin(RangeExMax)),
        ("...", Bin(Seq)),
        ("…", Bin(Seq)),
        ("..", Bin(Range)),
        ("~~", Bin(Smartmatch)),
        ("==", Bin(NumEq)),
        ("!=", Bin(NumNe)),
        ("≠", Bin(NumNe)),
        ("<=", Bin(Le)),
        (">=", Bin(Ge)),
        ("≤", Bin(Le)),
        ("≥", Bin(Ge)),
        ("**", Bin(Pow)),
        ("%%", Bin(Divisible)),
        ("+&", Bin(BitAnd)),
        ("+|", Bin(BitOr)),
        ("+^", Bin(BitXor)),
        ("+<", Bin(ShiftLeft)),
        ("+>", Bin(ShiftRight)),
        ("&&", Bin(And)),
        ("||", Bin(Or)),
        ("^^", Bin(Xor)),
        ("//", Bin(Dor)),
        ("=>", SymOp::Fat),
        (":=", SymOp::Bind),
        ("??", SymOp::Ternary),
        (".=", SymOp::DotAssign),
        ("<", Bin(Lt)),
        (">", Bin(Gt)),
        ("*", Bin(Mul)),
        ("×", Bin(Mul)),
        ("/", Bin(Div)),
        ("÷", Bin(Div)),
        ("%", Bin(Mod)),
        ("+", Bin(Add)),
        ("-", Bin(Sub)),
        ("−", Bin(Sub)),
        ("~", Bin(Concat)),
        ("&", Bin(JuncAll)),
        ("|", Bin(JuncAny)),
        ("^", Bin(JuncOne)),
        ("=", SymOp::Assign),
        (",", SymOp::Comma),
        ("∈", Bin(Elem)),
        ("∉", Bin(NotElem)),
        ("∋", Bin(Cont)),
    ]
};

/// Alphabetic infix operators.
fn word_op(w: &str) -> Option<BinOp> {
    use BinOp::*;
    Some(match w {
        "x" => Repeat,
        "xx" => ListRepeat,
        "div" => IntDiv,
        "mod" => IntMod,
        "gcd" => Gcd,
        "lcm" => Lcm,
        "eq" => StrEq,
        "ne" => StrNe,
        "lt" => StrLt,
        "le" => StrLe,
        "gt" => StrGt,
        "ge" => StrGe,
        "cmp" => Cmp,
        "leg" => Leg,
        "eqv" => Eqv,
        "before" => Before,
        "after" => After,
        "but" => But,
        "does" => Does,
        "min" => Min,
        "max" => Max,
        "minmax" => MinMax,
        "and" => LooseAnd,
        "or" => LooseOr,
        "xor" => LooseXor,
        "andthen" => AndThen,
        "orelse" => OrElse,
        "notandthen" => NotAndThen,
        _ => return None,
    })
}

/// Statement-modifier keywords; they end an expression.
pub(crate) const MODIFIER_KWS: &[&str] = &[
    "if", "unless", "with", "without", "while", "until", "for", "given", "when",
];

pub(crate) fn modifier_of(w: &str) -> Option<Modifier> {
    Some(match w {
        "if" => Modifier::If,
        "unless" => Modifier::Unless,
        "with" => Modifier::With,
        "without" => Modifier::Without,
        "while" => Modifier::While,
        "until" => Modifier::Until,
        "for" => Modifier::For,
        "given" => Modifier::Given,
        "when" => Modifier::When,
        _ => return None,
    })
}

fn bin_info(op: BinOp) -> (u8, Assoc) {
    use Assoc::*;
    use BinOp::*;
    match op {
        Pow => (EXPONENT, Right),
        Mul | Div | IntDiv | Mod | IntMod | Divisible | BitAnd | ShiftLeft | ShiftRight | Gcd
        | Lcm => (MULTIPLICATIVE, Left),
        Add | Sub | BitOr | BitXor => (ADDITIVE, Left),
        Repeat | ListRepeat => (REPLICATION, Left),
        Concat => (CONCAT, Left),
        JuncAll => (JUNC_AND, List),
        JuncAny | JuncOne => (JUNC_OR, List),
        NumCmp | Cmp | Leg | Range | RangeExMin | RangeExMax | RangeExBoth | But | Does => {
            (STRUCTURAL, Non)
        }
        NumEq | NumNe | Lt | Le | Gt | Ge | StrEq | StrNe | StrLt | StrLe | StrGt | StrGe
        | Identical | Eqv | Smartmatch | NotSmartmatch | Approx | ContainerIdentity | Before
        | After | Elem | NotElem | Cont => (CHAINING, Chain),
        And => (TIGHT_AND, Left),
        Or | Dor | Min | Max => (TIGHT_OR, Left),
        Xor => (TIGHT_OR, List),
        Seq | SeqExMax | Zip | Cross | MinMax => (LIST_INFIX, List),
        LooseAnd | AndThen | NotAndThen => (LOOSE_AND, Left),
        LooseOr | OrElse => (LOOSE_OR, Left),
        LooseXor => (LOOSE_OR, List),
        Pair => (ITEM_ASSIGN, Right),
        BinOp::Comma => (COMMA, List),
        BinOp::Assign => (ITEM_ASSIGN, Right),
    }
}

/// `op=` is allowed for this operator.
fn assignable(op: BinOp) -> bool {
    let (p, _) = bin_info(op);
    p != CHAINING
        && p != STRUCTURAL
        && !matches!(
            op,
            BinOp::Pair | BinOp::Comma | BinOp::Assign | BinOp::Seq | BinOp::SeqExMax
        )
}

/// `op=` is allowed for this (possibly meta) operator: builtin assignable
/// operators, user operators and their reversed forms (`R-=`). Zip and
/// cross assignment are `Z=`/`X=` ([`BinOp::Assign`]), not `Z+=`.
fn op_assignable(op: &InfixOp) -> bool {
    match op {
        InfixOp::Op(b) => assignable(*b),
        InfixOp::User(_) => true,
        InfixOp::Reverse(i) => op_assignable(i),
        _ => false,
    }
}

/// How an operator treats `*` operands.
#[derive(PartialEq, Eq)]
enum Curry {
    /// Never curries (`&&`, `||`, `...`, `,`, assignment).
    No,
    /// Curries WhateverCode operands but not a bare `*` (ranges, `~~`, `xx`:
    /// `1..*`, `5 ~~ *`, `1 xx *`; Rakudo's `%curried` value 1).
    CodeOnly,
    /// Curries `*` and WhateverCode operands.
    Yes,
}

fn curry_mode(op: &InfixOp) -> Curry {
    use BinOp::*;
    match op {
        InfixOp::Op(b) => match b {
            And
            | Or
            | Dor
            | LooseAnd
            | LooseOr
            | LooseXor
            | AndThen
            | OrElse
            | NotAndThen
            | BinOp::Assign
            | Seq
            | SeqExMax
            | BinOp::Comma => Curry::No,
            Range | RangeExMin | RangeExMax | RangeExBoth | Smartmatch | NotSmartmatch
            | ListRepeat => Curry::CodeOnly,
            _ => Curry::Yes,
        },
        InfixOp::Not(i) | InfixOp::Reverse(i) => curry_mode(i),
        InfixOp::Hyper { op, .. } => curry_mode(op),
        _ => Curry::Yes,
    }
}

fn is_whatever(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Whatever | ExprKind::WhateverCode { .. })
}

fn is_whatever_code(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::WhateverCode { .. })
}

/// Turn a `*`/WhateverCode operand into parameter node(s), numbering from
/// `*n`.
fn take_param(e: Expr, n: &mut u32, bare: bool) -> Expr {
    match e.kind {
        ExprKind::Whatever if bare => {
            let k = *n;
            *n += 1;
            Expr {
                kind: ExprKind::WhateverParam(k),
                span: e.span,
            }
        }
        ExprKind::WhateverCode { arity, mut body } => {
            shift_params(&mut body, *n);
            *n += arity;
            *body
        }
        kind => Expr { kind, span: e.span },
    }
}

/// Renumber WhateverParam nodes in a WhateverCode body by `off`. Only the
/// operand positions that currying builds are visited.
fn shift_params(e: &mut Expr, off: u32) {
    if off == 0 {
        return;
    }
    match &mut e.kind {
        ExprKind::WhateverParam(n) => *n += off,
        ExprKind::Infix { lhs, rhs, .. }
        | ExprKind::Pair {
            key: lhs,
            value: rhs,
        } => {
            shift_params(lhs, off);
            shift_params(rhs, off);
        }
        ExprKind::ListInfix { items, .. } => items.iter_mut().for_each(|i| shift_params(i, off)),
        ExprKind::Chain { first, rest } => {
            shift_params(first, off);
            rest.iter_mut().for_each(|(_, i)| shift_params(i, off));
        }
        ExprKind::Prefix { expr, .. } | ExprKind::Postfix { expr, .. } => shift_params(expr, off),
        ExprKind::MethodCall(m) => {
            if let Some(i) = &mut m.invocant {
                shift_params(i, off)
            }
        }
        ExprKind::Index(i) => shift_params(&mut i.target, off),
        _ => {}
    }
}

/// Wrap `body` in a WhateverCode if any parameters were taken.
fn wrap_curried(body: Expr, n: u32) -> Expr {
    if n == 0 {
        body
    } else {
        let span = body.span;
        Expr {
            kind: ExprKind::WhateverCode {
                arity: n,
                body: Box::new(body),
            },
            span,
        }
    }
}

pub(crate) fn mk(kind: ExprKind, span: Span) -> Expr {
    Expr { kind, span }
}

/// The leftmost term's sigil decides item vs. list assignment (Rakudo's
/// `$*LEFTSIGIL`): `@a = ...`, `%h<k> = ...`, `my ($a, $b) = ...` and
/// `($a, $b) = ...` are list assignments.
fn is_list_target(e: &Expr, shape: Shape) -> bool {
    if shape == Shape::Paren {
        return true;
    }
    match &e.kind {
        ExprKind::Var(v) => matches!(v.sigil, Sigil::Array | Sigil::Hash),
        ExprKind::AnonVar(s) => matches!(s, Sigil::Array | Sigil::Hash),
        ExprKind::VarDecl(d) => match &d.target {
            DeclTarget::Var(v) => matches!(v.sigil, Sigil::Array | Sigil::Hash),
            DeclTarget::List(_) => true,
        },
        ExprKind::Index(i) => is_list_target(&i.target, Shape::Plain),
        ExprKind::Contextualize { sigil, .. } => matches!(sigil, Sigil::Array | Sigil::Hash),
        ExprKind::List(_) => true,
        _ => false,
    }
}

fn op_display(op: &InfixOp) -> &'static str {
    match op {
        InfixOp::Op(b) => b.symbol(),
        _ => "operator",
    }
}

impl<'s> Parser<'s> {
    // ===== entry points =====

    /// Parse an expression whose operators bind at least as tightly as `min`.
    pub(crate) fn parse_expr(&mut self, min: u8) -> PResult<Expr> {
        Ok(self.expr_bp(min)?.0)
    }

    /// Parse an expression, returning its [`Shape`] too.
    pub(crate) fn expr_bp(&mut self, min: u8) -> PResult<Parsed> {
        self.enter()?;
        let lhs = self.parse_unary()?;
        let r = self.expr_continue(lhs, min);
        self.leave();
        r
    }

    /// Run the infix loop on an already-parsed left operand. Every operator
    /// that wraps the left operand nests the tree one level deeper and is
    /// charged to the nesting budget until the loop ends.
    pub(crate) fn expr_continue(&mut self, lhs: Parsed, min: u8) -> PResult<Parsed> {
        let base = self.depth;
        let r = self.expr_continue_inner(lhs, min);
        self.depth = base;
        r
    }

    fn expr_continue_inner(&mut self, lhs: Parsed, min: u8) -> PResult<Parsed> {
        let (mut lhs, mut shape) = lhs;
        loop {
            if self.brace_ends_stmt() {
                break;
            }
            let save = self.pos;
            self.skip_ws();
            let Some(sc) = self.scan_infix() else {
                self.pos = save;
                break;
            };
            let start = lhs.span.start as usize;
            let prec = match &sc.tok {
                Tok::Comma => COMMA,
                Tok::Ternary => CONDITIONAL,
                Tok::FatArrow => ITEM_ASSIGN,
                Tok::Assign(op) => {
                    if op.is_none() && is_list_target(&lhs, shape) {
                        LIST_PREFIX
                    } else {
                        ITEM_ASSIGN
                    }
                }
                Tok::Bind(_) => {
                    if is_list_target(&lhs, shape) {
                        LIST_PREFIX
                    } else {
                        ITEM_ASSIGN
                    }
                }
                Tok::Dot | Tok::DotAssign => DOTTY,
                Tok::Op(op) => self.op_info(op).0,
            };
            if prec < min {
                self.pos = save;
                break;
            }
            self.enter()?;
            self.pos += sc.len;
            lhs = match sc.tok {
                Tok::Comma => {
                    self.pos = save;
                    self.parse_comma_list(lhs)?
                }
                Tok::Ternary => self.infix_ternary(lhs, start)?,
                Tok::Dot => self.infix_dot(lhs, false, start)?,
                Tok::DotAssign => self.infix_dot(lhs, true, start)?,
                Tok::Op(op) => match self.op_info(&op).1 {
                    Assoc::Chain => self.parse_chain(op, lhs, start)?,
                    Assoc::List => self.parse_list_assoc(op, lhs, prec, start)?,
                    assoc => self.infix_binary(Tok::Op(op), assoc, lhs, prec, start)?,
                },
                tok => self.infix_binary(tok, Assoc::Right, lhs, prec, start)?,
            };
            shape = Shape::Plain;
        }
        Ok((lhs, shape))
    }

    // The infix forms below are kept out of line so that the Pratt loop,
    // which stays on the stack while its right operand is parsed, has a
    // small frame.

    /// `cond ?? then !! otherwise` after the `??`.
    #[inline(never)]
    fn infix_ternary(&mut self, cond: Expr, start: usize) -> PResult<Expr> {
        let then = self.parse_expr(ITEM_ASSIGN)?;
        self.skip_ws();
        if !self.eat("!!") {
            return Err(self.expected("'!!' in ternary"));
        }
        let otherwise = self.parse_expr(CONDITIONAL)?;
        Ok(mk(
            ExprKind::Ternary {
                cond: Box::new(cond),
                then: Box::new(then),
                otherwise: Box::new(otherwise),
            },
            self.span(start),
        ))
    }

    /// A binary infix (`+`, `=>`, `=`, `op=`, `:=`) after the operator: parse
    /// the right operand at `prec` (right-associative) or just above it.
    #[inline(never)]
    fn infix_binary(
        &mut self,
        tok: Tok,
        assoc: Assoc,
        lhs: Expr,
        prec: u8,
        start: usize,
    ) -> PResult<Expr> {
        let rhs = self.parse_expr(if assoc == Assoc::Right {
            prec
        } else {
            prec + 1
        })?;
        Ok(match tok {
            Tok::FatArrow => self.make_pair(lhs, rhs, start),
            Tok::Assign(op) => {
                let list = op.is_none() && prec == LIST_PREFIX;
                self.make_assign(lhs, rhs, op, list, start)
            }
            Tok::Bind(readonly) => self.make_bind(lhs, rhs, readonly, start),
            Tok::Op(op) => {
                if assoc == Assoc::Non {
                    self.check_non_assoc(prec, &op)?;
                }
                self.make_infix(op, lhs, rhs, start)
            }
            _ => unreachable!(),
        })
    }

    /// `.method` / `.=method` in infix position (after whitespace).
    #[inline(never)]
    fn infix_dot(&mut self, lhs: Expr, mutate: bool, start: usize) -> PResult<Expr> {
        if mutate {
            self.skip_ws();
        }
        if mutate && matches!(&lhs.kind, ExprKind::VarDecl(d) if d.init.is_none()) {
            // `my Foo $x .= new(...)`: initialise from the type
            let ms = self.pos;
            let call = self.parse_method_after_dot(None, ms, false, true, false)?;
            let ExprKind::VarDecl(mut d) = lhs.kind else {
                unreachable!()
            };
            d.init = Some(VarInit::DotAssign(Box::new(call)));
            return Ok(mk(ExprKind::VarDecl(d), self.span(start)));
        }
        self.parse_method_after_dot(Some(lhs), start, false, mutate, false)
    }

    fn op_info(&self, op: &InfixOp) -> (u8, Assoc) {
        match op {
            InfixOp::Op(b) => bin_info(*b),
            InfixOp::User(name) => {
                let p = self
                    .user_ops
                    .iter()
                    .rev()
                    .find(|u| u.kind == OpCategory::Infix && *u.sym == **name)
                    .map(|u| u.prec)
                    .unwrap_or(ADDITIVE);
                (p, Assoc::Left)
            }
            InfixOp::Not(i) | InfixOp::Reverse(i) => self.op_info(i),
            InfixOp::Hyper { op, .. } => (self.op_info(op).0, Assoc::Left),
            InfixOp::Zip(_) | InfixOp::Cross(_) => (LIST_INFIX, Assoc::List),
        }
    }

    fn check_non_assoc(&mut self, p: u8, op: &InfixOp) -> PResult<()> {
        let save = self.pos;
        self.skip_ws();
        if let Some(sc) = self.scan_infix() {
            if let Tok::Op(next) = &sc.tok {
                if self.op_info(next).0 == p {
                    let mut m = alloc::string::String::from("Operators '");
                    m.push_str(op_display(op));
                    m.push_str("' and '");
                    m.push_str(op_display(next));
                    m.push_str("' are non-associative and require parentheses");
                    return Err(self.error(&m));
                }
            }
        }
        self.pos = save;
        Ok(())
    }

    #[inline(never)]
    fn parse_comma_list(&mut self, first: Expr) -> PResult<Expr> {
        let start = first.span.start as usize;
        let mut items = alloc::vec![first];
        loop {
            // at a ','
            self.skip_ws();
            if !self.eat(",") {
                break;
            }
            let save = self.pos;
            self.skip_ws();
            if self.at_list_end() {
                self.pos = save;
                break;
            }
            self.pos = save;
            let e = self.parse_expr(COMMA + 1)?;
            self.push(&mut items, e)?;
            let save = self.pos;
            if self.brace_ends_stmt() {
                break;
            }
            self.skip_ws();
            let more = self.peek() == b',';
            self.pos = save;
            if !more {
                break;
            }
        }
        Ok(mk(ExprKind::List(items), self.span(start)))
    }

    #[inline(never)]
    fn parse_chain(&mut self, op: InfixOp, first: Expr, start: usize) -> PResult<Expr> {
        let rhs = self.parse_expr(CHAINING + 1)?;
        let mut rest = alloc::vec![(op, rhs)];
        loop {
            let save = self.pos;
            self.skip_ws();
            match self.scan_infix() {
                Some(Scanned {
                    tok: Tok::Op(op),
                    len,
                }) if self.op_info(&op).0 == CHAINING => {
                    self.pos += len;
                    let rhs = self.parse_expr(CHAINING + 1)?;
                    self.push(&mut rest, (op, rhs))?;
                }
                _ => {
                    self.pos = save;
                    break;
                }
            }
        }
        if rest.len() == 1 {
            let (op, rhs) = rest.pop().unwrap();
            return Ok(self.make_infix(op, first, rhs, start));
        }
        let curry = is_whatever(&first) || rest.iter().any(|(_, e)| is_whatever(e));
        let mut n = 0;
        let (first, rest) = if curry {
            let f = take_param(first, &mut n, true);
            let r = rest
                .into_iter()
                .map(|(o, e)| (o, take_param(e, &mut n, true)))
                .collect();
            (f, r)
        } else {
            (first, rest)
        };
        let e = mk(
            ExprKind::Chain {
                first: Box::new(first),
                rest,
            },
            self.span(start),
        );
        Ok(wrap_curried(e, n))
    }

    #[inline(never)]
    fn parse_list_assoc(&mut self, op: InfixOp, first: Expr, p: u8, start: usize) -> PResult<Expr> {
        let mut items = alloc::vec![first, self.parse_expr(p + 1)?];
        loop {
            let save = self.pos;
            self.skip_ws();
            match self.scan_infix() {
                Some(Scanned {
                    tok: Tok::Op(next),
                    len,
                }) if next == op => {
                    self.pos += len;
                    let e = self.parse_expr(p + 1)?;
                    self.push(&mut items, e)?;
                }
                _ => {
                    self.pos = save;
                    break;
                }
            }
        }
        let mode = curry_mode(&op);
        let curry = match mode {
            Curry::No => false,
            Curry::CodeOnly => items.iter().any(is_whatever_code),
            Curry::Yes => items.iter().any(is_whatever),
        };
        let mut n = 0;
        if curry {
            let bare = mode == Curry::Yes;
            items = items
                .into_iter()
                .map(|e| take_param(e, &mut n, bare))
                .collect();
        }
        let e = mk(ExprKind::ListInfix { op, items }, self.span(start));
        Ok(wrap_curried(e, n))
    }

    // ===== node builders =====

    pub(crate) fn make_infix(&self, op: InfixOp, lhs: Expr, rhs: Expr, start: usize) -> Expr {
        let mode = curry_mode(&op);
        let curry = match mode {
            Curry::No => false,
            Curry::CodeOnly => is_whatever_code(&lhs) || is_whatever_code(&rhs),
            Curry::Yes => is_whatever(&lhs) || is_whatever(&rhs),
        };
        let mut n = 0;
        let (lhs, rhs) = if curry {
            let bare = mode == Curry::Yes;
            let l = take_param(lhs, &mut n, bare);
            (l, take_param(rhs, &mut n, bare))
        } else {
            (lhs, rhs)
        };
        let e = mk(
            ExprKind::Infix {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            },
            self.span(start),
        );
        wrap_curried(e, n)
    }

    fn make_pair(&self, key: Expr, value: Expr, start: usize) -> Expr {
        let mut n = 0;
        let curry = is_whatever(&key) || is_whatever(&value);
        let (key, value) = if curry {
            let k = take_param(key, &mut n, true);
            (k, take_param(value, &mut n, true))
        } else {
            (key, value)
        };
        let e = mk(
            ExprKind::Pair {
                key: Box::new(key),
                value: Box::new(value),
            },
            self.span(start),
        );
        wrap_curried(e, n)
    }

    fn make_assign(
        &self,
        target: Expr,
        value: Expr,
        op: Option<InfixOp>,
        list: bool,
        start: usize,
    ) -> Expr {
        let span = self.span(start);
        if op.is_none() {
            if let ExprKind::VarDecl(mut d) = target.kind {
                if d.init.is_none() {
                    d.init = Some(VarInit::Assign(Box::new(value)));
                    return mk(ExprKind::VarDecl(d), span);
                }
                let target = mk(ExprKind::VarDecl(d), target.span);
                return mk(
                    ExprKind::Assign {
                        target: Box::new(target),
                        value: Box::new(value),
                        op,
                        list,
                    },
                    span,
                );
            }
        }
        mk(
            ExprKind::Assign {
                target: Box::new(target),
                value: Box::new(value),
                op,
                list,
            },
            span,
        )
    }

    fn make_bind(&self, target: Expr, value: Expr, readonly: bool, start: usize) -> Expr {
        let span = self.span(start);
        if let ExprKind::VarDecl(mut d) = target.kind {
            if d.init.is_none() {
                d.init = Some(VarInit::Bind(Box::new(value)));
                return mk(ExprKind::VarDecl(d), span);
            }
            let target = mk(ExprKind::VarDecl(d), target.span);
            return mk(
                ExprKind::Bind {
                    target: Box::new(target),
                    value: Box::new(value),
                    readonly,
                },
                span,
            );
        }
        mk(
            ExprKind::Bind {
                target: Box::new(target),
                value: Box::new(value),
                readonly,
            },
            span,
        )
    }

    fn make_prefix(&self, op: PrefixOp, operand: Expr, start: usize) -> Expr {
        let mut n = 0;
        let operand = if is_whatever(&operand) {
            take_param(operand, &mut n, true)
        } else {
            operand
        };
        let e = mk(
            ExprKind::Prefix {
                op,
                expr: Box::new(operand),
            },
            self.span(start),
        );
        wrap_curried(e, n)
    }

    fn make_postfix(&self, op: PostfixOp, operand: Expr, start: usize) -> Expr {
        let mut n = 0;
        let operand = if is_whatever(&operand) {
            take_param(operand, &mut n, true)
        } else {
            operand
        };
        let e = mk(
            ExprKind::Postfix {
                op,
                expr: Box::new(operand),
            },
            self.span(start),
        );
        wrap_curried(e, n)
    }

    fn make_method(&self, mut m: MethodCall, start: usize) -> Expr {
        let mut n = 0;
        if let Some(inv) = m.invocant.take() {
            m.invocant = Some(if is_whatever(&inv) {
                take_param(inv, &mut n, true)
            } else {
                inv
            });
        }
        let e = mk(ExprKind::MethodCall(Box::new(m)), self.span(start));
        wrap_curried(e, n)
    }

    fn make_index(&self, mut ix: Index, start: usize) -> Expr {
        let mut n = 0;
        if is_whatever(&ix.target) {
            let t = core::mem::replace(&mut ix.target, mk(ExprKind::Whatever, Span::default()));
            ix.target = take_param(t, &mut n, true);
        }
        let e = mk(ExprKind::Index(Box::new(ix)), self.span(start));
        wrap_curried(e, n)
    }

    // ===== infix scanning =====

    /// Recognise an infix operator at the cursor (without consuming it).
    fn scan_infix(&self) -> Option<Scanned> {
        let p = self.pos;
        let c = self.peek_char()?;
        // `!!` ends a ternary's middle; pointy-block arrows and the (unsupported)
        // feed operators are never infixes.
        if self.starts("!!")
            || self.starts("->")
            || self.starts("-->")
            || self.starts("<->")
            || self.starts("==>")
            || self.starts("<==")
        {
            return None;
        }
        if Self::is_ident_start(c) {
            return self.scan_word_infix(p);
        }
        if c == '.' {
            if self.starts(".=") {
                return Some(Scanned {
                    tok: Tok::DotAssign,
                    len: 2,
                });
            }
            if let Some(n) = self.char_at(p + 1) {
                let dotty = Self::is_ident_start(n)
                    || matches!(n, '^' | '?' | '&' | '$' | '"' | '\'')
                    || (matches!(n, '+' | '*')
                        && self.char_at(p + 2).is_some_and(Self::is_ident_start));
                if dotty {
                    return Some(Scanned {
                        tok: Tok::Dot,
                        len: 1,
                    });
                }
            }
        }
        if let Some(s) = self.scan_hyper(p) {
            return Some(s);
        }
        if c == '!' && !self.starts("!~~") {
            if let Some((inner, len)) = self.scan_basic_op(p + 1) {
                if self.op_info(&inner).1 == Assoc::Chain {
                    return Some(Scanned {
                        tok: Tok::Op(InfixOp::Not(Box::new(inner))),
                        len: len + 1,
                    });
                }
            }
        }
        let builtin = self.scan_sym(p);
        if let Some((op, len)) = self.scan_user_infix(p, builtin.map_or(0, |(_, l)| l)) {
            return Some(self.with_assign(op, p, len));
        }
        let (sym, len) = builtin?;
        Some(match sym {
            SymOp::Bin(b) => self.with_assign(InfixOp::Op(b), p, len),
            SymOp::Comma => Scanned {
                tok: Tok::Comma,
                len,
            },
            SymOp::Ternary => Scanned {
                tok: Tok::Ternary,
                len,
            },
            SymOp::Fat => Scanned {
                tok: Tok::FatArrow,
                len,
            },
            SymOp::Assign => Scanned {
                tok: Tok::Assign(None),
                len,
            },
            SymOp::Bind => Scanned {
                tok: Tok::Bind(false),
                len,
            },
            SymOp::BindRo => Scanned {
                tok: Tok::Bind(true),
                len,
            },
            SymOp::DotAssign => Scanned {
                tok: Tok::DotAssign,
                len,
            },
        })
    }

    /// The infix `op` found at `p` with length `len`, or the assignment
    /// operator `op=` when `=` follows and `op` allows it (`+=`, `max=`,
    /// `R-=`, a user-declared `+++=`).
    fn with_assign(&self, op: InfixOp, p: usize, len: usize) -> Scanned {
        let q = p + len;
        if op_assignable(&op)
            && self.byte_at(q) == b'='
            && !matches!(self.byte_at(q + 1), b'=' | b'>')
        {
            Scanned {
                tok: Tok::Assign(Some(op)),
                len: len + 1,
            }
        } else {
            Scanned {
                tok: Tok::Op(op),
                len,
            }
        }
    }

    /// Longest symbolic operator at `p` (builtin or user-declared infix).
    fn scan_sym(&self, p: usize) -> Option<(SymOp, usize)> {
        let rest = &self.bytes()[p.min(self.src.len())..];
        let mut best: Option<(SymOp, usize)> = None;
        for (s, op) in SYM_OPS {
            if rest.starts_with(s.as_bytes()) && best.is_none_or(|(_, l)| s.len() > l) {
                best = Some((*op, s.len()));
            }
        }
        best
    }

    /// A user infix operator at `p`, if it is longer than `min_len`.
    fn scan_user_infix(&self, p: usize, min_len: usize) -> Option<(InfixOp, usize)> {
        let rest = &self.bytes()[p.min(self.src.len())..];
        let mut best: Option<(InfixOp, usize)> = None;
        for u in &self.user_ops {
            if u.kind != OpCategory::Infix || !rest.starts_with(u.sym.as_bytes()) {
                continue;
            }
            let l = u.sym.len();
            // alphabetic operators need a word boundary
            if u.sym.as_bytes()[l - 1].is_ascii_alphanumeric()
                && self.char_at(p + l).is_some_and(Self::is_ident_char)
            {
                continue;
            }
            if l > min_len && best.as_ref().is_none_or(|(_, bl)| l > *bl) {
                best = Some((InfixOp::User(u.sym.clone()), l));
            }
        }
        best
    }

    /// A plain infix operator (symbolic or alphabetic, no metaops) at `p`,
    /// as used inside metaoperators and reductions.
    fn scan_basic_op(&self, p: usize) -> Option<(InfixOp, usize)> {
        let c = self.char_at(p)?;
        if Self::is_ident_start(c) {
            let end = self.ident_end(p)?;
            if let Some(b) = word_op(&self.src[p..end]) {
                return Some((InfixOp::Op(b), end - p));
            }
            return self.scan_user_infix(p, 0);
        }
        let sym = self.scan_sym(p);
        let blen = sym.map_or(0, |(_, l)| l);
        if let Some(u) = self.scan_user_infix(p, blen) {
            return Some(u);
        }
        match sym? {
            (SymOp::Bin(b), l) => Some((InfixOp::Op(b), l)),
            (SymOp::Fat, l) => Some((InfixOp::Op(BinOp::Pair), l)),
            (SymOp::Comma, l) => Some((InfixOp::Op(BinOp::Comma), l)),
            (SymOp::Assign, l) => Some((InfixOp::Op(BinOp::Assign), l)),
            _ => None,
        }
    }

    fn scan_word_infix(&self, p: usize) -> Option<Scanned> {
        let end = self.ident_end(p)?;
        let w = &self.src[p..end];
        if MODIFIER_KWS.contains(&w) {
            return None;
        }
        let (op, len) = match word_op(w) {
            Some(b) => (InfixOp::Op(b), w.len()),
            None => self
                .scan_word_meta(p, end)
                .or_else(|| self.scan_user_infix(p, 0))?,
        };
        Some(self.with_assign(op, p, len))
    }

    /// `Z`, `X`, `Zop`, `Xop`, `Rop` metaoperators for the identifier at
    /// `p..end`.
    fn scan_word_meta(&self, p: usize, end: usize) -> Option<(InfixOp, usize)> {
        let w = &self.src[p..end];
        let first = w.as_bytes()[0];
        if !matches!(first, b'Z' | b'X' | b'R') {
            return None;
        }
        let wrap = |inner: InfixOp| -> InfixOp {
            let b = Box::new(inner);
            match first {
                b'Z' => InfixOp::Zip(b),
                b'X' => InfixOp::Cross(b),
                _ => InfixOp::Reverse(b),
            }
        };
        if w.len() > 1 {
            return word_op(&w[1..]).map(|b| (wrap(InfixOp::Op(b)), w.len()));
        }
        if let Some((inner, l)) = self.scan_basic_op(end) {
            if first != b'R' || !matches!(inner, InfixOp::Op(BinOp::Pair)) {
                return Some((wrap(inner), 1 + l));
            }
        }
        match first {
            b'Z' => Some((InfixOp::Op(BinOp::Zip), 1)),
            b'X' => Some((InfixOp::Op(BinOp::Cross), 1)),
            _ => None,
        }
    }

    /// Hyper operators: `»op«`, `>>op<<`, `«op»`, ...
    fn scan_hyper(&self, p: usize) -> Option<Scanned> {
        let dwim_left = if self.starts_at(p, "»") || self.starts_at(p, ">>") {
            false
        } else if self.starts_at(p, "«") || self.starts_at(p, "<<") {
            true
        } else {
            return None;
        };
        let l1 = 2;
        // The inner operator must be followed by a closing marker; try the
        // longest match first, then shorter symbolic ones (`»+«` vs `+<`).
        let at = p + l1;
        let mut found = None;
        if let Some((op, l)) = self.scan_basic_op(at) {
            if self.hyper_close_at(at + l) {
                found = Some((op, l));
            }
        }
        if found.is_none() {
            let rest = &self.bytes()[at.min(self.src.len())..];
            for (s, op) in SYM_OPS {
                if let SymOp::Bin(b) = op {
                    if rest.starts_with(s.as_bytes())
                        && self.hyper_close_at(at + s.len())
                        && found.as_ref().is_none_or(|(_, l)| s.len() > *l)
                    {
                        found = Some((InfixOp::Op(*b), s.len()));
                    }
                }
            }
        }
        let (inner, l2) = found?;
        let q = p + l1 + l2;
        let dwim_right = if self.starts_at(q, "»") || self.starts_at(q, ">>") {
            true
        } else if self.starts_at(q, "«") || self.starts_at(q, "<<") {
            false
        } else {
            return None;
        };
        Some(Scanned {
            tok: Tok::Op(InfixOp::Hyper {
                op: Box::new(inner),
                dwim_left,
                dwim_right,
            }),
            len: l1 + l2 + 2,
        })
    }

    fn hyper_close_at(&self, q: usize) -> bool {
        self.starts_at(q, "»")
            || self.starts_at(q, ">>")
            || self.starts_at(q, "«")
            || self.starts_at(q, "<<")
    }

    /// An infix operator usable in a reduction `[op]` at `p`, with its length.
    pub(crate) fn scan_reduce_op(&self, p: usize) -> Option<(InfixOp, usize)> {
        let c = self.char_at(p)?;
        if Self::is_ident_start(c) {
            let end = self.ident_end(p)?;
            if let Some(b) = word_op(&self.src[p..end]) {
                return Some((InfixOp::Op(b), end - p));
            }
            return self
                .scan_word_meta(p, end)
                .or_else(|| self.scan_user_infix(p, 0));
        }
        if let Some(s) = self.scan_hyper(p) {
            if let Tok::Op(op) = s.tok {
                return Some((op, s.len));
            }
        }
        if c == '!' {
            if let Some((inner, len)) = self.scan_basic_op(p + 1) {
                if self.op_info(&inner).1 == Assoc::Chain {
                    return Some((InfixOp::Not(Box::new(inner)), len + 1));
                }
            }
        }
        self.scan_basic_op(p)
    }

    /// True if the cursor (after whitespace) is at something that ends a list
    /// element position: a closer, `;`, end of input, a modifier keyword or
    /// an infix-only operator.
    pub(crate) fn at_list_end(&self) -> bool {
        match self.peek() {
            0 => true,
            b')' | b']' | b'}' | b';' => true,
            b'{' => self.no_block_args,
            b'-' => self.no_block_args && self.starts("->"),
            b'<' => self.no_block_args && self.starts("<->"),
            b'!' => self.starts("!!") && !self.starts("!!!"),
            _ => {
                if let Some(w) = self.peek_ident() {
                    return MODIFIER_KWS.contains(&w)
                        || matches!(
                            w,
                            "and" | "or" | "xor" | "andthen" | "orelse" | "notandthen"
                        );
                }
                false
            }
        }
    }

    // ===== prefix operators and terms =====

    /// Prefix operators followed by a term with its postfixes.
    #[inline(never)]
    pub(crate) fn parse_unary(&mut self) -> PResult<Parsed> {
        self.skip_ws();
        let start = self.pos;
        if let Some((op, len, p)) = self.scan_prefix() {
            self.pos += len;
            let operand = self.parse_expr(p)?;
            return Ok((self.make_prefix(op, operand, start), Shape::Plain));
        }
        let (e, shape) = self.parse_primary()?;
        self.parse_postfixes(e, shape, false)
    }

    fn scan_prefix(&self) -> Option<(PrefixOp, usize, u8)> {
        // user-declared prefix operators (longest match)
        let rest = &self.bytes()[self.pos..];
        let mut user: Option<(PrefixOp, usize, u8)> = None;
        for u in &self.user_ops {
            if u.kind == OpCategory::Prefix
                && rest.starts_with(u.sym.as_bytes())
                && user.as_ref().is_none_or(|(_, l, _)| u.sym.len() > *l)
            {
                let l = u.sym.len();
                if u.sym.as_bytes()[l - 1].is_ascii_alphanumeric()
                    && self.char_at(self.pos + l).is_some_and(Self::is_ident_char)
                {
                    continue;
                }
                user = Some((PrefixOp::User(u.sym.clone()), l, u.prec));
            }
        }
        if user.is_some() {
            return user;
        }
        let s = |op, len, p| Some((op, len, p));
        match self.peek() {
            b'+' if self.starts("++") => s(PrefixOp::PreInc, 2, AUTOINC),
            b'-' if self.starts("--") && !self.starts("-->") => s(PrefixOp::PreDec, 2, AUTOINC),
            b'+' if self.starts("+^") => s(PrefixOp::BitNot, 2, SYMBOLIC_UNARY),
            b'!' if !self.starts("!!!") => s(PrefixOp::Not, 1, SYMBOLIC_UNARY),
            b'+' => s(PrefixOp::Num, 1, SYMBOLIC_UNARY),
            b'-' if !self.starts("->") => s(PrefixOp::Neg, 1, SYMBOLIC_UNARY),
            b'~' => s(PrefixOp::Str, 1, SYMBOLIC_UNARY),
            b'?' if !self.starts("???") => s(PrefixOp::Bool, 1, SYMBOLIC_UNARY),
            b'^' => s(PrefixOp::Upto, 1, SYMBOLIC_UNARY),
            b'|' => s(PrefixOp::Slip, 1, SYMBOLIC_UNARY),
            _ if self.starts("−") => s(PrefixOp::Neg, "−".len(), SYMBOLIC_UNARY),
            _ => None,
        }
    }

    /// A named prefix operator (`not`, `so`, `temp`, `let`); the keyword has
    /// been consumed.
    pub(crate) fn parse_named_prefix(&mut self, op: PrefixOp, start: usize) -> PResult<Expr> {
        let p = match op {
            PrefixOp::So | PrefixOp::LooseNot => LOOSE_UNARY,
            _ => NAMED_UNARY,
        };
        let operand = self.parse_expr(p)?;
        Ok(self.make_prefix(op, operand, start))
    }

    // ===== postfix operators =====

    /// Apply postfix operators (method calls, subscripts, calls, `++`).
    /// In `interp` mode (inside strings) only interpolating forms apply.
    pub(crate) fn parse_postfixes(
        &mut self,
        e: Expr,
        shape: Shape,
        interp: bool,
    ) -> PResult<Parsed> {
        // Each postfix wraps the expression one level deeper.
        let base = self.depth;
        let r = self.parse_postfixes_inner(e, shape, interp);
        self.depth = base;
        r
    }

    #[inline(never)]
    fn parse_postfixes_inner(&mut self, e: Expr, shape: Shape, interp: bool) -> PResult<Parsed> {
        let mut e = e;
        let mut shape = shape;
        loop {
            let save = self.pos;
            if !interp {
                self.skip_unspace();
            }
            let start = e.span.start as usize;
            let c = self.peek();
            let next = match c {
                b'[' => self.parse_subscript(e, start, b'[')?,
                b'{' => self.parse_subscript(e, start, b'{')?,
                b'<' if !self.starts("<<") && !self.starts("<=") => {
                    if self.words_subscript_follows() {
                        self.parse_subscript(e, start, b'<')?
                    } else {
                        self.pos = save;
                        return Ok((e, shape));
                    }
                }
                b'<' if self.starts("<<") && !interp => self.parse_subscript(e, start, b'\xab')?,
                b'(' if !interp
                    || matches!(
                        e.kind,
                        ExprKind::Var(VarName {
                            sigil: Sigil::Code,
                            ..
                        })
                    ) =>
                {
                    let args = self.parse_paren_args()?;
                    self.make_call_expr(e, args, start)
                }
                b'.' => {
                    if self.starts("..") {
                        self.pos = save;
                        return Ok((e, shape));
                    }
                    match self.parse_dot_postfix(e, start, interp)? {
                        Ok(n) => n,
                        Err(orig) => {
                            self.pos = save;
                            return Ok((orig, shape));
                        }
                    }
                }
                b'!' if !interp && self.char_at(self.pos + 1).is_some_and(Self::is_ident_start) => {
                    self.pos += 1;
                    self.parse_method_name_and_args(
                        Some(e),
                        start,
                        CallKind::Private,
                        false,
                        false,
                        false,
                    )?
                }
                b'+' if !interp && self.starts("++") => {
                    self.pos += 2;
                    self.make_postfix(PostfixOp::Inc, e, start)
                }
                b'-' if !interp && self.starts("--") && !self.starts("-->") => {
                    self.pos += 2;
                    self.make_postfix(PostfixOp::Dec, e, start)
                }
                b'>' if self.starts(">>.") && !interp => {
                    self.pos += 3;
                    self.parse_method_after_dot(Some(e), start, true, false, false)?
                }
                b':' if !interp
                    && matches!(e.kind, ExprKind::Index(_))
                    && (self.char_at(self.pos + 1).is_some_and(Self::is_ident_start)
                        || self.byte_at(self.pos + 1) == b'!') =>
                {
                    let ExprKind::Index(mut ix) = e.kind else {
                        unreachable!()
                    };
                    let (pair, _) = self.parse_colonpair()?;
                    ix.adverbs.push(to_arg((pair, Shape::NamedPair)));
                    mk(ExprKind::Index(ix), self.span(start))
                }
                _ => {
                    if !interp && self.starts("».") {
                        self.pos += "».".len();
                        self.parse_method_after_dot(Some(e), start, true, false, false)?
                    } else if !interp && self.starts("«") {
                        self.parse_subscript(e, start, b'\xab')?
                    } else if let Some((op, len)) = self.scan_user_postfix() {
                        self.pos += len;
                        self.make_postfix(op, e, start)
                    } else {
                        self.pos = save;
                        return Ok((e, shape));
                    }
                }
            };
            e = next;
            self.enter()?;
            shape = Shape::Plain;
        }
    }

    fn scan_user_postfix(&self) -> Option<(PostfixOp, usize)> {
        let rest = &self.bytes()[self.pos..];
        let mut best: Option<(PostfixOp, usize)> = None;
        for u in &self.user_ops {
            if u.kind == OpCategory::Postfix
                && rest.starts_with(u.sym.as_bytes())
                && best.as_ref().is_none_or(|(_, l)| u.sym.len() > *l)
            {
                best = Some((PostfixOp::User(u.sym.clone()), u.sym.len()));
            }
        }
        best
    }

    /// `$x<...>` is a subscript only if a `>` closes it on the same line.
    fn words_subscript_follows(&self) -> bool {
        let b = self.bytes();
        let mut p = self.pos + 1;
        while p < b.len() {
            match b[p] {
                b'>' => return true,
                b'\n' | b';' | b'<' => return false,
                b'=' if p == self.pos + 1 => return false,
                _ => p += 1,
            }
        }
        false
    }

    fn make_call_expr(&self, callee: Expr, args: Vec<Arg>, start: usize) -> Expr {
        mk(
            ExprKind::CallExpr {
                callee: Box::new(callee),
                args,
            },
            self.span(start),
        )
    }

    /// Subscripts `[...]`, `{...}`, `<...>`, `«...»` (`kind` is the opener;
    /// 0xAB stands for `«` / `<<`).
    #[inline(never)]
    fn parse_subscript(&mut self, target: Expr, start: usize, kind: u8) -> PResult<Expr> {
        let open = self.pos;
        let (index, assoc) = match kind {
            b'[' | b'{' => {
                let close = if kind == b'[' { b']' } else { b'}' };
                self.pos += 1;
                // a nested subscript costs about three levels of stack
                let idx = self.guarded_n(2, |s| {
                    s.nested(|p| {
                        p.skip_ws();
                        if p.peek() == close {
                            return Ok(None);
                        }
                        let e = p.parse_expr(LOWEST)?;
                        p.skip_ws();
                        Ok(Some(e))
                    })
                })?;
                if self.peek() != close {
                    if self.at_eof() {
                        return Err(self.unterminated(open, "subscript"));
                    }
                    let what = if close == b']' { "']'" } else { "'}'" };
                    return Err(self.expected(what));
                }
                self.pos += 1;
                (idx, kind == b'{')
            }
            b'<' => {
                self.pos += 1;
                let e = self.parse_words_body('<', '>', open)?;
                (Some(e), true)
            }
            _ => {
                let (o, c) = if self.starts("<<") {
                    ("<<", ">>")
                } else {
                    ("«", "»")
                };
                self.pos += o.len();
                let e = self.parse_interp_words_body(c, open)?;
                (Some(e), true)
            }
        };
        Ok(self.make_index(
            Index {
                target,
                index,
                assoc,
                adverbs: Vec::new(),
            },
            start,
        ))
    }

    /// Run `f` inside brackets: resets the statement-level flags.
    pub(crate) fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        let saved = (self.nest, self.no_block_args);
        self.nest += 1;
        self.no_block_args = false;
        let r = f(self);
        self.nest = saved.0;
        self.no_block_args = saved.1;
        r
    }

    /// After a postfix `.`: method calls and dotted subscripts. Returns
    /// `Err(original)` when the dot does not start a postfix here.
    #[inline(never)]
    fn parse_dot_postfix(
        &mut self,
        e: Expr,
        start: usize,
        interp: bool,
    ) -> PResult<Result<Expr, Expr>> {
        let n = self.byte_at(self.pos + 1);
        match n {
            _ if !interp
                && (self.starts_at(self.pos + 1, "«") || self.starts_at(self.pos + 1, "<<")) =>
            {
                self.pos += 1;
                Ok(Ok(self.parse_subscript(e, start, b'\xab')?))
            }
            b'[' | b'{' | b'<' if !interp => {
                self.pos += 1;
                let kind = n;
                Ok(Ok(self.parse_subscript(e, start, kind)?))
            }
            b'(' if !interp => {
                self.pos += 1;
                let args = self.parse_paren_args()?;
                Ok(Ok(self.make_call_expr(e, args, start)))
            }
            _ => {
                if interp && !self.interp_method_follows() {
                    return Ok(Err(e));
                }
                let ok = self.char_at(self.pos + 1).is_some_and(|c| {
                    Self::is_ident_start(c)
                        || matches!(c, '^' | '?' | '+' | '*' | '&' | '$' | '"' | '\'' | '=')
                });
                if !ok {
                    return Ok(Err(e));
                }
                self.pos += 1;
                let mutate = !interp && self.eat("=");
                Ok(Ok(self.parse_method_after_dot(
                    Some(e),
                    start,
                    false,
                    mutate,
                    interp,
                )?))
            }
        }
    }

    /// In strings, `.method` interpolates only when followed by parens.
    fn interp_method_follows(&self) -> bool {
        let mut p = self.pos + 1;
        if matches!(self.byte_at(p), b'^' | b'?') {
            p += 1;
        }
        match self.ident_end(p) {
            Some(e) => self.byte_at(e) == b'(',
            None => false,
        }
    }

    /// Parse a method call after the `.` (and `»` / `=` flags): the call
    /// kind sigil, the name and the arguments.
    pub(crate) fn parse_method_after_dot(
        &mut self,
        inv: Option<Expr>,
        start: usize,
        hyper: bool,
        mutate: bool,
        interp: bool,
    ) -> PResult<Expr> {
        let kind = match self.peek() {
            b'^' => {
                self.pos += 1;
                CallKind::Meta
            }
            b'?' => {
                self.pos += 1;
                CallKind::Maybe
            }
            b'+' => {
                self.pos += 1;
                CallKind::All
            }
            b'*' => {
                self.pos += 1;
                CallKind::Any
            }
            _ => CallKind::Plain,
        };
        self.parse_method_name_and_args(inv, start, kind, hyper, mutate, interp)
    }

    #[inline(never)]
    fn parse_method_name_and_args(
        &mut self,
        inv: Option<Expr>,
        start: usize,
        kind: CallKind,
        hyper: bool,
        mutate: bool,
        interp: bool,
    ) -> PResult<Expr> {
        let c = self.peek();
        let name = if c == b'&' || c == b'$' {
            let v = self.parse_variable()?;
            MethodName::Code(Box::new(v))
        } else if c == b'"' || c == b'\'' {
            let s = self.parse_primary()?.0;
            if self.peek() != b'(' {
                return Err(self.expected("'(' after a quoted method name"));
            }
            MethodName::Indirect(Box::new(s))
        } else {
            match self.qualified_ident() {
                Some(n) => MethodName::Named(n.into()),
                None => return Err(self.expected("a method name")),
            }
        };
        // method arguments cost an extra level of stack
        let args = if self.peek() == b'(' {
            self.guarded(|p| p.parse_paren_args())?
        } else if !interp
            && self.peek() == b':'
            && self.byte_at(self.pos + 1) != b':'
            && matches!(self.byte_at(self.pos + 1), b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
            self.skip_ws();
            if self.at_list_end() {
                Vec::new()
            } else {
                self.parse_arglist(LIST_PREFIX)?
            }
        } else {
            Vec::new()
        };
        let m = MethodCall {
            invocant: inv,
            name,
            kind,
            hyper,
            mutate,
            args,
        };
        Ok(self.make_method(m, start))
    }

    // ===== argument lists =====

    /// `( args )` at the cursor.
    #[inline(never)]
    pub(crate) fn parse_paren_args(&mut self) -> PResult<Vec<Arg>> {
        let open = self.pos;
        self.pos += 1;
        let args = self.nested(|p| {
            p.skip_ws();
            if p.peek() == b')' {
                return Ok(Vec::new());
            }
            p.parse_arglist(LOWEST)
        })?;
        self.skip_ws();
        if !self.eat(")") {
            if self.at_eof() {
                return Err(self.unterminated(open, "argument list"));
            }
            return Err(self.expected("')' or ',' in argument list"));
        }
        Ok(args)
    }

    /// A comma-separated argument list. `min` is the loosest operator that
    /// may follow the list (LOWEST inside parens, LIST_PREFIX for listops).
    pub(crate) fn parse_arglist(&mut self, min: u8) -> PResult<Vec<Arg>> {
        // an argument list costs about two levels of stack
        self.guarded(|p| p.parse_arglist_inner(min))
    }

    #[inline(never)]
    fn parse_arglist_inner(&mut self, min: u8) -> PResult<Vec<Arg>> {
        let mut items: Vec<Parsed> = Vec::new();
        let mut trailing = false;
        loop {
            self.skip_ws();
            if self.at_list_end() {
                break;
            }
            let item = self.expr_bp(COMMA + 1)?;
            let colonpair =
                item.1 == Shape::NamedPair && self.byte_at(item.0.span.start as usize) == b':';
            self.push(&mut items, item)?;

            trailing = false;
            let save = self.pos;
            if self.brace_ends_stmt() {
                break;
            }
            self.skip_ws();
            if self.eat(",") {
                trailing = true;
                continue;
            }
            // `foo(:a :b)`: colonpairs may follow each other without commas
            if colonpair && self.peek() == b':' && self.colonpair_follows() {
                continue;
            }
            self.pos = save;
            break;
        }
        // A looser operator after the list (`Z`, `...`, list assignment,
        // `and` inside parens) takes the whole list as its left operand.
        let save = self.pos;
        self.skip_ws();
        if !items.is_empty() && !self.brace_ends_stmt_at(save) {
            if let Some(sc) = self.scan_infix() {
                let applies = match &sc.tok {
                    Tok::Op(op) => {
                        let p = self.op_info(op).0;
                        p >= min && p < COMMA
                    }
                    Tok::Assign(None) | Tok::Bind(_) => min <= LIST_PREFIX,
                    _ => false,
                };
                if applies {
                    self.pos = save;
                    let lhs = if items.len() == 1 && !trailing {
                        items.pop().unwrap()
                    } else {
                        let start = items[0].0.span.start as usize;
                        let list: Vec<Expr> = items.drain(..).map(|(e, _)| e).collect();
                        (mk(ExprKind::List(list), self.span(start)), Shape::Paren)
                    };
                    let (e, _) = self.expr_continue(lhs, min)?;
                    return Ok(alloc::vec![Arg::Pos(e)]);
                }
            }
        }
        self.pos = save;
        Ok(items.into_iter().map(to_arg).collect())
    }

    /// Precedence of a builtin or user infix operator given by symbol (for
    /// `is equiv(&infix:<op>)`).
    pub(crate) fn infix_prec_of(&self, sym: &str) -> Option<u8> {
        if let Some(b) = word_op(sym) {
            return Some(bin_info(b).0);
        }
        for (s, op) in SYM_OPS {
            if *s == sym {
                return match op {
                    SymOp::Bin(b) => Some(bin_info(*b).0),
                    SymOp::Comma => Some(COMMA),
                    SymOp::Ternary => Some(CONDITIONAL),
                    _ => Some(ITEM_ASSIGN),
                };
            }
        }
        self.user_ops
            .iter()
            .rev()
            .find(|u| u.kind == OpCategory::Infix && &*u.sym == sym)
            .map(|u| u.prec)
    }

    fn brace_ends_stmt_at(&self, pos: usize) -> bool {
        self.nest == 0 && pos == self.brace_end && self.rest_of_line_blank(pos)
    }

    /// A colonpair (`:a`, `:!a`, `:$a`) starts at the cursor (at a `:`).
    fn colonpair_follows(&self) -> bool {
        self.char_at(self.pos + 1)
            .is_some_and(|c| Self::is_ident_start(c) || matches!(c, '!' | '$' | '@' | '%' | '&'))
    }

    /// After a listop name and whitespace: do arguments follow?
    pub(crate) fn listop_args_follow(&self) -> bool {
        if self.at_list_end() {
            return false;
        }
        let b = self.peek();
        match b {
            b',' => false,
            b':' => self.colonpair_follows(),
            b'=' => false,
            b'<' => !self.starts("<="),
            b'>' => false,
            b'!' => !(self.starts("!=") || self.starts("!~~")),
            b'?' => !self.starts("??"),
            // `&f`, `&[+]` (operator reference), `&infix:<+>`
            b'&' => self
                .char_at(self.pos + 1)
                .is_some_and(|c| Self::is_ident_start(c) || c == '['),
            b'|' => !self.starts("||"),
            b'^' => !(self.starts("^^") || self.starts("^..")),
            b'~' => !self.starts("~~"),
            b'/' => !self.starts("//"),
            b'.' => {
                !self.starts("..")
                    && self.char_at(self.pos + 1).is_some_and(|c| {
                        Self::is_ident_start(c)
                            || matches!(c, '^' | '?' | '(' | '[' | '{' | '<' | '«')
                    })
            }
            b'*' => !self.starts("**") && !self.starts("*="),
            b'+' => !self.starts("+="),
            b'-' => !self.starts("-="),
            b'%' => self.char_at(self.pos + 1).is_some_and(|c| {
                Self::is_ident_start(c) || matches!(c, '(' | '$' | '*' | '!' | '.' | '_')
            }),
            _ => {
                if let Some(w) = self.peek_ident() {
                    // a declared term wins over a same-named word infix
                    // (`my \x = 3; say x`)
                    if self.is_declared_term(w) {
                        return true;
                    }
                    // Words that are both infix operators and routines are
                    // terms here (`say max @a`, `return min($x, $y)`).
                    if matches!(w, "min" | "max" | "minmax") {
                        return true;
                    }
                    if word_op(w).is_some() {
                        return false;
                    }
                    if matches!(w.as_bytes()[0], b'Z' | b'X' | b'R')
                        && w.len() == 1
                        && self.byte_at(self.pos + 1) != b':'
                    {
                        return false;
                    }
                }
                true
            }
        }
    }

    // ===== reduction =====

    /// `[op]` reduction at the cursor, if one is there.
    #[inline(never)]
    pub(crate) fn try_parse_reduce(&mut self) -> PResult<Option<Expr>> {
        let start = self.pos;
        let mut p = self.pos + 1;
        let triangle = self.byte_at(p) == b'\\';
        if triangle {
            p += 1;
        }
        let Some((op, len)) = self.scan_reduce_op(p) else {
            return Ok(None);
        };
        if self.byte_at(p + len) != b']' {
            return Ok(None);
        }
        self.pos = p + len + 1;
        let args = if self.peek() == b'(' {
            self.parse_paren_args()?
        } else {
            let save = self.pos;
            self.skip_ws();
            if self.pos > save && self.listop_args_follow() {
                self.parse_arglist(LIST_PREFIX)?
            } else {
                self.pos = save;
                Vec::new()
            }
        };
        Ok(Some(mk(
            ExprKind::Reduce { op, triangle, args },
            self.span(start),
        )))
    }
}

/// Convert a parsed list element to an argument: unparenthesised identifier
/// pairs and colonpairs become named arguments.
pub(crate) fn to_arg(item: Parsed) -> Arg {
    let (e, shape) = item;
    if shape == Shape::NamedPair {
        if let ExprKind::Pair { key, value } = e.kind {
            if let ExprKind::Str(name) = key.kind {
                return Arg::Named {
                    name,
                    value: *value,
                    span: e.span,
                };
            }
            return Arg::Pos(mk(ExprKind::Pair { key, value }, e.span));
        }
    }
    Arg::Pos(e)
}

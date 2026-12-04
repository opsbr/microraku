//! Constant folding of literal arithmetic, concatenation and constants.
//!
//! Only composite expressions are folded here (literals compile directly).
//! Int results are 64-bit (ADR 0011; values outside the small range become
//! image `INT` constants); anything that would overflow `i64` is left to
//! run time, where it throws `X::Numeric::Overflow` as Raku code expects.

use alloc::string::String;

use parser::ast::*;

use crate::func::Compiler;
use crate::ConstVal;

fn int_ok(v: Option<i64>) -> Option<ConstVal> {
    v.map(ConstVal::Int)
}

/// The value of an Int literal, if it fits `i64`.
pub(crate) fn int_lit(l: &IntLit) -> Option<i64> {
    l.to_u64().and_then(|v| i64::try_from(v).ok())
}

/// `2**63` as a literal: only valid negated (`-9223372036854775808` is
/// `i64::MIN`).
fn is_min_magnitude(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Int(l) if l.to_u64() == Some(1u64 << 63))
}

impl Compiler<'_> {
    /// Folds `e` if it is a composite constant expression.
    pub(crate) fn fold(&self, e: &Expr) -> Option<ConstVal> {
        match &e.kind {
            ExprKind::Prefix { op, expr } => {
                if *op == PrefixOp::Neg && is_min_magnitude(expr) {
                    return Some(ConstVal::Int(i64::MIN));
                }
                let v = self.fold_leaf(expr)?;
                match (op, v) {
                    (PrefixOp::Neg, ConstVal::Int(i)) => int_ok(i.checked_neg()),
                    (PrefixOp::Neg, ConstVal::Num(f)) => Some(ConstVal::Num(-f)),
                    (PrefixOp::Num, v @ (ConstVal::Int(_) | ConstVal::Num(_))) => Some(v),
                    _ => None,
                }
            }
            ExprKind::Infix {
                op: InfixOp::Op(b),
                lhs,
                rhs,
            } => {
                let x = self.fold_leaf(lhs)?;
                let y = self.fold_leaf(rhs)?;
                fold_binop(*b, x, y)
            }
            ExprKind::Ident(n) => self.consts.get(&**n).cloned().or_else(|| self.env_const(n)),
            _ => None,
        }
    }

    /// The value of a scalar constant an earlier REPL line declared
    /// (ADR 0016 D9), unless a lexical of this unit shadows it. Not
    /// inlined into `fold`, which every expression calls.
    #[inline(never)]
    fn env_const(&self, name: &str) -> Option<ConstVal> {
        if self.kind != crate::UnitKind::Repl
            || (0..self.funcs.len()).any(|fi| self.find_in(fi, name).is_some())
        {
            return None;
        }
        match self.env.info(name) {
            Some(crate::SymInfo::Const(c)) if c.is_scalar() => Some(c),
            _ => None,
        }
    }

    fn fold_leaf(&self, e: &Expr) -> Option<ConstVal> {
        match &e.kind {
            ExprKind::Int(l) => int_lit(l).map(ConstVal::Int),
            ExprKind::Num(t) | ExprKind::Dec(t) => Some(ConstVal::Num(num_value(t))),
            ExprKind::Str(s) => Some(ConstVal::Str(String::from(&**s))),
            _ => self.fold(e),
        }
    }
}

fn fold_binop(b: BinOp, x: ConstVal, y: ConstVal) -> Option<ConstVal> {
    use ConstVal::*;
    match (b, x, y) {
        (BinOp::Add, Int(a), Int(c)) => int_ok(a.checked_add(c)),
        (BinOp::Sub, Int(a), Int(c)) => int_ok(a.checked_sub(c)),
        (BinOp::Mul, Int(a), Int(c)) => int_ok(a.checked_mul(c)),
        (BinOp::Add, Num(a), Num(c)) => Some(Num(a + c)),
        (BinOp::Sub, Num(a), Num(c)) => Some(Num(a - c)),
        (BinOp::Mul, Num(a), Num(c)) => Some(Num(a * c)),
        (BinOp::Concat, Str(a), Str(c)) => {
            let mut s = a;
            s.push_str(&c);
            Some(Str(s))
        }
        (BinOp::Pow, Int(a), Int(c)) if c >= 0 => {
            // By squaring, as the VM does (`2 ** 63` overflows at run time).
            let (mut acc, mut base, mut e) = (1i64, a, c);
            while e > 0 {
                if e & 1 == 1 {
                    acc = acc.checked_mul(base)?;
                }
                e >>= 1;
                if e > 0 {
                    base = base.checked_mul(base)?;
                }
            }
            Some(Int(acc))
        }
        _ => None,
    }
}

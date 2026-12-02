//! Constant folding of literal arithmetic, concatenation and constants.
//!
//! Only composite expressions are folded here (literals compile directly).
//! Int results must stay in the 31-bit range; anything that would overflow
//! is left to run time, where it throws as Raku code expects.

use alloc::string::String;

use parser::ast::*;

use crate::func::Compiler;
use crate::ConstVal;

const INT_MIN: i64 = -(1 << 30);
const INT_MAX: i64 = (1 << 30) - 1;

fn int_ok(v: i64) -> Option<ConstVal> {
    if (INT_MIN..=INT_MAX).contains(&v) {
        Some(ConstVal::Int(v))
    } else {
        None
    }
}

impl Compiler<'_> {
    /// Folds `e` if it is a composite constant expression.
    pub(crate) fn fold(&self, e: &Expr) -> Option<ConstVal> {
        match &e.kind {
            ExprKind::Prefix { op, expr } => {
                let v = self.fold_leaf(expr)?;
                match (op, v) {
                    (PrefixOp::Neg, ConstVal::Int(i)) => int_ok(-i),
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
            ExprKind::Ident(n) => self.consts.get(&**n).cloned(),
            _ => None,
        }
    }

    fn fold_leaf(&self, e: &Expr) -> Option<ConstVal> {
        match &e.kind {
            ExprKind::Int(l) => l
                .to_u64()
                .filter(|&v| v <= INT_MAX as u64)
                .map(|v| ConstVal::Int(v as i64)),
            ExprKind::Num(t) | ExprKind::Dec(t) => Some(ConstVal::Num(num_value(t))),
            ExprKind::Str(s) => Some(ConstVal::Str(String::from(&**s))),
            _ => self.fold(e),
        }
    }
}

fn fold_binop(b: BinOp, x: ConstVal, y: ConstVal) -> Option<ConstVal> {
    use ConstVal::*;
    match (b, x, y) {
        (BinOp::Add, Int(a), Int(c)) => int_ok(a + c),
        (BinOp::Sub, Int(a), Int(c)) => int_ok(a - c),
        (BinOp::Mul, Int(a), Int(c)) => int_ok(a.checked_mul(c)?),
        (BinOp::Add, Num(a), Num(c)) => Some(Num(a + c)),
        (BinOp::Sub, Num(a), Num(c)) => Some(Num(a - c)),
        (BinOp::Mul, Num(a), Num(c)) => Some(Num(a * c)),
        (BinOp::Concat, Str(a), Str(c)) => {
            let mut s = a;
            s.push_str(&c);
            Some(Str(s))
        }
        (BinOp::Pow, Int(a), Int(c)) if (0..=30).contains(&c) => {
            let mut acc: i64 = 1;
            for _ in 0..c {
                acc = acc.checked_mul(a)?;
                if acc.abs() > INT_MAX + 1 {
                    return None;
                }
            }
            int_ok(acc)
        }
        _ => None,
    }
}

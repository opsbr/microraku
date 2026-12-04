//! The image-object stress mode (ADR 0016 D10, [`CompileOptions::image_lists`]):
//! literal Lists, Pairs, `.Map`s of literal Pairs and `.Seq`s of literal
//! Lists compiled as image `LIST`, `PAIR` and `MAP` constants (format 1.3;
//! a `.Seq` is a `SEQ`-flagged `LIST`) instead of code that
//! builds them on the heap, so the spec suite and the difftests run the
//! VM's image-container paths. A test aid only: such a literal evaluated
//! twice is the same object.
//!
//! [`CompileOptions::image_lists`]: crate::CompileOptions::image_lists

use alloc::vec::Vec;

use bytecode::image::{imm, REF_I};
use bytecode::op::Op;
use parser::ast::*;

use crate::fold::int_lit;
use crate::func::{Compiler, Reg};
use crate::CResult;
use crate::{CompileError, ConstVal};

/// Containers nest at most this deep (the ADR's storable limit).
const MAX_DEPTH: u32 = 16;

impl Compiler<'_> {
    /// Compiles `e` as an image container constant when the stress mode is
    /// on and `e` is a literal List, Pair or `.Map` of literal Pairs;
    /// `None` otherwise (nothing emitted).
    pub(crate) fn image_literal(&mut self, e: &Expr, dest: Option<Reg>) -> CResult<Option<Reg>> {
        let top = match &e.kind {
            ExprKind::List(items) => items.iter().all(|x| self.lit_ok(x, 1)),
            ExprKind::Words(ws) => ws.len() >= 2,
            ExprKind::Pair { .. } => self.lit_ok(e, 0),
            ExprKind::MethodCall(m) => self.map_items(m).is_some() || self.seq_items(m).is_some(),
            _ => false,
        };
        if !top {
            return Ok(None);
        }
        let span = e.span;
        let word = match &e.kind {
            ExprKind::MethodCall(m) => match self.seq_items(m) {
                Some(items) => self.write_items(items, bytecode::image::list::SEQ, span)?,
                None => {
                    let items = self.map_items(m).unwrap_or_default();
                    self.write_map(&items, span)?
                }
            },
            _ => self.write_lit(e, span)?,
        };
        let d = self.target(dest, span)?;
        let k = self.kconst(word, span)?;
        self.emit_abx(Op::LoadK, d, k);
        Ok(Some(d))
    }

    /// The scalar value of a literal (or a folded constant expression).
    fn lit_scalar(&self, e: &Expr) -> Option<ConstVal> {
        match &e.kind {
            ExprKind::Int(l) => int_lit(l).map(ConstVal::Int),
            ExprKind::Num(t) | ExprKind::Dec(t) => Some(ConstVal::Num(num_value(t))),
            ExprKind::Str(s) => Some(ConstVal::Str(alloc::string::String::from(&**s))),
            _ => match self.fold(e)? {
                c @ (ConstVal::Int(_) | ConstVal::Num(_) | ConstVal::Str(_)) => Some(c),
                _ => None,
            },
        }
    }

    /// True if `e` can be written as an image element.
    fn lit_ok(&self, e: &Expr, depth: u32) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        match &e.kind {
            ExprKind::List(items) => items.iter().all(|x| self.lit_ok(x, depth + 1)),
            ExprKind::Words(_) => true,
            ExprKind::Pair { key, value } => {
                self.lit_ok(key, depth + 1) && self.lit_ok(value, depth + 1)
            }
            ExprKind::Contextualize {
                sigil: Sigil::Scalar,
                expr,
            } => {
                depth > 0
                    && match &expr.kind {
                        ExprKind::List(_) => true,
                        ExprKind::Words(ws) => ws.len() >= 2,
                        _ => false,
                    }
                    && self.lit_ok(expr, depth)
            }
            _ => self.lit_scalar(e).is_some(),
        }
    }

    /// The literal elements of `(...).Seq`.
    fn seq_items<'e>(&self, m: &'e MethodCall) -> Option<&'e [Expr]> {
        let MethodName::Named(name) = &m.name else {
            return None;
        };
        if &**name != "Seq" || !m.args.is_empty() || m.hyper || m.mutate {
            return None;
        }
        match &m.invocant.as_ref()?.kind {
            ExprKind::List(items) if items.iter().all(|x| self.lit_ok(x, 1)) => Some(items),
            _ => None,
        }
    }

    /// The literal Pairs of `(k => v, ...).Map` with distinct Str keys.
    fn map_items<'e>(&self, m: &'e MethodCall) -> Option<Vec<(&'e str, &'e Expr)>> {
        let MethodName::Named(name) = &m.name else {
            return None;
        };
        if &**name != "Map" || !m.args.is_empty() || m.hyper || m.mutate {
            return None;
        }
        let inv = m.invocant.as_ref()?;
        let items: Vec<&Expr> = match &inv.kind {
            ExprKind::List(items) => items.iter().collect(),
            ExprKind::Pair { .. } => alloc::vec![inv],
            _ => return None,
        };
        let mut out: Vec<(&str, &Expr)> = Vec::new();
        for it in items {
            let ExprKind::Pair { key, value } = &it.kind else {
                return None;
            };
            let ExprKind::Str(k) = &key.kind else {
                return None;
            };
            if !self.lit_ok(value, 1) || out.iter().any(|(o, _)| *o == &**k) {
                return None;
            }
            out.push((&**k, value));
        }
        Some(out)
    }

    fn build_err(span: Span, e: bytecode::image::BuildError) -> CompileError {
        CompileError::at(span, e.as_str())
    }

    /// Writes a literal (checked by `lit_ok`) children first (ADR 0016 D2
    /// as amended: a container refers only to earlier ones); returns its
    /// element word.
    fn write_lit(&mut self, e: &Expr, span: Span) -> CResult<u32> {
        let err = |e| Self::build_err(span, e);
        match &e.kind {
            ExprKind::List(items) => self.write_items(items, 0, span),
            ExprKind::Words(ws) if ws.len() == 1 => Ok(self.word_word(&ws[0])),
            ExprKind::Words(ws) => {
                let l = self.b.begin_list(ws.len(), 0).map_err(err)?;
                for (i, w) in ws.iter().enumerate() {
                    let x = self.word_word(w);
                    self.b.set_slot(l, i, x).map_err(err)?;
                }
                Ok(l)
            }
            ExprKind::Pair { key, value } => {
                let k = self.write_lit(key, span)?;
                let v = self.write_lit(value, span)?;
                self.b.add_pair(k, v).map_err(err)
            }
            ExprKind::Contextualize { expr, .. } => Ok(self.write_lit(expr, span)? | REF_I),
            _ => Ok(match self.lit_scalar(e) {
                Some(ConstVal::Int(v)) => self.b.add_int(v),
                Some(ConstVal::Num(f)) => self.b.add_num(f),
                Some(ConstVal::Str(s)) => self.b.add_str(&s),
                _ => imm::NIL,
            }),
        }
    }

    /// Writes a `LIST` with `flags` of the literals `items`, children first.
    fn write_items(&mut self, items: &[Expr], flags: u32, span: Span) -> CResult<u32> {
        let err = |e| Self::build_err(span, e);
        let mut ws: Vec<u32> = Vec::with_capacity(items.len());
        for it in items.iter() {
            ws.push(self.write_lit(it, span)?);
        }
        let l = self.b.begin_list(items.len(), flags).map_err(err)?;
        for (i, w) in ws.into_iter().enumerate() {
            self.b.set_slot(l, i, w).map_err(err)?;
        }
        Ok(l)
    }

    /// The word of one `<...>` word, as `word_value` loads it.
    fn word_word(&mut self, w: &str) -> u32 {
        let b = w.as_bytes();
        let digits = if b.first() == Some(&b'-') { &b[1..] } else { b };
        if !digits.is_empty() && digits.len() <= 9 && digits.iter().all(|c| c.is_ascii_digit()) {
            if let Ok(v) = w.parse::<i64>() {
                return self.b.add_int(v);
            }
        }
        self.b.add_str(w)
    }

    fn write_map(&mut self, items: &[(&str, &Expr)], span: Span) -> CResult<u32> {
        let err = |e| Self::build_err(span, e);
        let mut ws: Vec<(u32, u32)> = Vec::with_capacity(items.len());
        for (k, v) in items.iter() {
            let kw = self.b.add_str(k);
            ws.push((kw, self.write_lit(v, span)?));
        }
        let m = self.b.begin_map(items.len(), 0).map_err(err)?;
        for (i, (kw, vw)) in ws.into_iter().enumerate() {
            self.b.set_slot(m, 2 * i, kw).map_err(err)?;
            self.b.set_slot(m, 2 * i + 1, vw).map_err(err)?;
        }
        Ok(m)
    }
}

//! Signatures and parameters.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::ast::*;
use crate::cursor::{PResult, Parser};
use crate::expr::prec;

impl<'s> Parser<'s> {
    /// Parameters up to `close` (`)` or `]`, consumed), or for a pointy block
    /// (`close == None`) up to the `{` (not consumed). The opener has been
    /// consumed.
    pub(crate) fn parse_signature(&mut self, close: Option<u8>) -> PResult<Signature> {
        // a nested signature costs about two levels of stack
        self.guarded_n(2, |p| p.parse_signature_inner(close))
    }

    fn parse_signature_inner(&mut self, close: Option<u8>) -> PResult<Signature> {
        let start = self.pos;
        let mut params: Vec<Param> = Vec::new();
        let mut returns = None;
        loop {
            self.skip_ws();
            if self.at_sig_end(close) {
                break;
            }
            if self.starts("-->") {
                self.pos += 3;
                self.skip_ws();
                returns = Some(self.parse_return_type()?);
                self.skip_ws();
                break;
            }
            let mut p = self.parse_param()?;
            self.skip_ws();
            if self.peek() == b':' && self.peek_at(1) != b':' && params.is_empty() {
                self.pos += 1;
                p.invocant = true;
                self.push(&mut params, p)?;
                continue;
            }
            self.push(&mut params, p)?;

            self.skip_ws();
            if self.eat(";;") || self.eat(",") {
                continue;
            }
            if self.starts("-->") {
                continue;
            }
            break;
        }
        self.skip_ws();
        match close {
            Some(c) => {
                if self.peek() != c {
                    if self.at_eof() {
                        return Err(self.unterminated(start, "signature"));
                    }
                    return Err(self.expected(if c == b')' {
                        "')' to close signature"
                    } else {
                        "']'"
                    }));
                }
                self.pos += 1;
            }
            None => {
                if self.peek() != b'{' {
                    return Err(self.expected("'{' after pointy block signature"));
                }
            }
        }
        Ok(Signature {
            params,
            returns,
            span: self.span(start),
        })
    }

    fn at_sig_end(&self, close: Option<u8>) -> bool {
        match close {
            Some(c) => self.peek() == c || self.at_eof(),
            None => self.peek() == b'{' || self.at_eof(),
        }
    }

    fn parse_return_type(&mut self) -> PResult<TypeRef> {
        if self.peek_ident().is_some() || self.starts("::") {
            return self.parse_type(true);
        }
        Err(self.expected("a return type after '-->'"))
    }

    /// One parameter.
    #[inline(never)]
    fn parse_param(&mut self) -> PResult<Param> {
        let start = self.pos;
        let mut p = Param {
            kind: ParamKind::Positional,
            var: None,
            names: Vec::new(),
            ty: None,
            optional: false,
            traits: Vec::new(),
            invocant: false,
            extra: None,
            span: self.span_range(start, start),
        };
        let mut has_value = false;
        // type constraint or literal value
        if self.starts("::") || self.peek_ident().is_some_and(|w| w != "where") {
            p.ty = Some(self.parse_type(true)?);
            self.skip_ws();
        } else if self.peek().is_ascii_digit()
            || matches!(self.peek(), b'\'' | b'"')
            || (self.peek() == b'-' && self.peek_at(1).is_ascii_digit())
        {
            p.extra_mut().value = Some(self.parse_expr(prec::CONDITIONAL)?);
            has_value = true;
            self.skip_ws();
        }
        let mut explicit_optional = None;
        match self.peek() {
            b'*' if self.peek_at(1) == b'*' => {
                self.pos += 2;
                p.kind = ParamKind::SlurpyLol;
                p.var = self.parse_param_var()?;
            }
            b'*' => {
                self.pos += 1;
                p.var = self.parse_param_var()?;
                p.kind = match &p.var {
                    Some(v) if v.sigil == Sigil::Hash => ParamKind::SlurpyHash,
                    _ => ParamKind::SlurpyFlat,
                };
            }
            b'+' => {
                self.pos += 1;
                p.kind = ParamKind::SlurpyOneArg;
                p.var = match self.sigilless_name()? {
                    // `+args`: sigilless single-argument slurpy
                    Some(v) => Some(v),
                    None => self.parse_param_var()?,
                };
            }
            b'|' => {
                self.pos += 1;
                p.kind = ParamKind::Capture;
                p.var = self.sigilless_name()?;
            }
            // `Type:D: $x` / `::?CLASS: $x`: a `:` before whitespace or the
            // end of the signature marks an anonymous invocant, not a named
            // parameter.
            b':' if self.peek_at(1) != b':'
                && !matches!(
                    self.peek_at(1),
                    b' ' | b'\t' | b'\n' | b'\r' | b')' | b']' | b',' | b'{' | 0
                ) =>
            {
                self.pos += 1;
                p.kind = ParamKind::Named;
                p.var = self.parse_named_inner(&mut p.names)?;
            }
            b'$' | b'@' | b'%' | b'&' | b'\\' => {
                p.var = self.parse_param_var()?;
            }
            b'(' | b'[' => {}
            _ => {
                if p.ty.is_none() && !has_value {
                    return Err(self.expected("a parameter"));
                }
            }
        }
        // `?` / `!` markers
        if self.eat("?") {
            explicit_optional = Some(true);
        } else if self.peek() == b'!' && self.peek_at(1) != b'=' {
            self.pos += 1;
            explicit_optional = Some(false);
        }
        // `&cb:(Int --> Str)`: the callable's signature
        if self.starts(":(") {
            self.pos += 2;
            let s = self.nested(|s| s.parse_signature(Some(b')')))?;
            p.extra_mut().sub_sig = Some(s);
        }
        // destructuring sub-signature
        let save = self.pos;
        self.skip_ws();
        if matches!(self.peek(), b'(' | b'[') && p.kind != ParamKind::Named {
            let close = if self.peek() == b'(' { b')' } else { b']' };
            self.pos += 1;
            let s = self.nested(|s| s.parse_signature(Some(close)))?;
            p.extra_mut().sub_sig = Some(s);
        } else {
            self.pos = save;
        }
        // traits and where constraints (any order); each extra `where`
        // nests the `&&` one level deeper
        let base = self.depth;
        let r = self.parse_param_constraints(&mut p);
        self.depth = base;
        r?;
        // default value
        let save = self.pos;
        self.skip_ws();
        if self.peek() == b'=' && !matches!(self.peek_at(1), b'=' | b'>') {
            self.pos += 1;
            let dv = self.parse_expr(prec::LOOSE_UNARY)?;
            p.extra_mut().default = Some(dv);
        } else {
            self.pos = save;
        }
        p.optional = match explicit_optional {
            Some(o) => o,
            None => match p.kind {
                ParamKind::Positional => p.default().is_some(),
                _ => true,
            },
        };
        if p.default().is_some() {
            p.optional = true;
        }
        p.span = self.span(start);
        Ok(p)
    }

    /// Traits and `where` clauses after a parameter, in any order.
    fn parse_param_constraints(&mut self, p: &mut Param) -> PResult<()> {
        loop {
            let t = self.parse_traits()?;
            let had = !t.is_empty();
            p.traits.extend(t);
            let save = self.pos;
            self.skip_ws();
            if self.eat_kw("where") {
                let c = self.parse_expr(prec::CONDITIONAL)?;
                let prev = p.extra.as_mut().and_then(|x| x.constraint.take());
                let joined = match prev {
                    None => c,
                    Some(prev) => {
                        self.enter()?;
                        let span = self.span(prev.span.start as usize);
                        crate::expr::mk(
                            ExprKind::Infix {
                                op: InfixOp::Op(BinOp::And),
                                lhs: Box::new(prev),
                                rhs: Box::new(c),
                            },
                            span,
                        )
                    }
                };
                p.extra_mut().constraint = Some(joined);
                continue;
            }
            self.pos = save;
            if !had {
                return Ok(());
            }
        }
    }

    /// A sigilless parameter name at the cursor (`+args`, `|c`), declared as
    /// a term.
    fn sigilless_name(&mut self) -> PResult<Option<VarName>> {
        let start = self.pos;
        let Some(id) = self.ident() else {
            return Ok(None);
        };
        self.declare_term(id);
        Ok(Some(VarName {
            sigil: Sigil::None,
            twigil: Twigil::None,
            name: id.into(),
            span: self.span(start),
        }))
    }

    /// `$x`, `@a`, `%h`, `&f`, `\x`, `$!x`, `$.x`, or an anonymous sigil.
    fn parse_param_var(&mut self) -> PResult<Option<VarName>> {
        if self.peek() == b'\\' {
            let start = self.pos;
            self.pos += 1;
            return match self.sigilless_name()? {
                Some(mut v) => {
                    v.span = self.span(start);
                    Ok(Some(v))
                }
                None => Err(self.expected("a name after '\\'")),
            };
        }
        if !matches!(self.peek(), b'$' | b'@' | b'%' | b'&') {
            return Ok(None);
        }
        let v = self.parse_variable()?;
        match v.kind {
            ExprKind::Var(n) => Ok(Some(n)),
            ExprKind::AnonVar(s) => Ok(Some(VarName {
                sigil: s,
                twigil: Twigil::None,
                name: "".into(),
                span: v.span,
            })),
            _ => Err(self.error_at(v.span.start as usize, "Expected a parameter variable")),
        }
    }

    /// After `:` in a named parameter: `$x`, `x($y)`, `x(:y($z))`.
    fn parse_named_inner(&mut self, names: &mut Vec<Name>) -> PResult<Option<VarName>> {
        self.guarded(|p| p.parse_named_inner_body(names))
    }

    fn parse_named_inner_body(&mut self, names: &mut Vec<Name>) -> PResult<Option<VarName>> {
        if matches!(self.peek(), b'$' | b'@' | b'%' | b'&' | b'\\') {
            let v = self.parse_param_var()?;
            if let Some(v) = &v {
                if !v.name.is_empty() {
                    names.push(v.name.clone());
                }
            }
            return Ok(v);
        }
        let Some(id) = self.ident() else {
            return Err(self.expected("a named parameter"));
        };
        names.push(id.into());
        if !self.eat("(") {
            return Err(self.expected("'(' after named parameter alias"));
        }
        self.skip_ws();
        let v = if self.eat(":") {
            self.parse_named_inner(names)?
        } else {
            self.parse_param_var()?
        };
        self.expect(")")?;
        Ok(v)
    }
}

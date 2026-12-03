//! Native types (`int8` … `uint32`, `num32`/`num64`, ADR 0011): which
//! names are natives, and the store coercion every store into a native
//! container gets (`NCOERCE`).
//!
//! A native container is a `$` variable, attribute or parameter declared
//! with a native type. Its value is an ordinary Int (or Num); only a store
//! wraps it to the width. Native type names are not values: `uint8 ~~ ...`,
//! `say uint8`, multi candidates and type arguments are compile errors
//! (Rakudo has distinct native type objects; microraku does not).

use alloc::string::String;

use bytecode::op::{self, native, Op};
use parser::ast::*;

use crate::expr::LValue;
use crate::func::{Compiler, Reg};
use crate::{CResult, CompileError};

/// The native code of a declared type name, or `None` for any other type
/// (including `str`, which is `Str`). Natives outside the profile are
/// compile errors that name an alternative.
pub(crate) fn native_code(name: &str, span: Span) -> CResult<Option<u8>> {
    match name {
        "uint64" | "uint" => Err(CompileError::at(
            span,
            "Native type uint64 is not supported: its values above 2**63 do not fit a 64-bit Int (use int64, or uint32)",
        )),
        "atomicint" => Err(CompileError::at(
            span,
            "Native type atomicint is not supported (microraku has no threads; use int)",
        )),
        _ => Ok(native::from_name(name)),
    }
}

/// True for a name that is a native type, in or out of the profile.
pub(crate) fn is_native_name(name: &str) -> bool {
    native::from_name(name).is_some() || matches!(name, "uint64" | "uint" | "atomicint")
}

/// Rakudo's word for a native kind in literal messages: `int` or `num`.
fn literal_kind(code: u8) -> &'static str {
    if native::is_num(code) {
        "num"
    } else {
        "int"
    }
}

impl Compiler<'_> {
    /// Emits `NCOERCE v, code` for a store into the native container
    /// `name`. `v` must be a temporary (it is replaced in place).
    pub(crate) fn emit_ncoerce(&mut self, v: Reg, code: u8, name: &str, span: Span) -> CResult<()> {
        let k = self.kstr(name, span)?;
        self.emit_abc(Op::NCoerce, v, code, 0);
        self.emit(op::ext(k, 0));
        Ok(())
    }

    /// The native code of an attribute of the class being compiled (`$!x`
    /// stores), if it is native.
    pub(crate) fn attr_native(&self, name: &str) -> Option<u8> {
        let c = self.class_stack.last()?;
        c.natives
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, code)| *code)
    }

    /// The coercion a store of `v` into the place `target` (resolved to
    /// `lv`) needs: `NCOERCE` for a native variable or attribute,
    /// `TYPEASSIGN` for a `$` variable declared with another type, nothing
    /// otherwise. Every store into a variable or `$!x` goes through here
    /// (assignment, `op=`, `++`/`--`, list assignment, `is rw` write-back),
    /// so a native container always holds an in-range value.
    pub(crate) fn check_store(
        &mut self,
        target: &Expr,
        lv: &LValue,
        v: Reg,
        span: Span,
    ) -> CResult<()> {
        self.check_store_of(target, lv, v, false, span)
    }

    /// [`check_store`](Self::check_store) of a value the compiler knows is
    /// an Int (or a throw): `++`/`--` of a variable that only holds Ints,
    /// `$i += 1`. A variable declared `Int`, `Numeric`, `Real` or `Cool`
    /// then needs no `TYPEASSIGN` (it cost a typed loop counter ~12% of its
    /// loop); natives still wrap.
    pub(crate) fn check_store_of(
        &mut self,
        target: &Expr,
        lv: &LValue,
        v: Reg,
        int: bool,
        span: Span,
    ) -> CResult<()> {
        match lv {
            LValue::Var(_, '$') => {
                let ExprKind::Var(var) = &target.kind else {
                    return Ok(());
                };
                if var.twigil != Twigil::None {
                    return Ok(());
                }
                let name = crate::scan::lex_name(var);
                if let Some(ty) = self.declared_type(&name) {
                    if int && matches!(&*ty, "Int" | "Numeric" | "Real" | "Cool") {
                        return Ok(());
                    }
                    self.emit_type_assign(v, &ty, &name, span)?;
                }
                Ok(())
            }
            LValue::Attr(_, name) => {
                if let Some(code) = self.attr_native(name) {
                    let mut shown = String::from(&name[..1]);
                    shown.push('!');
                    shown.push_str(&name[1..]);
                    self.emit_ncoerce(v, code, &shown, span)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Rakudo's compile-time check: a Num literal assigned to an integer
    /// native, or an Int literal to a num native.
    pub(crate) fn check_native_literal(
        &self,
        code: u8,
        value: &Expr,
        name: &str,
        span: Span,
    ) -> CResult<()> {
        let (ty, text): (&str, String) = match &value.kind {
            ExprKind::Num(t) if !native::is_num(code) => ("Num", String::from(&**t)),
            ExprKind::Dec(t) if !native::is_num(code) => ("Rat", String::from(&**t)),
            ExprKind::Int(l) if native::is_num(code) => (
                "Int",
                match l.to_u64() {
                    Some(v) => u64_text(v),
                    None => String::from(&*l.digits),
                },
            ),
            _ => return Ok(()),
        };
        let mut m = String::from("Cannot assign a literal of type ");
        m.push_str(ty);
        m.push_str(" (");
        m.push_str(&text);
        m.push_str(") to a native variable (");
        m.push_str(name);
        m.push_str(") of type ");
        m.push_str(literal_kind(code));
        // Rakudo's suggestion: `.Int`/`Int(...)` (or `.Num`/`Num(...)`),
        // and for an integer native the truncated value.
        let to = if native::is_num(code) { "Num" } else { "Int" };
        m.push_str(
            ". You can declare the variable to be of type Real, or try to coerce the value with ",
        );
        m.push_str(&text);
        m.push('.');
        m.push_str(to);
        m.push_str(" or ");
        m.push_str(to);
        m.push('(');
        m.push_str(&text);
        m.push(')');
        if !native::is_num(code) {
            let clean: String = text.chars().filter(|&c| c != '_').collect();
            if let Ok(f) = clean.parse::<f64>() {
                let t = if f < 0.0 {
                    -((-f) as u64 as f64)
                } else {
                    f as u64 as f64
                };
                if f.is_finite() && t.abs() < 9.0e15 {
                    m.push_str(", or just write the value as ");
                    if t < 0.0 {
                        m.push('-');
                    }
                    m.push_str(&u64_text(t.abs() as u64));
                }
            }
        }
        m.push('.');
        Err(CompileError::at(span, m))
    }

    /// The declaration rules of a native variable (Rakudo's): no binding,
    /// no `is default`, not `our`, and only `$` variables.
    pub(crate) fn check_native_decl(
        &self,
        d: &VarDecl,
        name: &str,
        sigil: char,
        span: Span,
    ) -> CResult<()> {
        let declarator = match d.scope {
            Scope::My => "my",
            Scope::Our => "our",
            Scope::State => "state",
            Scope::Has => "has",
            Scope::Anon => "anon",
        };
        reject_native_of(&d.traits, declarator, name)?;
        let Some(t) = &d.ty else {
            return Ok(());
        };
        reject_native_args(t)?;
        if native_code(&t.name, span)?.is_none() {
            return Ok(());
        }
        if sigil != '$' {
            return Err(native_container_error_in(declarator, &t.name, name, span));
        }
        if d.scope == Scope::Our {
            return Err(CompileError::at(
                span,
                "Native variables cannot be 'our' (use my)",
            ));
        }
        if matches!(d.init, Some(VarInit::Bind(_))) {
            let mut m = String::from("Cannot bind to natively typed variable '");
            m.push_str(name);
            m.push_str("'; use assignment instead");
            return Err(CompileError::at(span, m));
        }
        if d.traits.iter().any(|t| {
            t.verb == TraitVerb::Is && t.ty.as_ref().is_some_and(|x| &*x.name == "default")
        }) {
            return Err(CompileError::at(
                span,
                "Can't use trait 'is default' on a native.",
            ));
        }
        Ok(())
    }

    /// Loads the default value of a native: 0, or 0e0 for num natives.
    pub(crate) fn load_native_default(&mut self, code: u8, dest: Reg, span: Span) -> CResult<()> {
        if native::is_num(code) {
            self.load_num(dest, 0.0, span)
        } else {
            self.load_int(dest, 0, span)
        }
    }
}

fn u64_text(mut v: u64) -> String {
    let mut d = alloc::vec::Vec::new();
    loop {
        d.push(b'0' + (v % 10) as u8);
        v /= 10;
        if v == 0 {
            break;
        }
    }
    d.iter().rev().map(|&b| b as char).collect()
}

/// The error for a native type name used as a value (`say uint8`,
/// `$x ~~ uint8`, `Array[uint8]`, a multi candidate's parameter type).
pub(crate) fn native_as_value(name: &str, span: Span) -> CompileError {
    let mut m = String::from("Native type ");
    m.push_str(name);
    m.push_str(
        " can only be the declared type of a variable, attribute or parameter here (use Int",
    );
    let range = match name {
        "int8" => Some("-128..127"),
        "int16" => Some("-32768..32767"),
        "int32" => Some("-2147483648..2147483647"),
        "uint8" | "byte" => Some("0..255"),
        "uint16" => Some("0..65535"),
        "uint32" => Some("0..4294967295"),
        _ => None,
    };
    if let Some(r) = range {
        m.push_str(", or Int where ");
        m.push_str(r);
    }
    if matches!(name, "num" | "num32" | "num64") {
        m.push_str("; for num types, use Num");
    }
    m.push(')');
    CompileError::at(span, m)
}

/// The error for a native type on an `@` or `%` container (a native array
/// or hash, Later in the profile). `shown` is the declaration as written,
/// e.g. `my int8 %h` or `uint8 @a`.
pub(crate) fn native_container_error(ty: &str, name: &str, span: Span) -> CompileError {
    native_container_error_in("", ty, name, span)
}

/// As [`native_container_error`], with the declarator (`my`, `has`) shown.
pub(crate) fn native_container_error_in(
    declarator: &str,
    ty: &str,
    name: &str,
    span: Span,
) -> CompileError {
    let mut m = String::from("Native arrays and hashes are not supported yet (");
    if !declarator.is_empty() {
        m.push_str(declarator);
        m.push(' ');
    }
    m.push_str(ty);
    m.push(' ');
    m.push_str(name);
    m.push_str(if name.starts_with('%') {
        "); use a Hash of Int"
    } else {
        "); use an Array of Int"
    });
    if native::is_num(native::from_name(ty).unwrap_or(0)) {
        m.push_str(" (or Num)");
    }
    CompileError::at(span, m)
}

/// Rejects native type names inside a type's parameters or coercion
/// source (`Array[uint8]`, `Int(uint8)`): native names are not values.
pub(crate) fn reject_native_args(t: &TypeRef) -> CResult<()> {
    for p in t.params.iter().chain(t.coerce_from.as_deref()) {
        if is_native_name(&p.name) {
            return Err(native_as_value(&p.name, p.span));
        }
        reject_native_args(p)?;
    }
    Ok(())
}

/// Rejects `of NATIVE` on a variable (`my @a of uint8` would be a native
/// array; `my $x of uint8` uses the name as a value).
pub(crate) fn reject_native_of(traits: &[Trait], declarator: &str, name: &str) -> CResult<()> {
    for t in traits.iter().filter(|t| t.verb == TraitVerb::Of) {
        let Some(ty) = &t.ty else { continue };
        reject_native_args(ty)?;
        if is_native_name(&ty.name) {
            return Err(if name.starts_with('@') || name.starts_with('%') {
                native_container_error_in(declarator, &ty.name, name, ty.span)
            } else {
                native_as_value(&ty.name, ty.span)
            });
        }
    }
    Ok(())
}

/// Rejects a multi candidate with a native parameter type: dispatch would
/// need native type objects, which microraku does not have.
pub(crate) fn reject_native_multi(r: &RoutineDecl) -> CResult<()> {
    if r.multi != Multi::Multi {
        return Ok(());
    }
    let Some(sig) = r.sig.as_deref() else {
        return Ok(());
    };
    for p in &sig.params {
        if let Some(t) = &p.ty {
            if is_native_name(&t.name) {
                return Err(native_as_value(&t.name, t.span));
            }
        }
    }
    Ok(())
}

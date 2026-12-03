//! `repr('MMIO')` classes (ADR 0011): register maps of peripherals.
//!
//! ```raku
//! class SIO is repr('MMIO') is address(0xD000_0000) {
//!     has uint32 $.cpuid;                               # 0x000
//!     has uint32 $.gpio-out is rw is offset(0x010);     # 0x010
//! }
//! ```
//!
//! * **Layout:** declaration order, 4 bytes apart from 0; `is offset(N)`
//!   (a constant, 4-aligned, ≤ `0xFFFC`, above the previous register)
//!   places a register and the next ones follow it.
//! * **Registers** are `uint32` or `int32` (a sign-extended view); `$.x` has
//!   a public read accessor, `is rw` adds the setter, `$!x` is private.
//! * **Runtime:** `&__mmio-class` flags the class and stores its address;
//!   `&__mmio-register` adds one bound native per accessor (the dynamic
//!   path). Code that knows the class at compile time (`SIO.cpuid` for a
//!   class of this unit, `self.x`/`$!x` in the class's own methods) uses
//!   `MMIOREAD`/`MMIOWRITE` instead (the static path). Both make exactly one
//!   bus access through the board's HAL, which alone decides what is
//!   reachable.
//! * MMIO classes are final: no parents, no roles, no subclasses.

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::op::{self, Op, MMIO_SIGNED};
use parser::ast::*;

use crate::func::{Compiler, Reg};
use crate::{CResult, CompileError, ConstVal};

/// Largest register offset (the extension word's 16-bit `Cx`).
const MAX_OFFSET: i64 = 0xFFFC;

/// One register of an MMIO class.
#[derive(Clone)]
pub(crate) struct MmioReg {
    /// Name without sigil or twigil (`cpuid`).
    pub(crate) name: String,
    /// Byte offset from the block's address.
    pub(crate) offset: u16,
    /// `int32` (sign-extended reads).
    pub(crate) signed: bool,
    /// `is rw`: has a public setter.
    pub(crate) rw: bool,
    /// `$.x` (else `$!x`).
    pub(crate) public: bool,
}

/// The register map of an MMIO class.
#[derive(Clone)]
pub(crate) struct MmioClass {
    /// The class's name (`SIO`).
    pub(crate) name: String,
    /// Registers in declaration order.
    pub(crate) regs: Vec<MmioReg>,
    /// Methods declared in the class body (they may not shadow accessors).
    pub(crate) methods: Vec<String>,
}

impl MmioClass {
    /// The register named `name`.
    pub(crate) fn reg(&self, name: &str) -> Option<&MmioReg> {
        self.regs.iter().find(|r| r.name == name)
    }

    /// `"SIO.cpuid"`: the register's name in messages, which the VM also
    /// uses to check that the invocant is of this class.
    pub(crate) fn display(&self, reg: &MmioReg) -> String {
        let mut s = self.name.clone();
        s.push('.');
        s.push_str(&reg.name);
        s
    }
}

fn is_trait(t: &Trait, name: &str) -> bool {
    t.verb == TraitVerb::Is && t.ty.as_ref().is_some_and(|ty| &*ty.name == name)
}

impl Compiler<'_> {
    /// For a class with `is repr('MMIO')`: its register map and its address
    /// (`is address(A)`), with every compile-time check of the layout.
    /// `None` for other classes (`is address` without the repr is an
    /// error, as is any other repr).
    pub(crate) fn mmio_layout(
        &mut self,
        p: &PackageDecl,
        name: &str,
    ) -> CResult<Option<(MmioClass, Option<i64>)>> {
        let mut is_mmio = false;
        let mut address = None;
        for t in &p.traits {
            if is_trait(t, "repr") {
                let repr = match t.arg.as_deref().map(|a| &a.kind) {
                    Some(ExprKind::Str(s)) => String::from(&**s),
                    _ => String::new(),
                };
                if repr != "MMIO" {
                    let mut m = String::from("repr('");
                    m.push_str(&repr);
                    m.push_str("') is not supported (only repr('MMIO'))");
                    return Err(CompileError::at(t.span, m));
                }
                is_mmio = true;
            }
        }
        for t in &p.traits {
            if is_trait(t, "address") {
                if !is_mmio {
                    return Err(CompileError::at(
                        t.span,
                        "'is address' needs 'is repr('MMIO')' on the class",
                    ));
                }
                let a = self.mmio_const(t.arg.as_deref(), "is address", t.span)?;
                if !(0..=0xFFFF_FFFC).contains(&a) || a % 4 != 0 {
                    return Err(CompileError::at(
                        t.span,
                        "MMIO address must be 4-byte aligned and below 2**32",
                    ));
                }
                if address.is_some() {
                    return Err(CompileError::at(
                        t.span,
                        "an MMIO class has only one 'is address'",
                    ));
                }
                address = Some(a);
            } else if is_mmio && !is_trait(t, "repr") && !is_trait(t, "export") {
                return Err(CompileError::at(
                    t.span,
                    "MMIO classes are final: they cannot inherit or do roles",
                ));
            }
        }
        if !is_mmio {
            return Ok(None);
        }
        if p.kind != PackageKind::Class {
            return Err(CompileError::at(
                p.body.span,
                "only classes can be repr('MMIO')",
            ));
        }
        let mut class = MmioClass {
            name: String::from(name),
            regs: Vec::new(),
            methods: Vec::new(),
        };
        let mut next: i64 = 0;
        let mut last: i64 = -4;
        for s in &p.body.stmts {
            let e = match &s.kind {
                StmtKind::Expr(e) => e,
                StmtKind::Also(ts) => {
                    if let Some(t) = ts.first() {
                        return Err(CompileError::at(
                            t.span,
                            "MMIO classes are final: they cannot inherit or do roles",
                        ));
                    }
                    continue;
                }
                _ => continue,
            };
            match &e.kind {
                ExprKind::Routine(r) => {
                    if let Some(n) = &r.name {
                        class.methods.push(String::from(&*n.name));
                    }
                }
                ExprKind::VarDecl(d) if d.scope == Scope::Has => {
                    let reg = self.mmio_register(d, e.span, &mut next, &mut last)?;
                    if class.reg(&reg.name).is_some() {
                        return Err(CompileError::at(e.span, "duplicate MMIO register name"));
                    }
                    class.regs.push(reg);
                }
                _ => {}
            }
        }
        for m in &class.methods {
            let base = m.strip_suffix('=').unwrap_or(m);
            if class.regs.iter().any(|r| r.public && r.name == base) {
                let mut msg = String::from("method ");
                msg.push_str(m);
                msg.push_str(" conflicts with the accessor of MMIO register $.");
                msg.push_str(base);
                return Err(CompileError::at(p.body.span, msg));
            }
        }
        Ok(Some((class, address)))
    }

    /// One `has` of an MMIO class: its register, checked.
    fn mmio_register(
        &mut self,
        d: &VarDecl,
        span: Span,
        next: &mut i64,
        last: &mut i64,
    ) -> CResult<MmioReg> {
        let DeclTarget::Var(v) = &d.target else {
            return Err(CompileError::at(
                span,
                "an MMIO register is a single $ attribute",
            ));
        };
        if v.sigil != Sigil::Scalar {
            return Err(CompileError::at(
                span,
                "MMIO register arrays are not supported (declare one register per word, or use instances)",
            ));
        }
        if &*v.name == "address" {
            return Err(CompileError::at(
                span,
                "'address' is reserved in MMIO classes (the block's address)",
            ));
        }
        let shown = {
            let mut s = String::from(if v.twigil == Twigil::Public {
                "$."
            } else {
                "$!"
            });
            s.push_str(&v.name);
            s
        };
        let signed = match d.ty.as_ref().map(|t| &*t.name) {
            Some("uint32") => false,
            Some("int32") => true,
            other => {
                let mut m = String::from("MMIO register ");
                m.push_str(&shown);
                m.push_str(": ");
                match other {
                    Some(t) => {
                        m.push_str(t);
                        m.push_str(" is not supported; registers are 32-bit");
                        if matches!(t, "uint8" | "uint16" | "int8" | "int16" | "byte") {
                            m.push_str(" (declare it uint32 and mask with +& 0xFF or 0xFFFF)");
                        } else {
                            m.push_str(" (declare it uint32 or int32)");
                        }
                    }
                    None => m.push_str("needs a type: uint32 (or int32)"),
                }
                return Err(CompileError::at(span, m));
            }
        };
        if d.init.is_some() {
            return Err(CompileError::at(
                span,
                "MMIO registers cannot have defaults: creating the object would write to the hardware",
            ));
        }
        let mut rw = false;
        let mut offset = *next;
        let mut has_offset = false;
        for t in &d.traits {
            if is_trait(t, "rw") {
                if v.twigil != Twigil::Public {
                    let mut m = String::from("'is rw' on private MMIO register ");
                    m.push_str(&shown);
                    m.push_str(
                        " has no effect (the class's methods can always write it; declare $.",
                    );
                    m.push_str(&v.name);
                    m.push_str(" is rw for a public writer)");
                    return Err(CompileError::at(t.span, m));
                }
                rw = true;
            } else if is_trait(t, "offset") {
                if has_offset {
                    let mut m = String::from("MMIO register ");
                    m.push_str(&shown);
                    m.push_str(" has more than one 'is offset'");
                    return Err(CompileError::at(t.span, m));
                }
                has_offset = true;
                offset = self.mmio_const(t.arg.as_deref(), "is offset", t.span)?;
                if offset % 4 != 0 || !(0..=MAX_OFFSET).contains(&offset) {
                    return Err(CompileError::at(
                        t.span,
                        "MMIO register offset must be a multiple of 4 from 0 to 0xFFFC",
                    ));
                }
                if offset <= *last {
                    return Err(CompileError::at(
                        t.span,
                        "MMIO register offsets must increase (registers in address order, no overlaps)",
                    ));
                }
            } else {
                let mut m = String::from("trait '");
                if let Some(ty) = &t.ty {
                    m.push_str(&ty.name);
                }
                m.push_str("' is not supported on MMIO registers (only is rw and is offset)");
                return Err(CompileError::at(t.span, m));
            }
        }
        if offset > MAX_OFFSET {
            return Err(CompileError::at(span, "MMIO register offset past 0xFFFC"));
        }
        *last = offset;
        *next = offset + 4;
        Ok(MmioReg {
            name: String::from(&*v.name),
            offset: offset as u16,
            signed,
            rw,
            public: v.twigil == Twigil::Public,
        })
    }

    /// The Int value of a trait argument known at compile time.
    fn mmio_const(&mut self, arg: Option<&Expr>, what: &str, span: Span) -> CResult<i64> {
        let v = match arg {
            Some(e) => match &e.kind {
                ExprKind::Int(l) => crate::fold::int_lit(l).map(ConstVal::Int),
                _ => self.fold(e),
            },
            None => None,
        };
        match v {
            Some(ConstVal::Int(i)) => Ok(i),
            _ => {
                let mut m = String::from(what);
                m.push_str(" needs an Int known at compile time (a literal or a constant)");
                Err(CompileError::at(span, m))
            }
        }
    }

    /// Emits the run-time registration of an MMIO class: its flag and
    /// address, and a bound native per public accessor.
    pub(crate) fn emit_mmio_class(
        &mut self,
        cls: Reg,
        class: &MmioClass,
        address: Option<i64>,
        span: Span,
    ) -> CResult<()> {
        self.uses_mmio = true;
        let base = self.alloc_n(3, span)?;
        self.load_global(base, "&__mmio-class", span)?;
        self.emit_abc(Op::Move, base + 1, cls, 0);
        match address {
            Some(a) => self.load_int(base + 2, a, span)?,
            None => self.load_nil(base + 2),
        }
        self.emit_abc(Op::Call, base, 2, 0);
        self.release(base as u16);
        for r in class.regs.iter().filter(|r| r.public) {
            let base = self.alloc_n(5, span)?;
            self.load_global(base, "&__mmio-register", span)?;
            self.emit_abc(Op::Move, base + 1, cls, 0);
            self.load_str(base + 2, &r.name, span)?;
            self.load_int(base + 3, r.offset as i64, span)?;
            let flags = (r.signed as i64) | (r.rw as i64) << 1;
            self.load_int(base + 4, flags, span)?;
            self.emit_abc(Op::Call, base, 4, 0);
            self.release(base as u16);
        }
        Ok(())
    }

    /// `MMIOREAD dest, inv` for register `reg` of `class`.
    pub(crate) fn emit_mmio_read(
        &mut self,
        dest: Reg,
        inv: Reg,
        class: &MmioClass,
        reg: &MmioReg,
        span: Span,
    ) -> CResult<()> {
        let k = self.kstr(&class.display(reg), span)?;
        let flags = if reg.signed { MMIO_SIGNED } else { 0 };
        self.uses_mmio = true;
        self.emit_abc(Op::MmioRead, dest, inv, flags);
        self.emit(op::ext(k, reg.offset));
        Ok(())
    }

    /// `MMIOWRITE inv, v` for register `reg` of `class`; `v` (a temporary)
    /// becomes the value written.
    pub(crate) fn emit_mmio_write(
        &mut self,
        inv: Reg,
        v: Reg,
        class: &MmioClass,
        reg: &MmioReg,
        span: Span,
    ) -> CResult<()> {
        let k = self.kstr(&class.display(reg), span)?;
        let flags = if reg.signed { MMIO_SIGNED } else { 0 };
        self.uses_mmio = true;
        self.emit_abc(Op::MmioWrite, inv, v, flags);
        self.emit(op::ext(k, reg.offset));
        Ok(())
    }

    /// The register `$!name` names inside a method of an MMIO class.
    pub(crate) fn mmio_attr(&self, v: &VarName) -> Option<(MmioClass, MmioReg)> {
        if v.sigil != Sigil::Scalar {
            return None;
        }
        let class = self.class_stack.last()?.mmio.clone()?;
        let reg = class.reg(&v.name)?.clone();
        Some((class, reg))
    }

    /// The MMIO class and register a method call `inv.name` statically
    /// resolves to: `inv` is `self` inside an MMIO class's method, or the
    /// name of an MMIO class declared in this unit; the register is
    /// public (or any register for `self`).
    pub(crate) fn mmio_static(&self, inv: &Expr, name: &str) -> Option<(MmioClass, MmioReg)> {
        let class = match &inv.kind {
            ExprKind::SelfRef => self.class_stack.last()?.mmio.clone()?,
            ExprKind::Ident(n) => self.mmio_classes.get(&**n)?.clone(),
            _ => return None,
        };
        let reg = class.reg(name)?.clone();
        if !reg.public {
            return None;
        }
        Some((class, reg))
    }
}

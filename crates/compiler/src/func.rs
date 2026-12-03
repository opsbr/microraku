//! Compiler state: the image being built, the stack of routines being
//! compiled, scopes, register allocation, name resolution and emission.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::{code as cflags, global, imm};
use bytecode::op::{self, Op, UPVAL_FROM_PARENT};
use bytecode::{CodeDesc, ExcEntry, ImageBuilder};
use parser::ast::{CompUnit, Span};

use crate::{CResult, CompileError, CompileOptions, Evaluator, Globals, UnitKind};

/// A register index.
pub(crate) type Reg = u8;

/// Where a name lives.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loc {
    /// A register of the current routine.
    Reg(Reg),
    /// A register holding a Scalar box.
    Boxed(Reg),
    /// A global-table entry.
    Global(u16),
    /// A constant-table entry (compile-time constant).
    Const(u16),
    /// An upvalue (captured by value).
    Up(u16),
    /// An upvalue holding a box.
    UpBox(u16),
}

pub(crate) struct Scope {
    pub(crate) vars: Vec<(String, Loc)>,
    /// Declared types of `$` variables of this scope (`my Int $x`).
    pub(crate) types: Vec<(String, String)>,
    /// Read-only `$` parameters of this scope (not `is rw`/`is copy`).
    pub(crate) readonly: Vec<String>,
    /// First register of the scope.
    pub(crate) base: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FuncKind {
    Main,
    Routine,
    Method,
    Block,
}

/// Body mode: sink the last statement and return Nil (a `gather` body:
/// Rakudo sinks it, so `gather { $seq.map({ take $_ }) }` runs the map).
pub(crate) const BODY_SINK: u8 = 1;
/// Body mode: `next` ends the body, returning Nil (a `whenever` body).
pub(crate) const BODY_NEXT: u8 = 2;

pub(crate) struct LoopCtx {
    pub(crate) labels: Vec<String>,
    /// Jumps to patch to the loop exit.
    pub(crate) breaks: Vec<usize>,
    /// Jumps to patch to the continue point (`next`).
    pub(crate) nexts: Vec<usize>,
    /// The redo target (start of the body).
    pub(crate) redo: usize,
}

/// A topicalizer (`given`, `for`, `CATCH`): where `when`/`default` jump
/// after their body and which register receives the value.
pub(crate) struct TopicCtx {
    pub(crate) exits: Vec<usize>,
    pub(crate) dest: Option<Reg>,
}

pub(crate) struct Upval {
    pub(crate) name: String,
    pub(crate) desc: u16,
}

pub(crate) struct Func {
    pub(crate) code: Vec<u32>,
    pub(crate) lines: Vec<(u16, u16)>,
    pub(crate) exc: Vec<ExcEntry>,
    pub(crate) scopes: Vec<Scope>,
    pub(crate) free: u16,
    pub(crate) max: u16,
    pub(crate) upvals: Vec<Upval>,
    pub(crate) nstates: u16,
    pub(crate) kind: FuncKind,
    pub(crate) name: Option<String>,
    pub(crate) loops: Vec<LoopCtx>,
    pub(crate) topics: Vec<TopicCtx>,
    /// Per enclosing `when`/`default` body: `proceed` jumps to patch to
    /// the point after it.
    pub(crate) whens: Vec<Vec<usize>>,
    /// Names that must live in boxes (captured and mutated).
    pub(crate) boxed: BTreeSet<String>,
    /// Names referenced by nested closures.
    pub(crate) captured: BTreeSet<String>,
    /// Pre-allocated registers for declarations, keyed by span start.
    pub(crate) prealloc: BTreeMap<u32, Reg>,
    pub(crate) last_line: u32,
}

impl Func {
    pub(crate) fn new(kind: FuncKind, name: Option<String>) -> Func {
        Func {
            code: Vec::new(),
            lines: Vec::new(),
            exc: Vec::new(),
            scopes: alloc::vec![Scope {
                vars: Vec::new(),
                types: Vec::new(),
                readonly: Vec::new(),
                base: 0
            }],
            free: 0,
            max: 0,
            upvals: Vec::new(),
            nstates: 0,
            kind,
            name,
            loops: Vec::new(),
            topics: Vec::new(),
            whens: Vec::new(),
            boxed: BTreeSet::new(),
            captured: BTreeSet::new(),
            prealloc: BTreeMap::new(),
            last_line: 0,
        }
    }
}

/// The compiler. Use [`crate::compile`].
pub struct Compiler<'a> {
    pub(crate) env: &'a dyn Globals,
    /// A code buffer could not grow: the compile fails at the next
    /// [`Compiler::check`] (emission goes on harmlessly until then).
    pub(crate) oom: bool,
    pub(crate) opts: &'a CompileOptions,
    pub(crate) eval: Option<&'a mut dyn Evaluator>,
    pub(crate) b: ImageBuilder,
    pub(crate) funcs: Vec<Func>,
    /// Image globals: name → index, for imports (deduplicated).
    pub(crate) imports: BTreeMap<String, u16>,
    /// Lexical aliases from `use Module` (`&ok` → `&Test::ok`).
    pub(crate) aliases: BTreeMap<String, String>,
    /// `unit module Name` / `module Name { }` currently compiled.
    pub(crate) module: Option<String>,
    pub(crate) ncache: u32,
    /// Classes declared by this unit (name → global index), for
    /// `::?CLASS` and attribute checks.
    pub(crate) class_stack: Vec<ClassCtx>,
    /// Compile-time constants by name (for folding).
    pub(crate) consts: BTreeMap<String, crate::ConstVal>,
    /// Top-level constants handled by the declaration pre-pass, by source
    /// offset: their value, or `None` when only known at run time.
    pub(crate) early_consts: BTreeMap<u32, Option<crate::ConstVal>>,
    /// The next `for` loop is the body of `do for` and collects values.
    pub(crate) collect_for: bool,
    /// Extra code-object flags for the next routine compiled
    /// (`F_WHATEVER`).
    pub(crate) next_code_flags: u8,
    /// How the next routine compiled treats its body ([`BODY_SINK`],
    /// [`BODY_NEXT`]).
    pub(crate) next_body_mode: u8,
    /// Positions of `is rw` parameters of the subs declared in this unit.
    pub(crate) rw_subs: BTreeMap<String, Vec<usize>>,
    /// `repr('MMIO')` classes declared in this unit, by name: accesses to
    /// their registers compile to `MMIOREAD`/`MMIOWRITE`.
    pub(crate) mmio_classes: BTreeMap<String, crate::mmio::MmioClass>,
    pub(crate) span: Span,
}

pub(crate) struct ClassCtx {
    /// Register holding the class type object during the declaration.
    pub(crate) reg: Option<Reg>,
    /// Attribute names declared so far (with sigil, no twigil).
    pub(crate) attrs: Vec<String>,
    /// Native attributes declared so far: name (with sigil) and native
    /// code, for `$!x` stores (ADR 0011).
    pub(crate) natives: Vec<(String, u8)>,
    /// The register map of a `repr('MMIO')` class.
    pub(crate) mmio: Option<crate::mmio::MmioClass>,
}

impl<'a> Compiler<'a> {
    /// A compiler for one unit.
    pub fn new(
        env: &'a dyn Globals,
        opts: &'a CompileOptions,
        eval: Option<&'a mut dyn Evaluator>,
    ) -> Self {
        Compiler {
            env,
            oom: false,
            opts,
            eval,
            b: ImageBuilder::new(),
            funcs: Vec::new(),
            imports: BTreeMap::new(),
            aliases: BTreeMap::new(),
            module: None,
            ncache: 0,
            class_stack: Vec::new(),
            consts: BTreeMap::new(),
            early_consts: BTreeMap::new(),
            collect_for: false,
            next_code_flags: 0,
            next_body_mode: 0,
            rw_subs: BTreeMap::new(),
            mmio_classes: BTreeMap::new(),
            span: Span::default(),
        }
    }

    /// Compiles a whole unit into image bytes.
    pub fn compile_unit(self, unit: &CompUnit) -> CResult<Vec<u8>> {
        self.compile_stmts(&unit.stmts, unit.span)
    }

    /// Compiles statements as a whole unit (spanning `span`).
    pub(crate) fn compile_stmts(mut self, stmts: &[parser::ast::Stmt], span: Span) -> CResult<Vec<u8>> {
        self.b.set_source(&self.opts.source_name.clone());
        if self.opts.kind == UnitKind::Library {
            self.b.set_flags(bytecode::image::FLAG_LIBRARY);
        }
        self.funcs.push(Func::new(FuncKind::Main, None));
        crate::scan::analyse_main(&mut self, stmts);
        let dest = self.alloc(span)?;
        let opts = self.opts;
        for m in &opts.imports {
            // A module an earlier REPL line used; it may have gone (a
            // fresh VM), then it is simply not imported.
            let _ = self.import_module(m, span);
        }
        self.stmts_value(stmts, Some(dest), true)?;

        self.emit_abc(Op::Ret, dest, 0, 0);
        self.check(span)?;
        let main = self.finish_func(span)?;
        self.b.set_main(main);
        self.b
            .add_caches(self.ncache)
            .map_err(|e| CompileError::at(span, e.as_str()))?;
        self.b
            .finish()
            .map_err(|e| CompileError::at(span, e.as_str()))
    }

    /// Stops the compile when a buffer could not grow or the embedder's
    /// abort hook ([`CompileOptions::abort`]) fires. Called at every
    /// statement and expression.
    #[inline]
    pub(crate) fn check(&mut self, span: Span) -> CResult<()> {
        if self.oom || self.b.out_of_memory() {
            return Err(CompileError::at(span, crate::OUT_OF_MEMORY));
        }
        if let Some(f) = self.opts.abort {
            if let Some(why) = f() {
                return Err(CompileError::at(span, why));
            }
        }
        Ok(())
    }

    // ---- function stack -----------------------------------------------------

    #[inline]
    pub(crate) fn f(&mut self) -> &mut Func {
        let n = self.funcs.len() - 1;
        &mut self.funcs[n]
    }

    #[inline]
    pub(crate) fn fr(&self) -> &Func {
        &self.funcs[self.funcs.len() - 1]
    }

    /// True while compiling the unit's top-level scope (file scope).
    pub(crate) fn at_top(&self) -> bool {
        self.funcs.len() == 1 && self.fr().scopes.len() == 1
    }

    /// Finishes the innermost routine; returns its code reference value.
    pub(crate) fn finish_func(&mut self, span: Span) -> CResult<u32> {
        let f = self.funcs.pop().expect("function stack");
        self.finish_func_with(f, 0, 0, span)
    }

    pub(crate) fn finish_func_with(
        &mut self,
        f: Func,
        nreq: u8,
        nopt: u8,
        span: Span,
    ) -> CResult<u32> {
        self.finish_desc(f, nreq, nopt, 0, span)
    }

    pub(crate) fn finish_desc(
        &mut self,
        f: Func,
        nreq: u8,
        nopt: u8,
        extra_flags: u8,
        span: Span,
    ) -> CResult<u32> {
        if f.max > 255 {
            return Err(CompileError::at(
                span,
                "routine needs more than 255 registers",
            ));
        }
        let mut flags = extra_flags;
        match f.kind {
            FuncKind::Main => flags |= cflags::F_MAIN | cflags::F_ROUTINE | cflags::F_SIMPLE,
            FuncKind::Routine => flags |= cflags::F_ROUTINE,
            FuncKind::Method => flags |= cflags::F_ROUTINE | cflags::F_METHOD,
            FuncKind::Block => {}
        }
        let desc = CodeDesc {
            name: f.name.clone(),
            nregs: f.max.max(1) as u8,
            nreq,
            nopt,
            flags,
            upvals: f.upvals.iter().map(|u| u.desc).collect(),
            nstates: f.nstates,
            code: f.code,
            exc: f.exc,
            lines: f.lines,
        };
        self.b
            .add_code(&desc)
            .map_err(|e| CompileError::at(span, e.as_str()))
    }

    // ---- scopes and registers -------------------------------------------------

    pub(crate) fn push_scope(&mut self) {
        let base = self.fr().free;
        self.f().scopes.push(Scope {
            vars: Vec::new(),
            types: Vec::new(),
            readonly: Vec::new(),
            base,
        });
    }

    pub(crate) fn pop_scope(&mut self) {
        // Never pops the routine's outermost scope (an error path may leave
        // the scopes unbalanced; the compile fails anyway).
        let f = self.f();
        if f.scopes.len() > 1 {
            if let Some(s) = f.scopes.pop() {
                f.free = s.base;
            }
        }
    }

    /// Allocates a register (temporary or local).
    pub(crate) fn alloc(&mut self, span: Span) -> CResult<Reg> {
        let f = self.f();
        if f.free >= 255 {
            return Err(CompileError::at(
                span,
                "expression needs more than 255 registers",
            ));
        }
        let r = f.free as Reg;
        f.free += 1;
        if f.free > f.max {
            f.max = f.free;
        }
        Ok(r)
    }

    /// Allocates `n` consecutive registers; returns the first.
    pub(crate) fn alloc_n(&mut self, n: usize, span: Span) -> CResult<Reg> {
        let first = self.fr().free;
        if first as usize + n > 255 {
            return Err(CompileError::at(
                span,
                "expression needs more than 255 registers",
            ));
        }
        for _ in 0..n {
            self.alloc(span)?;
        }
        Ok(first as Reg)
    }

    pub(crate) fn mark(&self) -> u16 {
        self.fr().free
    }

    pub(crate) fn release(&mut self, mark: u16) {
        self.f().free = mark;
    }

    /// Declares `name` in the innermost scope.
    pub(crate) fn declare(&mut self, name: &str, loc: Loc) {
        let f = self.f();
        let s = f.scopes.last_mut().expect("scope");
        s.vars.push((String::from(name), loc));
    }

    // ---- name resolution ------------------------------------------------------

    /// Records the declared type of variable `name` in the scope declaring
    /// it.
    pub(crate) fn set_declared_type(&mut self, name: &str, ty: &str) {
        for s in self.f().scopes.iter_mut().rev() {
            if s.vars.iter().any(|(n, _)| n == name) {
                s.types.push((String::from(name), String::from(ty)));
                return;
            }
        }
    }

    /// Marks variable `name` (declared in the innermost scope that has it)
    /// as a read-only parameter.
    pub(crate) fn set_readonly(&mut self, name: &str) {
        for s in self.f().scopes.iter_mut().rev() {
            if s.vars.iter().any(|(n, _)| n == name) {
                s.readonly.push(String::from(name));
                return;
            }
        }
    }

    /// True if `name` resolves to a read-only parameter.
    pub(crate) fn is_readonly(&self, name: &str) -> bool {
        for f in self.funcs.iter().rev() {
            for s in f.scopes.iter().rev() {
                if s.vars.iter().any(|(n, _)| n == name) {
                    return s.readonly.iter().any(|n| n == name);
                }
            }
        }
        false
    }

    /// The declared type of the variable `name` resolves to, if any.
    pub(crate) fn declared_type(&self, name: &str) -> Option<String> {
        for f in self.funcs.iter().rev() {
            for s in f.scopes.iter().rev() {
                if s.vars.iter().any(|(n, _)| n == name) {
                    return s
                        .types
                        .iter()
                        .rev()
                        .find(|(n, _)| n == name)
                        .map(|(_, t)| t.clone());
                }
            }
        }
        None
    }

    fn find_in(&self, fi: usize, name: &str) -> Option<Loc> {
        for s in self.funcs[fi].scopes.iter().rev() {
            if let Some((_, l)) = s.vars.iter().rev().find(|(n, _)| n == name) {
                return Some(*l);
            }
        }
        None
    }

    /// Resolves a lexical name through enclosing routines (adding upvalue
    /// captures as needed), then aliases and globals. `None` if unknown.
    pub(crate) fn resolve(&mut self, name: &str) -> Option<Loc> {
        let n = self.funcs.len();
        for fi in (0..n).rev() {
            if let Some(loc) = self.find_in(fi, name) {
                if fi == n - 1 {
                    return Some(loc);
                }
                return Some(self.capture(fi, name, loc));
            }
        }
        if let Some(g) = self.aliases.get(name).cloned() {
            return self.import(&g).map(Loc::Global);
        }
        self.import(name).map(Loc::Global)
    }

    /// Captures `loc` (found in routine `fi`) into every routine after it.
    fn capture(&mut self, fi: usize, name: &str, loc: Loc) -> Loc {
        let (mut desc, boxed) = match loc {
            Loc::Reg(r) => (r as u16, false),
            Loc::Boxed(r) => (r as u16, true),
            Loc::Up(u) => (u | UPVAL_FROM_PARENT, false),
            Loc::UpBox(u) => (u | UPVAL_FROM_PARENT, true),
            other => return other,
        };
        let mut result = loc;
        for f in fi + 1..self.funcs.len() {
            let ups = &mut self.funcs[f].upvals;
            let idx = match ups.iter().position(|u| u.desc == desc && u.name == name) {
                Some(i) => i,
                None => {
                    ups.push(Upval {
                        name: String::from(name),
                        desc,
                    });
                    ups.len() - 1
                }
            };
            result = if boxed {
                Loc::UpBox(idx as u16)
            } else {
                Loc::Up(idx as u16)
            };
            desc = idx as u16 | UPVAL_FROM_PARENT;
        }
        result
    }

    /// An image global importing `name`, if the environment provides it
    /// (or this unit defines it).
    pub(crate) fn import(&mut self, name: &str) -> Option<u16> {
        if let Some(&i) = self.imports.get(name) {
            return Some(i);
        }
        if !self.env.knows(name) {
            return None;
        }
        let i = self.b.add_global(name, 0).ok()?;
        self.imports.insert(String::from(name), i);
        Some(i)
    }

    /// Imports a global that must exist (natives the compiler relies on).
    pub(crate) fn import_req(&mut self, name: &str, span: Span) -> CResult<u16> {
        match self.import(name) {
            Some(i) => Ok(i),
            None => {
                let mut m = String::from("Internal: the runtime does not provide '");
                m.push_str(name);
                m.push('\'');
                Err(CompileError::at(span, m))
            }
        }
    }

    /// Defines a new global (top-level declaration); returns its index.
    pub(crate) fn define_global(&mut self, name: &str, export: bool, span: Span) -> CResult<u16> {
        if self.opts.kind == UnitKind::Repl && export && self.env.redefinable(name) {
            // A REPL line redeclaring an earlier line's variable or sub
            // reuses its slot (the declaration stores the new value), so
            // shadowed values do not stay rooted for the whole session.
            if let Some(i) = self
                .imports
                .get(name)
                .copied()
                .or_else(|| self.import(name))
            {
                return Ok(i);
            }
        }
        let flags = global::DEFINE | if export { global::EXPORT } else { 0 };
        let i = self
            .b
            .add_global(name, flags)
            .map_err(|e| CompileError::at(span, e.as_str()))?;
        // Later references in this unit use the new definition.
        self.imports.insert(String::from(name), i);
        Ok(i)
    }

    /// Whether top-level definitions of this kind are exported.
    pub(crate) fn export_top(&self, is_routine_or_class: bool) -> bool {
        match self.opts.kind {
            UnitKind::Program | UnitKind::Repl => true,
            UnitKind::Library => is_routine_or_class,
        }
    }

    // ---- emission -------------------------------------------------------------

    pub(crate) fn pc(&self) -> usize {
        self.fr().code.len()
    }

    /// Appends an instruction word; returns its pc. The buffers grow
    /// fallibly: when the heap is full the word is dropped and the compile
    /// fails at the next [`check`](Self::check) (a jump patched meanwhile
    /// fails too, see [`patch`](Self::patch)).
    pub(crate) fn emit(&mut self, w: u32) -> usize {
        let line = self.span.line;
        let n = self.funcs.len() - 1;
        let f = &mut self.funcs[n];
        let full = |v: &mut Vec<u32>| v.len() == v.capacity() && v.try_reserve(1).is_err();
        if full(&mut f.code)
            || (f.lines.len() == f.lines.capacity() && f.lines.try_reserve(1).is_err())
        {
            self.oom = true;
            return f.code.len();
        }
        if line != f.last_line && line != 0 {
            f.last_line = line;
            let pc = f.code.len() as u16;
            let l = line.min(0xFFFF) as u16;
            match f.lines.last_mut() {
                Some(last) if last.0 == pc => last.1 = l,
                _ => f.lines.push((pc, l)),
            }
        }
        f.code.push(w);
        f.code.len() - 1
    }

    pub(crate) fn emit_abc(&mut self, o: Op, a: Reg, b: Reg, c: Reg) -> usize {
        self.emit(op::abc(o, a, b, c))
    }

    pub(crate) fn emit_abx(&mut self, o: Op, a: Reg, bx: u16) -> usize {
        self.emit(op::abx(o, a, bx))
    }

    /// Emits an instruction with a name/cache extension word.
    pub(crate) fn emit_ext(&mut self, w: u32, name: &str, span: Span) -> CResult<usize> {
        let k = self.kstr(name, span)?;
        let cache = self.new_cache(span)?;
        let pc = self.emit(w);
        self.emit(op::ext(k, cache));
        Ok(pc)
    }

    pub(crate) fn new_cache(&mut self, span: Span) -> CResult<u16> {
        if self.ncache >= 0xFFFF {
            return Err(CompileError::at(span, "too many method call sites"));
        }
        self.ncache += 1;
        Ok((self.ncache - 1) as u16)
    }

    /// Emits a forward jump with a placeholder offset; returns its pc.
    pub(crate) fn jump(&mut self, o: Op, a: Reg) -> usize {
        if o == Op::Jmp {
            self.emit(op::sax(Op::Jmp, 0))
        } else {
            self.emit(op::asbx(o, a, 0))
        }
    }

    /// Points the jump at `at` to `target`.
    pub(crate) fn patch(&mut self, at: usize, target: usize) -> CResult<()> {
        let span = self.span;
        let f = self.f();
        let Some(&w) = f.code.get(at) else {
            // The jump was dropped (out of memory).
            return Err(CompileError::at(span, crate::OUT_OF_MEMORY));
        };

        let off = target as i64 - (at as i64 + 1);
        let o = Op::from_u8(op::op_byte(w)).unwrap_or(Op::Nop);
        if o == Op::Jmp {
            if !(op::JUMP24_MIN as i64..=op::JUMP24_MAX as i64).contains(&off) {
                return Err(CompileError::at(span, "jump too long"));
            }
            f.code[at] = op::sax(Op::Jmp, off as i32);
        } else {
            if !(op::JUMP16_MIN as i64..=op::JUMP16_MAX as i64).contains(&off) {
                return Err(CompileError::at(
                    span,
                    "routine too long for a conditional jump",
                ));
            }
            f.code[at] = op::asbx(o, op::a(w) as u8, off as i16);
        }
        Ok(())
    }

    /// Points the jump at `at` to the next instruction.
    pub(crate) fn patch_here(&mut self, at: usize) -> CResult<()> {
        let t = self.pc();
        self.patch(at, t)
    }

    /// Emits a jump to an earlier `target`.
    pub(crate) fn jump_back(&mut self, o: Op, a: Reg, target: usize) -> CResult<()> {
        let at = self.jump(o, a);
        self.patch(at, target)
    }

    // ---- constants --------------------------------------------------------------

    pub(crate) fn kconst(&mut self, v: u32, span: Span) -> CResult<u16> {
        self.b
            .add_const(v)
            .map_err(|e| CompileError::at(span, e.as_str()))
    }

    pub(crate) fn kstr(&mut self, s: &str, span: Span) -> CResult<u16> {
        let r = self.b.add_str(s);
        self.kconst(r, span)
    }

    pub(crate) fn load_str(&mut self, dest: Reg, s: &str, span: Span) -> CResult<()> {
        let k = self.kstr(s, span)?;
        self.emit_abx(Op::LoadK, dest, k);
        Ok(())
    }

    /// Loads an Int: `LOADI` for 16-bit values, else a constant (a small
    /// Int, or an image `INT` object outside the small range, ADR 0011).
    pub(crate) fn load_int(&mut self, dest: Reg, v: i64, span: Span) -> CResult<()> {
        if (i16::MIN as i64..=i16::MAX as i64).contains(&v) {
            self.emit(op::asbx(Op::LoadI, dest, v as i16));
            return Ok(());
        }
        let w = self.b.add_int(v);
        let k = self.kconst(w, span)?;
        self.emit_abx(Op::LoadK, dest, k);
        Ok(())
    }

    pub(crate) fn load_num(&mut self, dest: Reg, v: f64, span: Span) -> CResult<()> {
        let r = self.b.add_num(v);
        let k = self.kconst(r, span)?;
        self.emit_abx(Op::LoadK, dest, k);
        Ok(())
    }

    pub(crate) fn load_nil(&mut self, dest: Reg) {
        self.emit_abc(Op::LoadNil, dest, 0, 0);
    }

    pub(crate) fn load_bool(&mut self, dest: Reg, b: bool) {
        self.emit_abc(Op::LoadBool, dest, b as u8, 0);
    }

    /// Loads a global (by name, imported) into `dest`.
    pub(crate) fn load_global(&mut self, dest: Reg, name: &str, span: Span) -> CResult<()> {
        let g = self.import_req(name, span)?;
        self.emit_abx(Op::GetGlobal, dest, g);
        Ok(())
    }

    /// Loads the `Any` type object.
    pub(crate) fn load_any(&mut self, dest: Reg, span: Span) -> CResult<()> {
        self.load_global(dest, "Any", span)
    }

    /// Loads a constant value word.
    pub(crate) fn load_const_word(&mut self, dest: Reg, w: u32, span: Span) -> CResult<()> {
        match w {
            imm::NIL => self.load_nil(dest),
            imm::TRUE => self.load_bool(dest, true),
            imm::FALSE => self.load_bool(dest, false),
            _ => {
                let k = self.kconst(w, span)?;
                self.emit_abx(Op::LoadK, dest, k);
            }
        }
        Ok(())
    }

    /// Sets the current source position (for the line table).
    pub(crate) fn at(&mut self, span: Span) {
        if span.line != 0 {
            self.span = span;
        }
    }
}

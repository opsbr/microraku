//! The object model: class descriptors, type objects, method resolution.
//!
//! A class descriptor is a heap object (`kind::CLASS`); the *type object*
//! (`Int`, `Foo`) is a reference to it with the U flag (ADR 0002). Layout:
//!
//! | Word | Field |
//! | --- | --- |
//! | 0 | name (Str) |
//! | 1 | parents (List of class values) |
//! | 2 | methods (Hash: name → callable) |
//! | 3 | own attributes (List of attribute descriptors) |
//! | 4 | MRO (List, filled by [`Vm::compose`]) |
//! | 5 | instance layout: attribute names in slot order (List) |
//! | 6 | roles done (List) |
//! | 7 | info: builtin type id (or −1) plus `CF_*` flags × 256 |
//! | 8 | repr data: for a `repr('MMIO')` class, its address ÷ 4 (a small Int, never boxed) or EMPTY without `is address`; EMPTY otherwise |
//!
//! An attribute descriptor is a List `[name, public, default, type]`: the
//! name with its sigil and without twigil (`$x`, `@items`), whether it has
//! an accessor (`$.x`), a default callable (called with `self`) or EMPTY,
//! and the declared type object.
//!
//! Instances (`kind::INSTANCE`) are `[class, slot0, slot1, ...]`.
//!
//! Method calls go through a per-call-site inline cache in a RAM side table
//! (`(class, generation) → method`); [`Vm::bump_generation`] invalidates
//! every cache when a method table changes (a REPL redefinition, a prelude
//! augmentation, a new class). Multi candidates will hang off the same
//! method-table entries (a candidate list value) without changing call
//! sites.

use alloc::vec::Vec;

use crate::object::{kind, LF_ARRAY};
use crate::value::Value;
use crate::vm::{Vm, VmResult};

/// Class flag: a role.
pub const CF_ROLE: i32 = 1;
/// Class flag: composed (MRO and layout computed).
pub const CF_COMPOSED: i32 = 2;
/// Class flag: a `repr('MMIO')` class (ADR 0011): final, its registers are
/// accessors bound to MMIO offsets, [`cw::REPR`] holds its address.
pub const CF_MMIO: i32 = 4;

macro_rules! builtin_types {
    ($( $name:ident = $text:literal, [$($parent:ident),*], [$($role:ident),*]; )*) => {
        /// Builtin types, created by the VM at start-up.
        #[derive(Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        #[allow(missing_docs, non_camel_case_types)]
        pub enum Bt { $( $name, )* }

        /// Number of builtin types.
        pub const BT_COUNT: usize = [$( Bt::$name, )*].len();

        impl Bt {
            /// Every builtin type, in creation order (parents first).
            pub const ALL: &'static [Bt] = &[$( Bt::$name, )*];

            /// The Raku name.
            pub const fn name(self) -> &'static str {
                match self { $( Bt::$name => $text, )* }
            }

            /// Parent classes.
            pub fn parents(self) -> &'static [Bt] {
                match self { $( Bt::$name => &[$( Bt::$parent ),*], )* }
            }

            /// Roles.
            pub fn roles(self) -> &'static [Bt] {
                match self { $( Bt::$name => &[$( Bt::$role ),*], )* }
            }
        }
    };
}

builtin_types! {
    Mu = "Mu", [], [];
    Any = "Any", [Mu], [];
    // roles (descriptors flagged CF_ROLE)
    Numeric = "Numeric", [], [];
    Real = "Real", [], [];
    Stringy = "Stringy", [], [];
    Positional = "Positional", [], [];
    Associative = "Associative", [], [];
    Iterable = "Iterable", [], [];
    Callable = "Callable", [], [];
    Cool = "Cool", [Any], [];
    Int = "Int", [Cool], [Real, Numeric];
    Num = "Num", [Cool], [Real, Numeric];
    Str = "Str", [Cool], [Stringy];
    Bool = "Bool", [Int], [];
    Nil = "Nil", [Cool], [];
    List = "List", [Cool], [Positional, Iterable];
    Array = "Array", [List], [];
    Seq = "Seq", [Cool], [Iterable];
    Slip = "Slip", [List], [];
    Map = "Map", [Cool], [Associative, Iterable];
    Hash = "Hash", [Map], [];
    Pair = "Pair", [Any], [Associative];
    Range = "Range", [Cool], [Positional, Iterable];
    Code = "Code", [Any], [Callable];
    Block = "Block", [Code], [];
    Routine = "Routine", [Block], [];
    Sub = "Sub", [Routine], [];
    Method = "Method", [Routine], [];
    WhateverCode = "WhateverCode", [Code], [];
    Whatever = "Whatever", [Any], [];
    Order = "Order", [Int], [];
    Iterator = "Iterator", [Any], [];
    IterationEnd = "IterationEnd", [Mu], [];
    Scalar = "Scalar", [Any], [];
    Failure = "Failure", [Nil], [];
    Promise = "Promise", [Any], [];
    PromiseStatus = "PromiseStatus", [Int], [];
    Exception = "Exception", [Any], [];
    X_AdHoc = "X::AdHoc", [Exception], [];
    X_Numeric_Overflow = "X::Numeric::Overflow", [Exception], [];
    X_Numeric_DivideByZero = "X::Numeric::DivideByZero", [Exception], [];
    X_Str_Numeric = "X::Str::Numeric", [Exception], [];
    X_TypeCheck = "X::TypeCheck", [Exception], [];
    X_TypeCheck_Binding = "X::TypeCheck::Binding", [X_TypeCheck], [];
    X_TypeCheck_Assignment = "X::TypeCheck::Assignment", [X_TypeCheck], [];
    X_Method_NotFound = "X::Method::NotFound", [Exception], [];
    X_OutOfRange = "X::OutOfRange", [Exception], [];
    X_Cannot_Empty = "X::Cannot::Empty", [Exception], [];
    X_Assignment_RO = "X::Assignment::RO", [Exception], [];
    X_Undeclared = "X::Undeclared", [Exception], [];
    X_Multi_NoMatch = "X::Multi::NoMatch", [Exception], [];
    X_ControlFlow = "X::ControlFlow", [Exception], [];
    X_OutOfMemory = "X::OutOfMemory", [Exception], [];
    X_NYI = "X::NYI", [Exception], [];
    X_Parameter = "X::Parameter", [Exception], [];
    X_Syntax = "X::Syntax", [Exception], [];
    X_Cannot_Lazy = "X::Cannot::Lazy", [Exception], [];
    X_Seq_Consumed = "X::Seq::Consumed", [Exception], [];
    X_Promise_Vowed = "X::Promise::Vowed", [Exception], [];
    X_Promise_CauseOnlyValidOnBroken = "X::Promise::CauseOnlyValidOnBroken", [Exception], [];
    X_MMIO = "X::MMIO", [Exception], [];
    Instant = "Instant", [Cool], [Real, Numeric];
    Duration = "Duration", [Cool], [Real, Numeric];
}

impl Bt {
    /// True for the builtin roles.
    pub fn is_role(self) -> bool {
        matches!(
            self,
            Bt::Numeric
                | Bt::Real
                | Bt::Stringy
                | Bt::Positional
                | Bt::Associative
                | Bt::Iterable
                | Bt::Callable
        )
    }

    /// True for builtin exception classes whose instances carry a
    /// `message` attribute (all of them except `Exception` and `X::AdHoc`).
    pub fn has_message_attr(self) -> bool {
        (self as u8) > (Bt::X_AdHoc as u8)
    }
}

/// Class descriptor word indices.
pub mod cw {
    #![allow(missing_docs)]
    pub const NAME: usize = 0;
    pub const PARENTS: usize = 1;
    pub const METHODS: usize = 2;
    pub const ATTRS: usize = 3;
    pub const MRO: usize = 4;
    pub const LAYOUT: usize = 5;
    pub const ROLES: usize = 6;
    pub const INFO: usize = 7;
    pub const REPR: usize = 8;
    pub const WORDS: usize = 9;
}

impl Vm {
    /// The type object of a builtin type.
    #[inline]
    pub fn type_object(&self, bt: Bt) -> Value {
        Value(self.classes[bt as usize].0 | crate::value::U_BIT)
    }

    /// The class descriptor (no U flag) of a builtin type.
    #[inline]
    pub fn class_ref(&self, bt: Bt) -> Value {
        self.classes[bt as usize]
    }

    /// The class of any value (a descriptor, without the U flag).
    pub fn class_of(&self, v: Value) -> Value {
        let bt = if v.is_small_int() {
            Bt::Int
        } else if v.is_heap() {
            if v.is_type_object() {
                return v.decont().with_u(false);
            }
            match self.heap.header(v.heap_ref()).kind() {
                kind::STR => Bt::Str,
                kind::NUM => Bt::Num,
                kind::INT => Bt::Int,
                kind::LIST => {
                    let f = self.heap.header(v.heap_ref()).flags();
                    if f & LF_ARRAY != 0 {
                        Bt::Array
                    } else if f & crate::object::LF_SEQ != 0 {
                        Bt::Seq
                    } else {
                        Bt::List
                    }
                }
                kind::HASH => {
                    if self.heap.header(v.heap_ref()).flags() & crate::object::HF_MAP != 0 {
                        Bt::Map
                    } else {
                        Bt::Hash
                    }
                }
                kind::PAIR => Bt::Pair,
                kind::RANGE => Bt::Range,
                kind::CLOSURE => return self.code_class(self.field(v, 0)),
                kind::INSTANCE | kind::ENUM => return self.field(v, 0),
                kind::CLASS => return v.decont(),
                kind::FAILURE => Bt::Failure,
                kind::SLIP => Bt::Slip,
                kind::NATIVE => Bt::Sub,
                kind::ITER => Bt::Iterator,
                kind::BOX => Bt::Scalar,
                kind::PROMISE => Bt::Promise,
                kind::INSTANT => {
                    if self.heap.header(v.heap_ref()).flags() & crate::object::TF_DURATION != 0 {
                        Bt::Duration
                    } else {
                        Bt::Instant
                    }
                }
                _ => Bt::Mu,
            }
        } else if v.is_image() {
            match self.image_kind(v) {
                bytecode::image::kind::STR => Bt::Str,
                bytecode::image::kind::NUM => Bt::Num,
                bytecode::image::kind::INT => Bt::Int,
                bytecode::image::kind::CODE => return self.code_class(v),
                // Image containers (ADR 0016 D3): immutable, so an
                // `ARRAY`/`HASH`-flagged one reached without its heap copy
                // (only a hand-made image) is a List or Map.
                bytecode::image::kind::LIST => {
                    if self.list_flags(v) & crate::object::LF_SEQ != 0 {
                        Bt::Seq
                    } else {
                        Bt::List
                    }
                }
                bytecode::image::kind::MAP => Bt::Map,
                bytecode::image::kind::PAIR => Bt::Pair,
                _ => Bt::Mu,
            }
        } else {
            match v {
                Value::TRUE | Value::FALSE => Bt::Bool,
                Value::EMPTY_SLIP => Bt::Slip,
                _ => Bt::Nil,
            }
        };
        self.classes[bt as usize]
    }

    fn code_class(&self, code: Value) -> Value {
        let flags = self.code_view(code).map(|c| c.1.flags()).unwrap_or(0);
        use bytecode::image::code as c;
        let bt = if flags & c::F_METHOD != 0 {
            Bt::Method
        } else if flags & c::F_WHATEVER != 0 {
            Bt::WhateverCode
        } else if flags & c::F_ROUTINE != 0 {
            Bt::Sub
        } else {
            Bt::Block
        };
        self.classes[bt as usize]
    }

    /// The builtin type id of a class descriptor, if it is one.
    pub fn class_bt(&self, cls: Value) -> Option<Bt> {
        let info = self.field(cls, cw::INFO).as_int();
        let id = info & 0xFF;
        if id < BT_COUNT as i32 {
            Some(Bt::ALL[id as usize])
        } else {
            None
        }
    }

    /// True if `v`'s class is the builtin `bt` (exactly).
    #[inline]
    pub fn is_bt(&self, v: Value, bt: Bt) -> bool {
        self.class_of(v).same(self.classes[bt as usize])
    }

    /// The class's name.
    pub fn class_name(&self, cls: Value) -> &str {
        self.str_of(self.field(cls.decont(), cw::NAME))
    }

    /// Creates a class (or role) descriptor; returns it without the U flag.
    pub fn new_class(&mut self, name: Value, bt: i32, flags: i32) -> VmResult<Value> {
        let mark = self.heap.save();
        self.root(name.0)?;
        let r = self.new_class_inner(name, bt, flags);
        self.heap.restore(mark);
        r
    }

    fn new_class_inner(&mut self, name: Value, bt: i32, flags: i32) -> VmResult<Value> {
        let c = Value::from_ref(self.alloc_obj(kind::CLASS, 0, cw::WORDS)?);
        self.root(c.0)?;
        self.set_field(c, cw::NAME, name);
        self.set_field(c, cw::INFO, Value::int((bt & 0xFF) | flags << 8));
        self.set_field(c, cw::REPR, Value::EMPTY);
        for w in [cw::PARENTS, cw::ATTRS, cw::MRO, cw::LAYOUT, cw::ROLES] {
            let l = self.new_list_cap(LF_ARRAY, 2)?;
            self.set_field(c, w, l);
        }
        let m = self.new_hash(8)?;
        self.set_field(c, cw::METHODS, m);
        Ok(c)
    }

    /// Class flags (`CF_*`).
    pub fn class_flags(&self, cls: Value) -> i32 {
        self.field(cls.decont(), cw::INFO).as_int() >> 8
    }

    /// Sets class flags.
    pub fn set_class_flags(&mut self, cls: Value, flags: i32) {
        let info = self.field(cls.decont(), cw::INFO).as_int();
        self.set_field(
            cls.decont(),
            cw::INFO,
            Value::int((info & 0xFF) | flags << 8),
        );
    }

    /// Adds (or replaces) a method; invalidates inline caches.
    pub fn add_method(&mut self, cls: Value, name: Value, code: Value) -> VmResult<()> {
        let m = self.field(cls.decont(), cw::METHODS);
        self.hash_set(m, name, code)?;
        self.bump_generation();
        Ok(())
    }

    /// Looks a method up along the MRO (and done roles).
    pub fn find_method(&self, cls: Value, name: &[u8]) -> Option<Value> {
        let cls = cls.decont().with_u(false);
        let mro = self.field(cls, cw::MRO);
        let n = self.list_len(mro);
        if n == 0 {
            // Not composed yet: the class itself only.
            return self.hash_get(self.field(cls, cw::METHODS), name);
        }
        for i in 0..n {
            let c = self.list_get(mro, i);
            if let Some(m) = self.hash_get(self.field(c, cw::METHODS), name) {
                return Some(m);
            }
        }
        None
    }

    /// True if class `cls` is `target` or inherits from it or does it (as
    /// a role).
    pub fn class_isa(&self, cls: Value, target: Value) -> bool {
        let cls = cls.decont().with_u(false);
        let target = target.decont().with_u(false);
        if cls.same(target) || target.same(self.classes[Bt::Mu as usize]) {
            return true;
        }
        let mro = self.field(cls, cw::MRO);
        for i in 0..self.list_len(mro) {
            let c = self.list_get(mro, i);
            if c.same(target) {
                return true;
            }
            let roles = self.field(c, cw::ROLES);
            for j in 0..self.list_len(roles) {
                if self.list_get(roles, j).same(target) {
                    return true;
                }
            }
        }
        false
    }

    /// Type check: does the value `v` match the type object `ty`?
    pub fn type_matches(&self, v: Value, ty: Value) -> bool {
        if self.heap_kind(ty.with_u(false)) != kind::CLASS {
            return false;
        }
        if self.is_failure(v) && !ty.with_u(false).same(self.classes[Bt::Failure as usize]) {
            // A Failure only matches Failure (and its parents Nil/Mu ...).
            return self.class_isa(self.classes[Bt::Failure as usize], ty);
        }
        self.class_isa(self.class_of(v), ty)
    }

    /// Computes the MRO (C3) and instance layout of a class and copies in
    /// the methods and attributes of the roles it does.
    pub fn compose(&mut self, cls: Value) -> VmResult<()> {
        let cls = cls.decont().with_u(false);
        let mark = self.heap.save();
        self.root(cls.0)?;
        let r = self.compose_inner(cls);
        self.heap.restore(mark);
        self.bump_generation();
        r
    }

    fn compose_inner(&mut self, cls: Value) -> VmResult<()> {
        // Roles: copy methods not defined by the class, append attributes.
        let roles = self.field(cls, cw::ROLES);
        for i in 0..self.list_len(roles) {
            let role = self.list_get(roles, i);
            let rm = self.field(role, cw::METHODS);
            let cm = self.field(cls, cw::METHODS);
            for s in 0..self.hash_used(rm) {
                let (k, v) = self.hash_slot(rm, s);
                if k.is_empty() || self.hash_exists(cm, self.str_bytes(k)) {
                    continue;
                }
                self.hash_set(cm, k, v)?;
            }
            let ra = self.field(role, cw::ATTRS);
            let ca = self.field(cls, cw::ATTRS);
            for j in 0..self.list_len(ra) {
                let a = self.list_get(ra, j);
                self.list_push(ca, a)?;
            }
            // Roles a role does are done by the class too.
            let rr = self.field(role, cw::ROLES);
            for j in 0..self.list_len(rr) {
                let x = self.list_get(rr, j);
                let roles_now = self.field(cls, cw::ROLES);
                self.list_push(roles_now, x)?;
            }
        }
        // MRO by C3 linearisation.
        let mro = self.c3(cls)?;
        let l = self.new_list_from(LF_ARRAY, &mro)?;
        self.set_field(cls, cw::MRO, l);
        // Layout: attributes from the least derived class first.
        let layout = self.new_list_cap(LF_ARRAY, 4)?;
        self.root(layout.0)?;
        for c in mro.iter().rev() {
            let attrs = self.field(*c, cw::ATTRS);
            for j in 0..self.list_len(attrs) {
                let d = self.list_get(attrs, j);
                let name = self.list_get(d, 0);
                self.list_push(layout, name)?;
            }
        }
        self.set_field(cls, cw::LAYOUT, layout);
        let f = self.class_flags(cls);
        self.set_class_flags(cls, f | CF_COMPOSED);
        Ok(())
    }

    fn c3(&mut self, cls: Value) -> VmResult<Vec<Value>> {
        let parents = self.list_items(self.field(cls, cw::PARENTS));
        let mut seqs: Vec<Vec<Value>> = Vec::new();
        for p in &parents {
            let pm = self.field(*p, cw::MRO);
            let mut v = self.list_items(pm);
            if v.is_empty() {
                v.push(*p);
            }
            seqs.push(v);
        }
        seqs.push(parents.clone());
        let mut out = alloc::vec![cls];
        loop {
            seqs.retain(|s| !s.is_empty());
            if seqs.is_empty() {
                return Ok(out);
            }
            let mut pick = None;
            for s in &seqs {
                let cand = s[0];
                let in_tail = seqs.iter().any(|t| t[1..].iter().any(|x| x.same(cand)));
                if !in_tail {
                    pick = Some(cand);
                    break;
                }
            }
            let Some(c) = pick else {
                return Err(self.die_str("Could not compute a C3 method resolution order"));
            };
            out.push(c);
            for s in seqs.iter_mut() {
                if s[0].same(c) {
                    s.remove(0);
                }
            }
        }
    }

    /// Slot index of attribute `name` (with sigil) in instances of `cls`.
    pub fn attr_slot(&self, cls: Value, name: &[u8]) -> Option<usize> {
        let layout = self.field(cls.decont().with_u(false), cw::LAYOUT);
        (0..self.list_len(layout)).find(|&i| self.str_bytes(self.list_get(layout, i)) == name)
    }

    /// Finds the descriptor of attribute `name` along the MRO.
    pub fn attr_desc(&self, cls: Value, name: &[u8]) -> Option<Value> {
        let mro = self.field(cls.decont().with_u(false), cw::MRO);
        for i in 0..self.list_len(mro) {
            let attrs = self.field(self.list_get(mro, i), cw::ATTRS);
            for j in 0..self.list_len(attrs) {
                let d = self.list_get(attrs, j);
                if self.str_bytes(self.list_get(d, 0)) == name {
                    return Some(d);
                }
            }
        }
        None
    }

    /// A new instance of `cls` with every slot EMPTY.
    pub fn new_instance(&mut self, cls: Value) -> VmResult<Value> {
        let cls = cls.decont().with_u(false);
        let n = self.list_len(self.field(cls, cw::LAYOUT));
        let mark = self.heap.save();
        self.root(cls.0)?;
        let r = self.alloc_obj(kind::INSTANCE, 0, n + 1);
        self.heap.restore(mark);
        let r = Value::from_ref(r?);
        self.set_field(r, 0, cls);
        Ok(r)
    }

    /// Invalidates every inline cache.
    #[inline]
    pub fn bump_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }
}

impl Value {
    /// This value with the U flag set or cleared (heap references only).
    #[inline]
    pub const fn with_u(self, on: bool) -> Value {
        if !self.is_heap() {
            self
        } else if on {
            Value(self.0 | crate::value::U_BIT)
        } else {
            Value(self.0 & !crate::value::U_BIT)
        }
    }
}

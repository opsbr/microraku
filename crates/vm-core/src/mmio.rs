//! Native-type store coercion and `repr('MMIO')` (ADR 0011).
//!
//! * [`Vm::native_store`] is the single place that decides what a store
//!   into a native container (`my uint8 $x`, `has int16 $.v`, a native
//!   parameter, an MMIO register) keeps: integer natives wrap two's
//!   complement to their width, `num32` rounds through `f32`, anything that
//!   cannot be stored throws. `NCOERCE`, `bless` and MMIO writes call it.
//! * MMIO classes are classes flagged [`CF_MMIO`]: the descriptor word
//!   [`cw::REPR`] holds the block's address (`is address`), and instances
//!   hold theirs in their only attribute, `$!address`. A register access is
//!   [`Vm::mmio_access`]: exactly one `hal::Mmio` call, whose result the
//!   board's HAL decides (allow-list or simulated map). Static accesses
//!   come from `MMIOREAD`/`MMIOWRITE`; dynamic ones (`$obj.cpuid` where the
//!   compiler did not know the class) from bound natives, one NATIVE object
//!   per accessor carrying the register's offset and name
//!   ([`Args::callee`]).

use alloc::string::String;

use bytecode::op::{native, MMIO_SIGNED};
use hal::{Hal, HalError};

use crate::class::{cw, Bt, CF_COMPOSED, CF_MMIO, CF_ROLE};
use crate::native::{Args, Ctl, Native};
use crate::object::kind;
use crate::value::Value;
use crate::vm::{Vm, VmResult};

/// Bound-native data flag: the register is an `int32` view.
const RF_SIGNED: i32 = MMIO_SIGNED as i32;
/// Bound-native data flag: the register has a setter (`is rw`).
const RF_RW: i32 = 2;

/// `i` stored into an integer native of type `code`: two's complement
/// wraparound to the width (`int64` keeps every `i64`).
#[inline]
pub fn wrap_int(code: u8, i: i64) -> i64 {
    match code {
        native::INT8 => i as i8 as i64,
        native::INT16 => i as i16 as i64,
        native::INT32 => i as i32 as i64,
        native::UINT8 => i as u8 as i64,
        native::UINT16 => i as u16 as i64,
        native::UINT32 => i as u32 as i64,
        _ => i,
    }
}

impl Vm {
    // ---- native types ----------------------------------------------------------

    /// The value a store of `v` into a native container of type `code`
    /// keeps (ADR 0011): an Int, Bool or Int-valued enum wraps for integer
    /// natives; a Num is kept (`num64`) or rounded through `f32`
    /// (`num32`). Anything else throws: Nil and type objects (natives
    /// have no undefined value), a Num into an integer native, an Int into
    /// a num native, Str and other objects (`X::TypeCheck::Assignment`
    /// naming the container `name`, a Str or EMPTY); a Failure throws its
    /// exception. May allocate (a boxed Int or a rounded Num).
    pub fn native_store(&mut self, code: u8, v: Value, name: Value) -> VmResult<Value> {
        if native::is_num(code) {
            if let Some(f) = self.num_of(v) {
                if code == native::NUM32 {
                    let g = f as f32 as f64;
                    if g.to_bits() != f.to_bits() && !(g.is_nan() && f.is_nan()) {
                        return self.new_num(g);
                    }
                }
                return Ok(v);
            }
        } else {
            let i = if v.is_small_int() {
                // The common case: no change, no allocation.
                let i = v.as_int() as i64;
                if wrap_int(code, i) == i {
                    return Ok(v);
                }
                Some(i)
            } else if v == Value::TRUE || v == Value::FALSE {
                Some((v == Value::TRUE) as i64)
            } else if self.heap_kind(v) == kind::ENUM && self.field(v, 2).is_small_int() {
                // Order and PromiseStatus values (`Less` is -1).
                Some(self.field(v, 2).as_int() as i64)
            } else {
                self.boxed_int_of(v)
            };
            if let Some(i) = i {
                return self.int_result(wrap_int(code, i));
            }
        }
        Err(self.native_store_error(code, v, name))
    }

    #[inline(never)]
    fn native_store_error(&mut self, code: u8, v: Value, name: Value) -> Ctl {
        if self.is_failure(v) {
            self.failure_handle(v);
            return Ctl::Throw(self.field(v, 0));
        }
        if !self.defined(v) {
            // Rakudo's message.
            let mut m = String::from("Cannot unbox a type object (");
            m.push_str(self.class_name(self.class_of(v)));
            m.push_str(") to ");
            m.push_str(match code {
                native::NUM32 | native::NUM64 => "a num.",
                native::UINT8 | native::UINT16 | native::UINT32 => "an unsigned int.",
                _ => "int.",
            });
            return self.throw_bt(Bt::X_TypeCheck_Assignment, &m);
        }
        let mut m = String::from("Type check failed in assignment to ");
        if self.is_str(name) {
            m.push_str(self.str_of(name));
        } else {
            m.push_str("a native");
        }
        m.push_str("; expected ");
        m.push_str(native::name(code));
        m.push_str(" but got ");
        m.push_str(self.class_name(self.class_of(v)));
        let shown = self.format(v, crate::fmt::Mode::Raku).unwrap_or_default();
        m.push_str(" (");
        m.push_str(&shown);
        m.push(')');
        self.throw_bt(Bt::X_TypeCheck_Assignment, &m)
    }

    // ---- MMIO ------------------------------------------------------------------

    /// True for an MMIO class (descriptor or type object).
    pub fn is_mmio_class(&self, cls: Value) -> bool {
        self.heap_kind(cls.with_u(false)) == kind::CLASS && self.class_flags(cls) & CF_MMIO != 0
    }

    /// One register access (ADR 0011): `inv` an MMIO type object (with
    /// `is address`) or instance, `offset` the register's byte offset,
    /// `reg` its name (`"SIO.cpuid"`, which must name `inv`'s class),
    /// `write` the value to write (already a `uint32`/`int32` Int) or `None`
    /// to read. Makes exactly one `hal.mmio_read32`/`mmio_write32` call;
    /// a read returns the register as an Int (sign-extended for `int32`),
    /// a write returns `Nil`. Every failure is an `X::MMIO`.
    pub fn mmio_access(
        &mut self,
        hal: &mut dyn Hal,
        inv: Value,
        offset: u32,
        reg: Value,
        signed: bool,
        write: Option<u32>,
    ) -> VmResult<Value> {
        let base = self.mmio_base(inv, reg, write.is_some())?;
        let Some(addr) = base.checked_add(offset) else {
            return Err(self.mmio_error(
                reg,
                None,
                write.is_some(),
                "the address is past 0xFFFFFFFF",
            ));
        };
        match write {
            Some(w) => match hal.mmio_write32(addr, w) {
                Ok(()) => Ok(Value::NIL),
                Err(e) => Err(self.mmio_hal_error(reg, addr, true, e)),
            },
            None => match hal.mmio_read32(addr) {
                Ok(x) => {
                    let i = if signed { x as i32 as i64 } else { x as i64 };
                    self.int_result(i)
                }
                Err(e) => Err(self.mmio_hal_error(reg, addr, false, e)),
            },
        }
    }

    /// The base address of an MMIO type object (its `is address`) or
    /// instance (its `$!address`).
    ///
    /// The register belongs to the invocant's class: a static access names
    /// a register of the class the compiler resolved the invocant to (its
    /// type object, or `self` in its own methods), and a bound native sits
    /// in that class's method table; MMIO classes are final, do no roles,
    /// and methods cannot be borrowed onto other invocants, so no other
    /// class's object reaches either. Only "is it MMIO at all" is checked
    /// here, on every access.
    #[inline]
    fn mmio_base(&mut self, inv: Value, reg: Value, write: bool) -> VmResult<u32> {
        let cls = self.class_of(inv);
        if self.heap_kind(cls) != kind::CLASS || self.class_flags(cls) & CF_MMIO == 0 {
            let name = self.class_name(cls);
            let mut m = String::from("the invocant is ");
            m.push_str(if inv.is_type_object() {
                "the type object "
            } else if name.starts_with(['A', 'E', 'I', 'O', 'U']) {
                "an "
            } else {
                "a "
            });
            m.push_str(name);
            m.push_str(", not an MMIO class or instance");
            return Err(self.mmio_error(reg, None, write, &m));
        }
        if inv.is_type_object() {
            let a = self.field(cls, cw::REPR);
            if !a.is_small_int() {
                let mut m = String::from(self.class_name(cls));
                m.push_str(" has no address (declare it with 'is address(...)', or create an instance with ");
                m.push_str(self.class_name(cls));
                m.push_str(".new(address => ...))");
                return Err(self.mmio_error(reg, None, write, &m));
            }
            return Ok((a.as_int() as u32) << 2);
        }
        match self.mmio_instance_address(inv) {
            Some(a) => Ok(a as u32),
            None => Err(self.mmio_error(reg, None, write, "the object has no valid address")),
        }
    }

    /// The `$!address` of an MMIO instance, when it is a valid one (an Int,
    /// 4-byte aligned, below 2**32); `None` for anything else, including a
    /// value that is not an instance with that slot.
    fn mmio_instance_address(&self, inv: Value) -> Option<i64> {
        if self.heap_kind(inv) != kind::INSTANCE || self.heap.payload_words(inv.heap_ref()) < 2 {
            return None;
        }
        self.int_of(self.field(inv, 1))
            .filter(|a| (0..=0xFFFF_FFFC).contains(a) && a % 4 == 0)
    }

    /// A new instance of the MMIO class `cls` (ADR 0011): `.new` (with
    /// `default` the class's `is address`) and `.clone` of an instance
    /// (`default` its address) both come here, so `:address` is checked
    /// the same way. Registers are never written; any other named argument
    /// dies, since silently ignoring `Uart.new(dr => 5)` would look like a
    /// write. `what` is the method (`new`, `clone`) for messages.
    pub fn mmio_instance(
        &mut self,
        args: &Args,
        cls: Value,
        default: Option<i64>,
        what: &str,
    ) -> VmResult<Value> {
        let mut addr = None;
        for j in 0..args.named_len(self) {
            let (k, v) = args.named_at(self, j);
            if k.is_empty() {
                continue;
            }
            if self.str_bytes(k) != b"address" {
                let mut m = String::from(self.class_name(cls));
                m.push('.');
                m.push_str(what);
                m.push_str(": MMIO classes take only :address (registers are written by assignment), not :");
                m.push_str(self.str_of(k));
                return Err(self.die_str(&m));
            }
            addr = Some(v);
        }
        let a = match addr {
            Some(v) => self.int_of(v.decont()),
            None => default,
        };
        let Some(a) = a.filter(|a| (0..=0xFFFF_FFFC).contains(a) && a % 4 == 0) else {
            let mut m = String::from(self.class_name(cls));
            m.push('.');
            m.push_str(what);
            m.push_str(" needs :address, a 4-byte aligned Int below 2**32");
            if addr.is_none() {
                m.push_str(" (the class has no 'is address')");
            }
            return Err(self.throw_bt(Bt::X_MMIO, &m));
        };
        let inst = self.new_instance(cls)?;
        let mark = self.heap.save();
        self.root(inst.0)?;
        let av = self.int_result(a);
        self.heap.restore(mark);
        self.set_field(inst, 1, av?);
        Ok(inst)
    }

    /// `.clone` of an MMIO instance: a new instance at the same address,
    /// or at a checked `:address` (see [`mmio_instance`](Self::mmio_instance)).
    pub fn mmio_clone(&mut self, args: &Args, inst: Value) -> VmResult<Value> {
        let cls = self.class_of(inst);
        let a = self.mmio_instance_address(inst);
        self.mmio_instance(args, cls, a, "clone")
    }

    fn mmio_hal_error(&mut self, reg: Value, addr: u32, write: bool, e: HalError) -> Ctl {
        let why = match e {
            HalError::BadAddress => {
                "no register at this address on this board (not in its MMIO allow-list)"
            }
            HalError::AccessDenied if write => "this board does not allow writing this register",
            HalError::AccessDenied => "this board does not allow reading this register",
            HalError::Misaligned => "the address is not 4-byte aligned",
            HalError::Unsupported => {
                "no MMIO access here (this board has none, and compile-time code such as constant and BEGIN never has it)"
            }
            other => other.as_str(),
        };
        self.mmio_error(reg, Some(addr), write, why)
    }

    /// An `X::MMIO`: `Cannot read SIO.cpuid at 0xD0000000: <why>`.
    #[inline(never)]
    fn mmio_error(&mut self, reg: Value, addr: Option<u32>, write: bool, why: &str) -> Ctl {
        let mut m = String::from(if write {
            "Cannot write "
        } else {
            "Cannot read "
        });
        m.push_str(self.str_of(reg));
        if let Some(a) = addr {
            m.push_str(" at ");
            push_hex32(&mut m, a);
        }
        m.push_str(": ");
        m.push_str(why);
        let e = match self.new_exception(Bt::X_MMIO, &m) {
            Ok(e) => e,
            Err(c) => return c,
        };
        let mark = self.heap.save();
        self.heap.push(e.0);
        let addr_v = match addr {
            Some(a) => self.int_result(a as i64),
            None => Ok(self.type_object(Bt::Int)),
        };
        if let Ok(a) = addr_v {
            self.set_field(e, 2, reg);
            self.set_field(e, 3, a);
            let access = if write { "write" } else { "read" };
            if let Ok(s) = self.new_str(access) {
                self.set_field(e, 4, s);
            }
        }
        self.heap.restore(mark);
        Ctl::Throw(e)
    }
}

/// Appends `0x` and 8 upper-case hex digits.
pub fn push_hex32(out: &mut String, v: u32) {
    out.push_str("0x");
    for i in (0..8).rev() {
        let d = (v >> (i * 4)) & 0xF;
        out.push(char::from_digit(d, 16).unwrap_or('0').to_ascii_uppercase());
    }
}

// ---- natives ------------------------------------------------------------------

/// Registers the MMIO natives and the `X::MMIO` accessors
/// (`builtins::install` calls it last).
pub fn install(vm: &mut Vm) {
    static SUBS: &[Native] = &[
        Native::new("__mmio-class", mmio_class),
        Native::new("__mmio-register", mmio_register),
        Native::new("__mmio-get", mmio_get),
        Native::new("__mmio-set", mmio_set),
    ];
    vm.register_subs(SUBS);
    static X_MMIO: &[Native] = &[
        Native::new("register", x_mmio_register),
        Native::new("address", x_mmio_address),
        Native::new("access", x_mmio_access),
    ];
    vm.register_methods(Bt::X_MMIO, X_MMIO);
}

/// `&__mmio-class(class, address)`: flags an MMIO class, stores its
/// address (or none for Nil) and gives it the `$.address` attribute.
fn mmio_class(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let cls = a.pos(vm, 0).with_u(false);
    // Only a user class being declared (the compiler's call, before the
    // class is composed): a builtin, a role, a composed or an already MMIO
    // class would get a `$!address` slot its instances do not have.
    if vm.heap_kind(cls) != kind::CLASS
        || vm.classes.contains(&cls)
        || vm.class_flags(cls) & (CF_ROLE | CF_COMPOSED | CF_MMIO) != 0
    {
        return Err(vm.die_str("internal error: __mmio-class needs a class being declared"));
    }
    let addr = a.pos(vm, 1);
    let repr = match vm.int_of(addr) {
        Some(x) if (0..=0xFFFF_FFFC).contains(&x) && x % 4 == 0 => Value::int((x >> 2) as i32),
        _ => Value::EMPTY,
    };
    vm.set_field(cls, cw::REPR, repr);
    let f = vm.class_flags(cls);
    vm.set_class_flags(cls, f | CF_MMIO);
    let name = vm.new_str("$address")?;
    let mark = vm.heap.save();
    vm.root(name.0)?;
    let ty = vm.type_object(Bt::Int);
    let r = vm
        .new_list_from(0, &[name, Value::TRUE, Value::EMPTY, ty, Value::NIL])
        .and_then(|d| {
            vm.root(d.0)?;
            let attrs = vm.field(cls, cw::ATTRS);
            vm.list_push(attrs, d)
        });
    vm.heap.restore(mark);
    r?;
    // `.address`: the type object's `is address`, or the instance's.
    let getter = vm.global("&__mmio-get").unwrap_or(Value::NIL);
    let id = vm.field(getter, 0);
    let reg = qualified(vm, cls, "address")?;
    add_bound(vm, cls, "address", id, Value::int(-1), reg)?;
    Ok(Value::NIL)
}

/// `"Class.name"`.
fn qualified(vm: &mut Vm, cls: Value, name: &str) -> VmResult<Value> {
    let mut s = String::from(vm.class_name(cls));
    s.push('.');
    s.push_str(name);
    vm.new_string(s)
}

/// Adds method `name` to `cls`: a NATIVE `[id, data, reg]` bound to the
/// register `reg` (`data` = offset | flags << 16).
fn add_bound(
    vm: &mut Vm,
    cls: Value,
    name: &str,
    id: Value,
    data: Value,
    reg: Value,
) -> VmResult<()> {
    let mark = vm.heap.save();
    vm.root(reg.0)?;
    let r = (|| {
        let n = vm.alloc_obj(kind::NATIVE, 0, 3)?;
        let nv = Value::from_ref(n);
        vm.set_field(nv, 0, id);
        vm.set_field(nv, 1, data);
        vm.set_field(nv, 2, reg);
        vm.root(nv.0)?;
        let mname = vm.new_str(name)?;
        vm.root(mname.0)?;
        vm.add_method(cls, mname, nv)
    })();
    vm.heap.restore(mark);
    r
}

/// `&__mmio-register(class, name, offset, flags)`: the accessor (and with
/// flag 2, `is rw`, the setter `name=`) of a public register, as bound
/// natives sharing the getter's and setter's native entries.
fn mmio_register(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let cls = a.pos(vm, 0).with_u(false);
    let name = String::from(vm.str_of(a.pos(vm, 1)));
    let off = a.pos(vm, 2);
    let flags = a.pos(vm, 3);
    if vm.heap_kind(cls) != kind::CLASS || !off.is_small_int() || !flags.is_small_int() {
        return Err(vm.die_str("internal error: bad MMIO register"));
    }
    let data = Value::int(off.as_int() & 0xFFFF | (flags.as_int() & 0xFF) << 16);
    let reg = qualified(vm, cls, &name)?;
    let mark = vm.heap.save();
    vm.root(reg.0)?;
    let r = (|| {
        let get = vm.global("&__mmio-get").unwrap_or(Value::NIL);
        let id = vm.field(get, 0);
        add_bound(vm, cls, &name, id, data, reg)?;
        if flags.as_int() & RF_RW != 0 {
            let set = vm.global("&__mmio-set").unwrap_or(Value::NIL);
            let id = vm.field(set, 0);
            let mut setter = name.clone();
            setter.push('=');
            add_bound(vm, cls, &setter, id, data, reg)?;
        }
        Ok(())
    })();
    vm.heap.restore(mark);
    r.map(|_| Value::NIL)
}

/// The bound register of a call: `(offset, flags, name)`, or `None` when
/// called unbound (`&__mmio-get(...)` directly).
fn bound(vm: &Vm, a: &Args) -> Option<(i32, i32, Value)> {
    let c = a.callee();
    if vm.heap_kind(c) != kind::NATIVE || vm.heap.payload_words(c.heap_ref()) < 3 {
        return None;
    }
    let data = vm.field(c, 1);
    if !data.is_small_int() {
        return None;
    }
    Some((data.as_int(), data.as_int() >> 16, vm.field(c, 2)))
}

/// A register's getter (the dynamic path; `data` -1 is `.address`).
fn mmio_get(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let Some((data, flags, reg)) = bound(vm, a) else {
        return Err(vm.die_str("__mmio-get is an internal native"));
    };
    let inv = a.pos(vm, 0);
    if data == -1 {
        // `.address`: of an MMIO type object or instance only (the bound
        // native sits in an MMIO class's method table, but check anyway:
        // reading slot 1 of anything else would be type confusion).
        let cls = vm.class_of(inv);
        if !vm.is_mmio_class(cls)
            || (!inv.is_type_object()
                && (vm.heap_kind(inv) != kind::INSTANCE
                    || vm.heap.payload_words(inv.heap_ref()) < 2))
        {
            return Err(vm.die_str("internal error: .address of a non-MMIO object"));
        }
        if inv.is_type_object() {
            let w = vm.field(cls, cw::REPR);
            return if w.is_small_int() {
                vm.int_result(((w.as_int() as u32) << 2) as i64)
            } else {
                Ok(vm.type_object(Bt::Int))
            };
        }
        return Ok(vm.field(inv, 1));
    }
    vm.mmio_access(
        h,
        inv,
        (data & 0xFFFF) as u32,
        reg,
        flags & RF_SIGNED != 0,
        None,
    )
}

/// A register's setter: coerces like a `uint32` store, writes once, and
/// returns the value written (as `int32` for a signed register).
fn mmio_set(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let Some((data, flags, reg)) = bound(vm, a) else {
        return Err(vm.die_str("__mmio-set is an internal native"));
    };
    let inv = a.pos(vm, 0);
    let v = a.pos(vm, 1);
    mmio_write_value(
        vm,
        h,
        inv,
        (data & 0xFFFF) as u32,
        reg,
        flags & RF_SIGNED != 0,
        v,
    )
}

/// A write of `v` (any value) to a register: the `uint32` store coercion,
/// then the access; returns the value written. Shared by `MMIOWRITE`.
pub(crate) fn mmio_write_value(
    vm: &mut Vm,
    h: &mut dyn Hal,
    inv: Value,
    offset: u32,
    reg: Value,
    signed: bool,
    v: Value,
) -> VmResult<Value> {
    let w = vm.native_store(native::UINT32, v, reg)?;
    // A uint32 is at most 0xFFFF_FFFF: always readable back as i64.
    let bits = vm.int_of(w).unwrap_or(0) as u32;
    vm.mmio_access(h, inv, offset, reg, signed, Some(bits))?;
    if signed {
        vm.int_result(bits as i32 as i64)
    } else {
        vm.int_result(bits as i64)
    }
}

fn x_mmio_field(vm: &Vm, a: &Args, i: usize) -> Value {
    let e = a.pos(vm, 0);
    if vm.heap_kind(e) == kind::INSTANCE && vm.heap.payload_words(e.heap_ref()) > i {
        vm.field(e, i)
    } else {
        vm.type_object(Bt::Any)
    }
}

fn x_mmio_register(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    Ok(x_mmio_field(vm, a, 2))
}

fn x_mmio_address(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    Ok(x_mmio_field(vm, a, 3))
}

fn x_mmio_access(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    Ok(x_mmio_field(vm, a, 4))
}

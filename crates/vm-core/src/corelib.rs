//! Natives the object model and the compiler rely on: class construction
//! (`&__class-*`), `Mu.new`/`bless` with attribute defaults, the universal
//! `Mu` methods (`gist`, `Str`, `raku`, `WHAT`, `^name`, `defined`, ...),
//! `Exception` and `Failure` basics. The general library lives in the
//! `builtins` crate.

use alloc::string::String;
use hal::Hal;

use crate::class::{cw, Bt, CF_COMPOSED, CF_MMIO, CF_ROLE};
use crate::fmt::Mode;
use crate::interp::{
    cont_concat_l, cont_concat_r, cont_recall, cont_step, CONT_CONCAT_L, CONT_CONCAT_R,
    CONT_RECALL, CONT_STEP,
};
use crate::native::{Args, CallReq, Ctl, Native};
use crate::object::{kind, LF_ARRAY};
use crate::value::Value;
use crate::vm::{Vm, VmResult};

/// Continuation ids registered by [`install`] (in this order).
const CONT_BUILD: u16 = 2;
const CONT_TWEAK: u16 = 3;
const CONT_CALL_REQ_RESULT: u16 = 4;

/// Registers the core natives and continuations.
pub(crate) fn install(vm: &mut Vm) {
    // Continuation ids are fixed: keep this order in sync with the consts.
    assert_eq!(vm.register_cont(cont_concat_l), CONT_CONCAT_L);
    assert_eq!(vm.register_cont(cont_concat_r), CONT_CONCAT_R);
    assert_eq!(vm.register_cont(cont_build), CONT_BUILD);
    assert_eq!(vm.register_cont(cont_tweak), CONT_TWEAK);
    assert_eq!(vm.register_cont(cont_identity), CONT_CALL_REQ_RESULT);
    assert_eq!(vm.register_cont(cont_recall), CONT_RECALL);
    assert_eq!(vm.register_cont(cont_step), CONT_STEP);

    // Iteration and sink context of lazy lists (ADR 0008).
    static ITER: &[Native] = &[
        Native::lazy("__iter", iter_native),
        Native::lazy("__next", next_native),
        Native::lazy("__sink", sink_native),
    ];
    vm.register_subs(ITER);
    vm.wk.iter_native = vm.global("&__iter").unwrap_or(Value::EMPTY);
    vm.wk.sink_native = vm.global("&__sink").unwrap_or(Value::EMPTY);

    static CLASS: &[Native] = &[
        Native::new("__class-new", class_new),
        Native::new("__class-parent", class_parent),
        Native::new("__class-role", class_role),
        Native::new("__class-attr", class_attr),
        Native::new("__class-method", class_method),
        Native::new("__class-compose", class_compose),
        Native::new("__instance", instance_native),
    ];
    vm.register_subs(CLASS);

    static MU: &[Native] = &[
        Native::new("new", mu_new),
        Native::new("bless", mu_bless),
        // These read at most the first element of a lazy list (formatting asks
        // for what it prints through `Ctl::Reify`), so they take lazy lists
        // as they are.
        Native::lazy("gist", mu_gist),
        Native::lazy("Str", mu_str),
        Native::lazy("raku", mu_raku),
        Native::lazy("perl", mu_raku),
        Native::lazy("WHAT", mu_what),
        Native::lazy("^name", mu_name),
        Native::lazy("defined", mu_defined),
        Native::lazy("Bool", mu_bool),
        Native::lazy("so", mu_bool),
        Native::lazy("not", mu_not),
        Native::lazy("isa", mu_isa),
        Native::lazy("item", mu_item),
        Native::lazy("self", mu_self),
        Native::lazy("WHICH", mu_which),
        Native::new("sink", mu_sink),
        Native::new("can", mu_can),
        Native::new("^methods", mu_methods),
        Native::new("^parents", mu_parents),
        Native::new("^attributes", mu_attributes),
    ];
    vm.register_methods(Bt::Mu, MU);

    static EXCEPTION: &[Native] = &[
        Native::new("message", exc_message),
        Native::new("throw", exc_throw),
        Native::new("rethrow", exc_throw),
        Native::new("Str", exc_message),
    ];
    vm.register_methods(Bt::Exception, EXCEPTION);
    static X_ADHOC: &[Native] = &[Native::new("payload", adhoc_payload)];
    vm.register_methods(Bt::X_AdHoc, X_ADHOC);
    static FAILURE: &[Native] = &[
        Native::new("exception", failure_exception),
        Native::new("handled", failure_handled),
    ];
    vm.register_methods(Bt::Failure, FAILURE);
}

/// `&__iter($x)`: an iterator over what `for $x` iterates; a lazy Seq
/// nobody has read is consumed and streamed (`Vm::make_iter_consuming`).
/// The `ITER` instruction hands lazy lists to it.
fn iter_native(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    vm.make_iter_consuming(v)
}

/// `&__next($iterator)`: the next value, or `IterationEnd`.
fn next_native(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let it = a.pos(vm, 0);
    let v = vm.iter_next(it)?;
    Ok(if v.is_empty() {
        vm.type_object(Bt::IterationEnd)
    } else {
        v
    })
}

/// `&__sink($x)`: sink context for a lazy Seq or a Promise (the `SINK`
/// instruction hands them over); returns `$x`.
fn sink_native(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    crate::interp::sink_value(vm, v)?;
    Ok(v)
}

fn str_arg(vm: &Vm, args: &Args, i: usize) -> String {
    String::from(vm.str_of(args.pos(vm, i)))
}

// ---- class construction ------------------------------------------------------

/// `__class-new(name, is-role)`: a new class (or role) type object.
fn class_new(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let name = args.pos(vm, 0);
    let role = vm.truthy(args.pos(vm, 1));
    let c = vm.new_class(name, -1, if role { CF_ROLE } else { 0 })?;
    vm.bump_generation();
    Ok(c.with_u(true))
}

fn class_arg(vm: &mut Vm, v: Value) -> VmResult<Value> {
    let c = v.with_u(false);
    if vm.heap_kind(c) != kind::CLASS {
        return Err(vm.die_str("internal error: not a class"));
    }
    Ok(c)
}

/// `__class-parent(class, parent)`
fn class_parent(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let c = class_arg(vm, args.pos(vm, 0))?;
    let p = class_arg(vm, args.pos(vm, 1))?;
    if vm.class_flags(p) & CF_ROLE != 0 {
        return class_role(vm, _h, args);
    }
    if vm.class_flags(p) & CF_MMIO != 0 {
        // MMIO classes are final (ADR 0011); the parent may come from
        // another image, so this is checked at run time too.
        let mut m = String::from(vm.class_name(c));
        m.push_str(" cannot inherit from ");
        m.push_str(vm.class_name(p));
        m.push_str(": MMIO classes are final");
        return Err(vm.die_str(&m));
    }
    let parents = vm.field(c, cw::PARENTS);
    vm.list_push(parents, p)?;
    Ok(Value::NIL)
}

/// `__class-role(class, role)`
fn class_role(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let c = class_arg(vm, args.pos(vm, 0))?;
    let r = class_arg(vm, args.pos(vm, 1))?;
    let roles = vm.field(c, cw::ROLES);
    vm.list_push(roles, r)?;
    Ok(Value::NIL)
}

/// `__class-attr(class, name, public, default, type, native)`: `native` is
/// the native type code of a native attribute (ADR 0011), else Nil.
fn class_attr(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let c = class_arg(vm, args.pos(vm, 0))?;
    let name = args.pos(vm, 1);
    let public = Value::bool(vm.truthy(args.pos(vm, 2)));
    let mut default = args.pos(vm, 3);
    if default == Value::NIL {
        default = Value::EMPTY;
    }
    let mut ty = args.pos(vm, 4);
    if ty.is_empty() || ty == Value::NIL {
        ty = vm.type_object(Bt::Any);
    }
    let native = args.pos(vm, 5);
    let native = if native.is_small_int() {
        native
    } else {
        Value::NIL
    };
    let d = vm.new_list_from(0, &[name, public, default, ty, native])?;
    let mark = vm.heap.save();
    vm.root(d.0)?;
    let attrs = vm.field(c, cw::ATTRS);
    let r = vm.list_push(attrs, d);
    vm.heap.restore(mark);
    r?;
    Ok(Value::NIL)
}

/// `__class-method(class, name, code)`
fn class_method(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let c = class_arg(vm, args.pos(vm, 0))?;
    let name = args.pos(vm, 1);
    let code = args.pos(vm, 2);
    vm.add_method(c, name, code)?;
    Ok(Value::NIL)
}

/// `__class-compose(class)`: computes the MRO and layout; returns the type
/// object.
fn class_compose(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let t = args.pos(vm, 0);
    let c = class_arg(vm, t)?;
    if vm.class_flags(c) & CF_ROLE != 0 {
        // Roles: no MRO of their own beyond themselves.
        let l = vm.new_list_from(LF_ARRAY, &[c])?;
        vm.set_field(c, cw::MRO, l);
        let f = vm.class_flags(c);
        vm.set_class_flags(c, f | CF_COMPOSED);
        return Ok(c.with_u(true));
    }
    let parents = vm.field(c, cw::PARENTS);
    if vm.list_len(parents) == 0 {
        let any = vm.class_ref(Bt::Any);
        vm.list_push(parents, any)?;
    }
    vm.compose(c)?;
    Ok(c.with_u(true))
}

// ---- construction ----------------------------------------------------------------

fn mu_new(vm: &mut Vm, h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    if args.len(vm) > 1 {
        let mut m = String::from("Default constructor for '");
        m.push_str(vm.class_name(vm.class_of(args.pos(vm, 0))));
        m.push_str("' only takes named arguments");
        return Err(vm.die_str(&m));
    }
    mu_bless(vm, h, args)
}

fn mu_bless(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let inv = args.pos(vm, 0);
    let cls = vm.class_of(inv);
    if vm.class_flags(cls) & CF_COMPOSED == 0 {
        vm.compose(cls)?;
    }
    if vm.class_flags(cls) & CF_MMIO != 0 {
        return mmio_new(vm, args, cls);
    }
    let inst = vm.new_instance(cls)?;
    let mark = vm.heap.save();
    vm.root(inst.0)?;
    let r = bless_named(vm, args, inst, cls);
    vm.heap.restore(mark);
    r?;
    continue_build(vm, inst, 0)
}

/// `__instance(Type, v1, ..., vn)`, prelude-private: a new instance of
/// `Type` whose first `n` attributes, in layout order, are `v1..vn`; the
/// rest get their defaults and `TWEAK` runs, as with `bless`. For `$`
/// attributes without a native type only (the caller's promise), and
/// without the named arguments `bless` needs, which cost a Hash: the
/// pump of `.edges` builds each event's Edge with it (ADR 0015 D3).
fn instance_native(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let n = args.len(vm);
    let cls = vm.class_of(args.pos(vm, 0));
    if vm.class_flags(cls) & CF_COMPOSED == 0 {
        vm.compose(cls)?;
    }
    if n == 0
        || vm.class_flags(cls) & CF_MMIO != 0
        || n - 1 > vm.list_len(vm.field(cls, cw::LAYOUT))
    {
        return Err(vm.die_str("__instance: a class and at most one value per attribute"));
    }
    // The arguments stay rooted in the caller's registers.
    let inst = vm.new_instance(cls)?;
    for i in 1..n {
        let v = args.pos(vm, i);
        vm.set_field(inst, i, v.itemized());
    }
    continue_build(vm, inst, 0)
}

fn bless_named(vm: &mut Vm, args: &Args, inst: Value, cls: Value) -> VmResult<()> {
    let layout = vm.field(cls, cw::LAYOUT);
    for j in 0..args.named_len(vm) {
        let (k, v) = args.named_at(vm, j);
        if k.is_empty() {
            continue;
        }
        let kb: alloc::vec::Vec<u8> = vm.str_bytes(k).to_vec();
        for i in 0..vm.list_len(layout) {
            let an = vm.list_get(layout, i);
            let ab = vm.str_bytes(an);
            if ab.len() != kb.len() + 1 || ab[1..] != kb[..] {
                continue;
            }
            let sigil = ab[0];
            let desc = vm.attr_desc(cls, &ab.to_vec());
            let public = desc
                .map(|d| vm.list_get(d, 1) == Value::TRUE)
                .unwrap_or(false);
            if !public {
                continue;
            }
            let native = desc.map_or(0, |d| desc_native(vm, d));
            let val = match sigil {
                b'$' if native != 0 => {
                    let name = vm.list_get(layout, i);
                    let x = vm.native_store(native, v, name)?;
                    vm.root(x.0)?;
                    x
                }
                b'@' => {
                    let a = vm.new_array()?;
                    vm.root(a.0)?;
                    vm.store(a, v)?;
                    a
                }
                b'%' => {
                    let h = vm.new_hash(4)?;
                    vm.root(h.0)?;
                    vm.store(h, v)?;
                    h
                }
                _ => v.itemized(),
            };
            vm.set_field(inst, 1 + i, val);
        }
    }
    Ok(())
}

/// Fills attributes still EMPTY from slot `start` on: calls default
/// closures through call requests, then runs a user `TWEAK`.
fn continue_build(vm: &mut Vm, inst: Value, start: usize) -> VmResult<Value> {
    let mark = vm.heap.save();
    vm.root(inst.0)?;
    let r = continue_build_rooted(vm, inst, start);
    vm.heap.restore(mark);
    r
}

fn continue_build_rooted(vm: &mut Vm, inst: Value, start: usize) -> VmResult<Value> {
    let cls = vm.class_of(inst);
    let layout = vm.field(cls, cw::LAYOUT);
    let n = vm.list_len(layout);
    for i in start..n {
        if !vm.field(inst, 1 + i).is_empty() {
            continue;
        }
        let an = vm.list_get(layout, i);
        let ab: alloc::vec::Vec<u8> = vm.str_bytes(an).to_vec();
        let desc = vm.attr_desc(cls, &ab);
        let default = desc.map(|d| vm.list_get(d, 2)).unwrap_or(Value::EMPTY);
        if !default.is_empty() {
            let state = vm.new_list_from(0, &[inst, Value::int(i as i32)])?;
            return Err(Ctl::Call(CallReq::call(
                default,
                &[inst],
                Some((CONT_BUILD, state)),
            )));
        }
        let native = desc.map_or(0, |d| desc_native(vm, d));
        let fill = match ab.first() {
            Some(b'@') => vm.new_array()?,
            Some(b'%') => vm.new_hash(4)?,
            // Natives have no undefined value: 0 or 0e0 (ADR 0011).
            _ if bytecode::op::native::is_num(native) => vm.new_num(0.0)?,
            _ if native != 0 => Value::int(0),
            _ => desc
                .map(|d| vm.list_get(d, 3))
                .unwrap_or(vm.type_object(Bt::Any)),
        };
        vm.set_field(inst, 1 + i, fill);
    }
    // TWEAK (user submethod), if any.
    if let Some(t) = vm.find_method(cls, b"TWEAK") {
        if vm.heap_kind(t) != kind::NATIVE {
            return Err(Ctl::Call(CallReq::call(
                t,
                &[inst],
                Some((CONT_TWEAK, inst)),
            )));
        }
    }
    Ok(inst)
}

fn cont_build(vm: &mut Vm, _h: &mut dyn Hal, state: Value, result: Value) -> VmResult<Value> {
    let inst = vm.list_get(state, 0);
    let i = vm.list_get(state, 1).as_int() as usize;
    let cls = vm.class_of(inst);
    let layout = vm.field(cls, cw::LAYOUT);
    let an = vm.list_get(layout, i);
    let sigil = vm.str_bytes(an).first().copied().unwrap_or(b'$');
    let val = match sigil {
        b'@' => {
            let a = vm.new_array()?;
            let mark = vm.heap.save();
            vm.root(a.0)?;
            let r = vm.store(a, result);
            vm.heap.restore(mark);
            r?;
            a
        }
        b'%' => {
            let h = vm.new_hash(4)?;
            let mark = vm.heap.save();
            vm.root(h.0)?;
            let r = vm.store(h, result);
            vm.heap.restore(mark);
            r?;
            h
        }
        _ => {
            let native = attr_native(vm, cls, &vm.str_bytes(an).to_vec());
            if native != 0 {
                let mark = vm.heap.save();
                vm.root(inst.0)?;
                let r = vm.native_store(native, result, an);
                vm.heap.restore(mark);
                r?
            } else {
                result.itemized()
            }
        }
    };
    vm.set_field(inst, 1 + i, val);
    continue_build(vm, inst, i + 1)
}

/// The native type code of attribute `name` of `cls` (0 when not native).
fn attr_native(vm: &Vm, cls: Value, name: &[u8]) -> u8 {
    vm.attr_desc(cls, name).map_or(0, |d| desc_native(vm, d))
}

/// The native type code of an attribute descriptor (0 when not native).
fn desc_native(vm: &Vm, d: Value) -> u8 {
    if vm.list_len(d) > 4 && vm.list_get(d, 4).is_small_int() {
        vm.list_get(d, 4).as_int() as u8
    } else {
        0
    }
}

/// `.new` of an MMIO class (ADR 0011): `Uart.new(address => A)`, the
/// address defaulting to the class's `is address`. Registers are never
/// written here; any other named argument dies, since silently ignoring
/// `Uart.new(dr => 5)` would look like a write.
fn mmio_new(vm: &mut Vm, args: &Args, cls: Value) -> VmResult<Value> {
    let w = vm.field(cls, cw::REPR);
    let default = w.is_small_int().then(|| ((w.as_int() as u32) << 2) as i64);
    vm.mmio_instance(args, cls, default, "new")
}

fn cont_tweak(_vm: &mut Vm, _h: &mut dyn Hal, state: Value, _result: Value) -> VmResult<Value> {
    Ok(state)
}

fn cont_identity(_vm: &mut Vm, _h: &mut dyn Hal, _state: Value, result: Value) -> VmResult<Value> {
    Ok(result)
}

// ---- universal methods ---------------------------------------------------------

fn fmt_native(vm: &mut Vm, args: &Args, mode: Mode) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    if mode != Mode::Raku && vm.is_str(v) {
        return Ok(v);
    }
    if mode == Mode::Str && vm.kind_of(v) == crate::object::kind::RANGE {
        return vm.str_value(v);
    }
    let s = vm.format(v, mode)?;
    vm.new_string(s)
}

fn mu_gist(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    fmt_native(vm, args, Mode::Gist)
}

fn mu_str(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    fmt_native(vm, args, Mode::Str)
}

fn mu_raku(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    fmt_native(vm, args, Mode::Raku)
}

fn mu_what(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    Ok(vm.class_of(v).with_u(true))
}

fn mu_name(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    let c = vm.class_of(v);
    Ok(vm.field(c, cw::NAME))
}

fn mu_defined(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    Ok(Value::bool(vm.defined(v)))
}

fn mu_bool(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    Ok(Value::bool(vm.truthy_checked(v)?))
}

fn mu_not(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    Ok(Value::bool(!vm.truthy_checked(v)?))
}

fn mu_isa(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    let t = args.pos(vm, 1);
    if vm.is_str(t) {
        let name = str_arg(vm, args, 1);
        let mro = vm.field(vm.class_of(v), cw::MRO);
        let found = (0..vm.list_len(mro)).any(|i| vm.class_name(vm.list_get(mro, i)) == name);
        return Ok(Value::bool(found));
    }
    Ok(Value::bool(vm.type_matches(v, t)))
}

fn mu_item(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    Ok(args.pos(vm, 0).itemized())
}

fn mu_self(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    Ok(args.pos(vm, 0))
}

fn mu_which(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    let mut s = String::from(vm.class_name(vm.class_of(v)));
    s.push('|');
    // Value types (Int, Num, Str) are identified by their value wherever
    // they live (small, heap or image), as in Rakudo; other heap objects
    // by their heap offset.
    let value_type = vm.is_str(v) || vm.int_of(v).is_some() || vm.num_of(v).is_some();
    if v.is_heap() && !value_type {
        crate::numfmt::push_u64(&mut s, v.heap_ref().offset() as u64);
    } else {
        let p = vm.plain_str(v);
        s.push_str(&p);
    }
    vm.new_string(s)
}

fn mu_can(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    let name = str_arg(vm, args, 1);
    let m = vm.find_method(vm.class_of(v), name.as_bytes());
    Ok(Value::bool(m.is_some()))
}

fn mu_methods(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    let c = vm.class_of(v);
    let m = vm.field(c, cw::METHODS);
    let names: alloc::vec::Vec<Value> = (0..vm.hash_used(m))
        .map(|i| vm.hash_slot(m, i).0)
        .filter(|k| !k.is_empty())
        .collect();
    vm.new_list_from(0, &names)
}

fn mu_parents(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    let c = vm.class_of(v);
    let ps: alloc::vec::Vec<Value> = vm
        .list_items(vm.field(c, cw::PARENTS))
        .into_iter()
        .map(|p| p.with_u(true))
        .collect();
    vm.new_list_from(0, &ps)
}

fn mu_attributes(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    let c = vm.class_of(v);
    let names = vm.list_items(vm.field(c, cw::LAYOUT));
    vm.new_list_from(0, &names)
}

// ---- exceptions and failures ---------------------------------------------------

fn exc_message(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let e = args.pos(vm, 0);
    if e.is_type_object() {
        return Ok(vm.type_object(Bt::Any));
    }
    let cls = vm.class_of(e);
    if let Some(i) = vm.attr_slot(cls, b"$message") {
        let m = vm.field(e, 1 + i);
        if vm.is_str(m) {
            return Ok(m);
        }
    }
    let s = vm.builtin_message(e);
    vm.new_string(s)
}

fn exc_throw(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let e = args.pos(vm, 0);
    if e.is_type_object() {
        // `X::Foo.throw` on the type object: make an instance first.
        let inst = vm.new_instance(vm.class_of(e))?;
        return Err(Ctl::Throw(inst));
    }
    Err(Ctl::Throw(e))
}

fn adhoc_payload(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let e = args.pos(vm, 0);
    Ok(vm.field(e, 1))
}

fn failure_exception(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let f = args.pos(vm, 0);
    if vm.is_failure(f) {
        Ok(vm.field(f, 0))
    } else {
        Ok(Value::NIL)
    }
}

fn failure_handled(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let f = args.pos(vm, 0);
    Ok(Value::bool(
        vm.is_failure(f) && vm.field(f, 1).as_int() != 0,
    ))
}

/// `.sink`: an unhandled Failure throws its exception.
fn mu_sink(vm: &mut Vm, _h: &mut dyn Hal, args: &Args) -> VmResult<Value> {
    let v = args.pos(vm, 0);
    if vm.is_failure(v) && vm.field(v, 1).as_int() == 0 {
        vm.failure_handle(v);
        return Err(Ctl::Throw(vm.field(v, 0)));
    }
    Ok(Value::NIL)
}

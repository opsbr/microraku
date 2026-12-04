//! Constants (ADR 0016): `&__const-prep`, which compile-time code applies to
//! a constant's value before it is stored in the image, and
//! `&__const-copy`, which makes the one heap copy of a constant that holds
//! an Array or a Hash when the image starts (D5).

use hal::Hal;
use vm_core::constw::{image_list, image_map, MAX_DEPTH};
use vm_core::native::Native;
use vm_core::object::{kind, LF_ARRAY, LF_SEQ};
use vm_core::{Args, Value, Vm, VmResult};

/// Registered after every other native (see [`crate::install`]).
pub(crate) fn install(vm: &mut Vm) {
    static SUBS: &[Native] = &[
        Native::lazy("__const-prep", const_prep),
        Native::new("__const-copy", const_copy),
    ];
    vm.register_subs(SUBS);
}

/// `&__const-prep(\v)`: `v`, with every pending lazy list it holds (to the
/// storable depth) reified, so a finite Seq becomes storable (ADR 0016 D6).
/// An `.is-lazy` one is left as it is (it may be infinite) and keeps the
/// value unstorable. Reifying runs the generator: the native asks the
/// interpreter to ([`Vm::need_all`]), which then calls it again.
fn const_prep(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    // Explicit stack: (container, next slot).
    let mut stack: [(Value, usize); MAX_DEPTH] = [(Value::NIL, 0); MAX_DEPTH];
    let mut len = 0;
    let top = v.decont();
    if is_walked(vm, top) {
        if vm.lazy_pending(top) && !vm.is_lazy_list(top) {
            vm.need_all(top)?;
        }
        stack[0] = (top, 0);
        len = 1;
    }
    while len > 0 {
        let (c, i) = stack[len - 1];
        let e = match vm.kind_of(c) {
            kind::LIST if !vm.is_lazy_list(c) && i < vm.list_len(c) => vm.list_get(c, i),
            kind::HASH if i < vm.hash_used(c) => vm.hash_slot(c, i).1,
            kind::PAIR if i < 2 => match i {
                0 => vm.pair_key(c),
                _ => vm.pair_value(c),
            },
            _ => {
                len -= 1;
                continue;
            }
        };
        stack[len - 1].1 += 1;
        let e = e.decont();
        if !is_walked(vm, e) {
            continue;
        }
        if vm.lazy_pending(e) && !vm.is_lazy_list(e) {
            vm.need_all(e)?;
        }
        if len < MAX_DEPTH {
            stack[len] = (e, 0);
            len += 1;
        }
    }
    Ok(v)
}

/// A heap List, Hash or Pair (image ones are eager already).
fn is_walked(vm: &Vm, v: Value) -> bool {
    v.is_heap() && matches!(vm.kind_of(v), kind::LIST | kind::HASH | kind::PAIR)
}

/// `&__const-copy($word)`: the heap copy of an image container that is or
/// holds an Array or a Hash (ADR 0016 D5): every `ARRAY` list becomes an
/// Array, every `HASH` map a Hash, and the Lists, Maps and Pairs on the way
/// to one are copied too; everything else stays the image word it is.
fn const_copy(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    copy(vm, v, 0)
}

/// True if the image container `v` is or holds an Array or a Hash.
fn mutable(vm: &Vm, v: Value, depth: usize) -> bool {
    let d = v.decont();
    if !d.is_image_container() || depth > MAX_DEPTH {
        return false;
    }
    let f = vm.image_raw_flags(d);
    match vm.kind_of(d) {
        kind::LIST => {
            f & image_list::ARRAY != 0
                || (0..vm.list_len(d)).any(|i| mutable(vm, vm.list_get(d, i), depth + 1))
        }
        kind::HASH => {
            f & image_map::HASH != 0
                || (0..vm.hash_used(d)).any(|i| mutable(vm, vm.hash_slot(d, i).1, depth + 1))
        }
        kind::PAIR => {
            mutable(vm, vm.pair_key(d), depth + 1) || mutable(vm, vm.pair_value(d), depth + 1)
        }
        _ => false,
    }
}

/// The copy of `v` (its I bit kept): see [`const_copy`].
fn copy(vm: &mut Vm, v: Value, depth: usize) -> VmResult<Value> {
    if !mutable(vm, v, depth) {
        return Ok(v);
    }
    let d = v.decont();
    let f = vm.image_raw_flags(d);
    let mark = vm.heap.save();
    let r = (|| -> VmResult<Value> {
        match vm.kind_of(d) {
            kind::LIST => {
                let n = vm.list_len(d);
                let lf = if f & image_list::ARRAY != 0 {
                    LF_ARRAY
                } else if f & image_list::SEQ != 0 {
                    LF_SEQ
                } else {
                    0
                };
                let l = vm.new_list_cap(lf, n)?;
                vm.root(l.0)?;
                for i in 0..n {
                    let e = vm.list_get(d, i);
                    let c = copy(vm, e, depth + 1)?;
                    vm.list_push(l, c)?;
                }
                Ok(l)
            }
            kind::HASH => {
                let n = vm.hash_used(d);
                let h = vm.new_hash(n)?;
                vm.root(h.0)?;
                for i in 0..n {
                    let (k, e) = vm.hash_slot(d, i);
                    let c = copy(vm, e, depth + 1)?;
                    let m = vm.heap.save();
                    vm.root(c.0)?;
                    let r = vm.hash_set(h, k, c);
                    vm.heap.restore(m);
                    r?;
                }
                if f & image_map::HASH == 0 {
                    vm.set_map(h);
                }
                Ok(h)
            }
            _ => {
                let k = copy(vm, vm.pair_key(d), depth + 1)?;
                vm.root(k.0)?;
                let e = copy(vm, vm.pair_value(d), depth + 1)?;
                vm.new_pair(k, e)
            }
        }
    })();
    vm.heap.restore(mark);
    let c = r?;
    Ok(if v.is_itemized() { c.itemized() } else { c })
}

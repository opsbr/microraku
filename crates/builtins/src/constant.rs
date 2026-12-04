//! Constants (ADR 0016): `&__const-prep`, which compile-time code applies to
//! a constant's value before it is stored in the image, and
//! `&__const-copy`, which makes the one heap copy of a constant that holds
//! an Array or a Hash when the image starts (D5).

use alloc::vec::Vec;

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
/// interpreter to ([`Vm::need_elems`]), which then calls it again.
///
/// A pending list that is not `.is-lazy` may still be infinite (`gather {
/// loop { take 1 } }`): it is reified to at most [`prep_cap`] elements,
/// and one that has more stays pending, so the value is unstorable and
/// runs at run time (the M7 review's finding: reifying it all filled the
/// heap, a compile error).
fn const_prep(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let cap = prep_cap(vm);
    // Explicit stack: (container, next slot).
    let mut stack: [(Value, usize); MAX_DEPTH] = [(Value::NIL, 0); MAX_DEPTH];
    let mut len = 0;
    let top = v.decont();
    if is_walked(vm, top) {
        if vm.lazy_pending(top) && !vm.is_lazy_list(top) {
            vm.need_elems(top, cap + 1)?;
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
            vm.need_elems(e, cap + 1)?;
        }
        if len < MAX_DEPTH {
            stack[len] = (e, 0);
            len += 1;
        }
    }
    Ok(v)
}

/// The most elements [`const_prep`] reifies of one list: 65,536, or what
/// a sixteenth of the free GC heap holds at 4 B each (a list reified to
/// it fits with room for its growth and for the image writer's copy).
fn prep_cap(vm: &Vm) -> usize {
    let hs = vm.heap.stats();
    (hs.limit.saturating_sub(hs.used) / 64).min(1 << 16)
}

/// A heap List, Hash or Pair (image ones are eager already).
fn is_walked(vm: &Vm, v: Value) -> bool {
    v.is_heap() && matches!(vm.kind_of(v), kind::LIST | kind::HASH | kind::PAIR)
}

/// `&__const-copy($word)`: the heap copy of an image container that is or
/// holds an Array or a Hash (ADR 0016 D5): every `ARRAY` list becomes an
/// Array, every `HASH` map a Hash, and the Lists, Maps and Pairs on the way
/// to one are copied too; everything else stays the image word it is.
///
/// An image container reached twice (the writer writes a shared container
/// once) is copied once, so sharing inside the constant survives (`(@a,
/// @a)` keeps `@c[0] === @c[1]`) and a value with many paths through few
/// containers costs what it holds.
fn const_copy(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let mark = vm.heap.save();
    let r = (|| -> VmResult<Value> {
        // The copies, in a heap list that keeps them alive.
        let copies = vm.new_list_cap(0, 0)?;
        vm.root(copies.0)?;
        let mut memo = Memo {
            copies,
            seen: Vec::new(),
        };
        copy(vm, &mut memo, v, 0)
    })();
    vm.heap.restore(mark);
    r
}

/// What [`const_copy`] knows about the image containers it met: sorted by
/// their value word (I clear), each is immutable ([`IMMUTABLE`]: no Array
/// or Hash inside) or mutable, then with its copy's index in `copies` once
/// made ([`PENDING`] before).
struct Memo {
    copies: Value,
    seen: Vec<(u32, u32)>,
}

const IMMUTABLE: u32 = u32::MAX;
const PENDING: u32 = u32::MAX - 1;

impl Memo {
    fn get(&self, d: Value) -> Option<u32> {
        self.seen
            .binary_search_by_key(&d.0, |p| p.0)
            .ok()
            .map(|i| self.seen[i].1)
    }

    fn set(&mut self, vm: &mut Vm, d: Value, x: u32) -> VmResult<()> {
        match self.seen.binary_search_by_key(&d.0, |p| p.0) {
            Ok(i) => self.seen[i].1 = x,
            Err(i) => {
                if self.seen.try_reserve(1).is_err() {
                    return Err(vm.oom());
                }
                self.seen.insert(i, (d.0, x));
            }
        }
        Ok(())
    }
}

/// True if the image container `v` is or holds an Array or a Hash (each
/// container's answer is computed once).
fn mutable(vm: &mut Vm, memo: &mut Memo, v: Value, depth: usize) -> VmResult<bool> {
    let d = v.decont();
    if !d.is_image_container() || depth > MAX_DEPTH {
        return Ok(false);
    }
    if let Some(x) = memo.get(d) {
        return Ok(x != IMMUTABLE);
    }
    let f = vm.image_raw_flags(d);
    let m = match vm.kind_of(d) {
        kind::LIST => {
            let mut m = f & image_list::ARRAY != 0;
            let mut i = 0;
            while !m && i < vm.list_len(d) {
                m = mutable(vm, memo, vm.list_get(d, i), depth + 1)?;
                i += 1;
            }
            m
        }
        kind::HASH => {
            let mut m = f & image_map::HASH != 0;
            let mut i = 0;
            while !m && i < vm.hash_used(d) {
                m = mutable(vm, memo, vm.hash_slot(d, i).1, depth + 1)?;
                i += 1;
            }
            m
        }
        kind::PAIR => {
            mutable(vm, memo, vm.pair_key(d), depth + 1)?
                || mutable(vm, memo, vm.pair_value(d), depth + 1)?
        }
        _ => false,
    };
    memo.set(vm, d, if m { PENDING } else { IMMUTABLE })?;
    Ok(m)
}

/// The copy of `v` (its I bit kept): see [`const_copy`].
fn copy(vm: &mut Vm, memo: &mut Memo, v: Value, depth: usize) -> VmResult<Value> {
    if !mutable(vm, memo, v, depth)? {
        return Ok(v);
    }
    let d = v.decont();
    let itemize = |c: Value| if v.is_itemized() { c.itemized() } else { c };
    if let Some(i) = memo.get(d).filter(|&x| x < PENDING) {
        return Ok(itemize(vm.list_get(memo.copies, i as usize)));
    }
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
                    let c = copy(vm, memo, e, depth + 1)?;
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
                    let c = copy(vm, memo, e, depth + 1)?;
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
                let k = copy(vm, memo, vm.pair_key(d), depth + 1)?;
                vm.root(k.0)?;
                let e = copy(vm, memo, vm.pair_value(d), depth + 1)?;
                vm.new_pair(k, e)
            }
        }
    })();
    vm.heap.restore(mark);
    let c = r?;
    // Remember it (the list keeps it alive; `list_push` roots `c`).
    let i = vm.list_len(memo.copies) as u32;
    vm.list_push(memo.copies, c)?;
    memo.set(vm, d, i)?;
    Ok(itemize(c))
}

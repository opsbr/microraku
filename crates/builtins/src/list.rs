//! List, Array, Hash, Pair, Range and Code methods (structural ones; the
//! closure-calling ones are in the Raku prelude).

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;
use hal::Hal;
use vm_core::object::{kind, LF_ARRAY, LF_SEQ};
use vm_core::ops::Overflow;
use vm_core::{Args, Bt, Ctl, Native, Value, Vm, VmResult};

use crate::{as_list, int_arg, is_array, prelude_call, seq_from, text};

pub(crate) fn install(vm: &mut Vm) {
    static ANY: &[Native] = &[
        Native::new("elems", elems),
        Native::new("end", end),
        Native::new("List", to_list),
        Native::new("Slip", slip),
        Native::new("reverse", reverse),
        Native::new("sort", sort),
        Native::new("sum", sum),
        Native::new("min", min),
        Native::new("max", max),
        Native::new("minmax", minmax),
        Native::new("tail", tail),
        Native::new("squish", squish),
        Native::new("repeated", repeated),
        Native::new("pick", pick),
        Native::new("roll", roll),
        Native::new("rotate", rotate),
        Native::new("keys", list_keys),
        Native::new("values", list_values),
        Native::new("antipairs", list_antipairs),
        Native::new("push", push),
        Native::new("append", append),
        Native::new("unshift", unshift),
        Native::new("prepend", prepend),
        Native::new("pop", pop),
        Native::new("shift", shift),
        Native::new("splice", splice),
        Native::new("DELETE-POS", delete_pos),
        Native::new("__rest-from", rest_from),
        Native::new("__push-slip", push_slip),
        Native::new("Hash", to_hash),
        Native::new("hash", to_hash),
        Native::new("Map", to_map),
        Native::new("item", item),
        Native::new("Capture", list),
        Native::new("clone", clone),
        // Reifies only the elements it returns (`(gather loop { ... }).head(3)`).
        Native::lazy("head", head),
        // Reifies only up to the index asked about.
        Native::lazy("EXISTS-POS", exists_pos),
        // `.is-lazy` invocants get lazy results (or `...` for `join`).
        Native::lazy("Array", to_array_l),
        Native::lazy("flat", flat_l),
        Native::lazy("join", join_l),
        Native::lazy("unique", unique_l),
        Native::lazy("kv", kv_l),
        Native::lazy("pairs", pairs_l),
    ];
    vm.register_methods(Bt::Any, ANY);
    static HASH: &[Native] = &[
        Native::new("keys", hash_keys),
        Native::new("values", hash_values),
        Native::new("kv", hash_kv),
        Native::new("pairs", hash_pairs),
        Native::new("antipairs", hash_antipairs),
        Native::new("invert", hash_antipairs),
        Native::new("elems", hash_elems),
        Native::new("EXISTS-KEY", exists_key),
        Native::new("DELETE-KEY", delete_key),
        Native::new("push", hash_push),
        Native::new("append", hash_append),
    ];
    vm.register_methods(Bt::Map, HASH);
    static ANY2: &[Native] = &[
        Native::new("EXISTS-KEY", exists_key),
        Native::new("DELETE-KEY", delete_key),
    ];
    vm.register_methods(Bt::Any, ANY2);
    static PAIR: &[Native] = &[
        Native::new("key", pair_key),
        Native::new("value", pair_value),
        Native::new("kv", pair_kv),
        Native::new("keys", pair_keys),
        Native::new("values", pair_values),
        Native::new("antipair", pair_antipair),
        Native::new("invert", pair_antipair),
        Native::new("pairs", pair_pairs),
        Native::new("freeze", pair_value),
    ];
    vm.register_methods(Bt::Pair, PAIR);
    static RANGE: &[Native] = &[
        Native::new("min", range_min),
        Native::new("max", range_max),
        Native::new("bounds", range_bounds),
        Native::new("excludes-min", range_exmin),
        Native::new("excludes-max", range_exmax),
        Native::new("infinite", range_infinite),
        Native::new("is-int", range_is_int),
        Native::new("sum", range_sum),
        Native::new("elems", range_elems),
    ];
    vm.register_methods(Bt::Range, RANGE);
    static CODE: &[Native] = &[
        Native::new("arity", arity),
        Native::new("count", count),
        Native::new("name", code_name),
    ];
    vm.install_natives(CODE, false, &[Bt::Code, Bt::Sub]);
    static SUBS: &[Native] = &[
        Native::new("elems", elems),
        Native::new("end", end),
        Native::new("reverse", reverse_sub),
        Native::new("join", join_sub),
        Native::new("sort", sort_sub),
        Native::new("sum", sum_sub),
        Native::new("min", min_sub),
        Native::new("max", max_sub),
        Native::new("minmax", minmax_sub),
        Native::new("flat", flat_sub),
        Native::new("list", list_sub),
        Native::new("unique", unique_sub),
        Native::new("squish", squish_sub),
        Native::new("keys", keys_sub),
        Native::new("values", values_sub),
        Native::new("kv", kv_sub),
        Native::new("pairs", pairs_sub),
        Native::new("push", push),
        Native::new("append", append),
        Native::new("unshift", unshift),
        Native::new("prepend", prepend),
        Native::new("pop", pop),
        Native::new("shift", shift),
        Native::new("splice", splice),
        Native::new("slip", slip_sub),
        Native::new("pick", pick_sub),
        Native::new("roll", roll_sub),
        Native::new("__one-arg", one_arg),
    ];
    vm.register_subs(SUBS);
}

/// `&__one-arg(@rest)`: the value of a `+@` parameter from the remaining
/// arguments (single-argument rule): the elements of one non-itemized
/// list, range, slip or hash, else the arguments themselves; an Array.
fn one_arg(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let rest = a.pos(vm, 0).decont();
    let n = vm.list_len(rest);
    let single = n == 1 && {
        let x = vm.list_get(rest, 0);
        !x.is_itemized()
            && matches!(
                vm.kind_of(x),
                kind::LIST | kind::RANGE | kind::SLIP | kind::HASH
            )
    };
    let out = vm.new_array()?;
    let mark = vm.heap.save();
    vm.root(out.0)?;
    let r = (|| {
        if single {
            let x = vm.list_get(rest, 0);
            let items = vm.new_list_cap(0, 4)?;
            vm.root(items.0)?;
            vm.assign_items(items, x)?;
            for i in 0..vm.list_len(items) {
                let v = vm.list_get(items, i);
                vm.list_push(out, v.itemized())?;
            }
        } else {
            for i in 0..n {
                let v = vm.list_get(rest, i);
                vm.list_push(out, v.itemized())?;
            }
        }
        Ok(out)
    })();
    vm.heap.restore(mark);
    r
}

/// True for an `.is-lazy` invocant (an infinite sequence, `.lazy`, an
/// infinite Range), which list methods must not reify.
fn lazy_inv(vm: &Vm, v: Value) -> bool {
    vm.is_lazy_list(v)
        || (vm.heap_kind(v) == kind::RANGE && matches!(vm.range_bounds_inf(v), Some((_, _, true))))
}

/// Reifies the pending lazy positional arguments of a lazy-ok native that
/// needs them whole (an `.is-lazy` one throws `X::Cannot::Lazy`).
fn reify_args(vm: &Vm, a: &Args) -> VmResult<()> {
    for i in 0..a.len(vm) {
        vm.need_all(a.pos(vm, i).decont())?;
    }
    Ok(())
}

/// A list method that hands an `.is-lazy` invocant to a lazy prelude
/// version (`&__lazy-kv`, ...) and reifies anything else.
macro_rules! lazy_aware {
    ($name:ident, $eager:ident, $sub:literal) => {
        fn $name(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
            let v = a.pos(vm, 0).decont();
            if lazy_inv(vm, v) {
                return prelude_call(vm, $sub, &[v]);
            }
            reify_args(vm, a)?;
            $eager(vm, h, a)
        }
    };
}

lazy_aware!(flat_l, flat, "&__lazy-flat");
lazy_aware!(kv_l, list_kv, "&__lazy-kv");
lazy_aware!(pairs_l, list_pairs, "&__lazy-pairs");

/// `.unique` (`:as`, `:with`): lazy for an `.is-lazy` invocant.
fn unique_l(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if lazy_inv(vm, v) {
        let as_ = a.named(vm, "as").unwrap_or(Value::NIL);
        let with = a.named(vm, "with").unwrap_or(Value::NIL);
        return prelude_call(vm, "&__lazy-unique", &[v, as_, with]);
    }
    reify_args(vm, a)?;
    unique(vm, h, a)
}

/// `.Array`: of an `.is-lazy` invocant, a lazy Array.
fn to_array_l(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if lazy_inv(vm, v) {
        let arr = vm.new_array()?;
        let mark = vm.heap.save();
        vm.root(arr.0)?;
        let r = vm.store_lazy_array(arr, v);
        vm.heap.restore(mark);
        return r.map(|_| arr);
    }
    reify_args(vm, a)?;
    to_array(vm, h, a)
}

/// `.join`: of an `.is-lazy` invocant, `...` (as in Rakudo).
fn join_l(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if lazy_inv(vm, v) {
        return vm.new_str("...");
    }
    reify_args(vm, a)?;
    join(vm, h, a)
}

/// Runs `f` with the list view of argument 0 rooted.
fn with_list(
    vm: &mut Vm,
    a: &Args,
    f: impl FnOnce(&mut Vm, Value) -> VmResult<Value>,
) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let l = as_list(vm, v)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let r = f(vm, l);
    vm.heap.restore(mark);
    r
}

/// The positional arguments flattened into one rooted list (for sub
/// forms like `sum(1, 2, 3)` and `sum(@a)`).
fn with_args_list(
    vm: &mut Vm,
    a: &Args,
    from: usize,
    f: impl FnOnce(&mut Vm, Value) -> VmResult<Value>,
) -> VmResult<Value> {
    let items = crate::rest(vm, a, from);
    let tmp = vm.new_list_from(0, &items)?;
    let mark = vm.heap.save();
    vm.root(tmp.0)?;
    let r = match vm.new_list_cap(0, items.len()) {
        Ok(l) => {
            vm.root(l.0)?;
            match vm.flatten_into(l, tmp, false) {
                Ok(()) => f(vm, l),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    };
    vm.heap.restore(mark);
    r
}

fn elems(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    match vm.kind_of(v) {
        kind::LIST => Ok(Value::int(vm.list_len(v) as i32)),
        kind::HASH => Ok(Value::int(vm.hash_len(v) as i32)),
        kind::RANGE => {
            let n = vm.range_elems(v)?;
            vm.int_result(n)
        }
        _ => with_list(vm, a, |vm, l| Ok(Value::int(vm.list_len(l) as i32))),
    }
}

fn end(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let n = elems(vm, h, a)?;
    // A Range's .elems may be a boxed Int.
    let n = vm.int_of(n).unwrap_or(0);
    vm.int_result(n - 1)
}

fn list(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    as_list(vm, v)
}

/// A copy of the list `l` (rooted by the caller), built on the GC heap.
fn copy_list(vm: &mut Vm, l: Value, flags: u8) -> VmResult<Value> {
    let n = vm.list_len(l);
    let out = vm.new_list_cap(flags, n)?;
    for i in 0..n {
        let x = vm.list_get(l, i);
        let x = if flags & LF_ARRAY != 0 {
            x.itemized()
        } else {
            x
        };
        vm.list_set_raw(out, i, x);
    }
    vm.set_field(out, 1, Value::int(n as i32));
    Ok(out)
}

fn to_list(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| copy_list(vm, l, 0))
}

fn to_array(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| copy_list(vm, l, LF_ARRAY))
}

fn flat_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let out = vm.new_list_cap(LF_SEQ, vm.list_len(l))?;
    let mark = vm.heap.save();
    vm.root(out.0)?;
    let mut r = Ok(());
    // Array elements are containers (items): `[1, [2, 3]].flat` has two
    // elements; itemized List elements (`$(2, 3)`) stay whole too.
    let arr = vm.is_array(l);
    for i in 0..vm.list_len(l) {
        let x = vm.list_get(l, i);
        let x = if arr { x.itemized() } else { x };
        r = vm.flatten_into(out, x, false);
        if r.is_err() {
            break;
        }
    }
    vm.heap.restore(mark);
    r.map(|_| out)
}

fn flat(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, flat_of)
}

fn flat_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let items = a.to_vec(vm);
    let tmp = vm.new_list_from(0, &items)?;
    let mark = vm.heap.save();
    vm.root(tmp.0)?;
    let r = flat_of(vm, tmp);
    vm.heap.restore(mark);
    r
}

fn list_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_args_list(vm, a, 0, |vm, l| copy_list(vm, l, 0))
}

fn slip(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| vm.new_slip(l))
}

fn slip_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let items = a.to_vec(vm);
    let l = vm.new_list_from(0, &items)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let r = vm.new_slip(l);
    vm.heap.restore(mark);
    r
}

fn item(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    Ok(a.pos(vm, 0).itemized())
}

fn reverse_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let mut items = vm.list_items(l);
    items.reverse();
    seq_from(vm, &items)
}

fn reverse(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, reverse_of)
}

fn reverse_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_args_list(vm, a, 0, reverse_of)
}

/// `join` of the rooted list `l`, built directly on the GC heap: one pass
/// sizes the result (formatting non-Str elements into small temporaries,
/// and handing over to the prelude if one needs a user `Str` method), a
/// second writes it into a string allocated once. Only one element's text
/// is ever on the Rust heap, so joining a long list cannot exhaust a
/// board's small Rust heap (ports/qemu/src/heap.rs).
fn join_of(vm: &mut Vm, l: Value, sep: Value) -> VmResult<Value> {
    let mark = vm.heap.save();
    let r = join_rooted(vm, l, sep);
    vm.heap.restore(mark);
    r
}

fn join_rooted(vm: &mut Vm, l: Value, sep: Value) -> VmResult<Value> {
    let sep = if sep.is_empty() {
        vm.empty_str()
    } else {
        match vm.str_value(sep) {
            Ok(s) => s,
            // A separator with a user `Str` method: the prelude calls it.
            Err(Ctl::Call(_)) => return prelude_call(vm, "&__join-slow", &[l, sep]),
            Err(e) => return Err(e),
        }
    };
    vm.root(sep.0)?;
    let n = vm.list_len(l);
    let (sep_len, sep_chars) = vm.str_parts(sep).map_or((0, 0), |(b, c)| (b.len(), c));
    // Pass 1: the size.
    let mut len = sep_len.saturating_mul(n.saturating_sub(1));
    let mut chars = sep_chars.saturating_mul(n.saturating_sub(1));
    for i in 0..n {
        let x = vm.list_get(l, i);
        if let Some((b, c)) = vm.str_parts(x) {
            len = len.saturating_add(b.len());
            chars = chars.saturating_add(c);
            continue;
        }
        match vm.format(x, vm_core::fmt::Mode::Str) {
            Ok(s) => {
                len = len.saturating_add(s.len());
                chars = chars.saturating_add(s.chars().count());
            }
            Err(Ctl::Call(_)) => return prelude_call(vm, "&__join-slow", &[l, sep]),
            Err(e) => return Err(e),
        }
    }
    if n == 1 {
        let x = vm.list_get(l, 0);
        if vm.is_str(x) {
            return Ok(x);
        }
    }
    // Pass 2: the bytes. Formatting is deterministic and calls no user
    // code (pass 1 would have handed over), so the sizes agree; a mismatch
    // is reported rather than written past the string.
    let out = vm.new_str_zeroed(len, chars)?;
    vm.root(out.0)?;
    let mut at = 0;
    for i in 0..n {
        if i > 0 {
            if at + sep_len > len {
                return Err(vm.die_str("join: element sizes changed while joining"));
            }
            at = vm.str_copy_into(out, at, sep);
        }
        let x = vm.list_get(l, i);
        if vm.is_str(x) {
            if at + vm.str_bytes(x).len() > len {
                return Err(vm.die_str("join: element sizes changed while joining"));
            }
            at = vm.str_copy_into(out, at, x);
            continue;
        }
        let s = vm.format(x, vm_core::fmt::Mode::Str)?;
        match vm.str_write_bytes(out, at, s.as_bytes()) {
            Some(next) => at = next,
            None => return Err(vm.die_str("join: element sizes changed while joining")),
        }
    }
    if at != len {
        return Err(vm.die_str("join: element sizes changed while joining"));
    }
    Ok(out)
}

fn join(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let sep = a.pos(vm, 1);
    with_list(vm, a, |vm, l| join_of(vm, l, sep))
}

fn join_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let sep = a.pos(vm, 0);
    with_args_list(vm, a, 1, |vm, l| join_of(vm, l, sep))
}

/// Sorts values with `cmp`; errors from comparisons are reported.
fn sort_of(vm: &mut Vm, l: Value, by: Value) -> VmResult<Value> {
    if !by.is_empty() {
        return prelude_call(vm, "&__sort-with", &[l, by]);
    }
    merge_sort(vm, l)
}

/// A stable bottom-up merge sort (by `cmp`) of the list `l` (rooted) into a
/// new Seq. Both buffers live on the GC heap, so sorting a big list needs
/// no Rust-heap scratch space.
fn merge_sort(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let n = vm.list_len(l);
    let a = vm.new_list_cap(LF_SEQ, n)?;
    let mark = vm.heap.save();
    vm.root(a.0)?;
    let r = (|| {
        let b = vm.new_list_cap(LF_SEQ, n)?;
        vm.root(b.0)?;
        for i in 0..n {
            let x = vm.list_get(l, i);
            vm.list_set_raw(a, i, x);
        }
        vm.set_field(a, 1, Value::int(n as i32));
        vm.set_field(b, 1, Value::int(n as i32));
        let (mut src, mut dst) = (a, b);
        let mut width = 1;
        while width < n {
            let mut lo = 0;
            while lo < n {
                let mid = (lo + width).min(n);
                let hi = (lo + 2 * width).min(n);
                let (mut i, mut j) = (lo, mid);
                for k in lo..hi {
                    let take_right = if i >= mid {
                        true
                    } else if j >= hi {
                        false
                    } else {
                        let (x, y) = (vm.list_get(src, i), vm.list_get(src, j));
                        vm.smart_cmp(y, x)? == Ordering::Less
                    };
                    let v = if take_right {
                        j += 1;
                        vm.list_get(src, j - 1)
                    } else {
                        i += 1;
                        vm.list_get(src, i - 1)
                    };
                    vm.list_set_raw(dst, k, v);
                }
                lo = hi;
            }
            core::mem::swap(&mut src, &mut dst);
            width *= 2;
        }
        Ok(src)
    })();
    vm.heap.restore(mark);
    r
}

fn sort(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let by = a.pos(vm, 1);
    with_list(vm, a, |vm, l| sort_of(vm, l, by))
}

fn sort_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let first = a.pos(vm, 0);
    if vm.is_callable(first) {
        return with_args_list(vm, a, 1, |vm, l| sort_of(vm, l, first));
    }
    with_args_list(vm, a, 0, |vm, l| sort_of(vm, l, Value::EMPTY))
}

fn sum_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let mut acc_i: i64 = 0;
    let mut acc_f: Option<f64> = None;
    for i in 0..vm.list_len(l) {
        let x = vm.list_get(l, i);
        match vm.to_numeric(x)? {
            vm_core::ops::Numeric::I(n) => match acc_f {
                Some(f) => acc_f = Some(f + n as f64),
                // Like `+`: an Int sum past 64 bits overflows (ADR 0011).
                None => match acc_i.checked_add(n) {
                    Some(s) => acc_i = s,
                    None => return Err(vm.overflow(vm_core::ops::Overflow::Op("+", acc_i, n))),
                },
            },
            vm_core::ops::Numeric::F(f) => acc_f = Some(acc_f.unwrap_or(acc_i as f64) + f),
        }
    }
    match acc_f {
        Some(f) => vm.new_num(f),
        None => vm.int_result(acc_i),
    }
}

fn sum(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.heap_kind(v) == kind::RANGE {
        if let Some(r) = range_sum_fast(vm, v)? {
            return Ok(r);
        }
    }
    with_list(vm, a, sum_of)
}

fn sum_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_args_list(vm, a, 0, sum_of)
}

fn extreme(vm: &mut Vm, l: Value, want: Ordering) -> VmResult<Value> {
    let n = vm.list_len(l);
    if n == 0 {
        return vm.new_num(if want == Ordering::Less {
            f64::INFINITY
        } else {
            f64::NEG_INFINITY
        });
    }
    let mut best = vm.list_get(l, 0);
    for i in 1..n {
        let x = vm.list_get(l, i);
        if vm.smart_cmp(x, best)? == want {
            best = x;
        }
    }
    Ok(best)
}

fn min(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let by = a.pos(vm, 1);
    let by = if by.is_empty() {
        a.named(vm, "by").unwrap_or(Value::EMPTY)
    } else {
        by
    };
    if !by.is_empty() {
        let v = a.pos(vm, 0);
        return prelude_call(vm, "&__extreme-by", &[v, by, Value::int(-1)]);
    }
    with_list(vm, a, |vm, l| extreme(vm, l, Ordering::Less))
}

fn max(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let by = a.pos(vm, 1);
    let by = if by.is_empty() {
        a.named(vm, "by").unwrap_or(Value::EMPTY)
    } else {
        by
    };
    if !by.is_empty() {
        let v = a.pos(vm, 0);
        return prelude_call(vm, "&__extreme-by", &[v, by, Value::int(1)]);
    }
    with_list(vm, a, |vm, l| extreme(vm, l, Ordering::Greater))
}

fn min_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_args_list(vm, a, 0, |vm, l| extreme(vm, l, Ordering::Less))
}

fn max_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_args_list(vm, a, 0, |vm, l| extreme(vm, l, Ordering::Greater))
}

fn minmax_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let lo = extreme(vm, l, Ordering::Less)?;
    // `lo` may be a fresh Num (empty list): keep it rooted while `hi` and
    // the Range are allocated.
    let m = vm.heap.save();
    vm.root(lo.0)?;
    let r = extreme(vm, l, Ordering::Greater).and_then(|hi| {
        vm.root(hi.0)?;
        vm.new_range(lo, hi, 0)
    });
    vm.heap.restore(m);
    r
}

fn minmax(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, minmax_of)
}

fn minmax_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_args_list(vm, a, 0, minmax_of)
}

fn count_arg(vm: &mut Vm, a: &Args, i: usize, default: i64, len: usize) -> VmResult<usize> {
    let v = a.pos(vm, i);
    if v.is_empty() {
        return Ok(default.max(0) as usize);
    }
    if v == vm.whatever() {
        return Ok(len);
    }
    if vm.is_callable(v) {
        return Err(vm.die_str("head/tail with a WhateverCode is not supported yet"));
    }
    Ok(vm_core::ops::clamp_count(int_arg(vm, v)?))
}

fn head(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    // An infinite Int range (`(1..*).head(3)`) is not reified.
    let r = a.pos(vm, 0).decont();
    if vm.lazy_pending(r) {
        // A lazy list: reify just the elements returned.
        let k = if a.pos(vm, 1).is_empty() {
            1
        } else {
            count_arg(vm, a, 1, 1, vm_core::object::REIFY_ALL as usize)?
        };
        vm.need_elems(r, k)?;
    }
    if vm.heap_kind(r) == kind::RANGE {
        if let Some((lo, hi, true)) = vm.range_bounds_inf(r) {
            // `hi < lo`: even the first value is past i64::MAX (`MAX^..*`,
            // see `range_bounds_inf`). Otherwise the last value taken must
            // fit, as `for` over the same range throws once past i64::MAX.
            let k = if a.pos(vm, 1).is_empty() {
                None
            } else {
                Some(count_arg(vm, a, 1, 1, usize::MAX)?)
            };
            let end = match k {
                Some(0) => return vm.new_list_cap(LF_SEQ, 0),
                _ if hi < lo => None,
                Some(k) => lo.checked_add(k.min(1 << 24) as i64 - 1),
                None => Some(lo),
            };
            let Some(end) = end else {
                return Err(vm.overflow(Overflow::Unary("succ", i64::MAX)));
            };
            if k.is_none() {
                return vm.int_result(lo);
            }
            let l = vm.new_list_cap(LF_SEQ, 4)?;
            let mark = vm.heap.save();
            vm.root(l.0)?;
            let res = vm.push_int_range(l, lo, end);
            vm.heap.restore(mark);
            return res.map(|_| l);
        }
    }
    if a.pos(vm, 1).is_empty() {
        // No count: the first element itself.
        return with_list(vm, a, |vm, l| {
            Ok(if vm.list_len(l) > 0 {
                vm.list_get(l, 0)
            } else {
                Value::NIL
            })
        });
    }
    let v = a.pos(vm, 0);
    let l = as_list(vm, v)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let n = vm.list_len(l);
    let r = count_arg(vm, a, 1, 1, n).and_then(|k| {
        let k = k.min(n);
        let out = vm.new_list_cap(LF_SEQ, k)?;
        for i in 0..k {
            let x = vm.list_get(l, i);
            vm.list_set_raw(out, i, x);
        }
        vm.set_field(out, 1, Value::int(k as i32));
        Ok(out)
    });
    vm.heap.restore(mark);
    r
}

fn tail(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if a.pos(vm, 1).is_empty() {
        // No count: the last element itself.
        return with_list(vm, a, |vm, l| {
            let n = vm.list_len(l);
            Ok(if n > 0 {
                vm.list_get(l, n - 1)
            } else {
                Value::NIL
            })
        });
    }
    let v = a.pos(vm, 0);
    let l = as_list(vm, v)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let n = vm.list_len(l);
    let r = count_arg(vm, a, 1, 1, n).and_then(|k| {
        let items: Vec<Value> = (n.saturating_sub(k)..n)
            .map(|i| vm.list_get(l, i))
            .collect();
        seq_from(vm, &items)
    });
    vm.heap.restore(mark);
    r
}

fn unique_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let mut out: Vec<Value> = Vec::new();
    for i in 0..vm.list_len(l) {
        let x = vm.list_get(l, i);
        let mut seen = false;
        for &y in &out {
            if vm.identical(x.decont(), y.decont()) {
                seen = true;
                break;
            }
        }
        if !seen {
            out.push(x);
        }
    }
    seq_from(vm, &out)
}

fn unique(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if a.named_len(vm) > 0 {
        let v = a.pos(vm, 0);
        let as_ = a.named(vm, "as").unwrap_or(Value::NIL);
        let with = a.named(vm, "with").unwrap_or(Value::NIL);
        return prelude_call(vm, "&__unique-by", &[v, as_, with]);
    }
    with_list(vm, a, unique_of)
}

fn unique_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_args_list(vm, a, 0, unique_of)
}

fn squish_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let mut out: Vec<Value> = Vec::new();
    for i in 0..vm.list_len(l) {
        let x = vm.list_get(l, i);
        let dup = match out.last() {
            Some(&y) => vm.identical(x.decont(), y.decont()),
            None => false,
        };
        if !dup {
            out.push(x);
        }
    }
    seq_from(vm, &out)
}

fn squish(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, squish_of)
}

fn squish_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_args_list(vm, a, 0, squish_of)
}

fn repeated(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| {
        let mut seen: Vec<Value> = Vec::new();
        let mut out = Vec::new();
        for i in 0..vm.list_len(l) {
            let x = vm.list_get(l, i);
            let mut dup = false;
            for &y in &seen {
                if vm.identical(x.decont(), y.decont()) {
                    dup = true;
                    break;
                }
            }
            if dup {
                out.push(x);
            } else {
                seen.push(x);
            }
        }
        seq_from(vm, &out)
    })
}

fn pick_of(vm: &mut Vm, l: Value, count: Value, replace: bool) -> VmResult<Value> {
    let n = vm.list_len(l);
    let single = count.is_empty();
    let k = if single {
        1
    } else if count == vm.whatever() {
        n
    } else {
        usize::try_from(int_arg(vm, count)?.max(0)).unwrap_or(usize::MAX)
    };
    let k = if n == 0 {
        0
    } else if replace {
        k
    } else {
        k.min(n)
    };
    let rand_below = |vm: &mut Vm, m: usize| ((vm.rand_f64() * m as f64) as usize).min(m - 1);
    if single {
        if n == 0 {
            return Ok(Value::NIL);
        }
        let i = rand_below(vm, n);
        return Ok(vm.list_get(l, i));
    }
    // The result is allocated up front on the GC heap (a huge count is a
    // clean out-of-memory), and picking shuffles a GC copy in place.
    let out = vm.new_list_cap(LF_SEQ, k)?;
    let mark = vm.heap.save();
    vm.root(out.0)?;
    let pool = if replace { Ok(l) } else { copy_list(vm, l, 0) };
    let r = pool.map(|pool| {
        for j in 0..k {
            let x = if replace {
                let i = rand_below(vm, n);
                vm.list_get(pool, i)
            } else {
                let i = j + rand_below(vm, n - j);
                let (a, b) = (vm.list_get(pool, j), vm.list_get(pool, i));
                vm.list_set_raw(pool, j, b);
                vm.list_set_raw(pool, i, a);
                b
            };
            vm.list_set_raw(out, j, x);
        }
        vm.set_field(out, 1, Value::int(k as i32));
        out
    });
    vm.heap.restore(mark);
    r
}

fn pick(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let c = a.pos(vm, 1);
    with_list(vm, a, |vm, l| pick_of(vm, l, c, false))
}

fn roll(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let c = a.pos(vm, 1);
    with_list(vm, a, |vm, l| pick_of(vm, l, c, true))
}

fn pick_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let c = a.pos(vm, 0);
    with_args_list(vm, a, 1, |vm, l| pick_of(vm, l, c, false))
}

fn roll_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let c = a.pos(vm, 0);
    with_args_list(vm, a, 1, |vm, l| pick_of(vm, l, c, true))
}

fn rotate(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let k = a.pos(vm, 1);
    let k = if k.is_empty() { 1 } else { int_arg(vm, k)? };
    with_list(vm, a, |vm, l| {
        let mut items = vm.list_items(l);
        let n = items.len() as i64;
        if n > 0 {
            items.rotate_left(k.rem_euclid(n) as usize);
        }
        seq_from(vm, &items)
    })
}

fn list_keys(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| {
        let n = vm.list_len(l);
        let items: Vec<Value> = (0..n).map(|i| Value::int(i as i32)).collect();
        seq_from(vm, &items)
    })
}

fn list_values(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| copy_list(vm, l, LF_SEQ))
}

fn list_kv(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| {
        let n = vm.list_len(l);
        let mut items = Vec::with_capacity(2 * n);
        for i in 0..n {
            items.push(Value::int(i as i32));
            items.push(vm.list_get(l, i));
        }
        seq_from(vm, &items)
    })
}

fn pairs_of(vm: &mut Vm, l: Value, anti: bool) -> VmResult<Value> {
    let n = vm.list_len(l);
    let out = vm.new_list_cap(LF_SEQ, n)?;
    let mark = vm.heap.save();
    vm.root(out.0)?;
    let mut r = Ok(());
    for i in 0..n {
        let x = vm.list_get(l, i);
        let p = if anti {
            vm.new_pair(x, Value::int(i as i32))
        } else {
            vm.new_pair(Value::int(i as i32), x)
        };
        r = p.and_then(|p| vm.list_push(out, p));
        if r.is_err() {
            break;
        }
    }
    vm.heap.restore(mark);
    r.map(|_| out)
}

fn list_pairs(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| pairs_of(vm, l, false))
}

fn list_antipairs(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    with_list(vm, a, |vm, l| pairs_of(vm, l, true))
}

/// The Array a mutating method `name` operates on; anything else is
/// Rakudo's "Cannot call 'push' on an immutable 'List'" (ADR 0016 D3).
fn array_inv(vm: &mut Vm, a: &Args, name: &str) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if is_array(vm, v) {
        return Ok(v);
    }
    Err(immutable_call(vm, v, name))
}

/// "Cannot call 'NAME' on an immutable 'TYPE'".
#[cold]
#[inline(never)]
fn immutable_call(vm: &mut Vm, v: Value, name: &str) -> Ctl {
    let mut m = String::from("Cannot call '");
    m.push_str(name);
    m.push_str("' on an immutable '");
    m.push_str(vm.class_name(vm.class_of(v)));
    m.push('\'');
    vm.die_str(&m)
}

fn push(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let arr = array_inv(vm, a, "push")?;
    for i in 1..a.len(vm) {
        let v = a.pos(vm, i);
        vm.list_push(arr, v.itemized())?;
    }
    Ok(arr)
}

fn push_slip(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let arr = a.pos(vm, 0).decont();
    let v = a.pos(vm, 1);
    vm.append_slipping(arr, v, is_array(vm, arr))?;
    Ok(arr)
}

/// The values `append`/`prepend` add: with one argument, its elements
/// (single-argument rule); with several, each argument (Slips flatten).
fn appended(vm: &mut Vm, a: &Args) -> VmResult<Value> {
    let items = crate::rest(vm, a, 1);
    let l = vm.new_list_cap(0, items.len())?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let r = if items.len() == 1 {
        vm.assign_items(l, items[0])
    } else {
        let mut r = Ok(());
        for x in items {
            r = vm.append_slipping(l, x, false);
            if r.is_err() {
                break;
            }
        }
        r
    };
    vm.heap.restore(mark);
    r.map(|_| l)
}

fn append(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let arr = array_inv(vm, a, "append")?;
    let l = appended(vm, a)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let mut r = Ok(());
    for i in 0..vm.list_len(l) {
        let x = vm.list_get(l, i);
        r = vm.list_push(arr, x.itemized());
        if r.is_err() {
            break;
        }
    }
    vm.heap.restore(mark);
    r.map(|_| arr)
}

/// Inserts `items` (rooted by the caller) at the front of `arr`, shifting
/// the existing elements in place so they stay rooted.
fn insert_front(vm: &mut Vm, arr: Value, items: &[Value]) -> VmResult<()> {
    let n = vm.list_len(arr);
    let k = items.len();
    vm.list_set_len(arr, n + k, Value::EMPTY)?;
    for i in (0..n).rev() {
        let x = vm.list_get(arr, i);
        vm.list_set_raw(arr, i + k, x);
    }
    for (j, x) in items.iter().enumerate() {
        vm.list_set_raw(arr, j, x.itemized());
    }
    Ok(())
}

fn unshift(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let arr = array_inv(vm, a, "unshift")?;
    let items = crate::rest(vm, a, 1);
    insert_front(vm, arr, &items)?;
    Ok(arr)
}

fn prepend(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let arr = array_inv(vm, a, "prepend")?;
    let l = appended(vm, a)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let items = vm.list_items(l);
    let r = insert_front(vm, arr, &items);
    vm.heap.restore(mark);
    r.map(|_| arr)
}

fn empty_error(vm: &mut Vm, what: &str) -> Ctl {
    let mut m = String::from("Cannot ");
    m.push_str(what);
    m.push_str(" from an empty Array");
    vm.throw_bt(Bt::X_Cannot_Empty, &m)
}

fn pop(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let arr = array_inv(vm, a, "pop")?;
    let n = vm.list_len(arr);
    if n == 0 {
        let e = empty_error(vm, "pop");
        if let Ctl::Throw(e) = e {
            return vm.new_failure(e);
        }
        return Err(e);
    }
    let v = vm.list_get(arr, n - 1);
    vm.list_set_len(arr, n - 1, Value::EMPTY)?;
    Ok(v)
}

fn shift(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let arr = array_inv(vm, a, "shift")?;
    let n = vm.list_len(arr);
    if n == 0 {
        let e = empty_error(vm, "shift");
        if let Ctl::Throw(e) = e {
            return vm.new_failure(e);
        }
        return Err(e);
    }
    let v = vm.list_get(arr, 0);
    for i in 1..n {
        let x = vm.list_get(arr, i);
        vm.list_set_raw(arr, i - 1, x);
    }
    vm.list_set_len(arr, n - 1, Value::EMPTY)?;
    Ok(v)
}

/// `splice(@a, start, count?, *@replacement)`.
fn splice(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let arr = array_inv(vm, a, "splice")?;
    let n = vm.list_len(arr);
    let s = a.pos(vm, 1);
    let start = if s.is_empty() {
        0
    } else {
        int_arg(vm, s)?.clamp(0, n as i64) as usize
    };
    let c = a.pos(vm, 2);
    let count = if c.is_empty() || c == vm.whatever() {
        n - start
    } else {
        int_arg(vm, c)?.clamp(0, (n - start) as i64) as usize
    };
    // The replacement is slurpy (`*@new`): list arguments flatten.
    let repl_args = crate::rest(vm, a, 3);
    let args = vm.new_list_from(0, &repl_args)?;
    let mark = vm.heap.save();
    vm.root(args.0)?;
    let r = (|| {
        let repl = vm.new_list_cap(0, repl_args.len())?;
        vm.root(repl.0)?;
        vm.flatten_into(repl, args, false)?;
        // The removed elements.
        let out = vm.new_list_cap(LF_ARRAY, count)?;
        vm.root(out.0)?;
        for i in 0..count {
            let x = vm.list_get(arr, start + i);
            vm.list_push(out, x)?;
        }
        // The tail after the removed part, then rebuild in place.
        let tail = vm.new_list_cap(0, n - start - count)?;
        vm.root(tail.0)?;
        for i in start + count..n {
            let x = vm.list_get(arr, i);
            vm.list_push(tail, x)?;
        }
        vm.list_set_len(arr, start, Value::EMPTY)?;
        for l in [repl, tail] {
            for i in 0..vm.list_len(l) {
                let x = vm.list_get(l, i);
                vm.list_push(arr, x.itemized())?;
            }
        }
        Ok(out)
    })();
    vm.heap.restore(mark);
    r
}

/// Applies an element adverb (`:exists`, `:delete`) to every key of a
/// slice subscript (`%h<a b>:exists` is `(True False)`), or to the single
/// key.
fn per_key(
    vm: &mut Vm,
    a: &Args,
    f: fn(&mut Vm, Value, Value) -> VmResult<Value>,
) -> VmResult<Value> {
    let c = a.pos(vm, 0);
    let k = a.pos(vm, 1);
    if !vm.is_slice_key(k) {
        return f(vm, c, k);
    }
    let ks = as_list(vm, k)?;
    let mark = vm.heap.save();
    vm.root(ks.0)?;
    let r = vm.new_list_cap(0, vm.list_len(ks)).and_then(|out| {
        vm.root(out.0)?;
        for i in 0..vm.list_len(ks) {
            let x = vm.list_get(ks, i);
            let v = f(vm, c, x)?;
            vm.list_push(out, v)?;
        }
        Ok(out)
    });
    vm.heap.restore(mark);
    r
}

fn exists_pos(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    // Lazy-ok: a lazy invocant is reified only up to the index (in
    // `exists_pos1`); lazy keys are reified whole.
    for i in 1..a.len(vm) {
        vm.need_all(a.pos(vm, i).decont())?;
    }
    per_key(vm, a, exists_pos1)
}

fn exists_pos1(vm: &mut Vm, l: Value, i: Value) -> VmResult<Value> {
    let l = l.decont();
    let i = int_arg(vm, i)?;
    if vm.kind_of(l) != kind::LIST || i < 0 {
        return Ok(Value::FALSE);
    }
    let i = vm_core::ops::clamp_count(i);
    vm.need_elems(l, i + 1)?;
    Ok(Value::bool(
        i < vm.list_len(l) && !vm.list_get(l, i).is_empty(),
    ))
}

fn delete_pos(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if !is_array(vm, v) {
        let mut m = String::from("Can not remove elements from a ");
        m.push_str(vm.class_name(vm.class_of(v)));
        return Err(vm.die_str(&m));
    }
    per_key(vm, a, delete_pos1)
}

fn delete_pos1(vm: &mut Vm, arr: Value, i: Value) -> VmResult<Value> {
    let arr = arr.decont();
    let i = int_arg(vm, i)?;
    let n = vm.list_len(arr);
    if i < 0 {
        return Ok(vm.type_object(Bt::Any));
    }
    // Saturated the same on every target: `@a[2**32]:delete` must not wrap
    // to index 0 on the 32-bit board.
    let i = vm_core::ops::clamp_count(i);
    if i >= n {
        return Ok(vm.type_object(Bt::Any));
    }
    let v = vm.list_get(arr, i);
    if i == n - 1 {
        vm.list_set_len(arr, n - 1, Value::EMPTY)?;
    } else {
        vm.list_set_raw(arr, i, Value::EMPTY);
    }
    Ok(if v.is_empty() {
        vm.type_object(Bt::Any)
    } else {
        v
    })
}

/// Elements from index `n` on (list assignment of the rest).
fn rest_from(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let n = a.pos(vm, 1);
    let n = vm_core::ops::clamp_count(int_arg(vm, n)?);
    with_list(vm, a, |vm, l| {
        let items: Vec<Value> = (n..vm.list_len(l).max(n))
            .map(|i| vm.list_get(l, i))
            .collect();
        vm.new_list_from(0, &items)
    })
}

fn to_hash(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.is_hash(v) && !vm.is_map(v) {
        return Ok(v);
    }
    new_hash_of(vm, v)
}

/// A new Hash from `v`'s items (pairs, or keys and values).
fn new_hash_of(vm: &mut Vm, v: Value) -> VmResult<Value> {
    let h = vm.new_hash(4)?;
    let mark = vm.heap.save();
    vm.root(h.0)?;
    let r = vm.store(h, v);
    vm.heap.restore(mark);
    r.map(|_| h)
}

/// `.Map`: an immutable Map (ADR 0016 D4); a Map is returned as it is.
/// Its values are bound, not itemized (`for $m<a>` iterates a List).
fn to_map(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.is_map(v) {
        return Ok(v);
    }
    let h = new_hash_of(vm, v)?;
    let e = vm.field(h, 0);
    for s in 0..vm.hash_used(h) {
        let x = vm.field(e, 2 * s + 1);
        vm.set_field(e, 2 * s + 1, x.decont());
    }
    vm.set_map(h);
    Ok(h)
}

// ---- hash ----------------------------------------------------------------------

fn hash_inv(vm: &mut Vm, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.is_hash(v) {
        Ok(v)
    } else {
        vm.new_hash(0)
    }
}

fn hash_part(vm: &mut Vm, a: &Args, which: u8) -> VmResult<Value> {
    let h = hash_inv(vm, a)?;
    let n = vm.hash_used(h);
    let out = vm.new_list_cap(LF_SEQ, vm.hash_len(h) * if which == 2 { 2 } else { 1 })?;
    let mark = vm.heap.save();
    vm.root(out.0)?;
    let mut r = Ok(());
    for i in 0..n {
        let (k, v) = vm.hash_slot(h, i);
        if k.is_empty() {
            continue;
        }
        r = match which {
            0 => vm.list_push(out, k),
            1 => vm.list_push(out, v),
            2 => vm.list_push(out, k).and_then(|_| vm.list_push(out, v)),
            3 => vm.new_pair(k, v).and_then(|p| vm.list_push(out, p)),
            _ => vm.new_pair(v, k).and_then(|p| vm.list_push(out, p)),
        };
        if r.is_err() {
            break;
        }
    }
    vm.heap.restore(mark);
    r.map(|_| out)
}

fn hash_keys(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    hash_part(vm, a, 0)
}

fn hash_values(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    hash_part(vm, a, 1)
}

fn hash_kv(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    hash_part(vm, a, 2)
}

fn hash_pairs(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    hash_part(vm, a, 3)
}

fn hash_antipairs(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    hash_part(vm, a, 4)
}

fn hash_elems(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let h = hash_inv(vm, a)?;
    Ok(Value::int(vm.hash_len(h) as i32))
}

fn exists_key(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    per_key(vm, a, exists_key1)
}

fn exists_key1(vm: &mut Vm, h: Value, k: Value) -> VmResult<Value> {
    let h = h.decont();
    if !vm.is_hash(h) {
        return Ok(Value::FALSE);
    }
    let ks = text(vm, k)?;
    Ok(Value::bool(vm.hash_exists(h, ks.as_bytes())))
}

fn delete_key(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    per_key(vm, a, delete_key1)
}

fn delete_key1(vm: &mut Vm, h: Value, k: Value) -> VmResult<Value> {
    let h = h.decont();
    let any = vm.type_object(Bt::Any);
    if !vm.is_hash(h) {
        return Ok(any);
    }
    if vm.is_map(h) {
        return Err(vm.die_str("Can not remove values from a Map"));
    }
    let ks = text(vm, k)?;
    Ok(vm.hash_delete(h, ks.as_bytes()).unwrap_or(any))
}

fn hash_push(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    hash_push_as(vm, a, "push")
}

fn hash_append(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    hash_push_as(vm, a, "append")
}

fn hash_push_as(vm: &mut Vm, a: &Args, name: &str) -> VmResult<Value> {
    let h = a.pos(vm, 0).decont();
    if !vm.is_hash(h) {
        return Err(vm.die_str("Cannot push to a non-Hash"));
    }
    if vm.is_map(h) {
        return Err(immutable_call(vm, h, name));
    }
    let items = crate::rest(vm, a, 1);
    let args = vm.new_list_from(0, &items)?;
    let mark = vm.heap.save();
    vm.root(args.0)?;
    // Slurpy: list arguments flatten (`%h.push: (a => 1, b => 2)`).
    let r = vm.new_list_cap(0, items.len()).and_then(|l| {
        vm.root(l.0)?;
        vm.flatten_into(l, args, false)?;
        hash_push_items(vm, h, l)
    });
    vm.heap.restore(mark);
    r.map(|_| h)
}

/// `%h.push(pairs)`: an existing key accumulates its values in an Array
/// (`%h.push(a => 1); %h.push(a => 2)` gives `a => [1 2]`).
fn hash_push_items(vm: &mut Vm, h: Value, l: Value) -> VmResult<()> {
    let n = vm.list_len(l);
    let mut i = 0;
    while i < n {
        let x = vm.list_get(l, i).decont();
        match vm.kind_of(x) {
            kind::PAIR => {
                let (k, v) = (vm.pair_key(x), vm.pair_value(x));
                hash_push_one(vm, h, k, v)?;
                i += 1;
            }
            kind::HASH => {
                for s in 0..vm.hash_used(x) {
                    let (k, v) = vm.hash_slot(x, s);
                    if !k.is_empty() {
                        hash_push_one(vm, h, k, v)?;
                    }
                }
                i += 1;
            }
            _ => {
                let v = if i + 1 < n {
                    vm.list_get(l, i + 1)
                } else {
                    vm.type_object(Bt::Any)
                };
                hash_push_one(vm, h, x, v)?;
                i += 2;
            }
        }
    }
    Ok(())
}

fn hash_push_one(vm: &mut Vm, h: Value, k: Value, v: Value) -> VmResult<()> {
    let ks = vm.str_value(k)?;
    let mark = vm.heap.save();
    vm.root(ks.0)?;
    vm.root(v.0)?;
    let cur = {
        let kb = vm.str_bytes(ks);
        vm.hash_get(h, kb)
    };
    let r = match cur {
        None => vm.hash_set(h, ks, v.itemized()).map(|_| ()),
        Some(c) if is_array(vm, c.decont()) => vm.list_push(c.decont(), v.itemized()),
        Some(c) => vm.new_array().and_then(|arr| {
            vm.root(arr.0)?;
            vm.list_push(arr, c.decont().itemized())?;
            vm.list_push(arr, v.itemized())?;
            vm.hash_set(h, ks, arr.itemized()).map(|_| ())
        }),
    };
    vm.heap.restore(mark);
    r
}

// ---- pairs -----------------------------------------------------------------------

fn pair_inv(vm: &mut Vm, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 0).decont();
    if vm.kind_of(p) != kind::PAIR {
        return Err(vm.die_str("not a Pair"));
    }
    Ok(p)
}

fn pair_key(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = pair_inv(vm, a)?;
    Ok(vm.pair_key(p))
}

fn pair_value(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = pair_inv(vm, a)?;
    Ok(vm.pair_value(p))
}

fn pair_kv(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = pair_inv(vm, a)?;
    let (k, v) = (vm.pair_key(p), vm.pair_value(p));
    seq_from(vm, &[k, v])
}

fn pair_keys(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = pair_inv(vm, a)?;
    let k = vm.pair_key(p);
    seq_from(vm, &[k])
}

fn pair_values(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = pair_inv(vm, a)?;
    let v = vm.pair_value(p);
    seq_from(vm, &[v])
}

fn pair_antipair(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = pair_inv(vm, a)?;
    let (k, v) = (vm.pair_key(p), vm.pair_value(p));
    vm.new_pair(v, k)
}

fn pair_pairs(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = pair_inv(vm, a)?;
    seq_from(vm, &[p])
}

// ---- ranges ----------------------------------------------------------------------

fn range_inv(vm: &mut Vm, a: &Args) -> VmResult<Value> {
    let r = a.pos(vm, 0).decont();
    if vm.heap_kind(r) != kind::RANGE {
        return Err(vm.die_str("not a Range"));
    }
    Ok(r)
}

fn range_min(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if a.len(vm) > 1 || a.named_len(vm) > 0 {
        return min(vm, _h, a);
    }
    let r = range_inv(vm, a)?;
    Ok(vm.field(r, 0))
}

fn range_max(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if a.len(vm) > 1 || a.named_len(vm) > 0 {
        return max(vm, _h, a);
    }
    let r = range_inv(vm, a)?;
    let m = vm.field(r, 1);
    if m == vm.whatever() {
        return vm.new_num(f64::INFINITY);
    }
    Ok(m)
}

fn range_bounds(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let r = range_inv(vm, a)?;
    let (x, y) = (vm.field(r, 0), vm.field(r, 1));
    seq_from(vm, &[x, y])
}

fn range_exmin(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let r = range_inv(vm, a)?;
    Ok(Value::bool(
        vm.field(r, 2).as_int() & vm_core::object::RF_EXMIN != 0,
    ))
}

fn range_exmax(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let r = range_inv(vm, a)?;
    Ok(Value::bool(
        vm.field(r, 2).as_int() & vm_core::object::RF_EXMAX != 0,
    ))
}

fn range_infinite(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let r = range_inv(vm, a)?;
    Ok(Value::bool(vm.range_infinite(r)))
}

fn range_is_int(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let r = range_inv(vm, a)?;
    Ok(Value::bool(vm.range_bounds(r).is_some()))
}

fn range_sum_fast(vm: &mut Vm, r: Value) -> VmResult<Option<Value>> {
    match vm.range_bounds(r) {
        Some((lo, hi)) if !vm.range_infinite(r) => {
            if hi < lo {
                return Ok(Some(Value::int(0)));
            }
            let (lo, hi) = (lo as i128, hi as i128);
            let s = (lo + hi) * (hi - lo + 1) / 2;
            match i64::try_from(s) {
                Ok(s) => Ok(Some(vm.int_result(s)?)),
                Err(_) => Err(vm.overflow(vm_core::ops::Overflow::Text("the sum of the Range"))),
            }
        }
        _ => Ok(None),
    }
}

fn range_sum(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    sum(vm, h, a)
}

fn range_elems(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let r = range_inv(vm, a)?;
    let n = vm.range_elems(r)?;
    vm.int_result(n)
}

// ---- code ---------------------------------------------------------------------------

fn arity(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let c = a.pos(vm, 0);
    let (req, _, _) = vm.arity(c).unwrap_or((0, 0, false));
    Ok(Value::int(req as i32))
}

fn count(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let c = a.pos(vm, 0);
    let (req, opt, slurpy) = vm.arity(c).unwrap_or((0, 0, false));
    if slurpy {
        return vm.new_num(f64::INFINITY);
    }
    Ok(Value::int((req + opt) as i32))
}

fn code_name(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let c = a.pos(vm, 0);
    match vm.code_name(c) {
        Some(n) => vm.new_str(n),
        None => Ok(vm.empty_str()),
    }
}

// ---- sub forms on the first argument ---------------------------------------------------

fn keys_sub(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if vm.is_hash(a.pos(vm, 0).decont()) {
        return hash_keys(vm, h, a);
    }
    list_keys(vm, h, a)
}

fn values_sub(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if vm.is_hash(a.pos(vm, 0).decont()) {
        return hash_values(vm, h, a);
    }
    list_values(vm, h, a)
}

fn kv_sub(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if vm.is_hash(a.pos(vm, 0).decont()) {
        return hash_kv(vm, h, a);
    }
    list_kv(vm, h, a)
}

fn pairs_sub(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if vm.is_hash(a.pos(vm, 0).decont()) {
        return hash_pairs(vm, h, a);
    }
    list_pairs(vm, h, a)
}

/// `.clone`: a shallow copy of an Array, Hash or object (an object's
/// public attributes can be overridden by named arguments:
/// `$p.clone(x => 1)`); other values are immutable and return themselves.
fn clone(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if v.is_type_object() {
        return Ok(v);
    }
    match vm.kind_of(v) {
        kind::LIST if is_array(vm, v) => copy_list(vm, v, LF_ARRAY),
        kind::HASH => {
            let h = vm.new_hash(vm.hash_len(v))?;
            let mark = vm.heap.save();
            vm.root(h.0)?;
            let mut r = Ok(());
            for s in 0..vm.hash_used(v) {
                let (k, x) = vm.hash_slot(v, s);
                if !k.is_empty() {
                    r = vm.hash_set(h, k, x).map(|_| ());
                    if r.is_err() {
                        break;
                    }
                }
            }
            vm.heap.restore(mark);
            if vm.is_map(v) {
                vm.set_map(h);
            }
            r.map(|_| h)
        }
        kind::INSTANCE => {
            let cls = vm.field(v, 0);
            if vm.is_mmio_class(cls) {
                // Only `:address` may change, checked as `.new` checks it.
                return vm.mmio_clone(a, v);
            }
            let o = vm.new_instance(cls)?;
            let n = vm
                .heap
                .payload_words(o.heap_ref())
                .min(vm.heap.payload_words(v.heap_ref()));
            for i in 1..n {
                let x = vm.field(v, i);
                vm.set_field(o, i, x);
            }
            let mark = vm.heap.save();
            vm.root(o.0)?;
            let mut r = Ok(());
            for i in 0..a.named_len(vm) {
                let (k, x) = a.named_at(vm, i);
                if k.is_empty() {
                    continue;
                }
                let mut attr = String::from("$");
                attr.push_str(vm.str_of(k));
                match vm.attr_slot(cls, attr.as_bytes()) {
                    Some(s) => vm.set_field(o, 1 + s, x.itemized()),
                    None => {
                        let mut m = String::from("clone: no attribute ");
                        m.push_str(&attr);
                        r = Err(vm.die_str(&m));
                        break;
                    }
                }
            }
            vm.heap.restore(mark);
            r.map(|_| o)
        }
        _ => Ok(v),
    }
}

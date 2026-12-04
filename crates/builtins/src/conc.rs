//! Coroutine-facing builtins: `gather`/`take`, laziness (`.lazy`,
//! `.eager`, `.is-lazy`), `start`/`await`, `sleep` and the `Promise` class
//! (`docs/adr/0008-coroutines-and-scheduler.md`). The mechanism (coroutine
//! objects, the scheduler, Promise objects) is in `vm_core::coro`; these
//! natives only translate Raku calls into it. `then`, `allof`, `anyof` and
//! `await` of lists are in the prelude.

use hal::Hal;
use vm_core::object::{kind, REIFY_EAGER};
use vm_core::{Args, Bt, CallReq, Ctl, Native, Value, Vm, VmResult};

use crate::{as_list, num_arg};

pub(crate) fn install(vm: &mut Vm) {
    static SUBS: &[Native] = &[
        // `take` and the generator constructors receive lazy lists as values.
        Native::lazy("__take", take),
        Native::lazy("take", take),
        Native::lazy("take-rw", take),
        Native::lazy("__take-slip", take_slip),
        Native::lazy("__gather", gather),
        Native::lazy("__lazy-step", lazy_step),
        Native::lazy("__start", start),
        Native::lazy("__await", await_one),
        Native::lazy("__wait", wait),
        Native::new("sleep", sleep),
        Native::lazy("__yield", yield_now),
        Native::new("__sleep-until", sleep_until),
    ];
    vm.register_subs(SUBS);

    static ANY: &[Native] = &[
        Native::lazy("list", list),
        Native::lazy("cache", cache),
        Native::lazy("Seq", seq),
        Native::lazy("iterator", list),
        Native::lazy("__lazy-list", lazy_list),
        Native::lazy("__lazy-source", lazy_source),
        Native::lazy("is-lazy", is_lazy),
        Native::lazy("lazy", lazy),
        Native::lazy("eager", eager),
    ];
    vm.register_methods(Bt::Any, ANY);

    static PROMISE: &[Native] = &[
        Native::lazy("new", promise_new),
        Native::lazy("keep", promise_keep),
        Native::lazy("break", promise_break),
        Native::lazy("status", promise_status),
        Native::lazy("result", promise_result),
        Native::lazy("cause", promise_cause),
        Native::lazy("Bool", promise_bool),
        Native::lazy("so", promise_bool),
        Native::lazy("in", promise_in),
        Native::lazy("at", promise_at),
        Native::lazy("kept", promise_kept),
        Native::lazy("broken", promise_broken),
    ];
    vm.register_methods(Bt::Promise, PROMISE);
}

// ---- gather / take and laziness ------------------------------------------------------

/// `take $x` takes one element: `take 1, 2` and `take |@a` (arguments
/// slipped into the call, as in Rakudo) a List of them.
fn take(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = match a.len(vm) {
        0 => Value::NIL,
        1 => a.pos(vm, 0),
        _ => {
            let items = a.to_vec(vm);
            vm.new_list_from(0, &items)?
        }
    };
    // A Slip contributes its elements (`take slip(1, 2)`), as in Rakudo.
    vm.take_value(v)
}

/// `&__take-slip($x)` (prelude `map`): a Slip contributes its elements.
fn take_slip(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    vm.take_value(if v.is_empty() { Value::NIL } else { v })
}

/// `&__gather(&body, $is-lazy?)`: the lazy Seq of `gather BLOCK`.
fn gather(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let body = a.pos(vm, 0);
    if !vm.is_callable(body) {
        return Err(vm.die_str("gather needs a block"));
    }
    let lazy = a.pos(vm, 1);
    let is_lazy = !lazy.is_empty() && vm.truthy(lazy);
    vm.new_gather(body, Value::EMPTY, is_lazy)
}

/// `&__lazy-step(&step, $is-lazy?)`: a lazy Seq whose elements are the
/// values `step()` returns until it returns `IterationEnd`, each computed
/// when a consumer needs it, in the consumer's coroutine (the prelude's
/// lazy `map`/`grep`, `.lazy`, `xx *`, infinite `...`).
fn lazy_step(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let step = a.pos(vm, 0);
    if !vm.is_callable(step) {
        return Err(vm.die_str("__lazy-step needs a callable"));
    }
    let lazy = a.pos(vm, 1);
    let is_lazy = !lazy.is_empty() && vm.truthy(lazy);
    vm.new_step_list(step, Value::EMPTY, is_lazy)
}

/// `.list`, `.cache`, `.iterator`: a pending lazy list stays lazy (it
/// caches what it reifies, so a `for` loop does not consume it, as in
/// Rakudo); anything else as `.list` always did.
fn list(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    if vm.lazy_pending(v.decont()) {
        vm.mark_cached(v.decont());
        return Ok(v.decont());
    }
    as_list(vm, v)
}

/// `.cache`: as `.list`, but a Seq becomes a List (Rakudo); a pending
/// lazy list keeps its elements from now on and is returned as it is, a
/// List from now on ([`Vm::cache_lazy`]; `constant @C = gather {...}` is
/// a List, ADR 0016 D4).
fn cache(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.lazy_pending(v) {
        vm.cache_lazy(v);
        return Ok(v);
    }
    let l = list(vm, h, a)?;
    if vm.kind_of(l) == kind::LIST
        && !vm.lazy_pending(l)
        && vm.list_flags(l) & vm_core::object::LF_SEQ != 0
    {
        let mark = vm.heap.save();
        vm.root(l.0)?;
        let r = copy_list(vm, l, 0);
        vm.heap.restore(mark);
        return r;
    }
    Ok(l)
}

/// `.Seq`: a lazy list is returned as it is; others are copied into a Seq.
fn seq(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.lazy_pending(v) {
        return Ok(v);
    }
    let l = as_list(vm, v)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let r = copy_list(vm, l, vm_core::object::LF_SEQ);
    vm.heap.restore(mark);
    r
}

/// True for an infinite Range.
fn infinite_range(vm: &Vm, v: Value) -> bool {
    vm.heap_kind(v) == kind::RANGE && matches!(vm.range_bounds_inf(v), Some((_, _, true)))
}

/// `.__lazy-list` (prelude): what a `for` loop should iterate without
/// reifying: a lazy list or an infinite Range as it is, else `.list`.
fn lazy_list(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.lazy_pending(v) || infinite_range(vm, v) {
        return Ok(v);
    }
    as_list(vm, v)
}

/// `.__lazy-source` (prelude): `map`/`grep` over this must stay lazy (a
/// pending or `.is-lazy` list, an infinite Range).
fn lazy_source(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    Ok(Value::bool(
        vm.lazy_pending(v) || vm.is_lazy_list(v) || infinite_range(vm, v),
    ))
}

/// `.is-lazy`: infinite sequences, `.lazy` lists and infinite Ranges.
fn is_lazy(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    Ok(Value::bool(vm.is_lazy_list(v) || infinite_range(vm, v)))
}

/// `.lazy`: an `.is-lazy` Seq over the invocant, read element by element.
fn lazy(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.is_lazy_list(v) && vm.lazy_pending(v) {
        return Ok(v);
    }
    vm.lazy_over(v)
}

/// `.eager`: every element, even of an `.is-lazy` list (the result is
/// not lazy).
fn eager(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    if vm.lazy_pending(v) {
        return Err(Ctl::Reify(v, REIFY_EAGER));
    }
    if vm.is_lazy_list(v) {
        return copy_list(vm, v, vm_core::object::LF_SEQ);
    }
    as_list(vm, v)
}

/// A plain list (`flags`) with the elements of the rooted list `l`, built
/// on the GC heap.
fn copy_list(vm: &mut Vm, l: Value, flags: u8) -> VmResult<Value> {
    let n = vm.list_len(l);
    let out = vm.new_list_cap(flags, n)?;
    for i in 0..n {
        let x = vm.list_get(l, i);
        vm.list_set_raw(out, i, x);
    }
    vm.set_field(out, 1, Value::int(n as i32));
    Ok(out)
}

// ---- start / await / sleep -------------------------------------------------------------

/// `&__start(&body, $quiet?)`: `start BLOCK`. With `$quiet` (the
/// prelude's `.then`) the Promise is not reported when sunk and broken.
fn start(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let body = a.pos(vm, 0);
    if !vm.is_callable(body) {
        return Err(vm.die_str("start needs a block"));
    }
    let p = vm.spawn(body)?;
    let quiet = a.pos(vm, 1);
    if !quiet.is_empty() && vm.truthy(quiet) {
        let flags = vm.field(p, vm_core::coro::pw::FLAGS).as_int() & !vm_core::coro::PF_START;
        vm.set_field(p, vm_core::coro::pw::FLAGS, Value::int(flags));
    }
    Ok(p)
}

fn promise_arg(vm: &mut Vm, p: Value) -> VmResult<Value> {
    let p = p.decont();
    if vm.is_promise(p) {
        return Ok(p);
    }
    let mut m = alloc::string::String::from("Can only specify Awaitable objects to await (got a ");
    m.push_str(vm.class_name(vm.class_of(p)));
    m.push(')');
    Err(vm.die_str(&m))
}

/// `&__await($p)`: the result of a Promise (the cause is rethrown).
fn await_one(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = promise_arg(vm, a.pos(vm, 0))?;
    vm.await_promise(p)
}

/// `&__wait($p)`: waits until the Promise is resolved, either way.
fn wait(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = promise_arg(vm, a.pos(vm, 0))?;
    vm.wait_promise(p)?;
    Ok(Value::NIL)
}

/// `&__yield()`: lets the other ready coroutines run first.
fn yield_now(vm: &mut Vm, _h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    vm.yield_now()?;
    Ok(Value::NIL)
}

/// Microseconds for a duration in seconds (negative and NaN: 0).
fn micros(secs: f64) -> u64 {
    if secs > 0.0 {
        let us = secs * 1e6;
        if us >= u64::MAX as f64 {
            u64::MAX
        } else {
            us as u64
        }
    } else {
        0
    }
}

/// `sleep $s`: parks the current coroutine until the HAL clock has
/// advanced by `$s` seconds; other coroutines run meanwhile.
fn sleep(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let secs = if v.is_empty() { 0.0 } else { num_arg(vm, v)? };
    let us = micros(secs);
    if us == 0 {
        return Ok(Value::NIL);
    }
    let deadline = h.now_us().saturating_add(us);
    // The deadline is fixed now; the wait itself is retried after wakes.
    let d = vm.new_num(deadline as f64)?;
    match vm.global("&__sleep-until") {
        Some(f) => Err(Ctl::Call(CallReq::call(f, &[d], None))),
        None => Err(vm.die_str("&__sleep-until is missing")),
    }
}

/// `&__sleep-until($deadline-us)`.
fn sleep_until(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let d = num_arg(vm, v)?;
    vm.sleep_until(h, if d > 0.0 { d as u64 } else { 0 })?;
    Ok(Value::NIL)
}

// ---- Promise ------------------------------------------------------------------------------

fn self_promise(vm: &mut Vm, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 0).decont();
    if vm.is_promise(p) {
        return Ok(p);
    }
    Err(vm.die_str("Cannot call this method on a Promise type object"))
}

/// `Promise.new`.
fn promise_new(vm: &mut Vm, _h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    vm.new_promise(false)
}

/// `.keep($value = True)`.
fn promise_keep(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = self_promise(vm, a)?;
    let v = a.pos(vm, 1);
    let v = if v.is_empty() { Value::TRUE } else { v };
    vm.promise_resolve(p, false, v)?;
    Ok(Value::NIL)
}

/// The exception a broken Promise carries for `$cause` (an exception as
/// it is, anything else in `X::AdHoc`; no cause: "Died").
fn cause_exception(vm: &mut Vm, c: Value) -> VmResult<Value> {
    if c.is_empty() {
        return vm.new_exception(Bt::X_AdHoc, "Died");
    }
    match vm.die_value(c) {
        Ctl::Throw(e) => Ok(e),
        other => Err(other),
    }
}

/// `.break($cause = "Died")`.
fn promise_break(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = self_promise(vm, a)?;
    let e = cause_exception(vm, a.pos(vm, 1))?;
    let mark = vm.heap.save();
    vm.root(e.0)?;
    let r = vm.promise_resolve(p, true, e);
    vm.heap.restore(mark);
    r?;
    Ok(Value::NIL)
}

/// `.status`: `Planned`, `Kept` or `Broken`.
fn promise_status(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = self_promise(vm, a)?;
    Ok(vm.promise_status_value(vm.promise_status(p)))
}

/// `.result`: waits; the result, or the cause thrown.
fn promise_result(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = self_promise(vm, a)?;
    vm.await_promise(p)
}

/// `.cause`: the exception of a broken Promise.
fn promise_cause(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = self_promise(vm, a)?;
    let st = vm.promise_status(p);
    if st == vm_core::coro::BROKEN {
        return Ok(vm.promise_value(p));
    }
    let mut m = alloc::string::String::from("Can only call cause on a broken promise (status: ");
    m.push_str(["Planned", "Kept", "Broken"][st.clamp(0, 2) as usize]);
    m.push(')');
    Err(vm.throw_bt(Bt::X_Promise_CauseOnlyValidOnBroken, &m))
}

/// `.Bool`: resolved (kept or broken).
fn promise_bool(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 0).decont();
    Ok(Value::bool(
        vm.is_promise(p) && vm.promise_status(p) != vm_core::coro::PLANNED,
    ))
}

/// A vowed Promise kept (with True) at HAL time `deadline`.
fn timer_promise(vm: &mut Vm, deadline: u64) -> VmResult<Value> {
    let p = vm.new_promise(true)?;
    let mark = vm.heap.save();
    vm.root(p.0)?;
    let r = vm.promise_keep_at(p, deadline);
    vm.heap.restore(mark);
    r.map(|_| p)
}

/// `Promise.in($seconds)`.
fn promise_in(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 1);
    let secs = if v.is_empty() { 0.0 } else { num_arg(vm, v)? };
    let deadline = h.now_us().saturating_add(micros(secs));
    timer_promise(vm, deadline)
}

/// `Promise.at($instant)` (an instant as `now` gives it: seconds of the
/// HAL clock).
fn promise_at(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 1);
    let t = if v.is_empty() { 0.0 } else { num_arg(vm, v)? };
    timer_promise(vm, micros(t))
}

/// `Promise.kept($value = True)`.
fn promise_kept(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 1);
    let v = if v.is_empty() { Value::TRUE } else { v };
    let p = vm.new_promise(false)?;
    vm.promise_resolve(p, false, v)?;
    Ok(p)
}

/// `Promise.broken($cause = "Died")`.
fn promise_broken(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let e = cause_exception(vm, a.pos(vm, 1))?;
    let mark = vm.heap.save();
    vm.root(e.0)?;
    let r = vm.new_promise(false).and_then(|p| {
        vm.root(p.0)?;
        vm.promise_resolve(p, true, e).map(|_| p)
    });
    vm.heap.restore(mark);
    r
}

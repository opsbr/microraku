//! GC control (ADR 0015 D5, D9): the natives behind the prelude's `GC`
//! module (`crates/prelude/raku/GC.raku`) and
//! `VM.request-garbage-collection`.
//!
//! * `&__gc-collect()`: a full collection now.
//! * `&__gc-info()`: a Hash of the heap's and the collector's figures; the
//!   keys `--info` also has (`heap-bytes`, `heap-used`, `heap-peak`,
//!   `gc-runs`, `gc-max-pause-us`) mean the same there.
//! * `&__gc-trace($n)`: starts the GC interval log with `$n` entries (0
//!   stops it); the ring lives in the Rust heap, is allocated fallibly and
//!   is capped at [`vm_core::GC_TRACE_MAX`].
//! * `&__gc-trace-log()`: the log so far, oldest first, as a List of
//!   `[start-us, end-us, kind]`.

use hal::Hal;
use vm_core::{Args, GcKind, Native, Value, Vm, VmResult};

use crate::int_arg;

/// Registered after every other native (see [`crate::install`]).
pub(crate) fn install(vm: &mut Vm) {
    static SUBS: &[Native] = &[
        Native::new("__gc-collect", collect),
        Native::new("__gc-info", info),
        Native::new("__gc-trace", trace),
        Native::new("__gc-trace-log", trace_log),
    ];
    vm.register_subs(SUBS);
}

/// `&__gc-collect()`: Nil.
fn collect(vm: &mut Vm, _h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    vm.collect_garbage();
    Ok(Value::NIL)
}

/// `&__gc-info()`: the figures as a Hash (see the module documentation).
fn info(vm: &mut Vm, _h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    let s = vm.stats();
    let g = vm.gc_times();
    let hs = vm.heap.stats();
    let (wrapped, tracing) = match vm.gc_trace() {
        Some(t) => (t.wrapped, true),
        None => (false, false),
    };
    let fields: [(&str, u64); 14] = [
        ("heap-bytes", hs.region_bytes as u64),
        ("heap-capacity", hs.limit as u64),
        ("heap-used", hs.used as u64),
        ("heap-peak", hs.peak as u64),
        ("heap-free", hs.limit.saturating_sub(hs.used) as u64),
        ("heap-live", hs.live_last as u64),
        ("largest-free", vm.heap.largest_free_bytes() as u64),
        ("gc-runs", u64::from(hs.collections)),
        ("gc-max-pause-us", u64::from(s.max_pause_us)),
        (
            "gc-last-pause-us",
            u64::from(vm.ticks_to_us(g.last_pause_ticks.into())),
        ),
        (
            "gc-max-mark-us",
            u64::from(vm.ticks_to_us(g.max_mark_ticks.into())),
        ),
        (
            "gc-max-sweep-us",
            u64::from(vm.ticks_to_us(g.max_sweep_ticks.into())),
        ),
        ("allocated-since-gc", hs.allocated_since_gc),
        (
            "alloc-max-us",
            u64::from(vm.ticks_to_us(g.alloc_max_ticks.into())),
        ),
    ];
    let h = vm.new_hash(fields.len() + 2)?;
    let mark = vm.heap.save();
    vm.root(h.0)?;
    let r = (|| {
        for (k, v) in fields {
            let n = vm.int_result(v.min(i64::MAX as u64) as i64)?;
            vm.root(n.0)?;
            put(vm, h, k, n)?;
        }
        put(vm, h, "gc-tracing", Value::bool(tracing))?;
        put(vm, h, "gc-trace-wrapped", Value::bool(wrapped))
    })();
    vm.heap.restore(mark);
    r.map(|_| h)
}

/// Stores `v` (rooted or not a heap value) under the key `k` of `h`
/// (rooted).
fn put(vm: &mut Vm, h: Value, k: &str, v: Value) -> VmResult<()> {
    let key = vm.new_str(k)?;
    let mark = vm.heap.save();
    vm.root(key.0)?;
    let r = vm.hash_set(h, key, v);
    vm.heap.restore(mark);
    r.map(|_| ())
}

/// `&__gc-trace($n)`: Nil; dies when `$n` is negative or above the cap,
/// the port has no GC clock, or the Rust heap cannot hold the ring.
fn trace(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let n = a.pos(vm, 0);
    let n = int_arg(vm, n)?;
    let n = usize::try_from(n).unwrap_or(usize::MAX);
    match vm.gc_trace_start(n, true) {
        Ok(()) => Ok(Value::NIL),
        Err(e) => Err(vm.die_str(e.message())),
    }
}

/// `&__gc-trace-log()`: `[start-us, end-us, kind]` per entry, oldest
/// first (empty when not tracing). Times are microseconds since the trace
/// started; the kind is a Str (`alloc`, `stress`, `explicit`). The entries
/// are those held when it was called (building the list may collect and
/// log more).
fn trace_log(vm: &mut Vm, _h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    let out = vm.new_list_from(vm_core::object::LF_ARRAY, &[])?;
    let mark = vm.heap.save();
    vm.root(out.0)?;
    let n = vm.gc_trace().map_or(0, |t| t.len());
    let r = (|| {
        for i in 0..n {
            let Some((e, tpu)) = vm
                .gc_trace()
                .and_then(|t| Some((t.get(i)?, t.ticks_per_us)))
            else {
                break;
            };
            let inner = vm.heap.save();
            let start = vm.int_result(i64::from(e.start / tpu))?;
            vm.root(start.0)?;
            let end = vm.int_result(i64::from(e.end / tpu))?;
            vm.root(end.0)?;
            let kind = GcKind::from_code(e.kind).map_or("?", GcKind::name);
            let kind = vm.new_str(kind)?;
            vm.root(kind.0)?;
            let entry = vm.new_list_from(vm_core::object::LF_ARRAY, &[start, end, kind])?;
            vm.root(entry.0)?;
            vm.list_push(out, entry)?;
            vm.heap.restore(inner);
        }
        Ok(())
    })();
    vm.heap.restore(mark);
    r.map(|_: ()| out)
}

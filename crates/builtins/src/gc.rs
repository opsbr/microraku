//! GC control (ADR 0015 D5, D9): the natives behind the prelude's `GC`
//! module (`crates/prelude/raku/GC.raku`) and
//! `VM.request-garbage-collection`.
//!
//! * `&__gc-collect()`: a full collection now.
//! * `&__gc-info()`: a Hash of the heap's and the collector's figures; the
//!   keys `--info` also has (`heap-bytes`, `heap-used`, `heap-peak`,
//!   `gc-runs`, `gc-max-pause-us`, `gc-seal-us`, `heap-sealed`) mean the
//!   same there. `heap-sealed` is the bytes of the immortal boot prefix
//!   and `gc-seal-us` the end-of-boot collection before the seal (ADR
//!   0015 D7), which `gc-runs` and the pause maxima leave out.
//! * `&__gc-trace($n)`: starts the GC interval log with `$n` entries (0
//!   stops it); the ring lives in the Rust heap, is allocated fallibly and
//!   is capped at [`vm_core::GC_TRACE_MAX`].
//! * `&__gc-trace-log()`: the log so far, oldest first, as a List of
//!   `[start-us, end-us, kind]`.
//! * `&__gc-threshold()`, `&__gc-threshold($bytes)`: the collection
//!   threshold (net bytes since the last collection), Inf when off; sets
//!   it (`Inf` turns it off) and returns the new value.
//! * `&__gc-idle()`, `&__gc-idle($on)`: idle-time collection (ADR 0015
//!   D5) on or off; sets it and returns the new value.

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
        Native::new("__gc-threshold", threshold),
        Native::new("__gc-idle", idle),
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
    let gi = vm.gc_idle();
    let largest = vm.heap.largest_free_bytes();
    let hs = vm.heap.stats();
    let (wrapped, tracing) = match vm.gc_trace() {
        Some(t) => (t.wrapped, true),
        None => (false, false),
    };
    let fields: [(&str, u64); 19] = [
        ("heap-bytes", hs.region_bytes as u64),
        ("heap-capacity", hs.limit as u64),
        ("heap-used", hs.used as u64),
        ("heap-peak", hs.peak as u64),
        ("heap-free", hs.limit.saturating_sub(hs.used) as u64),
        ("heap-live", hs.live_last as u64),
        ("largest-free", largest as u64),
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
            u64::from(vm.ticks_to_us(hs.alloc_max_ticks.into())),
        ),
        (
            "alloc-sweep-max-us",
            u64::from(vm.ticks_to_us(hs.alloc_sweep_max_ticks.into())),
        ),
        ("gc-idle-runs", u64::from(gi.runs)),
        ("gc-idle-overruns", u64::from(gi.overruns)),
        // The immortal boot prefix (ADR 0015 D7).
        ("heap-sealed", vm.heap.sealed_bytes() as u64),
        ("gc-seal-us", u64::from(vm.ticks_to_us(g.seal_ticks.into()))),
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

/// `&__gc-threshold()` / `&__gc-threshold($bytes)`: the threshold in
/// bytes, or Inf when off; a non-negative Int sets it, Inf turns it off.
fn threshold(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if a.len(vm) > 0 {
        let v = a.pos(vm, 0);
        let n = int_arg(vm, v)?;
        if n < 0 {
            return Err(vm.die_str("GC::threshold: the threshold must be >= 0 (or Inf)"));
        }
        let bytes = if n == i64::MAX {
            usize::MAX // gc::NO_THRESHOLD
        } else {
            usize::try_from(n).unwrap_or(usize::MAX - 1)
        };
        vm.heap.set_threshold(bytes);
    }
    match vm.heap.threshold() {
        usize::MAX => vm.new_num(f64::INFINITY),
        t => vm.int_result(t as i64),
    }
}

/// `&__gc-idle()` / `&__gc-idle($on)`: whether idle-time collection is on;
/// an argument sets it.
fn idle(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if a.len(vm) > 0 {
        let v = a.pos(vm, 0);
        let on = vm.truthy_checked(v)?;
        vm.set_gc_idle(on);
    }
    Ok(Value::bool(vm.gc_idle().on))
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
/// started; the kind is a Str (`alloc`, `stress`, `explicit`,
/// `threshold`, `idle`, `sweep`: a lazy sweep's chunks at idle). The entries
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

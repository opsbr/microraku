//! Time: `now` and `time`, and the `Instant` and `Duration` types.
//!
//! An Instant is a point of the HAL's monotonic clock in seconds since
//! boot (Rakudo counts TAI seconds since 1970; a board has no calendar
//! clock), stored as a Num (`vm_core::object::kind::INSTANT`). Arithmetic
//! follows Rakudo (`Instant - Instant` is a Duration, `Instant + Real` an
//! Instant; `vm_core::ops`), and both print like Rakudo's
//! (`Instant:1.5`, `Duration.new(1.5)`).

use hal::Hal;
use vm_core::{Args, Bt, Native, Value, Vm, VmResult};

use crate::num_arg;

pub(crate) fn install(vm: &mut Vm) {
    static SUBS: &[Native] = &[Native::new("now", now), Native::new("time", time)];
    vm.register_subs(SUBS);
    static INSTANT: &[Native] = &[
        Native::new("from-posix", from_posix),
        Native::new("to-posix", to_posix),
    ];
    vm.register_methods(Bt::Instant, INSTANT);
    static INSTANT_DURATION: &[Native] = &[Native::new("Instant", instant)];
    vm.install_natives(INSTANT_DURATION, false, &[Bt::Instant, Bt::Duration]);
    static DURATION: &[Native] = &[Native::new("new", duration_new), Native::new("tai", tai)];
    vm.register_methods(Bt::Duration, DURATION);
}

/// `now`: the HAL clock as an Instant.
fn now(vm: &mut Vm, h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    let us = h.now_us();
    vm.new_instant(us as f64 / 1e6, false)
}

/// `time`: whole seconds of the HAL clock.
fn time(vm: &mut Vm, h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    let s = (h.now_us() / 1_000_000) as i64;
    vm.int_result(s)
}

/// The seconds argument at index `i` (0 when missing).
fn secs_arg(vm: &mut Vm, a: &Args, i: usize) -> VmResult<f64> {
    let v = a.pos(vm, i);
    if v.is_empty() {
        return Ok(0.0);
    }
    num_arg(vm, v)
}

/// `Instant.from-posix($seconds)`: the Instant at that many seconds of the
/// HAL clock.
fn from_posix(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = secs_arg(vm, a, 1)?;
    vm.new_instant(s, false)
}

/// `.to-posix`: `(seconds, False)` (no leap second).
fn to_posix(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = secs_arg(vm, a, 0)?;
    let n = vm.new_num(s)?;
    let mark = vm.heap.save();
    vm.root(n.0)?;
    let r = vm.new_list_from(0, &[n, Value::FALSE]);
    vm.heap.restore(mark);
    r
}

/// `.Instant`: an Instant as it is.
fn instant(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0).decont();
    match vm.instant_of(v) {
        Some((_, false)) => Ok(v),
        _ => {
            let s = secs_arg(vm, a, 0)?;
            vm.new_instant(s, false)
        }
    }
}

/// `Duration.new($seconds)`.
fn duration_new(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = secs_arg(vm, a, 1)?;
    vm.new_instant(s, true)
}

/// `.tai`: the seconds of a Duration.
fn tai(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = secs_arg(vm, a, 0)?;
    vm.new_num(s)
}

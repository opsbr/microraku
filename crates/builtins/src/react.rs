//! The natives under Supplies and `react`/`whenever`
//! (`docs/adr/0009-supplies-react-and-hal-events.md`): HAL event
//! subscriptions (`vm_core::events`), detached tasks for the pumps of
//! Supply taps, and the board's pins (`use Board`). The Supply, Supplier
//! and Tap classes, `react`, `supply` and `whenever` are in the prelude;
//! these natives only translate its calls into the VM and the HAL.

use hal::{Edges, Hal, PinMode, Pull, SourceId};
use vm_core::events::{EV_FALLING, EV_RISING};
use vm_core::{Args, Bt, Native, Value, Vm, VmResult};

use crate::{int_arg, num_arg};

pub(crate) fn install(vm: &mut Vm) {
    static SUBS: &[Native] = &[
        Native::new("__spawn", spawn),
        Native::new("__event-timer", event_timer),
        Native::new("__event-pin", event_pin),
        Native::new("__event-next", event_next),
        Native::new("__event-edge", event_edge),
        Native::new("__event-tick", event_tick),
        Native::new("__event-close", event_close),
        Native::new("__now-us", now_us),
        Native::new("__emit-outside", emit_outside),
        Native::new("__done-outside", done_outside),
        Native::new("__pin-configure", pin_configure),
        Native::new("__pin-set", pin_set),
        Native::new("__pin-read", pin_read),
        Native::new("__pin-toggle", pin_toggle),
        Native::new("__pin-dropped", pin_dropped),
        Native::new("__pin-pull", pin_pull),
    ];
    vm.register_subs(SUBS);
}

/// `&__spawn(&body, $arg?)`: a detached task (no Promise; an exception
/// escaping it ends the program).
fn spawn(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let body = a.pos(vm, 0);
    if !vm.is_callable(body) {
        return Err(vm.die_str("__spawn needs a callable"));
    }
    let arg = if a.len(vm) > 1 {
        a.pos(vm, 1)
    } else {
        Value::EMPTY
    };
    vm.spawn_detached(body, arg)?;
    Ok(Value::NIL)
}

/// Microseconds for a duration in seconds (negative and NaN: 0).
fn micros(secs: f64) -> u64 {
    if secs > 0.0 {
        let us = secs * 1e6 + 0.5;
        if us >= u64::MAX as f64 {
            u64::MAX
        } else {
            us as u64
        }
    } else {
        0
    }
}

/// `&__event-timer($delay, $period)` (seconds; period 0: once): a
/// subscription to a HAL timer, or Nil when the HAL has no free timer.
fn event_timer(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (d, p) = (a.pos(vm, 0), a.pos(vm, 1));
    let delay = micros(num_arg(vm, d)?);
    let period = micros(num_arg(vm, p)?);
    Ok(vm.subscribe_timer(h, delay, period)?.unwrap_or(Value::NIL))
}

/// Compile-time code cannot use pins (ADR 0016 D6): every pin native and
/// `&__board-pin` check this first, so the message is the same wherever
/// the program is compiled (the tethered compile VM has no pin names).
fn no_pins_at_compile_time(vm: &mut Vm) -> VmResult<()> {
    if vm.compile_time {
        return Err(vm.die_str(
            "compile-time code cannot use pins: BEGIN and constant run while the program is compiled",
        ));
    }
    Ok(())
}

fn pin_number(vm: &mut Vm, v: Value) -> VmResult<u16> {
    no_pins_at_compile_time(vm)?;
    let n = int_arg(vm, v)?;
    if !(0..=SourceId::MAX_INDEX as i64).contains(&n) {
        return Err(vm.hal_error("pin", hal::HalError::InvalidPin));
    }
    Ok(n as u16)
}

/// `&__event-pin($pin, $edges)` (edges: 1 rising, 2 falling, 3 both): a
/// subscription to an input pin's edges.
fn event_pin(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (p, e) = (a.pos(vm, 0), a.pos(vm, 1));
    let pin = pin_number(vm, p)?;
    let edges = Edges::from_bits(int_arg(vm, e)? as u8);
    if edges.is_empty() {
        return Err(vm.die_str("a pin subscription needs rising or falling edges"));
    }
    vm.subscribe_pin(h, pin, edges)
}

fn subscription_arg(vm: &mut Vm, a: &Args) -> VmResult<Value> {
    let s = a.pos(vm, 0).decont();
    if vm.is_subscription(s) {
        return Ok(s);
    }
    Err(vm.die_str("not an event subscription"))
}

/// `&__event-next($sub)`: waits for the next event and returns its
/// Instant (one 16-byte object, the only allocation per event), or Nil
/// once the subscription is closed. The edge is read afterwards with
/// `&__event-edge` (ADR 0015 D3).
fn event_next(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = subscription_arg(vm, a)?;
    let Some((t_us, _)) = vm.next_event(s)? else {
        return Ok(Value::NIL);
    };
    vm.new_instant(t_us as f64 / 1e6, false)
}

/// `&__event-edge($sub)`: the edge of the event `&__event-next` returned
/// last: True rising, False falling, Nil for a timer. No allocation.
fn event_edge(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = subscription_arg(vm, a)?;
    Ok(match vm.last_event_code(s) {
        EV_RISING => Value::TRUE,
        EV_FALLING => Value::FALSE,
        _ => Value::NIL,
    })
}

/// `&__event-tick($sub)`: waits like `&__event-next` and returns True, or
/// Nil once the subscription is closed, without making an Instant: the
/// pump of `Supply.interval` emits a counter, not the time.
fn event_tick(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = subscription_arg(vm, a)?;
    Ok(match vm.next_event(s)? {
        Some(_) => Value::TRUE,
        None => Value::NIL,
    })
}

/// `&__event-close($sub)`.
fn event_close(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = subscription_arg(vm, a)?;
    vm.unsubscribe(h, s);
    Ok(Value::NIL)
}

/// `&__now-us()`: the HAL clock in microseconds, as a Num (exact for
/// centuries; an Int would overflow after 18 minutes).
fn now_us(vm: &mut Vm, h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    let us = h.now_us();
    vm.new_num(us as f64)
}

/// `emit` outside a `supply` or `react` block.
fn emit_outside(vm: &mut Vm, _h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    Err(vm.throw_bt(Bt::X_ControlFlow, "emit without supply or react"))
}

/// `done` outside a `supply` or `react` block.
fn done_outside(vm: &mut Vm, _h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    Err(vm.throw_bt(Bt::X_ControlFlow, "done without supply or react"))
}

// ---- pins (`use Board`) -----------------------------------------------------------------

/// `&__pin-configure($pin, $output, $pull)` (pull: 0 none, 1 up, 2 down).
fn pin_configure(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (p, o, u) = (a.pos(vm, 0), a.pos(vm, 1), a.pos(vm, 2));
    let pin = pin_number(vm, p)?;
    let mode = if vm.truthy(o) {
        PinMode::Output
    } else {
        PinMode::Input
    };
    let pull = pull_code(vm, u)?;
    h.pin_configure(pin, mode, pull)
        .map_err(|e| vm.hal_error("cannot configure pin", e))?;
    Ok(Value::NIL)
}

/// The Board module's pull code: 0 none, 1 up, 2 down.
fn pull_code(vm: &mut Vm, v: Value) -> VmResult<Pull> {
    Ok(match int_arg(vm, v)? {
        1 => Pull::Up,
        2 => Pull::Down,
        _ => Pull::None,
    })
}

/// `&__pin-pull($pin, $pull)` (pull codes as above): changes an input's
/// pull and keeps its edge listening (`Pins::pin_pull`).
fn pin_pull(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (p, u) = (a.pos(vm, 0), a.pos(vm, 1));
    let pin = pin_number(vm, p)?;
    let pull = pull_code(vm, u)?;
    h.pin_pull(pin, pull)
        .map_err(|e| vm.hal_error("cannot change the pull of pin", e))?;
    Ok(Value::NIL)
}

/// `&__pin-set($pin, $level)`.
fn pin_set(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (p, l) = (a.pos(vm, 0), a.pos(vm, 1));
    let pin = pin_number(vm, p)?;
    let high = vm.truthy(l);
    h.pin_set(pin, high)
        .map_err(|e| vm.hal_error("cannot set pin", e))?;
    Ok(Value::NIL)
}

/// `&__pin-read($pin)`: the level as a Bool.
fn pin_read(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 0);
    let pin = pin_number(vm, p)?;
    let high = h
        .pin_read(pin)
        .map_err(|e| vm.hal_error("cannot read pin", e))?;
    Ok(Value::bool(high))
}

/// `&__pin-toggle($pin)`: the new level as a Bool.
fn pin_toggle(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 0);
    let pin = pin_number(vm, p)?;
    let high = h
        .pin_toggle(pin)
        .map_err(|e| vm.hal_error("cannot toggle pin", e))?;
    Ok(Value::bool(high))
}

/// `&__pin-dropped($pin)`: edge events of the pin lost to a full queue.
fn pin_dropped(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 0);
    let pin = pin_number(vm, p)?;
    let n = vm.source_dropped(h, SourceId::pin(pin));
    vm.int_result(n as i64)
}

// ---- the board (`Board::name()`, `Board::chip()`, `Pin.new('LED')`) -------------

/// The board natives (ADR 0014 D6), registered after every other native
/// (see [`crate::install`]).
pub(crate) fn install_board(vm: &mut Vm) {
    static SUBS: &[Native] = &[
        Native::new("__board", board),
        Native::new("__board-pin", board_pin),
    ];
    vm.register_subs(SUBS);
}

/// `&__board($what)`: the board's `name` or `chip` (`Vm::board`), Nil when
/// the VM does not know it.
fn board(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let w = a.pos(vm, 0);
    let what = crate::text(vm, w)?;
    let b = vm.board;
    let s = match what.as_str() {
        "name" => b.name,
        "chip" => b.chip,
        _ => return Err(vm.die_str("__board: 'name' or 'chip'")),
    };
    if s.is_empty() {
        return Ok(Value::NIL);
    }
    vm.new_str(s)
}

/// `&__board-pin($name)`: the pin number a name means on this board
/// (`LED`, `GP15`); dies when the board has no such pin.
fn board_pin(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    no_pins_at_compile_time(vm)?;
    let n = a.pos(vm, 0);
    let name = crate::text(vm, n)?;
    let b = vm.board;
    match (b.pin)(&name) {
        Some(p) => vm.int_result(i64::from(p)),
        None => {
            let mut m = alloc::string::String::from("this board (");
            m.push_str(if b.name.is_empty() { "unknown" } else { b.name });
            m.push_str(") has no pin named ");
            m.push_str(&name);
            Err(vm.die_str(&m))
        }
    }
}

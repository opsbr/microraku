//! Output (`say`, `print`, `put`, `note`, `dd`, `printf`), `die`, `warn`,
//! `exit`, `fail` and randomness.

use alloc::string::String;
use hal::Hal;
use vm_core::fmt::Mode;
use vm_core::object::kind;
use vm_core::{Args, Bt, Ctl, Value, Vm, VmResult};

use crate::{methods, prelude_call, text};

pub(crate) fn install(vm: &mut Vm) {
    // Output formats lazy lists itself (`.gist` reifies 100 elements,
    // `.is-lazy` lists print as `(...)`).
    vm.register_sub_lazy("say", say);
    vm.register_sub_lazy("print", print);
    vm.register_sub_lazy("put", put);
    vm.register_sub_lazy("note", note);
    vm.register_sub_lazy("dd", dd);
    vm.register_sub("die", die);
    vm.register_sub("warn", warn);
    vm.register_sub("exit", exit);
    vm.register_sub("__end-phaser", end_phaser);
    vm.register_sub("__fail", fail);
    vm.register_sub("__bind-failure", bind_failure);
    vm.register_sub("rand", rand);
    vm.register_sub("srand", srand);
    vm.register_method_lazy(Bt::Mu, "say", say);
    vm.register_method_lazy(Bt::Mu, "print", print);
    vm.register_method_lazy(Bt::Mu, "put", put);
    vm.register_method_lazy(Bt::Mu, "note", note);
    vm.register_method_lazy(Bt::Mu, "dd", dd);
    methods(vm, &[Bt::Exception], "fail", exc_fail);
}

/// Formats every argument; on user code, hands the whole call to the
/// prelude's slow path (`&__out-slow`).
fn render(vm: &mut Vm, a: &Args, mode: Mode, out: &mut String) -> Result<(), Ctl> {
    for i in 0..a.len(vm) {
        let v = a.pos(vm, i);
        if let Some((b, _)) = vm.str_parts(v) {
            out.push_str(core::str::from_utf8(b).unwrap_or(""));
            continue;
        }
        let s = vm.format(v, mode)?;
        out.push_str(&s);
    }
    Ok(())
}

/// True when every argument can be written to the console piece by piece
/// without building the whole text first (strings, numbers, Int ranges and,
/// in Str mode, lists of those): big outputs then need no Rust-heap buffer
/// (the board's Rust heap is small).
fn streamable(vm: &Vm, a: &Args, mode: Mode) -> bool {
    (0..a.len(vm)).all(|i| {
        let v = a.pos(vm, i);
        if plain(vm, v) {
            return true;
        }
        if mode != Mode::Str {
            return false;
        }
        let d = v.decont();
        match vm.kind_of(d) {
            kind::RANGE => vm.int_range_bounds(d).is_some(),
            kind::LIST => {
                !vm.lazy_pending(d)
                    && !vm.is_lazy_list(d)
                    && (0..vm.list_len(d)).all(|j| plain(vm, vm.list_get(d, j)))
            }
            _ => false,
        }
    })
}

/// A defined Str, Int or Num (formatted the same by gist and Str).
fn plain(vm: &Vm, v: Value) -> bool {
    vm.is_int(v) || vm.is_str(v) || vm.num_of(v).is_some()
}

/// Writes the arguments (see [`streamable`]) in small chunks.
fn stream(vm: &mut Vm, h: &mut dyn Hal, a: &Args, newline: bool) {
    let mut buf = String::new();
    let flush = |h: &mut dyn Hal, buf: &mut String| {
        h.console_write(buf.as_bytes());
        buf.clear();
    };
    for i in 0..a.len(vm) {
        let v = a.pos(vm, i);
        let d = v.decont();
        if let Some((b, _)) = vm.str_parts(v) {
            flush(h, &mut buf);
            h.console_write(b);
            continue;
        }
        match vm.kind_of(d) {
            kind::RANGE => {
                if let Some((lo, hi)) = vm.int_range_bounds(d) {
                    for n in lo..=hi {
                        if n > lo {
                            buf.push(' ');
                        }
                        vm_core::numfmt::push_i64(&mut buf, n);
                        if buf.len() >= 256 {
                            flush(h, &mut buf);
                        }
                    }
                }
            }
            kind::LIST if !v.is_small_int() => {
                for j in 0..vm.list_len(d) {
                    if j > 0 {
                        buf.push(' ');
                    }
                    let x = vm.list_get(d, j);
                    if let Some((b, _)) = vm.str_parts(x) {
                        flush(h, &mut buf);
                        h.console_write(b);
                    } else if let Ok(s) = vm.format(x, Mode::Str) {
                        buf.push_str(&s);
                    }
                    if buf.len() >= 256 {
                        flush(h, &mut buf);
                    }
                }
            }
            _ => {
                if let Ok(s) = vm.format(v, Mode::Str) {
                    buf.push_str(&s);
                }
            }
        }
    }
    if newline {
        buf.push('\n');
    }
    flush(h, &mut buf);
}

/// Writes strings and numbers to standard error piece by piece (`note`),
/// for the same reason as [`stream`]: a large string is never copied whole
/// into the Rust heap (the VM's standard-error buffer may be bounded:
/// [`Vm::stderr_max`]).
fn stream_err(vm: &mut Vm, a: &Args, mode: Mode, newline: bool) {
    let mut piece = [0u8; 256];
    for i in 0..a.len(vm) {
        let v = a.pos(vm, i);
        let Some(len) = vm.str_parts(v).map(|(b, _)| b.len()) else {
            if let Ok(s) = vm.format(v, mode) {
                vm.write_err(s.as_bytes());
            }
            continue;
        };
        let mut off = 0;
        while off < len {
            let n = (len - off).min(piece.len());
            let Some((b, _)) = vm.str_parts(v) else { break };
            piece[..n].copy_from_slice(&b[off..off + n]);
            vm.write_err(&piece[..n]);
            off += n;
        }
    }
    if newline {
        vm.write_err(b"\n");
    }
}

fn output(
    vm: &mut Vm,
    h: &mut dyn Hal,
    a: &Args,
    mode: Mode,
    newline: bool,
    err: bool,
) -> VmResult<Value> {
    if streamable(vm, a, mode) {
        if err {
            stream_err(vm, a, mode, newline);
        } else {
            stream(vm, h, a, newline);
        }
        return Ok(Value::TRUE);
    }
    let mut out = String::new();
    match render(vm, a, mode, &mut out) {
        Ok(()) => {}
        Err(Ctl::Call(_)) => {
            // Some argument needs user code: let the prelude format it.
            let items = a.to_vec(vm);
            let l = vm.new_list_from(0, &items)?;
            let which = match (mode, newline, err) {
                (Mode::Gist, true, false) => 0,
                (Mode::Str, false, false) => 1,
                (Mode::Str, true, false) => 2,
                _ => 3,
            };
            return prelude_call(vm, "&__out-slow", &[l, Value::int(which)]);
        }
        Err(e) => return Err(e),
    }
    if newline {
        out.push('\n');
    }
    if err {
        vm.write_err(out.as_bytes());
    } else {
        h.console_write(out.as_bytes());
    }
    Ok(Value::TRUE)
}

fn say(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    output(vm, h, a, Mode::Gist, true, false)
}

fn print(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    output(vm, h, a, Mode::Str, false, false)
}

fn put(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    output(vm, h, a, Mode::Str, true, false)
}

fn note(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if a.is_empty(vm) {
        vm.write_err(b"Noted\n");
        return Ok(Value::TRUE);
    }
    output(vm, h, a, Mode::Gist, true, true)
}

fn dd(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let mut out = String::new();
    for i in 0..a.len(vm) {
        if i > 0 {
            out.push_str(", ");
        }
        let v = a.pos(vm, i);
        let s = vm.format(v, Mode::Raku)?;
        out.push_str(&s);
    }
    out.push('\n');
    vm.write_err(out.as_bytes());
    Ok(Value::NIL)
}

fn die(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if a.len(vm) == 1 {
        let v = a.pos(vm, 0);
        return Err(vm.die_value(v));
    }
    if a.is_empty(vm) {
        return Err(vm.die_str("Died"));
    }
    let mut s = String::new();
    for i in 0..a.len(vm) {
        let v = a.pos(vm, i);
        s.push_str(&text(vm, v)?);
    }
    Err(vm.die_str(&s))
}

fn warn(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let mut s = String::new();
    for i in 0..a.len(vm) {
        let v = a.pos(vm, i);
        s.push_str(&text(vm, v)?);
    }
    if s.is_empty() {
        s.push_str("Warning: something's wrong");
    }
    s.push('\n');
    vm.write_err(s.as_bytes());
    Ok(Value::NIL)
}

fn exit(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let code = match a.pos(vm, 0) {
        Value::EMPTY => 0,
        v => crate::int_arg(vm, v)?.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
    };
    vm.exit_code = Some(code);
    Err(vm.throw_bt(Bt::X_ControlFlow, "exit"))
}

/// `__end-phaser(&block)`: registers an `END` phaser (the compiler emits
/// the call where the phaser is declared; the port runs them at exit).
fn end_phaser(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let b = a.pos(vm, 0);
    if !vm.is_callable(b) {
        return Err(vm.die_str("END phaser is not callable"));
    }
    vm.add_end_phaser(b);
    Ok(Value::NIL)
}

/// `fail(...)`: a Failure wrapping the exception (or an `X::AdHoc`).
fn fail(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let e = if v.is_empty() {
        vm.new_exception(Bt::X_AdHoc, "Failed")?
    } else if vm.is_exception(v) {
        v
    } else {
        match vm.die_value(v) {
            Ctl::Throw(e) => e,
            c => return Err(c),
        }
    };
    let mark = vm.heap.save();
    vm.heap.push(e.0);
    let f = vm.new_failure(e);
    vm.heap.restore(mark);
    f
}

fn exc_fail(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let e = a.pos(vm, 0);
    vm.new_failure(e)
}

fn bind_failure(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let m = a.pos(vm, 0);
    let s = text(vm, m)?;
    vm.new_exception(Bt::X_TypeCheck_Binding, &s)
}

fn rand(vm: &mut Vm, _h: &mut dyn Hal, _a: &Args) -> VmResult<Value> {
    let r = vm.rand_f64();
    vm.new_num(r)
}

fn srand(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let s = crate::int_arg(vm, v)?;
    vm.rng = (s as u64) ^ 0x9E37_79B9_7F4A_7C15;
    if vm.rng == 0 {
        vm.rng = 1;
    }
    Ok(v)
}

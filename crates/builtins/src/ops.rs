//! Operators as callable values (`&infix:<+>`, `&prefix:<->`), used by
//! reductions, metaoperators, `sort(&infix:<cmp>)` and user code.

use alloc::string::String;
use core::cmp::Ordering;
use hal::Hal;
use vm_core::ops::Arith;
use vm_core::{Args, CallReq, Ctl, Native, Value, Vm, VmResult};

macro_rules! arith_ops {
    ($($fname:ident => $sym:literal, $op:expr;)*) => {
        $(
            fn $fname(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
                let (x, y) = (a.pos(vm, 0), a.pos(vm, 1));
                vm.arith($op, x, y)
            }
        )*
        static ARITH: &[Native] = &[ $( Native::new(concat!("infix:<", $sym, ">"), $fname), )* ];
    };
}

arith_ops! {
    op_add => "+", Arith::Add;
    op_sub => "-", Arith::Sub;
    op_mul => "*", Arith::Mul;
    op_div => "/", Arith::Div;
    op_idiv => "div", Arith::IntDiv;
    op_mod => "%", Arith::Mod;
    op_imod => "mod", Arith::IntMod;
    op_pow => "**", Arith::Pow;
    op_gcd => "gcd", Arith::Gcd;
    op_lcm => "lcm", Arith::Lcm;
    op_band => "+&", Arith::BitAnd;
    op_bor => "+|", Arith::BitOr;
    op_bxor => "+^", Arith::BitXor;
    op_shl => "+<", Arith::Shl;
    op_shr => "+>", Arith::Shr;
}

macro_rules! cmp_ops {
    ($($fname:ident => $sym:literal, |$o:ident| $test:expr, $num:expr;)*) => {
        $(
            fn $fname(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
                let (x, y) = (a.pos(vm, 0), a.pos(vm, 1));
                let $o: Option<Ordering> = if $num {
                    vm.num_cmp(x, y)?
                } else {
                    Some(vm.str_cmp(x, y)?)
                };
                Ok(Value::bool($test))
            }
        )*
        static CMP: &[Native] = &[ $( Native::new(concat!("infix:<", $sym, ">"), $fname), )* ];
    };
}

cmp_ops! {
    op_numeq => "==", |o| o == Some(Ordering::Equal), true;
    op_numne => "!=", |o| o != Some(Ordering::Equal), true;
    op_lt => "<", |o| o == Some(Ordering::Less), true;
    op_le => "<=", |o| matches!(o, Some(Ordering::Less | Ordering::Equal)), true;
    op_gt => ">", |o| o == Some(Ordering::Greater), true;
    op_ge => ">=", |o| matches!(o, Some(Ordering::Greater | Ordering::Equal)), true;
    op_streq => "eq", |o| o == Some(Ordering::Equal), false;
    op_strne => "ne", |o| o != Some(Ordering::Equal), false;
    op_strlt => "lt", |o| o == Some(Ordering::Less), false;
    op_strle => "le", |o| o != Some(Ordering::Greater), false;
    op_strgt => "gt", |o| o == Some(Ordering::Greater), false;
    op_strge => "ge", |o| o != Some(Ordering::Less), false;
}

pub(crate) fn install(vm: &mut Vm) {
    vm.register_subs(ARITH);
    vm.register_subs(CMP);
    static SUBS: &[Native] = &[
        Native::new("infix:<~>", op_concat),
        Native::new("infix:<x>", op_repeat),
        Native::new("infix:<xx>", op_xx),
        Native::new("infix:<cmp>", op_cmp),
        Native::new("infix:<<=>>", op_numcmp),
        Native::new("infix:<leg>", op_leg),
        Native::new("infix:<eqv>", op_eqv),
        Native::new("infix:<===>", op_ident),
        Native::new("infix:<=:=>", op_ident),
        Native::new("infix:<~~>", op_smartmatch),
        Native::new("infix:<before>", op_before),
        Native::new("infix:<after>", op_after),
        Native::new("infix:<min>", op_min),
        Native::new("infix:<max>", op_max),
        Native::new("infix:<%%>", op_divisible),
        Native::new("infix:<&&>", op_and),
        Native::new("infix:<and>", op_and),
        Native::new("infix:<||>", op_or),
        Native::new("infix:<or>", op_or),
        Native::new("infix:<//>", op_dor),
        Native::new("infix:<^^>", op_xor),
        Native::new("infix:<xor>", op_xor),
        Native::new("__xor", op_xor),
        Native::new("infix:<=>>", op_pair),
        Native::new("infix:<,>", op_comma),
        Native::new("infix:<..>", op_range),
        Native::new("infix:<=~=>", op_approx),
        Native::new("prefix:<->", op_neg),
        Native::new("prefix:<+>", op_num),
        Native::new("prefix:<~>", op_str),
        Native::new("prefix:<!>", op_not),
        Native::new("prefix:<?>", op_bool),
        Native::new("prefix:<so>", op_bool),
        Native::new("prefix:<not>", op_not),
        Native::new("so", op_bool),
        Native::new("not", op_not),
        Native::new("defined", op_defined),
        Native::new("__call-method", call_method),
        Native::new("__call-method-maybe", call_method_maybe),
    ];
    vm.register_subs(SUBS);
}

fn two(vm: &Vm, a: &Args) -> (Value, Value) {
    (a.pos(vm, 0), a.pos(vm, 1))
}

fn op_concat(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    vm.concat(x, y)
}

fn op_repeat(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    vm.repeat(x, y)
}

fn op_xx(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    if y == vm.whatever() || vm.num_of(y) == Some(f64::INFINITY) {
        // `x xx *`: a lazy, infinite Seq.
        return crate::prelude_call(vm, "&__xx-value", &[x]);
    }
    let n = vm_core::ops::clamp_count(crate::int_arg(vm, y)?);
    if n > 1_000_000 {
        return Err(vm.die_str("xx count too large"));
    }
    let l = vm.new_list_cap(vm_core::object::LF_SEQ, n)?;
    for i in 0..n {
        vm.list_set_raw(l, i, x);
    }
    vm.set_field(l, 1, Value::int(n as i32));
    Ok(l)
}

fn op_cmp(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    let o = vm.smart_cmp(x, y)?;
    Ok(vm.order(o))
}

fn op_numcmp(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    let o = vm.num_cmp(x, y)?.unwrap_or(Ordering::Equal);
    Ok(vm.order(o))
}

fn op_leg(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    let o = vm.str_cmp(x, y)?;
    Ok(vm.order(o))
}

fn op_eqv(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    vm.eqv(x, y).map(Value::bool)
}

fn op_ident(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    Ok(Value::bool(vm.identical(x, y)))
}

/// Continuation id of "coerce the result to Bool", registered at install.
fn op_smartmatch(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    if vm.is_callable(y) {
        // Call the matcher; its result is the match result.
        return Err(Ctl::Call(CallReq::call(y, &[x], None)));
    }
    let r = vm.smartmatch(x, y)?;
    Ok(Value::bool(vm.truthy(r)))
}

fn op_before(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    Ok(Value::bool(vm.smart_cmp(x, y)? == Ordering::Less))
}

fn op_after(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    Ok(Value::bool(vm.smart_cmp(x, y)? == Ordering::Greater))
}

fn op_min(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    Ok(if vm.smart_cmp(x, y)? == Ordering::Greater {
        y
    } else {
        x
    })
}

fn op_max(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    Ok(if vm.smart_cmp(x, y)? == Ordering::Less {
        y
    } else {
        x
    })
}

fn op_divisible(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    vm.divisible(x, y)
}

fn op_and(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    Ok(if vm.truthy(x) { y } else { x })
}

fn op_or(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    Ok(if vm.truthy(x) { x } else { y })
}

fn op_dor(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    Ok(if vm.defined(x) { x } else { y })
}

/// `^^`: the one true operand, `Nil` if several are true, else the last
/// false one.
fn op_xor(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let mut found = None;
    let mut last = Value::FALSE;
    for i in 0..a.len(vm) {
        let v = a.pos(vm, i);
        if vm.truthy(v) {
            if found.is_some() {
                return Ok(Value::NIL);
            }
            found = Some(v);
        } else {
            last = v;
        }
    }
    Ok(found.unwrap_or(last))
}

fn op_pair(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    vm.new_pair(x, y)
}

fn op_comma(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let items = a.to_vec(vm);
    vm.new_list_from(0, &items)
}

fn op_range(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    vm.new_range(x, y, 0)
}

fn op_approx(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = two(vm, a);
    let (p, q) = (crate::num_arg(vm, x)?, crate::num_arg(vm, y)?);
    let tol = 1e-15;
    let ok = if p == q {
        true
    } else {
        let d = (p - q).abs();
        let m = p.abs().max(q.abs());
        d / m < tol || d < tol
    };
    Ok(Value::bool(ok))
}

fn op_neg(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let x = a.pos(vm, 0);
    vm.negate(x)
}

fn op_num(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let x = a.pos(vm, 0);
    vm.numify(x)
}

fn op_str(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let x = a.pos(vm, 0);
    let s = vm.format(x, vm_core::fmt::Mode::Str)?;
    vm.new_string(s)
}

fn op_not(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let x = a.pos(vm, 0);
    Ok(Value::bool(!vm.truthy(x)))
}

fn op_bool(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let x = a.pos(vm, 0);
    Ok(Value::bool(vm.truthy(x)))
}

fn op_defined(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let x = a.pos(vm, 0);
    Ok(Value::bool(vm.defined(x)))
}

fn find(vm: &mut Vm, inv: Value, name: Value) -> VmResult<Option<Value>> {
    let n = crate::text(vm, name)?;
    let cls = vm.class_of(inv);
    Ok(vm.find_method(cls, n.as_bytes()))
}

fn method_args(vm: &Vm, a: &Args, inv: Value) -> VmResult<([Value; 4], usize)> {
    let n = a.len(vm);
    let mut args = [Value::EMPTY; 4];
    args[0] = inv;
    if n > 2 + 3 {
        return Ok((args, usize::MAX));
    }
    for i in 2..n {
        args[i - 1] = a.pos(vm, i);
    }
    Ok((args, n - 1))
}

/// `$obj."$name"(args)` (at most three arguments).
fn call_method(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let inv = a.pos(vm, 0);
    let name = a.pos(vm, 1);
    let Some(m) = find(vm, inv, name)? else {
        let mut msg = String::from("No such method '");
        msg.push_str(&crate::text(vm, name)?);
        msg.push_str("' for invocant of type '");
        msg.push_str(vm.class_name(vm.class_of(inv)));
        msg.push('\'');
        return Err(vm.throw_bt(vm_core::Bt::X_Method_NotFound, &msg));
    };
    let (args, n) = method_args(vm, a, inv)?;
    if n == usize::MAX {
        return Err(vm.die_str("indirect method calls take at most three arguments"));
    }
    Err(Ctl::Call(CallReq::call(m, &args[..n], None)))
}

/// `$obj.?name(args)`: Nil when there is no such method.
fn call_method_maybe(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let inv = a.pos(vm, 0);
    let name = a.pos(vm, 1);
    if find(vm, inv, name)?.is_none() {
        return Ok(Value::NIL);
    }
    call_method(vm, h, a)
}

//! Numeric methods and subs (`abs`, `sqrt`, `floor`, `round`, `is-prime`,
//! `base`, `chr`, coercions, ...). Registered on `Cool`, so strings that
//! look like numbers work too, as in Raku.

use alloc::string::String;
use alloc::vec::Vec;
use hal::Hal;
use vm_core::fmath;
use vm_core::numfmt;
use vm_core::ops::Numeric;
use vm_core::{Args, Bt, Native, Value, Vm, VmResult};

use crate::{int_arg, num_arg};

pub(crate) fn install(vm: &mut Vm) {
    static BOTH: &[Native] = &[
        Native::new("abs", abs),
        Native::new("sqrt", sqrt),
        Native::new("floor", floor),
        Native::new("ceiling", ceiling),
        Native::new("round", round),
        Native::new("truncate", truncate),
        Native::new("sign", sign),
        Native::new("exp", exp),
        Native::new("log", log),
        Native::new("log10", log10),
        Native::new("log2", log2),
        Native::new("sin", sin),
        Native::new("cos", cos),
        Native::new("tan", tan),
        Native::new("asin", asin),
        Native::new("acos", acos),
        Native::new("atan", atan),
        Native::new("atan2", atan2),
        Native::new("is-prime", is_prime),
        Native::new("chr", chr),
        Native::new("ord", ord),
    ];
    vm.install_natives(BOTH, true, &[Bt::Cool]);
    static METHS: &[Native] = &[
        Native::new("Int", to_int),
        Native::new("Num", to_num),
        Native::new("Rat", to_num),
        Native::new("Real", numeric),
        Native::new("Numeric", numeric),
        Native::new("succ", succ),
        Native::new("pred", pred),
        Native::new("base", base),
        Native::new("polymod", polymod),
        Native::new("msb", msb),
        Native::new("lsb", lsb),
        Native::new("expmod", expmod),
        Native::new("chrs", chrs),
        Native::new("ords", ords),
        Native::new("rand", rand_method),
        Native::new("roots", roots),
        Native::new("narrow", narrow),
        Native::new("parse-base", parse_base),
        Native::new("isNaN", is_nan),
        Native::new("Bridge", to_num),
    ];
    vm.register_methods(Bt::Cool, METHS);
    static MU: &[Native] = &[Native::new("Int", to_int), Native::new("Numeric", numeric)];
    vm.register_methods(Bt::Mu, MU);
    static ORDER: &[Native] = &[
        Native::new("Int", enum_int),
        Native::new("Numeric", enum_int),
        Native::new("value", enum_int),
        Native::new("key", enum_key),
    ];
    vm.register_methods(Bt::Order, ORDER);
    static SUBS: &[Native] = &[
        Native::new("chrs", chrs_sub),
        Native::new("gcd", gcd_sub),
        Native::new("lcm", lcm_sub),
    ];
    vm.register_subs(SUBS);
}

fn inv(vm: &Vm, a: &Args) -> Value {
    a.pos(vm, 0)
}

fn num_or_int(vm: &mut Vm, v: Value) -> VmResult<Numeric> {
    vm.to_numeric(v)
}

fn abs(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    match num_or_int(vm, v)? {
        Numeric::I(i) => match i.checked_abs() {
            Some(x) => vm.int_result(x),
            None => Err(vm.overflow(vm_core::ops::Overflow::Unary("abs", i))),
        },
        Numeric::F(f) => vm.new_num(f.abs()),
    }
}

fn sqrt(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let f = num_arg(vm, v)?;
    vm.new_num(fmath::sqrt(f))
}

fn to_int_from_f(vm: &mut Vm, f: f64) -> VmResult<Value> {
    vm.f64_to_int(f)
}

fn floor(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    match num_or_int(vm, v)? {
        Numeric::I(i) => vm.int_result(i),
        Numeric::F(f) => {
            if !f.is_finite() {
                return vm.new_num(f);
            }
            to_int_from_f(vm, fmath::floor(f))
        }
    }
}

fn ceiling(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    match num_or_int(vm, v)? {
        Numeric::I(i) => vm.int_result(i),
        Numeric::F(f) => {
            if !f.is_finite() {
                return vm.new_num(f);
            }
            to_int_from_f(vm, fmath::ceil(f))
        }
    }
}

fn truncate(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    match num_or_int(vm, v)? {
        Numeric::I(i) => vm.int_result(i),
        Numeric::F(f) => to_int_from_f(vm, fmath::trunc(f)),
    }
}

/// `round` (half up) and `round($scale)`.
fn round(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let scale = a.pos(vm, 1);
    if !scale.is_empty() {
        let x = num_or_int(vm, v)?;
        let s = num_or_int(vm, scale)?;
        if let (Numeric::I(i), Numeric::I(sc)) = (x, s) {
            if sc > 0 {
                // floor(i / sc + 1/2) * sc, exactly: the floored quotient,
                // plus one when the remainder is at least half of sc.
                let q = i.div_euclid(sc) + i64::from(i.rem_euclid(sc) >= sc - sc / 2);
                return match q.checked_mul(sc) {
                    Some(r) => vm.int_result(r),
                    None => Err(vm.overflow(vm_core::ops::Overflow::Text("round"))),
                };
            }
        }
        let (xf, sf) = (x.f(), s.f());
        return vm.new_num(fmath::floor(xf / sf + 0.5) * sf);
    }
    match num_or_int(vm, v)? {
        Numeric::I(i) => vm.int_result(i),
        Numeric::F(f) => {
            if !f.is_finite() {
                return vm.new_num(f);
            }
            to_int_from_f(vm, fmath::round_half_up(f))
        }
    }
}

fn sign(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let s = match num_or_int(vm, v)? {
        Numeric::I(i) => i.signum(),
        Numeric::F(f) => {
            if f.is_nan() {
                return vm.new_num(f64::NAN);
            }
            if f > 0.0 {
                1
            } else if f < 0.0 {
                -1
            } else {
                0
            }
        }
    };
    Ok(Value::int(s as i32))
}

fn unary_f(vm: &mut Vm, a: &Args, f: fn(f64) -> f64) -> VmResult<Value> {
    let v = inv(vm, a);
    let x = num_arg(vm, v)?;
    vm.new_num(f(x))
}

fn exp(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let base = a.pos(vm, 1);
    if !base.is_empty() {
        let v = inv(vm, a);
        let x = num_arg(vm, v)?;
        let b = num_arg(vm, base)?;
        return vm.new_num(fmath::pow(b, x));
    }
    unary_f(vm, a, fmath::exp)
}

fn log(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let base = a.pos(vm, 1);
    let v = inv(vm, a);
    let x = num_arg(vm, v)?;
    if !base.is_empty() {
        let b = num_arg(vm, base)?;
        return vm.new_num(fmath::ln(x) / fmath::ln(b));
    }
    vm.new_num(fmath::ln(x))
}

fn log10(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    unary_f(vm, a, fmath::log10)
}

fn log2(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    unary_f(vm, a, |x| fmath::ln(x) / core::f64::consts::LN_2)
}

fn sin(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    unary_f(vm, a, fmath::sin)
}

fn cos(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    unary_f(vm, a, fmath::cos)
}

fn tan(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    unary_f(vm, a, fmath::tan)
}

fn asin(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    unary_f(vm, a, fmath::asin)
}

fn acos(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    unary_f(vm, a, fmath::acos)
}

fn atan(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    unary_f(vm, a, fmath::atan)
}

fn atan2(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (y, x) = (a.pos(vm, 0), a.pos(vm, 1));
    let y = num_arg(vm, y)?;
    let x = if x.is_empty() { 1.0 } else { num_arg(vm, x)? };
    vm.new_num(fmath::atan2(y, x))
}

fn is_prime(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let n = crate::int_arg_finite(vm, v)?;
    if n < 2 {
        return Ok(Value::FALSE);
    }
    if n < 4 {
        return Ok(Value::TRUE);
    }
    if n % 2 == 0 {
        return Ok(Value::FALSE);
    }
    let mut d = 3;
    while d * d <= n {
        if n % d == 0 {
            return Ok(Value::FALSE);
        }
        d += 2;
    }
    Ok(Value::TRUE)
}

fn chr(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let n = int_arg(vm, v)?;
    let c = crate::codepoint(vm, n, "chr")?;
    let mut s = String::new();
    s.push(c);
    vm.new_string(s)
}

fn ord(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let s = crate::text(vm, v)?;
    match s.chars().next() {
        Some(c) => Ok(Value::int(c as i32)),
        None => Ok(Value::NIL),
    }
}

fn ords(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let s = crate::text(vm, v)?;
    let items: Vec<Value> = s.chars().map(|c| Value::int(c as i32)).collect();
    crate::seq_from(vm, &items)
}

fn chrs(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let l = crate::as_list(vm, v)?;
    chrs_of(vm, l)
}

fn chrs_of(vm: &mut Vm, l: Value) -> VmResult<Value> {
    let mut s = String::new();
    for i in 0..vm.list_len(l) {
        let x = vm.list_get(l, i);
        let n = int_arg(vm, x)?;
        s.push(crate::codepoint(vm, n, "chrs")?);
    }
    vm.new_string(s)
}

fn chrs_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let items = a.to_vec(vm);
    let l = vm.new_list_from(0, &items)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let flat = vm.new_list_cap(0, 4);
    let r = match flat {
        Ok(f) => {
            vm.root(f.0)?;
            vm.flatten_into(f, l, false).and_then(|_| chrs_of(vm, f))
        }
        Err(e) => Err(e),
    };
    vm.heap.restore(mark);
    r
}

fn to_int(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    if v.is_type_object() {
        return Ok(v);
    }
    vm.to_int_value(v)
}

fn to_num(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    vm.to_num_value(v)
}

fn numeric(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    vm.numify_soft(v)
}

fn narrow(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    match num_or_int(vm, v)? {
        Numeric::I(i) => vm.int_result(i),
        Numeric::F(f) => {
            // Integral Nums inside the 64-bit range narrow to an Int.
            if fmath::trunc(f) == f && f.abs() < 9_223_372_036_854_775_808.0 {
                vm.int_result(f as i64)
            } else {
                vm.new_num(f)
            }
        }
    }
}

fn succ(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    vm.succ(v)
}

fn pred(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    vm.pred(v)
}

fn base(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let r = a.pos(vm, 1);
    let radix = int_arg(vm, r)?;
    if !(2..=36).contains(&radix) {
        return Err(vm.die_str("base must be between 2 and 36"));
    }
    let n = crate::int_arg_finite(vm, v)?;
    let mut s = String::new();
    numfmt::push_radix(&mut s, n, radix as u32, true);
    vm.new_string(s)
}

fn parse_base(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let r = a.pos(vm, 1);
    let radix = int_arg(vm, r)?;
    if !(2..=36).contains(&radix) {
        let mut m = String::from("Cannot convert string using radix ");
        numfmt::push_i64(&mut m, radix);
        m.push_str(" (must be 2..36)");
        return Err(vm.die_str(&m));
    }
    let radix = radix as u32;
    let s = crate::text(vm, v)?;
    let t = s.trim();
    let (neg, digits) = match t.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, t),
    };
    // Accumulated as a magnitude, so "-8000000000000000" (i64::MIN) fits.
    let mut acc: u64 = 0;
    let mut overflow = false;
    for c in digits.chars() {
        if c == '_' {
            continue;
        }
        let Some(d) = c.to_digit(radix) else {
            let mut m = String::from("Cannot parse '");
            m.push_str(t);
            m.push_str("' in base ");
            numfmt::push_u64(&mut m, radix as u64);
            return Err(vm.die_str(&m));
        };
        match acc
            .checked_mul(radix as u64)
            .and_then(|x| x.checked_add(d as u64))
        {
            Some(x) => acc = x,
            None => overflow = true,
        }
    }
    let v = if neg {
        0i64.checked_sub_unsigned(acc)
    } else {
        i64::try_from(acc).ok()
    };
    match v {
        Some(v) if !overflow => vm.int_result(v),
        _ => {
            let mut m = String::from("parse-base of '");
            m.push_str(t);
            m.push('\'');
            Err(vm.overflow(vm_core::ops::Overflow::Text(&m)))
        }
    }
}

fn polymod(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let n = crate::int_arg_finite(vm, v)?;
    // The divisors are slurpy (`*@mods`): lists flatten. The results may be
    // boxed Ints, so each stays rooted while the next one is allocated
    // (ADR 0003).
    let items = crate::rest(vm, a, 1);
    let mark = vm.heap.save();
    let r = polymod_rooted(vm, &items, n);
    vm.heap.restore(mark);
    r
}

fn polymod_rooted(vm: &mut Vm, items: &[Value], mut n: i64) -> VmResult<Value> {
    let l = vm.new_list_from(0, items)?;
    vm.root(l.0)?;
    let mods = vm.new_list_cap(0, 4)?;
    vm.root(mods.0)?;
    vm.flatten_into(mods, l, false)?;
    let mut out = Vec::new();
    for i in 0..vm.list_len(mods) {
        let d = vm.list_get(mods, i);
        let d = crate::int_arg_finite(vm, d)?;
        if d == 0 {
            return Err(vm.die_str("polymod by zero"));
        }
        let (Some(r), Some(q)) = (n.checked_rem_euclid(d), n.checked_div_euclid(d)) else {
            return Err(vm.die_str("polymod: Int out of range"));
        };
        let r = vm.int_result(r)?;
        vm.root(r.0)?;
        out.push(r);
        n = q;
    }
    let last = vm.int_result(n)?;
    vm.root(last.0)?;
    out.push(last);
    crate::seq_from(vm, &out)
}

fn msb(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let n = int_arg(vm, v)?;
    if n == 0 {
        return Ok(Value::NIL);
    }
    if n < 0 {
        // Rakudo: the msb of the magnitude of the one's complement, plus
        // one (the sign bit); -1 is 0.
        let m = !n;
        return Ok(Value::int(if m == 0 {
            0
        } else {
            64 - m.leading_zeros() as i32
        }));
    }
    Ok(Value::int(63 - n.leading_zeros() as i32))
}

fn lsb(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let n = int_arg(vm, v)?;
    if n == 0 {
        return Ok(Value::NIL);
    }
    Ok(Value::int(n.trailing_zeros() as i32))
}

fn expmod(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (b, e, m) = (a.pos(vm, 0), a.pos(vm, 1), a.pos(vm, 2));
    let (mut b, mut e, m) = (
        crate::int_arg_finite(vm, b)? as i128,
        crate::int_arg_finite(vm, e)?,
        crate::int_arg_finite(vm, m)? as i128,
    );
    if m == 0 {
        return Err(vm.die_str("expmod by zero"));
    }
    let mut r: i128 = 1;
    b = b.rem_euclid(m);
    while e > 0 {
        if e & 1 == 1 {
            r = r * b % m;
        }
        b = b * b % m;
        e >>= 1;
    }
    vm.int_result(r as i64)
}

fn rand_method(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let x = num_arg(vm, v)?;
    let r = vm.rand_f64();
    vm.new_num(r * x)
}

fn roots(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (v, n) = (a.pos(vm, 0), a.pos(vm, 1));
    let x = num_arg(vm, v)?;
    let n = int_arg(vm, n)?;
    let r = fmath::pow(x, 1.0 / n as f64);
    let v = vm.new_num(r)?;
    // `v` must stay rooted while the list is allocated.
    let m = vm.heap.save();
    vm.root(v.0)?;
    let l = vm.new_list_from(0, &[v]);
    vm.heap.restore(m);
    l
}

fn is_nan(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    let x = num_arg(vm, v)?;
    Ok(Value::bool(x.is_nan()))
}

fn enum_int(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    if vm.heap_kind(v) == vm_core::object::kind::ENUM {
        return Ok(vm.field(v, 2));
    }
    vm.numify(v)
}

fn enum_key(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = inv(vm, a);
    if vm.heap_kind(v) == vm_core::object::kind::ENUM {
        return Ok(vm.field(v, 1));
    }
    Ok(Value::NIL)
}

fn gcd_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = (a.pos(vm, 0), a.pos(vm, 1));
    vm.arith(vm_core::ops::Arith::Gcd, x, y)
}

fn lcm_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (x, y) = (a.pos(vm, 0), a.pos(vm, 1));
    vm.arith(vm_core::ops::Arith::Lcm, x, y)
}

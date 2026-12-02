//! Operator semantics: truthiness, definedness, numeric and string
//! coercion, arithmetic (31-bit Int with overflow detection, Num), string
//! operators and comparisons.
//!
//! Int arithmetic is done in `i64` and checked against the small-Int range;
//! out of range throws `X::Numeric::Overflow` (ADR 0002). The `bignum`
//! build option will promote instead: [`Vm::int_result`] is the single
//! place that decides.

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::class::Bt;
use crate::fmath;
use crate::native::Ctl;
use crate::object::{count_chars, kind, RF_EXMAX, RF_EXMIN};
use crate::value::{Value, INT_MAX, INT_MIN};
use crate::vm::{Vm, VmResult};

/// Nesting limit of the recursive structural operations (`cmp`, `eqv`,
/// flattening): sized so the Rust recursion fits the board's small stack.
/// Deeper structures throw instead of overflowing the stack.
pub const MAX_NEST: u32 = 64;

/// A numeric value.
#[derive(Clone, Copy)]
pub enum Numeric {
    /// An Int.
    I(i64),
    /// A Num.
    F(f64),
}

impl Numeric {
    /// As `f64`.
    pub fn f(self) -> f64 {
        match self {
            Numeric::I(i) => i as f64,
            Numeric::F(f) => f,
        }
    }
}

/// Binary arithmetic operators handled by [`Vm::arith`].
#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    IntDiv,
    Mod,
    IntMod,
    Pow,
    Gcd,
    Lcm,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl Arith {
    fn symbol(self) -> &'static str {
        match self {
            Arith::Add => "+",
            Arith::Sub => "-",
            Arith::Mul => "*",
            Arith::Div => "/",
            Arith::IntDiv => "div",
            Arith::Mod => "%",
            Arith::IntMod => "mod",
            Arith::Pow => "**",
            Arith::Gcd => "gcd",
            Arith::Lcm => "lcm",
            Arith::BitAnd => "+&",
            Arith::BitOr => "+|",
            Arith::BitXor => "+^",
            Arith::Shl => "+<",
            Arith::Shr => "+>",
        }
    }
}

/// Result of parsing a numeric string.
pub enum ParsedNum {
    /// An Int (possibly out of the small range).
    Int(i64),
    /// A Num.
    Num(f64),
    /// Not a number; the byte offset where parsing failed.
    Bad(usize),
}

/// Parses Raku numeric literal syntax in a string: optional whitespace,
/// sign, `0x`/`0o`/`0b` radix prefixes, underscores between digits,
/// decimals and exponents, `Inf`, `NaN`. An empty (or all-blank) string is
/// 0.
pub fn parse_numeric(s: &str) -> ParsedNum {
    let t = s.trim();
    if t.is_empty() {
        return ParsedNum::Int(0);
    }
    let offset = s.len() - s.trim_start().len();
    let b = t.as_bytes();
    let mut i = 0;
    let mut neg = false;
    if b[0] == b'+' || b[0] == b'-' {
        neg = b[0] == b'-';
        i = 1;
    } else if t.starts_with('\u{2212}') {
        neg = true;
        i = 3;
    }
    let rest = &t[i..];
    if rest == "Inf" || rest == "∞" {
        return ParsedNum::Num(if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if rest == "NaN" {
        return ParsedNum::Num(f64::NAN);
    }
    let rb = rest.as_bytes();
    if rb.len() > 2 && rb[0] == b'0' && matches!(rb[1], b'x' | b'o' | b'b' | b'd') {
        let radix = match rb[1] {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 10,
        };
        let mut v: i64 = 0;
        let mut any = false;
        for (j, &c) in rb[2..].iter().enumerate() {
            if c == b'_' && any {
                continue;
            }
            match (c as char).to_digit(radix) {
                Some(d) => {
                    v = match v
                        .checked_mul(radix as i64)
                        .and_then(|x| x.checked_add(d as i64))
                    {
                        Some(x) => x,
                        None => return ParsedNum::Num(f64::INFINITY),
                    };
                    any = true;
                }
                None => return ParsedNum::Bad(offset + i + 2 + j),
            }
        }
        if !any {
            return ParsedNum::Bad(offset + i + 2);
        }
        return ParsedNum::Int(if neg { -v } else { v });
    }
    // Decimal: digits [. digits] [e [sign] digits]
    let mut clean = String::with_capacity(rb.len() + 1);
    if neg {
        clean.push('-');
    }
    let mut j = 0;
    let mut int_digits = 0;
    while j < rb.len() && (rb[j].is_ascii_digit() || (rb[j] == b'_' && int_digits > 0)) {
        if rb[j] != b'_' {
            clean.push(rb[j] as char);
            int_digits += 1;
        }
        j += 1;
    }
    let mut is_num = false;
    let mut frac_digits = 0;
    if j < rb.len() && rb[j] == b'.' && j + 1 < rb.len() && rb[j + 1].is_ascii_digit() {
        is_num = true;
        clean.push('.');
        j += 1;
        while j < rb.len() && (rb[j].is_ascii_digit() || (rb[j] == b'_' && frac_digits > 0)) {
            if rb[j] != b'_' {
                clean.push(rb[j] as char);
                frac_digits += 1;
            }
            j += 1;
        }
    }
    if int_digits == 0 && frac_digits == 0 {
        return ParsedNum::Bad(offset + i);
    }
    if j < rb.len() && (rb[j] == b'e' || rb[j] == b'E') {
        let save = j;
        let mut e = String::from("e");
        j += 1;
        if j < rb.len() && (rb[j] == b'+' || rb[j] == b'-') {
            e.push(rb[j] as char);
            j += 1;
        }
        let mut ed = 0;
        while j < rb.len() && rb[j].is_ascii_digit() {
            e.push(rb[j] as char);
            j += 1;
            ed += 1;
        }
        if ed == 0 {
            return ParsedNum::Bad(offset + i + save);
        }
        is_num = true;
        clean.push_str(&e);
    }
    if j != rb.len() {
        return ParsedNum::Bad(offset + i + j);
    }
    if is_num {
        ParsedNum::Num(clean.parse::<f64>().unwrap_or(f64::NAN))
    } else {
        match clean.parse::<i64>() {
            Ok(v) => ParsedNum::Int(v),
            Err(_) => ParsedNum::Num(clean.parse::<f64>().unwrap_or(f64::NAN)),
        }
    }
}

impl Vm {
    /// Makes an Int value from an `i64`, or throws `X::Numeric::Overflow`
    /// (the bignum hook).
    #[inline]
    pub fn int_result(&mut self, v: i64) -> VmResult<Value> {
        match Value::try_int(v) {
            Some(x) => Ok(x),
            None => Err(self.overflow(v)),
        }
    }

    #[inline(never)]
    fn overflow(&mut self, v: i64) -> Ctl {
        let mut m = String::from("Integer overflow: ");
        crate::numfmt::push_i64(&mut m, v);
        m.push_str(" does not fit in a 31-bit Int (this build has no bignum support)");
        self.throw_bt(Bt::X_Numeric_Overflow, &m)
    }

    /// A Num value (boxed).
    #[inline]
    pub fn num_result(&mut self, f: f64) -> VmResult<Value> {
        self.new_num(f)
    }

    /// Makes a value from a [`Numeric`].
    pub fn numeric_value(&mut self, n: Numeric) -> VmResult<Value> {
        match n {
            Numeric::I(i) => self.int_result(i),
            Numeric::F(f) => self.new_num(f),
        }
    }

    // ---- truthiness and definedness -----------------------------------------

    /// Boolean value (`?$x`). Marks Failures handled.
    pub fn truthy(&mut self, v: Value) -> bool {
        if v.is_int() {
            return v.as_int() != 0;
        }
        match v {
            Value::TRUE => return true,
            Value::FALSE | Value::NIL | Value::EMPTY | Value::EMPTY_SLIP => return false,
            _ => {}
        }
        if v.is_type_object() {
            return false;
        }
        if let Some((b, _)) = self.str_parts(v) {
            return !b.is_empty();
        }
        if let Some(f) = self.num_of(v) {
            return f != 0.0;
        }
        match self.kind_of(v) {
            kind::LIST => self.list_len(v) > 0,
            kind::HASH => self.hash_len(v) > 0,
            kind::RANGE => self.range_bounds(v).map(|(a, b)| a <= b).unwrap_or(true),
            kind::FAILURE => {
                self.failure_handle(v);
                false
            }
            kind::ENUM => self.field(v, 2).as_int() != 0,
            kind::SLIP => self.list_len(self.field(v, 0)) > 0,
            _ => true,
        }
    }

    /// Boolean value like [`truthy`](Self::truthy), but a pending lazy list
    /// with no reified element asks for one first (`Ctl::Reify`).
    #[inline]
    pub fn truthy_checked(&mut self, v: Value) -> VmResult<bool> {
        if self.lazy_pending(v) && self.list_len(v) == 0 {
            return Err(Ctl::Reify(v, 1));
        }
        Ok(self.truthy(v))
    }

    /// `.defined`. Marks Failures handled.
    pub fn defined(&mut self, v: Value) -> bool {
        match v {
            Value::NIL | Value::EMPTY => false,
            _ if v.is_type_object() => false,
            _ if self.is_failure(v) => {
                self.failure_handle(v);
                false
            }
            _ => true,
        }
    }

    // ---- numeric coercion ---------------------------------------------------

    /// Numeric coercion (`+$x`) of any value.
    pub fn to_numeric(&mut self, v: Value) -> VmResult<Numeric> {
        if v.is_int() {
            return Ok(Numeric::I(v.as_int() as i64));
        }
        if let Some(f) = self.num_of(v) {
            return Ok(Numeric::F(f));
        }
        match v {
            Value::TRUE => return Ok(Numeric::I(1)),
            Value::FALSE | Value::NIL | Value::EMPTY | Value::EMPTY_SLIP => {
                return Ok(Numeric::I(0))
            }
            _ => {}
        }
        if v.is_type_object() {
            return Ok(Numeric::I(0));
        }
        if self.is_str(v) {
            return self.str_to_numeric(v);
        }
        match self.kind_of(v) {
            kind::LIST => {
                self.need_all(v)?;
                Ok(Numeric::I(self.list_len(v) as i64))
            }
            kind::HASH => Ok(Numeric::I(self.hash_len(v) as i64)),
            kind::RANGE => Ok(Numeric::I(self.range_elems(v)? as i64)),
            kind::ENUM => Ok(Numeric::I(self.field(v, 2).as_int() as i64)),
            kind::PAIR => {
                let val = self.field(v, 1);
                self.to_numeric(val)
            }
            kind::FAILURE => {
                self.failure_handle(v);
                Err(Ctl::Throw(self.field(v, 0)))
            }
            kind::SLIP => Ok(Numeric::I(self.list_len(self.field(v, 0)) as i64)),
            kind::INSTANT => Ok(Numeric::F(self.instant_of(v).map_or(0.0, |t| t.0))),
            _ => {
                let mut m = String::from("Cannot convert ");
                m.push_str(self.class_name(self.class_of(v)));
                m.push_str(" to a number");
                Err(self.die_str(&m))
            }
        }
    }

    fn str_to_numeric(&mut self, v: Value) -> VmResult<Numeric> {
        let s = String::from(self.str_of(v));
        match parse_numeric(&s) {
            ParsedNum::Int(i) => Ok(Numeric::I(i)),
            ParsedNum::Num(f) => Ok(Numeric::F(f)),
            ParsedNum::Bad(at) => {
                let e = self.str_numeric_exc(&s, at)?;
                // An operator turns this into a Failure (see `interp::soften`).
                self.soft_fail = true;
                Err(Ctl::Throw(e))
            }
        }
    }

    /// The `X::Str::Numeric` exception for a bad numeric string.
    pub fn str_numeric_exc(&mut self, s: &str, at: usize) -> VmResult<Value> {
        let mut m = String::from(
            "Cannot convert string to number: base-10 number must begin with valid digits or '.' in '",
        );
        let at = at.min(s.len());
        let at = (0..=at).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0);
        m.push_str(&s[..at]);
        m.push_str("<HERE>");
        m.push_str(&s[at..]);
        m.push_str("' (indicated by <HERE>)");
        self.new_exception(Bt::X_Str_Numeric, &m)
    }

    /// `.Int` coercion; returns a Failure for an unparsable string.
    pub fn to_int_value(&mut self, v: Value) -> VmResult<Value> {
        if v.is_int() {
            return Ok(v);
        }
        if self.is_str(v) {
            let s = String::from(self.str_of(v));
            return match parse_numeric(&s) {
                ParsedNum::Int(i) => self.int_result(i),
                ParsedNum::Num(f) => self.f64_to_int(f),
                ParsedNum::Bad(at) => {
                    let e = self.str_numeric_exc(&s, at)?;
                    let mark = self.heap.save();
                    self.heap.push(e.0);
                    let f = self.new_failure(e);
                    self.heap.restore(mark);
                    f
                }
            };
        }
        match self.to_numeric(v)? {
            Numeric::I(i) => self.int_result(i),
            Numeric::F(f) => self.f64_to_int(f),
        }
    }

    /// Truncates a Num to an Int (throws on NaN/Inf/overflow).
    pub fn f64_to_int(&mut self, f: f64) -> VmResult<Value> {
        if !f.is_finite() {
            let mut m = String::from("Cannot coerce ");
            crate::numfmt::push_num(&mut m, f);
            m.push_str(" to an Int");
            return Err(self.die_str(&m));
        }
        let t = fmath::trunc(f);
        if t < INT_MIN as f64 || t > INT_MAX as f64 {
            return Err(self.overflow(t as i64));
        }
        Ok(Value::int(t as i32))
    }

    /// `.Num` coercion.
    pub fn to_num_value(&mut self, v: Value) -> VmResult<Value> {
        if self.num_of(v).is_some() {
            return Ok(v);
        }
        if self.is_str(v) {
            let s = String::from(self.str_of(v));
            return match parse_numeric(&s) {
                ParsedNum::Int(i) => self.new_num(i as f64),
                ParsedNum::Num(f) => self.new_num(f),
                ParsedNum::Bad(at) => {
                    let e = self.str_numeric_exc(&s, at)?;
                    let mark = self.heap.save();
                    self.heap.push(e.0);
                    let f = self.new_failure(e);
                    self.heap.restore(mark);
                    f
                }
            };
        }
        let n = self.to_numeric(v)?;
        self.new_num(n.f())
    }

    /// `.Numeric`: like [`numify`](Self::numify), but a non-numeric string
    /// gives a Failure (`"abc".Numeric // 0`).
    pub fn numify_soft(&mut self, v: Value) -> VmResult<Value> {
        match self.numify(v) {
            Err(Ctl::Throw(e)) if self.soft_fail => {
                self.soft_fail = false;
                let mark = self.heap.save();
                self.heap.push(e.0);
                let f = self.new_failure(e);
                self.heap.restore(mark);
                f
            }
            r => r,
        }
    }

    /// Prefix `+`: numeric value (Int stays Int, Num stays Num, strings are
    /// parsed).
    pub fn numify(&mut self, v: Value) -> VmResult<Value> {
        if v.is_int() || self.num_of(v).is_some() {
            return Ok(v);
        }
        let n = self.to_numeric(v)?;
        self.numeric_value(n)
    }

    // ---- arithmetic ---------------------------------------------------------

    /// A binary arithmetic operator on any values.
    pub fn arith(&mut self, op: Arith, a: Value, b: Value) -> VmResult<Value> {
        if a.is_int() && b.is_int() {
            return self.arith_int(op, a.as_int() as i64, b.as_int() as i64);
        }
        let x = self.to_numeric(a)?;
        let y = self.to_numeric(b)?;
        if matches!(op, Arith::Add | Arith::Sub)
            && (self.kind_of(a) == kind::INSTANT || self.kind_of(b) == kind::INSTANT)
        {
            return self.arith_time(op, a, b, x.f(), y.f());
        }
        match (x, y) {
            (Numeric::I(i), Numeric::I(j)) => self.arith_int(op, i, j),
            _ => self.arith_num(op, x, y),
        }
    }

    /// `+` and `-` with an Instant or Duration operand, as in Rakudo:
    /// Instant ± Real is an Instant, Instant − Instant a Duration,
    /// Duration ± Real a Duration; anything else a Num.
    #[inline(never)]
    fn arith_time(&mut self, op: Arith, a: Value, b: Value, x: f64, y: f64) -> VmResult<Value> {
        // 0: a plain number, 1: an Instant, 2: a Duration.
        let t = |vm: &Vm, v: Value| match vm.instant_of(v) {
            None => 0,
            Some((_, false)) => 1,
            Some((_, true)) => 2,
        };
        let (ta, tb) = (t(self, a), t(self, b));
        let (r, kind) = if matches!(op, Arith::Add) {
            match (ta, tb) {
                (1, 1) => (x + y, 0),
                (1, _) | (_, 1) => (x + y, 1),
                _ => (x + y, 2),
            }
        } else {
            match (ta, tb) {
                (1, 1) => (x - y, 2),
                (1, _) => (x - y, 1),
                (2, _) => (x - y, 2),
                _ => (x - y, 0),
            }
        };
        if kind == 0 {
            return self.new_num(r);
        }
        self.new_instant(r, kind == 2)
    }

    fn div_zero(&mut self, op: Arith, a: Numeric) -> Ctl {
        let mut m = String::from("Attempt to divide ");
        match a {
            Numeric::I(i) => crate::numfmt::push_i64(&mut m, i),
            Numeric::F(f) => crate::numfmt::push_num(&mut m, f),
        }
        m.push_str(" by zero using ");
        m.push_str(op.symbol());
        self.throw_bt(Bt::X_Numeric_DivideByZero, &m)
    }

    fn arith_int(&mut self, op: Arith, i: i64, j: i64) -> VmResult<Value> {
        let r = match op {
            Arith::Add => i + j,
            Arith::Sub => i - j,
            Arith::Mul => i * j,
            Arith::Div => {
                if j == 0 {
                    return Err(self.div_zero(op, Numeric::I(i)));
                }
                if i % j == 0 {
                    // Exact quotients are still Num (Rat is out of
                    // profile); see known-divergences.txt.
                    return self.new_num((i / j) as f64);
                }
                return self.new_num(i as f64 / j as f64);
            }
            Arith::IntDiv => {
                if j == 0 {
                    return Err(self.div_zero(op, Numeric::I(i)));
                }
                let q = i / j;
                if i % j != 0 && ((i < 0) != (j < 0)) {
                    q - 1
                } else {
                    q
                }
            }
            Arith::Mod | Arith::IntMod => {
                if j == 0 {
                    return Err(self.div_zero(op, Numeric::I(i)));
                }
                let r = i % j;
                if r != 0 && ((r < 0) != (j < 0)) {
                    r + j
                } else {
                    r
                }
            }
            Arith::Pow => {
                if j < 0 {
                    return self.new_num(fmath::pow(i as f64, j as f64));
                }
                let mut acc: i64 = 1;
                let mut base = i;
                let mut e = j;
                while e > 0 {
                    if e & 1 == 1 {
                        acc = match acc.checked_mul(base) {
                            Some(x) if (INT_MIN..=INT_MAX).contains(&x) => x,
                            _ => {
                                return Err(self.overflow(if acc < 0 {
                                    INT_MIN - 1
                                } else {
                                    INT_MAX + 1
                                }))
                            }
                        };
                    }
                    e >>= 1;
                    if e > 0 {
                        base = match base.checked_mul(base) {
                            Some(x) if x.abs() <= INT_MAX * 2 => x,
                            _ => return Err(self.overflow(INT_MAX + 1)),
                        };
                    }
                }
                acc
            }
            Arith::Gcd => gcd(i, j),
            Arith::Lcm => {
                if i == 0 || j == 0 {
                    0
                } else {
                    (i / gcd(i, j) * j).abs()
                }
            }
            Arith::BitAnd => i & j,
            Arith::BitOr => i | j,
            Arith::BitXor => i ^ j,
            Arith::Shl => {
                if !(0..63).contains(&j) {
                    return Err(self.overflow(i));
                }
                match i.checked_shl(j as u32) {
                    Some(x) if x >> j == i => x,
                    _ => return Err(self.overflow(i)),
                }
            }
            Arith::Shr => {
                if j >= 63 {
                    if i < 0 {
                        -1
                    } else {
                        0
                    }
                } else if j < 0 {
                    return self.arith_int(Arith::Shl, i, -j);
                } else {
                    i >> j
                }
            }
        };
        self.int_result(r)
    }

    fn arith_num(&mut self, op: Arith, x: Numeric, y: Numeric) -> VmResult<Value> {
        let (a, b) = (x.f(), y.f());
        let r = match op {
            Arith::Add => a + b,
            Arith::Sub => a - b,
            Arith::Mul => a * b,
            Arith::Div => {
                if b == 0.0 {
                    return Err(self.div_zero(op, x));
                }
                a / b
            }
            Arith::Mod | Arith::IntMod => {
                if b == 0.0 {
                    return Err(self.div_zero(op, x));
                }
                fmath::fmod_floor(a, b)
            }
            Arith::Pow => fmath::pow(a, b),
            Arith::IntDiv
            | Arith::Gcd
            | Arith::Lcm
            | Arith::BitAnd
            | Arith::BitOr
            | Arith::BitXor
            | Arith::Shl
            | Arith::Shr => {
                // Integer-only operators coerce Nums to Int.
                let i = self.f64_to_int(a)?.as_int() as i64;
                let j = self.f64_to_int(b)?.as_int() as i64;
                return self.arith_int(op, i, j);
            }
        };
        self.new_num(r)
    }

    /// Unary minus.
    pub fn negate(&mut self, v: Value) -> VmResult<Value> {
        if v.is_int() {
            return self.int_result(-(v.as_int() as i64));
        }
        match self.to_numeric(v)? {
            Numeric::I(i) => self.int_result(-i),
            Numeric::F(f) => self.new_num(-f),
        }
    }

    /// `%%`
    pub fn divisible(&mut self, a: Value, b: Value) -> VmResult<Value> {
        let r = self.arith(Arith::Mod, a, b)?;
        let z = match self.to_numeric(r)? {
            Numeric::I(i) => i == 0,
            Numeric::F(f) => f == 0.0,
        };
        Ok(Value::bool(z))
    }

    /// Successor (`++`, `.succ`).
    pub fn succ(&mut self, v: Value) -> VmResult<Value> {
        self.step(v, 1)
    }

    /// Predecessor (`--`, `.pred`).
    pub fn pred(&mut self, v: Value) -> VmResult<Value> {
        self.step(v, -1)
    }

    fn step(&mut self, v: Value, d: i64) -> VmResult<Value> {
        if v.is_int() {
            return self.int_result(v.as_int() as i64 + d);
        }
        if let Some(f) = self.num_of(v) {
            return self.new_num(f + d as f64);
        }
        if !self.defined(v) {
            if self.is_failure(v) {
                return Err(Ctl::Throw(self.field(v, 0)));
            }
            return Ok(Value::int(d as i32));
        }
        if v == Value::TRUE || v == Value::FALSE {
            return Ok(Value::bool(d > 0));
        }
        if self.is_str(v) {
            let s = String::from(self.str_of(v));
            let r = if d > 0 { str_succ(&s) } else { str_pred(&s) };
            return self.new_str(&r);
        }
        let n = self.to_numeric(v)?;
        match n {
            Numeric::I(i) => self.int_result(i + d),
            Numeric::F(f) => self.new_num(f + d as f64),
        }
    }

    // ---- comparisons --------------------------------------------------------

    /// Numeric comparison (`<=>` semantics); `None` for NaN.
    pub fn num_cmp(&mut self, a: Value, b: Value) -> VmResult<Option<Ordering>> {
        if a.is_int() && b.is_int() {
            return Ok(Some(a.as_int().cmp(&b.as_int())));
        }
        let x = self.to_numeric(a)?;
        let y = self.to_numeric(b)?;
        Ok(match (x, y) {
            (Numeric::I(i), Numeric::I(j)) => Some(i.cmp(&j)),
            _ => x.f().partial_cmp(&y.f()),
        })
    }

    /// The Order enum value for an ordering.
    pub fn order(&self, o: Ordering) -> Value {
        match o {
            Ordering::Less => self.wk.less,
            Ordering::Equal => self.wk.same,
            Ordering::Greater => self.wk.more,
        }
    }

    /// The `Less`/`Same`/`More` values.
    pub fn order_values(&self) -> (Value, Value, Value) {
        (self.wk.less, self.wk.same, self.wk.more)
    }

    /// String comparison (`leg`); coerces with [`Vm::str_value`].
    pub fn str_cmp(&mut self, a: Value, b: Value) -> VmResult<Ordering> {
        let sa = self.str_value(a)?;
        let mark = self.heap.save();
        self.heap.push(sa.0);
        let sb = self.str_value(b);
        self.heap.restore(mark);
        let sb = sb?;
        Ok(self.str_bytes(sa).cmp(self.str_bytes(sb)))
    }

    /// String equality.
    pub fn str_eq(&mut self, a: Value, b: Value) -> VmResult<bool> {
        Ok(self.str_cmp(a, b)? == Ordering::Equal)
    }

    fn is_real(&self, v: Value) -> bool {
        v.is_int()
            || v == Value::TRUE
            || v == Value::FALSE
            || self.num_of(v).is_some()
            || self.kind_of(v) == kind::ENUM
            || self.kind_of(v) == kind::INSTANT
    }

    /// `cmp`: numeric for two reals, element-wise for lists, key then value
    /// for pairs, string comparison otherwise.
    pub fn smart_cmp(&mut self, a: Value, b: Value) -> VmResult<Ordering> {
        self.smart_cmp_depth(a, b, 0)
    }

    fn smart_cmp_depth(&mut self, a: Value, b: Value, depth: u32) -> VmResult<Ordering> {
        if depth > MAX_NEST {
            return Err(self.too_deep());
        }
        if self.is_real(a) && self.is_real(b) {
            return Ok(self.num_cmp(a, b)?.unwrap_or(Ordering::Equal));
        }
        let (ka, kb) = (self.kind_of(a), self.kind_of(b));
        if ka == kind::PAIR && kb == kind::PAIR {
            let o = self.smart_cmp_depth(self.field(a, 0), self.field(b, 0), depth + 1)?;
            if o != Ordering::Equal {
                return Ok(o);
            }
            return self.smart_cmp_depth(self.field(a, 1), self.field(b, 1), depth + 1);
        }
        if ka == kind::LIST && kb == kind::LIST {
            self.need_all(a)?;
            self.need_all(b)?;
            let (na, nb) = (self.list_len(a), self.list_len(b));
            for i in 0..na.min(nb) {
                let o =
                    self.smart_cmp_depth(self.list_get(a, i), self.list_get(b, i), depth + 1)?;
                if o != Ordering::Equal {
                    return Ok(o);
                }
            }
            return Ok(na.cmp(&nb));
        }
        if self.is_failure(a) {
            return Err(self.check_failure(a).err().unwrap_or(Ctl::Throw(a)));
        }
        if self.is_failure(b) {
            return Err(self.check_failure(b).err().unwrap_or(Ctl::Throw(b)));
        }
        // Undefined values sort before defined ones.
        let (da, db) = (self.defined(a), self.defined(b));
        if !da || !db {
            return Ok(da.cmp(&db));
        }
        self.str_cmp(a, b)
    }

    /// `===` (value identity for value types, object identity otherwise).
    pub fn identical(&mut self, a: Value, b: Value) -> bool {
        if a.same(b) {
            return true;
        }
        if let (Some(x), Some(y)) = (self.str_parts(a), self.str_parts(b)) {
            return x.0 == y.0;
        }
        if let (Some(x), Some(y)) = (self.num_of(a), self.num_of(b)) {
            return x == y || (x.is_nan() && y.is_nan());
        }
        if let (Some(x), Some(y)) = (self.instant_of(a), self.instant_of(b)) {
            return x == y;
        }
        false
    }

    /// The "nesting too deep" exception of the structural operations.
    #[inline(never)]
    pub fn too_deep(&mut self) -> Ctl {
        self.die_str("Data structure nested too deeply (more than 64 levels) for this operation")
    }

    /// `eqv`: same type and equal structure.
    pub fn eqv(&mut self, a: Value, b: Value) -> VmResult<bool> {
        self.eqv_depth(a, b, 0)
    }

    fn eqv_depth(&mut self, a: Value, b: Value, depth: u32) -> VmResult<bool> {
        if a.same(b) {
            return Ok(true);
        }
        if depth > MAX_NEST {
            return Err(self.too_deep());
        }
        if a.same(b) {
            return Ok(true);
        }
        let (ca, cb) = (self.class_of(a), self.class_of(b));
        if !ca.same(cb) || a.is_type_object() != b.is_type_object() {
            return Ok(false);
        }
        if a.is_type_object() {
            return Ok(true);
        }
        if self.is_str(a) || self.num_of(a).is_some() || a.is_int() || self.instant_of(a).is_some()
        {
            return Ok(self.identical(a, b));
        }
        match self.kind_of(a) {
            kind::LIST => {
                self.need_all(a)?;
                self.need_all(b)?;
                let n = self.list_len(a);
                if n != self.list_len(b) {
                    return Ok(false);
                }
                for i in 0..n {
                    if !self.eqv_depth(
                        self.list_get(a, i).decont(),
                        self.list_get(b, i).decont(),
                        depth + 1,
                    )? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            kind::PAIR => Ok(
                self.eqv_depth(self.field(a, 0), self.field(b, 0), depth + 1)?
                    && self.eqv_depth(self.field(a, 1), self.field(b, 1), depth + 1)?,
            ),
            kind::HASH => {
                if self.hash_len(a) != self.hash_len(b) {
                    return Ok(false);
                }
                for i in 0..self.hash_used(a) {
                    let (k, v) = self.hash_slot(a, i);
                    if k.is_empty() {
                        continue;
                    }
                    let other = {
                        let kb = self.str_bytes(k);
                        self.hash_get(b, kb)
                    };
                    match other {
                        Some(w) => {
                            if !self.eqv_depth(v.decont(), w.decont(), depth + 1)? {
                                return Ok(false);
                            }
                        }
                        None => return Ok(false),
                    }
                }
                Ok(true)
            }
            kind::RANGE => Ok(
                self.eqv_depth(self.field(a, 0), self.field(b, 0), depth + 1)?
                    && self.eqv_depth(self.field(a, 1), self.field(b, 1), depth + 1)?
                    && self.field(a, 2) == self.field(b, 2),
            ),
            kind::INSTANCE => {
                // Same class: compare attributes.
                let n = self.list_len(self.field(ca, crate::class::cw::LAYOUT));
                for i in 0..n {
                    if !self.eqv_depth(self.field(a, 1 + i), self.field(b, 1 + i), depth + 1)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    // ---- ranges -------------------------------------------------------------

    /// Integer bounds of a Range (inclusive), or `None` if it is not an Int
    /// range. An infinite upper bound is `i64::MAX`.
    pub fn range_bounds(&self, r: Value) -> Option<(i64, i64)> {
        let (min, max) = (self.field(r, 0), self.field(r, 1));
        let flags = self.field(r, 2).as_int();
        let lo = if min.is_int() {
            min.as_int() as i64
        } else if let Some(f) = self.num_of(min) {
            if f == f64::NEG_INFINITY {
                i64::MIN
            } else if fmath::trunc(f) == f {
                f as i64
            } else {
                return None;
            }
        } else {
            return None;
        };
        let hi = if max.is_int() {
            max.as_int() as i64
        } else if let Some(f) = self.num_of(max) {
            if f == f64::INFINITY {
                i64::MAX
            } else if fmath::trunc(f) == f {
                f as i64
            } else {
                // Num endpoint: the last integer step below it.
                let steps = fmath::floor(f - lo as f64);
                lo + steps as i64
            }
        } else if max == self.wk.whatever || self.kind_of(max) == kind::INSTANCE {
            i64::MAX
        } else {
            return None;
        };
        let lo = if flags & RF_EXMIN != 0 {
            lo.saturating_add(1)
        } else {
            lo
        };
        let hi = if flags & RF_EXMAX != 0 && hi != i64::MAX {
            hi - 1
        } else {
            hi
        };
        Some((lo, hi))
    }
    /// Number of elements of a Range.
    pub fn range_elems(&mut self, r: Value) -> VmResult<usize> {
        if let Some((lo, hi)) = self.range_bounds(r) {
            if hi == i64::MAX {
                return Err(
                    self.throw_bt(crate::class::Bt::X_Cannot_Lazy, "Cannot .elems a lazy list")
                );
            }
            return Ok(if hi < lo { 0 } else { (hi - lo + 1) as usize });
        }
        let l = self.range_list(r)?;
        Ok(self.list_len(l))
    }

    /// The bounds of a finite Int range (`None` for infinite or non-Int
    /// ranges).
    pub fn int_range_bounds(&self, r: Value) -> Option<(i64, i64)> {
        match self.range_bounds(r) {
            Some((_, hi)) if hi == i64::MAX => None,
            other => other,
        }
    }

    /// The elements of a finite Range (Int, Num-step or string ranges) as a
    /// new List. Elements are produced straight into the GC heap, so a huge
    /// range fails with a clean out-of-memory exception.
    pub fn range_list(&mut self, r: Value) -> VmResult<Value> {
        let l = self.new_list_cap(0, 4)?;
        let mark = self.heap.save();
        self.heap.push(l.0);
        self.heap.push(r.0);
        let res = self.range_push_into(l, r);
        self.heap.restore(mark);
        res.map(|_| l)
    }

    /// Appends the elements of a finite Range to the list `l`. `l` and `r`
    /// must be rooted.
    pub fn range_push_into(&mut self, l: Value, r: Value) -> VmResult<()> {
        if let Some((lo, hi)) = self.range_bounds(r) {
            if hi == i64::MAX {
                return Err(self.die_str("Cannot reify an infinite Range"));
            }
            return self.push_int_range(l, lo, hi);
        }
        let (min, max) = (self.field(r, 0), self.field(r, 1));
        let flags = self.field(r, 2).as_int();
        if self.is_str(min) && self.is_str(max) {
            return self.str_range_into(l, min, max, flags);
        }
        // Num start: step by 1.
        let lo = self.to_numeric(min)?.f();
        let hi = self.to_numeric(max)?.f();
        if hi == f64::INFINITY {
            return Err(self.die_str("Cannot reify an infinite Range"));
        }
        let mut x = if flags & RF_EXMIN != 0 { lo + 1.0 } else { lo };
        while x < hi || (x == hi && flags & RF_EXMAX == 0) {
            let v = self.new_num(x)?;
            self.list_push(l, v)?;
            x += 1.0;
        }
        Ok(())
    }

    /// Appends the Ints `lo..=hi` to the list `l` (rooted); the buffer is
    /// reserved up front on the GC heap.
    pub fn push_int_range(&mut self, l: Value, lo: i64, hi: i64) -> VmResult<()> {
        if hi < lo {
            return Ok(());
        }
        let n = (hi - lo) as u64 + 1;
        let len = self.list_len(l);
        if n > (1 << 24) || len as u64 + n > (1 << 24) {
            return Err(self.die_str("List too large"));
        }
        // Bounds outside the small Int range overflow on the first value.
        self.int_result(lo)?;
        self.int_result(hi)?;
        self.list_reserve(l, len + n as usize)?;
        let mut i = lo;
        while i <= hi {
            self.list_push(l, Value::int(i as i32))?;
            i += 1;
        }
        Ok(())
    }

    /// Appends a string range (`'a'..'e'`, `'aa'..'ad'`) to `l` (rooted),
    /// one element at a time.
    fn str_range_into(&mut self, l: Value, min: Value, max: Value, flags: i32) -> VmResult<()> {
        let a = String::from(self.str_of(min));
        let b = String::from(self.str_of(max));
        let single = a.chars().count() == 1 && b.chars().count() == 1;
        let mut first = true;
        let push = |vm: &mut Vm, s: &str, first: &mut bool| -> VmResult<()> {
            let skip = (*first && flags & RF_EXMIN != 0) || (flags & RF_EXMAX != 0 && s == b);
            *first = false;
            if skip {
                return Ok(());
            }
            let v = vm.new_str(s)?;
            vm.list_push(l, v)
        };
        if single {
            let x = a.chars().next().unwrap_or('a') as u32;
            let y = b.chars().next().unwrap_or('a') as u32;
            let mut c = x;
            let mut buf = [0u8; 4];
            while c <= y {
                if let Some(ch) = char::from_u32(c) {
                    push(self, ch.encode_utf8(&mut buf), &mut first)?;
                }
                c += 1;
            }
        } else {
            let mut cur = a.clone();
            let mut guard = 0;
            while cur.len() <= b.len() && guard < 1_000_000 {
                push(self, &cur, &mut first)?;
                if cur == b {
                    break;
                }
                cur = str_succ(&cur);
                guard += 1;
            }
        }
        Ok(())
    }

    /// Is `x` inside Range `r` (smartmatch)?
    pub fn range_contains(&mut self, r: Value, x: Value) -> VmResult<bool> {
        let (min, max) = (self.field(r, 0), self.field(r, 1));
        let flags = self.field(r, 2).as_int();
        if self.is_str(min) && self.is_str(max) && self.is_str(x) {
            let lo = self.str_cmp(x, min)?;
            let hi = self.str_cmp(x, max)?;
            let ok_lo = if flags & RF_EXMIN != 0 {
                lo == Ordering::Greater
            } else {
                lo != Ordering::Less
            };
            let ok_hi = if flags & RF_EXMAX != 0 {
                hi == Ordering::Less
            } else {
                hi != Ordering::Greater
            };
            return Ok(ok_lo && ok_hi);
        }
        if self.is_str(x) {
            if let ParsedNum::Bad(_) = parse_numeric(self.str_of(x)) {
                return Ok(false);
            }
        }
        if !self.defined(x) {
            return Ok(false);
        }
        let v = self.to_numeric(x)?.f();
        let lo = if max == self.wk.whatever {
            f64::NEG_INFINITY
        } else {
            0.0
        };
        let _ = lo;
        let lo = if min == self.wk.whatever {
            f64::NEG_INFINITY
        } else {
            self.to_numeric(min)?.f()
        };
        let hi = if max == self.wk.whatever {
            f64::INFINITY
        } else {
            self.to_numeric(max)?.f()
        };
        let ok_lo = if flags & RF_EXMIN != 0 {
            v > lo
        } else {
            v >= lo
        };
        let ok_hi = if flags & RF_EXMAX != 0 {
            v < hi
        } else {
            v <= hi
        };
        Ok(ok_lo && ok_hi)
    }

    // ---- strings ------------------------------------------------------------

    /// String concatenation of two values (coerced with `.Str`).
    pub fn concat(&mut self, a: Value, b: Value) -> VmResult<Value> {
        let sa = self.str_value(a)?;
        let mark = self.heap.save();
        self.heap.push(sa.0);
        let sb = self.str_value(b);
        let r = match sb {
            Ok(sb) => {
                self.heap.push(sb.0);
                let (ba, ca) = self
                    .str_parts(sa)
                    .map(|(b, c)| (b.len(), c))
                    .unwrap_or((0, 0));
                let (bb, cb) = self
                    .str_parts(sb)
                    .map(|(b, c)| (b.len(), c))
                    .unwrap_or((0, 0));
                if bb == 0 {
                    Ok(sa)
                } else if ba == 0 {
                    Ok(sb)
                } else {
                    self.new_str_zeroed(ba + bb, ca + cb).inspect(|&d| {
                        let at = self.str_copy_into(d, 0, sa);
                        self.str_copy_into(d, at, sb);
                    })
                }
            }
            Err(e) => Err(e),
        };
        self.heap.restore(mark);
        r
    }

    /// `x` (string repetition).
    pub fn repeat(&mut self, a: Value, n: Value) -> VmResult<Value> {
        let s = self.str_value(a)?;
        let count = match self.to_numeric(n)? {
            Numeric::I(i) => i,
            Numeric::F(f) if f.is_nan() || f.is_infinite() => {
                return Err(self.die_str(if f.is_nan() {
                    "Cannot coerce NaN to an Int"
                } else {
                    "Cannot coerce Inf to an Int"
                }))
            }
            Numeric::F(f) => fmath::trunc(f) as i64,
        };
        if count <= 0 {
            return Ok(self.wk.empty_str);
        }
        let (blen, c) = self
            .str_parts(s)
            .map(|(b, c)| (b.len(), c))
            .unwrap_or((0, 0));
        if blen == 0 {
            return Ok(self.wk.empty_str);
        }
        let (Some(len), Some(chars)) = (
            (blen as u64).checked_mul(count as u64),
            (c as u64).checked_mul(count as u64),
        ) else {
            return Err(self.oom());
        };
        if len > (1 << 26) {
            return Err(self.oom());
        }
        // Built in place on the GC heap: a too-large result is a clean OOM.
        let mark = self.heap.save();
        self.heap.push(s.0);
        let r = self
            .new_str_zeroed(len as usize, chars as usize)
            .inspect(|&d| {
                let mut at = 0;
                for _ in 0..count {
                    at = self.str_copy_into(d, at, s);
                }
            });
        self.heap.restore(mark);
        r
    }

    /// `.Str` of a value as a Str value; may request a user `Str` call.
    pub fn str_value(&mut self, v: Value) -> VmResult<Value> {
        if self.is_str(v) {
            return Ok(v);
        }
        if v.is_int() {
            let mut s = String::new();
            crate::numfmt::push_i64(&mut s, v.as_int() as i64);
            return self.new_str_bytes(s.as_bytes(), s.len());
        }
        if self.kind_of(v) == kind::RANGE {
            if let Some((lo, hi)) = self.int_range_bounds(v) {
                return self.int_range_str(lo, hi);
            }
        }
        let s = self.format(v, crate::fmt::Mode::Str)?;
        self.new_str(&s)
    }

    /// `"1 2 3 ..."` for the Int range `lo..hi`, written straight into a
    /// heap string (no Rust-heap buffer the size of the result).
    fn int_range_str(&mut self, lo: i64, hi: i64) -> VmResult<Value> {
        let digits = |n: i64| {
            let mut s = String::new();
            crate::numfmt::push_i64(&mut s, n);
            s
        };
        let mut len: u64 = 0;
        let mut n = lo;
        while n <= hi {
            len += digits(n).len() as u64 + u64::from(n > lo);
            n += 1;
        }
        if len > (1 << 26) {
            return Err(self.oom());
        }
        let d = self.new_str_zeroed(len as usize, len as usize)?;
        let mut at = 0;
        let mut n = lo;
        while n <= hi {
            let mut s = digits(n);
            if n > lo {
                s.insert(0, ' ');
            }
            self.heap
                .payload_mut(d.heap_ref(), 8 + at, s.len())
                .copy_from_slice(s.as_bytes());
            at += s.len();
            n += 1;
        }
        Ok(d)
    }

    /// Codepoint count of a string value.
    pub fn str_chars(&self, v: Value) -> usize {
        self.str_parts(v).map(|p| p.1).unwrap_or(0)
    }

    /// A new string from a Rust `String`.
    pub fn new_string(&mut self, s: String) -> VmResult<Value> {
        let c = count_chars(s.as_bytes());
        self.new_str_bytes(s.as_bytes(), c)
    }
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Raku's string successor: increments the last alphanumeric run with
/// carry (`"a"` → `"b"`, `"az"` → `"ba"`, `"zz"` → `"aaa"`, `"a9"` → `"b0"`).
pub fn str_succ(s: &str) -> String {
    let mut chars: Vec<char> = s.chars().collect();
    // Find the rightmost alphanumeric char.
    let Some(mut i) = chars.iter().rposition(|c| c.is_ascii_alphanumeric()) else {
        return String::from(s);
    };
    loop {
        let c = chars[i];
        let (next, carry, first) = match c {
            'z' => ('a', true, 'a'),
            'Z' => ('A', true, 'A'),
            '9' => ('0', true, '1'),
            _ => ((c as u8 + 1) as char, false, c),
        };
        chars[i] = next;
        if !carry {
            break;
        }
        if i > 0 && chars[i - 1].is_ascii_alphanumeric() {
            i -= 1;
            continue;
        }
        chars.insert(i, first);
        break;
    }
    chars.into_iter().collect()
}

/// Raku's string predecessor (inverse of [`str_succ`] where defined).
pub fn str_pred(s: &str) -> String {
    let mut chars: Vec<char> = s.chars().collect();
    let Some(mut i) = chars.iter().rposition(|c| c.is_ascii_alphanumeric()) else {
        return String::from(s);
    };
    loop {
        let c = chars[i];
        let (prev, borrow) = match c {
            'a' => ('z', true),
            'A' => ('Z', true),
            '0' => ('9', true),
            _ => ((c as u8 - 1) as char, false),
        };
        chars[i] = prev;
        if !borrow || i == 0 || !chars[i - 1].is_ascii_alphanumeric() {
            break;
        }
        i -= 1;
    }
    chars.into_iter().collect()
}

//! Operator semantics: truthiness, definedness, numeric and string
//! coercion, arithmetic (64-bit Int with overflow detection, Num), string
//! operators and comparisons.
//!
//! An Int is a small Int (31 bits, unboxed) or a boxed `i64` (ADR 0011).
//! Int arithmetic is done in `i64` with checked operations: a result outside
//! `i64` throws `X::Numeric::Overflow`. [`Vm::int_result`] is the only
//! constructor of an Int from an `i64`; it boxes values outside the small
//! range, so it allocates and every caller must root the heap values it
//! still holds (ADR 0003).

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::class::Bt;
use crate::fmath;
use crate::native::Ctl;
use crate::object::{count_chars, kind, RF_EXMAX, RF_EXMIN};
use crate::value::{Value, SMALL_INT_MAX, SMALL_INT_MIN};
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
    #[inline]
    pub fn f(self) -> f64 {
        match self {
            Numeric::F(f) => f,
            Numeric::I(i) => int_to_f64(i),
        }
    }
}

/// `i as f64`, out of line: inlined, LLVM evaluates the conversion
/// speculatively and selects the result, so every Num operation paid an
/// `__aeabi_l2d` per operand on the boards, also for two Nums (8% of a Num
/// `+` on the M33; ADR 0014, D4). A call is not speculated.
#[inline(never)]
fn int_to_f64(i: i64) -> f64 {
    i as f64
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
    /// Integer syntax whose value does not fit a 64-bit Int; the nearest
    /// Num (what `.Num` gives). Int conversions throw X::Numeric::Overflow.
    IntOverflow(f64),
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
        // The magnitude in a u64 (so -2**63 fits), and an f64 alongside
        // for a value past the i64 range (what `.Num` gives).
        let mut v: Option<u64> = Some(0);
        let mut f = 0.0f64;
        let mut any = false;
        for (j, &c) in rb[2..].iter().enumerate() {
            if c == b'_' && any {
                continue;
            }
            match (c as char).to_digit(radix) {
                Some(d) => {
                    v = v
                        .and_then(|x| x.checked_mul(radix as u64))
                        .and_then(|x| x.checked_add(d as u64));
                    f = f * radix as f64 + d as f64;
                    any = true;
                }
                None => return ParsedNum::Bad(offset + i + 2 + j),
            }
        }
        if !any {
            return ParsedNum::Bad(offset + i + 2);
        }
        let f = if neg { -f } else { f };
        return match v {
            Some(m) if neg && m == 1 << 63 => ParsedNum::Int(i64::MIN),
            Some(m) if m <= i64::MAX as u64 => {
                ParsedNum::Int(if neg { -(m as i64) } else { m as i64 })
            }
            _ => ParsedNum::IntOverflow(f),
        };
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
            // Only digits (and a sign) are left, so this is an overflow.
            Err(_) => ParsedNum::IntOverflow(clean.parse::<f64>().unwrap_or(f64::NAN)),
        }
    }
}

/// What an Int overflow message names: the operation and its operands.
#[derive(Clone, Copy)]
pub enum Overflow<'a> {
    /// A binary operator and its operands.
    Op(&'a str, i64, i64),
    /// A unary operation (`-`, `abs`, `++`) and its operand.
    Unary(&'a str, i64),
    /// A Num that does not fit (`.Int` of `1e30`).
    Num(f64),
    /// Anything else, described by the text.
    Text(&'a str),
}

/// Saturates an `i64` count or index to `0..=i32::MAX` as a `usize`, the
/// same on every target: a 64-bit host and a 32-bit board must not
/// disagree on what `2**32` truncates to (no list or string can be that
/// large anyway, so the saturated value fails the same way everywhere).
#[inline]
pub fn clamp_count(i: i64) -> usize {
    i.clamp(0, i32::MAX as i64) as usize
}

impl Vm {
    /// Makes an Int value from an `i64`: a small Int when it fits, else a
    /// boxed Int (one 16-byte heap block). This is the only place that
    /// creates Ints from computed values (ADR 0011), so every Int is in
    /// canonical form. It may allocate: callers root what they hold.
    #[inline]
    pub fn int_result(&mut self, v: i64) -> VmResult<Value> {
        match Value::try_int(v) {
            Some(x) => Ok(x),
            None => self.new_boxed_int(v),
        }
    }

    /// The `X::Numeric::Overflow` exception for a result outside the 64-bit
    /// Int range.
    #[inline(never)]
    pub fn overflow(&mut self, what: Overflow<'_>) -> Ctl {
        let mut m = String::from("Integer overflow: ");
        match what {
            Overflow::Op(op, a, b) => {
                crate::numfmt::push_i64(&mut m, a);
                m.push(' ');
                m.push_str(op);
                m.push(' ');
                crate::numfmt::push_i64(&mut m, b);
            }
            Overflow::Unary(op, a) => {
                m.push_str(op);
                if op
                    .as_bytes()
                    .first()
                    .is_some_and(|c| c.is_ascii_alphabetic())
                {
                    m.push('(');
                    crate::numfmt::push_i64(&mut m, a);
                    m.push(')');
                } else {
                    crate::numfmt::push_i64(&mut m, a);
                }
            }
            Overflow::Num(f) => crate::numfmt::push_num(&mut m, f),
            Overflow::Text(t) => m.push_str(t),
        }
        m.push_str(" does not fit in a 64-bit Int (this build has no bignum support)");
        self.throw_bt(Bt::X_Numeric_Overflow, &m)
    }

    /// A Num value (boxed).
    #[inline]
    pub fn num_result(&mut self, f: f64) -> VmResult<Value> {
        self.new_num(f)
    }

    /// The number held by a boxed number (heap or image Num or Int), or
    /// `None` (small Ints are handled by the callers' fast paths).
    #[inline]
    fn boxed_numeric(&self, v: Value) -> Option<Numeric> {
        if v.is_heap() {
            if v.is_type_object() {
                return None;
            }
            let r = v.heap_ref();
            let k = self.heap.header(r).kind();
            if k != kind::NUM && k != kind::INT {
                return None;
            }
            let bits = (self.heap.word(r, 1) as u64) << 32 | self.heap.word(r, 0) as u64;
            Some(if k == kind::NUM {
                Numeric::F(f64::from_bits(bits))
            } else {
                Numeric::I(bits as i64)
            })
        } else if v.is_image() {
            let (img, off) = self.image_of(v)?;
            let view = self.images[img].view;
            match view.kind_at(off) {
                bytecode::image::kind::NUM => Some(Numeric::F(view.num_at(off))),
                bytecode::image::kind::INT => Some(Numeric::I(view.int_at(off))),
                _ => None,
            }
        } else {
            None
        }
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
        if v.is_small_int() {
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
        match self.boxed_numeric(v) {
            Some(Numeric::F(f)) => return f != 0.0,
            // A boxed Int is never 0 (canonical form).
            Some(Numeric::I(_)) => return true,
            None => {}
        }
        match self.kind_of(v) {
            kind::LIST => self.list_len(v) > 0,
            kind::HASH => self.hash_len(v) > 0,
            kind::RANGE => self
                .range_bounds_inf(v)
                .map(|(a, b, inf)| inf || a <= b)
                .unwrap_or(true),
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
        if v.is_small_int() {
            return Ok(Numeric::I(v.as_int() as i64));
        }
        if let Some(n) = self.boxed_numeric(v) {
            return Ok(n);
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
            kind::RANGE => Ok(Numeric::I(self.range_elems(v)?)),
            kind::ENUM => Ok(Numeric::I(self.field(v, 2).as_int() as i64)),
            kind::PAIR => {
                let val = self.pair_value(v);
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
            ParsedNum::IntOverflow(_) => Err(self.str_overflow(&s)),
            ParsedNum::Bad(at) => {
                let e = self.str_numeric_exc(&s, at)?;
                // An operator turns this into a Failure (see `interp::soften`).
                self.soft_fail = true;
                Err(Ctl::Throw(e))
            }
        }
    }

    /// The overflow of an integer string past the 64-bit range
    /// (`"-9223372036854775809".Int`), quoting the string as written.
    fn str_overflow(&mut self, s: &str) -> Ctl {
        let mut t = String::from("'");
        t.push_str(s.trim());
        t.push('\'');
        self.overflow(Overflow::Text(&t))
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
        if self.is_int(v) {
            return Ok(v);
        }
        if self.is_str(v) {
            let s = String::from(self.str_of(v));
            return match parse_numeric(&s) {
                ParsedNum::Int(i) => self.int_result(i),
                ParsedNum::Num(f) => self.f64_to_int(f),
                ParsedNum::IntOverflow(_) => Err(self.str_overflow(&s)),
                ParsedNum::Bad(at) => {
                    let e = self.str_numeric_exc(&s, at)?;
                    let mark = self.heap.save();
                    self.root(e.0)?;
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
        let i = self.f64_to_i64(f)?;
        self.int_result(i)
    }

    /// Truncates a finite Num to an `i64` (throws on NaN, Inf or a value
    /// outside the 64-bit range). Allocates nothing.
    pub fn f64_to_i64(&mut self, f: f64) -> VmResult<i64> {
        if !f.is_finite() {
            let mut m = String::from("Cannot coerce ");
            crate::numfmt::push_num(&mut m, f);
            m.push_str(" to an Int");
            return Err(self.die_str(&m));
        }
        let t = fmath::trunc(f);
        // -2^63 is exact; 2^63 is the first value above i64::MAX.
        if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&t) {
            return Err(self.overflow(Overflow::Num(f)));
        }
        Ok(t as i64)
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
                ParsedNum::Num(f) | ParsedNum::IntOverflow(f) => self.new_num(f),
                ParsedNum::Bad(at) => {
                    let e = self.str_numeric_exc(&s, at)?;
                    let mark = self.heap.save();
                    self.root(e.0)?;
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
                self.root(e.0)?;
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
        if v.is_small_int() || self.boxed_numeric(v).is_some() {
            return Ok(v);
        }
        let n = self.to_numeric(v)?;
        self.numeric_value(n)
    }

    // ---- arithmetic ---------------------------------------------------------

    /// A binary arithmetic operator on any values.
    pub fn arith(&mut self, op: Arith, a: Value, b: Value) -> VmResult<Value> {
        if a.is_small_int() && b.is_small_int() {
            return self.arith_int(op, a.as_int() as i64, b.as_int() as i64);
        }
        let x = self.to_numeric(a)?;
        let y = self.to_numeric(b)?;
        // Two Ints (boxed ones included, ADR 0011) skip the Instant checks:
        // an Instant or Duration is always a Num here.
        if let (Numeric::I(i), Numeric::I(j)) = (x, y) {
            return self.arith_int(op, i, j);
        }
        if matches!(op, Arith::Add | Arith::Sub)
            && (self.heap_kind(a) == kind::INSTANT || self.heap_kind(b) == kind::INSTANT)
        {
            return self.arith_time(op, a, b, x.f(), y.f());
        }
        self.arith_num(op, x, y)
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
        // Every operation is checked: operands may be any i64 (boxed Ints),
        // and release builds have no overflow checks (ADR 0011).
        let ovf = Overflow::Op(op.symbol(), i, j);
        let r = match op {
            Arith::Add => i.checked_add(j),
            Arith::Sub => i.checked_sub(j),
            Arith::Mul => i.checked_mul(j),
            Arith::Div => {
                if j == 0 {
                    return Err(self.div_zero(op, Numeric::I(i)));
                }
                // `checked_rem` is None only for i64::MIN / -1, which is
                // exact (2^63, a Num).
                if i.checked_rem(j).unwrap_or(0) == 0 {
                    // Exact quotients are still Num (Rat is out of
                    // profile); see known-divergences.txt.
                    return self.new_num(match i.checked_div(j) {
                        Some(q) => q as f64,
                        None => -(i as f64),
                    });
                }
                return self.new_num(i as f64 / j as f64);
            }
            Arith::IntDiv => {
                if j == 0 {
                    return Err(self.div_zero(op, Numeric::I(i)));
                }
                // None only for i64::MIN div -1.
                i.checked_div(j).map(|q| {
                    if i % j != 0 && ((i < 0) != (j < 0)) {
                        q - 1
                    } else {
                        q
                    }
                })
            }
            Arith::Mod | Arith::IntMod => {
                if j == 0 {
                    return Err(self.div_zero(op, Numeric::I(i)));
                }
                // i64::MIN % -1 is 0 (Rust's `%` would panic).
                let r = i.checked_rem(j).unwrap_or(0);
                // r and j have opposite signs here, so r + j cannot overflow.
                Some(if r != 0 && ((r < 0) != (j < 0)) {
                    r + j
                } else {
                    r
                })
            }
            Arith::Pow => {
                if j < 0 {
                    return self.new_num(fmath::pow(i as f64, j as f64));
                }
                ipow(i, j)
            }
            Arith::Gcd => {
                // gcd(i64::MIN, 0) is 2^63, which does not fit.
                i64::try_from(gcd_u64(i.unsigned_abs(), j.unsigned_abs())).ok()
            }
            Arith::Lcm => {
                if i == 0 || j == 0 {
                    Some(0)
                } else {
                    let g = gcd_u64(i.unsigned_abs(), j.unsigned_abs());
                    (i.unsigned_abs() / g)
                        .checked_mul(j.unsigned_abs())
                        .and_then(|x| i64::try_from(x).ok())
                }
            }
            Arith::BitAnd => Some(i & j),
            Arith::BitOr => Some(i | j),
            Arith::BitXor => Some(i ^ j),
            Arith::Shl => shl(i, j),
            Arith::Shr => {
                if j >= 0 {
                    Some(i >> j.min(63))
                } else {
                    // `+> -n` shifts left (Rakudo).
                    shl(i, j.checked_neg().unwrap_or(i64::MAX))
                }
            }
        };
        match r {
            Some(r) => self.int_result(r),
            None => Err(self.overflow(ovf)),
        }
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
                let i = match x {
                    Numeric::I(i) => i,
                    Numeric::F(f) => self.f64_to_i64(f)?,
                };
                let j = match y {
                    Numeric::I(j) => j,
                    Numeric::F(f) => self.f64_to_i64(f)?,
                };
                return self.arith_int(op, i, j);
            }
        };
        self.new_num(r)
    }

    /// Unary minus.
    pub fn negate(&mut self, v: Value) -> VmResult<Value> {
        if v.is_small_int() {
            return self.int_result(-(v.as_int() as i64));
        }
        match self.to_numeric(v)? {
            Numeric::I(i) => match i.checked_neg() {
                Some(n) => self.int_result(n),
                None => Err(self.overflow(Overflow::Unary("-", i))),
            },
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
        if v.is_small_int() {
            return self.int_result(v.as_int() as i64 + d);
        }
        if let Some(i) = self.boxed_int_of(v) {
            return self.int_step(i, d);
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
            Numeric::I(i) => self.int_step(i, d),
            Numeric::F(f) => self.new_num(f + d as f64),
        }
    }

    fn int_step(&mut self, i: i64, d: i64) -> VmResult<Value> {
        match i.checked_add(d) {
            Some(r) => self.int_result(r),
            None => Err(self.overflow(Overflow::Unary(if d > 0 { "succ" } else { "pred" }, i))),
        }
    }

    // ---- comparisons --------------------------------------------------------

    /// Numeric comparison (`<=>` semantics); `None` for NaN.
    pub fn num_cmp(&mut self, a: Value, b: Value) -> VmResult<Option<Ordering>> {
        if a.is_small_int() && b.is_small_int() {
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
        self.root(sa.0)?;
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
        v.is_small_int()
            || v == Value::TRUE
            || v == Value::FALSE
            || self.boxed_numeric(v).is_some()
            || self.heap_kind(v) == kind::ENUM
            || self.heap_kind(v) == kind::INSTANT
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
        if depth > 0 && self.stack_low() {
            return Err(self.too_deep_for_stack());
        }
        if self.is_real(a) && self.is_real(b) {
            return Ok(self.num_cmp(a, b)?.unwrap_or(Ordering::Equal));
        }
        let (ka, kb) = (self.kind_of(a), self.kind_of(b));
        if ka == kind::PAIR && kb == kind::PAIR {
            let o = self.smart_cmp_depth(self.pair_key(a), self.pair_key(b), depth + 1)?;
            if o != Ordering::Equal {
                return Ok(o);
            }
            return self.smart_cmp_depth(self.pair_value(a), self.pair_value(b), depth + 1);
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
            // By bits, as `.WHICH` (Rakudo): `0e0 === -0e0` is False; every
            // NaN is the same value.
            return x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan());
        }
        // Boxed Ints (canonical: a small and a boxed Int always differ).
        if let (Some(x), Some(y)) = (self.boxed_int_of(a), self.boxed_int_of(b)) {
            return x == y;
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

    /// Whether the port's [`StackCheck`](crate::StackCheck) says the
    /// stack is about to run out (never without one).
    #[inline]
    pub(crate) fn stack_low(&self) -> bool {
        self.stack_check.is_some_and(|low| low())
    }

    /// The error of a recursion stopped by the stack check.
    #[inline(never)]
    pub fn too_deep_for_stack(&mut self) -> Ctl {
        self.die_str(crate::vm::OUT_OF_STACK)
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
        if depth > 0 && self.stack_low() {
            return Err(self.too_deep_for_stack());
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
        if self.is_str(a)
            || a.is_small_int()
            || self.boxed_numeric(a).is_some()
            || self.instant_of(a).is_some()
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
                self.eqv_depth(self.pair_key(a), self.pair_key(b), depth + 1)?
                    && self.eqv_depth(self.pair_value(a), self.pair_value(b), depth + 1)?,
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
    /// range. A range without an upper end (`*`, `Inf`) has `hi ==
    /// i64::MAX`; [`range_bounds_inf`](Self::range_bounds_inf) tells it
    /// apart from a range that really ends at `i64::MAX`. Bounds that are
    /// boxed Ints work like small ones; an integral Num bound outside `i64`
    /// makes it a Num range.
    ///
    /// Exclusive ends never saturate: a finite range whose exclusion falls
    /// outside `i64` is empty (`MAX^..MAX` gives `(1, 0)`), and an infinite
    /// range whose first element is already past `i64::MAX` (`MAX^..*`)
    /// has `lo == i64::MAX` and `hi == i64::MIN`, so `hi < lo` there means
    /// "the first value overflows" (iteration, `.head` and indexing throw).
    #[inline]
    pub fn range_bounds(&self, r: Value) -> Option<(i64, i64)> {
        self.range_bounds_inf(r).map(|(lo, hi, _)| (lo, hi))
    }

    /// [`range_bounds`](Self::range_bounds) plus whether the range has no
    /// upper end (`1..*`, `1..Inf`), computed in one pass.
    pub fn range_bounds_inf(&self, r: Value) -> Option<(i64, i64, bool)> {
        let (min, max) = (self.field(r, 0), self.field(r, 1));
        let flags = self.field(r, 2).as_int();
        const LIM: f64 = 9_223_372_036_854_775_808.0;
        let lo = if min.is_small_int() {
            min.as_int() as i64
        } else if let Some(n) = self.boxed_numeric(min) {
            match n {
                Numeric::I(i) => i,
                Numeric::F(f) if f == f64::NEG_INFINITY => i64::MIN,
                Numeric::F(f) if fmath::trunc(f) == f && (-LIM..LIM).contains(&f) => f as i64,
                Numeric::F(_) => return None,
            }
        } else {
            return None;
        };
        let mut inf = false;
        let hi = if max.is_small_int() {
            max.as_int() as i64
        } else if let Some(n) = self.boxed_numeric(max) {
            match n {
                Numeric::I(i) => i,
                Numeric::F(f) if f == f64::INFINITY => {
                    inf = true;
                    i64::MAX
                }
                Numeric::F(f) if fmath::trunc(f) == f && (-LIM..LIM).contains(&f) => f as i64,
                Numeric::F(f) if f.is_nan() || !(-LIM..LIM).contains(&f) => return None,
                Numeric::F(f) => {
                    // Num endpoint: the last integer step below it.
                    let steps = fmath::floor(f - lo as f64);
                    if steps < 0.0 {
                        lo.saturating_sub(1)
                    } else {
                        lo.saturating_add(steps as i64)
                    }
                }
            }
        } else if max == self.wk.whatever || self.heap_kind(max) == kind::INSTANCE {
            inf = true;
            i64::MAX
        } else {
            return None;
        };
        let lo = if flags & RF_EXMIN != 0 {
            match lo.checked_add(1) {
                Some(l) => l,
                None if inf => return Some((i64::MAX, i64::MIN, true)),
                None => return Some((1, 0, false)),
            }
        } else {
            lo
        };
        let hi = if flags & RF_EXMAX != 0 && !inf {
            match hi.checked_sub(1) {
                Some(h) => h,
                None => return Some((1, 0, false)),
            }
        } else {
            hi
        };
        Some((lo, hi, inf))
    }

    /// True for a Range without an upper end (`1..*`, `1..Inf`).
    pub fn range_infinite(&self, r: Value) -> bool {
        let max = self.field(r, 1);
        max == self.wk.whatever
            || self.num_of(max) == Some(f64::INFINITY)
            || self.heap_kind(max) == kind::INSTANCE
    }

    /// Number of elements of a Range (throws for an infinite one, and
    /// `X::Numeric::Overflow` for an Int range with 2^63 or more elements).
    pub fn range_elems(&mut self, r: Value) -> VmResult<i64> {
        if let Some((lo, hi, inf)) = self.range_bounds_inf(r) {
            if inf {
                return Err(
                    self.throw_bt(crate::class::Bt::X_Cannot_Lazy, "Cannot .elems a lazy list")
                );
            }
            if hi < lo {
                return Ok(0);
            }
            return match (hi as i128 - lo as i128 + 1).try_into() {
                Ok(n) => Ok(n),
                Err(_) => Err(self.overflow(Overflow::Text("the number of elements of the Range"))),
            };
        }
        let l = self.range_list(r)?;
        Ok(self.list_len(l) as i64)
    }

    /// The bounds of a finite Int range (`None` for infinite or non-Int
    /// ranges).
    pub fn int_range_bounds(&self, r: Value) -> Option<(i64, i64)> {
        match self.range_bounds_inf(r) {
            Some((lo, hi, false)) => Some((lo, hi)),
            _ => None,
        }
    }

    /// The elements of a finite Range (Int, Num-step or string ranges) as a
    /// new List. Elements are produced straight into the GC heap, so a huge
    /// range fails with a clean out-of-memory exception.
    pub fn range_list(&mut self, r: Value) -> VmResult<Value> {
        let l = self.new_list_cap(0, 4)?;
        let mark = self.heap.save();
        self.root(l.0)?;
        self.root(r.0)?;
        let res = self.range_push_into(l, r);
        self.heap.restore(mark);
        res.map(|_| l)
    }

    /// Appends the elements of a finite Range to the list `l`. `l` and `r`
    /// must be rooted.
    pub fn range_push_into(&mut self, l: Value, r: Value) -> VmResult<()> {
        if let Some((lo, hi, inf)) = self.range_bounds_inf(r) {
            if inf {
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
    /// reserved up front on the GC heap. Elements beyond the small range
    /// are boxed (the list holds the ones already made).
    pub fn push_int_range(&mut self, l: Value, lo: i64, hi: i64) -> VmResult<()> {
        if hi < lo {
            return Ok(());
        }
        let n = (hi as i128 - lo as i128 + 1) as u128;
        let len = self.list_len(l);
        if n > (1 << 24) || len as u128 + n > (1 << 24) {
            return Err(self.die_str("List too large"));
        }
        self.list_reserve(l, len + n as usize)?;
        if lo >= SMALL_INT_MIN && hi <= SMALL_INT_MAX {
            // Small Ints: straight into the reserved buffer.
            let buf = self.field(l, 0);
            for (k, i) in (lo..=hi).enumerate() {
                self.set_field(buf, len + k, Value::int(i as i32));
            }
            self.set_field(l, 1, Value::int((len + n as usize) as i32));
            return Ok(());
        }
        let mut i = lo;
        loop {
            // Boxed values allocate; the ones already pushed are rooted
            // through `l`, and the buffer is reserved.
            let v = self.int_result(i)?;
            self.list_push(l, v)?;
            if i == hi {
                break;
            }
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
        self.root(sa.0)?;
        let sb = self.str_value(b);
        let r = match sb {
            Ok(sb) => {
                self.root(sb.0)?;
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
        // One copy of the operand, then the result doubles itself, so an
        // 8 MB `'x' x 8_000_000` is 23 copies, not 8 million calls (on an
        // ESP32-S3 with its heap in PSRAM the calls took 2.7 µs a byte,
        // past the 8 s watchdog).
        let mark = self.heap.save();
        self.root(s.0)?;
        let len = len as usize;
        let r = self.new_str_zeroed(len, chars as usize).inspect(|&d| {
            let mut at = self.str_copy_into(d, 0, s);
            while at < len {
                let k = at.min(len - at);
                self.str_copy_within(d, 0, at, k);
                at += k;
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
        if let Some(i) = self.int_of(v) {
            let mut s = String::new();
            crate::numfmt::push_i64(&mut s, i);
            return self.new_str_bytes(s.as_bytes(), s.len());
        }
        if self.heap_kind(v) == kind::RANGE {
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
        if hi >= lo && (hi as i128 - lo as i128) >= 1 << 24 {
            return Err(self.oom());
        }
        let mut len: u64 = 0;
        // Inclusive and overflow-free up to i64::MAX.
        for n in lo..=hi {
            len += digits(n).len() as u64 + u64::from(n > lo);
        }
        if len > (1 << 26) {
            return Err(self.oom());
        }
        let d = self.new_str_zeroed(len as usize, len as usize)?;
        let mut at = 0;
        for n in lo..=hi {
            let mut s = digits(n);
            if n > lo {
                s.insert(0, ' ');
            }
            self.heap
                .payload_mut(d.heap_ref(), 8 + at, s.len())
                .copy_from_slice(s.as_bytes());
            at += s.len();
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

/// Greatest common divisor of two magnitudes (`gcd(0, 0)` is 0).
pub fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// `i ** e` for `e >= 0` by squaring; `None` when the result leaves `i64`.
/// The base is only squared when a higher exponent bit will use it, so a
/// failing square means the result overflows too.
pub fn ipow(i: i64, mut e: i64) -> Option<i64> {
    let mut acc: i64 = 1;
    let mut base = i;
    while e > 0 {
        if e & 1 == 1 {
            acc = acc.checked_mul(base)?;
        }
        e >>= 1;
        if e > 0 {
            base = base.checked_mul(base)?;
        }
    }
    Some(acc)
}

/// `i +< j` on `i64`: `None` when bits would be lost (or the sign would
/// change), which is an overflow without bignum; negative `j` shifts right.
pub fn shl(i: i64, j: i64) -> Option<i64> {
    if j < 0 {
        return Some(i >> j.checked_neg().unwrap_or(i64::MAX).min(63));
    }
    if i == 0 {
        return Some(0);
    }
    if j > 63 {
        return None;
    }
    let x = i << j;
    if x >> j == i {
        Some(x)
    } else {
        None
    }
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

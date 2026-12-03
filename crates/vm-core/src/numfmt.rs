//! Number formatting without `core::fmt`.
//!
//! Floats are converted exactly: the double `m × 2^e` becomes a big integer
//! (`m × 2^e`, or `m × 5^−e` scaled by `10^e`) whose decimal digits are the
//! exact value. Rounding those digits (half to even) gives correctly rounded
//! results for any precision, and the *shortest round-trip* form (what
//! Rakudo prints for a Num) is the first precision `p` in `1..=17` whose
//! correctly rounded `p`-digit decimal parses back to the same double — the
//! closest `p`-digit decimal round-trips whenever any `p`-digit decimal does.
//! Parsing uses `core`'s correctly rounded `str::parse::<f64>`.

use alloc::string::String;
use alloc::vec::Vec;

/// Appends the decimal form of `v`.
pub fn push_i64(out: &mut String, v: i64) {
    if v < 0 {
        out.push('-');
    }
    push_u64(out, v.unsigned_abs());
}

/// Appends the decimal form of `v`.
pub fn push_u64(out: &mut String, mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for &b in &buf[i..] {
        out.push(b as char);
    }
}

/// Appends `v` in `radix` (2..=36) as sign and magnitude (`-ff`, as Rakudo
/// prints negative Ints in any base), upper-case digits when `upper`.
pub fn push_radix(out: &mut String, v: i64, radix: u32, upper: bool) {
    if v < 0 {
        out.push('-');
    }
    push_radix_u64(out, v.unsigned_abs(), radix, upper);
}

/// Appends the magnitude `u` in `radix` (2..=36).
pub fn push_radix_u64(out: &mut String, mut u: u64, radix: u32, upper: bool) {
    let mut buf = [0u8; 64];
    let mut i = buf.len();
    loop {
        i -= 1;
        let d = (u % radix as u64) as u8;
        buf[i] = if d < 10 {
            b'0' + d
        } else if upper {
            b'A' + d - 10
        } else {
            b'a' + d - 10
        };
        u /= radix as u64;
        if u == 0 {
            break;
        }
    }
    for &b in &buf[i..] {
        out.push(b as char);
    }
}

// ---- tiny bignum ------------------------------------------------------------

/// Little-endian base-2^32 limbs.
struct Big(Vec<u32>);

impl Big {
    fn from_u64(v: u64) -> Big {
        Big(alloc::vec![v as u32, (v >> 32) as u32])
    }

    fn mul_small(&mut self, m: u32) {
        let mut carry = 0u64;
        for l in self.0.iter_mut() {
            let t = *l as u64 * m as u64 + carry;
            *l = t as u32;
            carry = t >> 32;
        }
        if carry != 0 {
            self.0.push(carry as u32);
        }
    }

    fn shl(&mut self, bits: u32) {
        let words = (bits / 32) as usize;
        let bits = bits % 32;
        if bits != 0 {
            let mut carry = 0u32;
            for l in self.0.iter_mut() {
                let t = (*l << bits) | carry;
                carry = *l >> (32 - bits);
                *l = t;
            }
            if carry != 0 {
                self.0.push(carry);
            }
        }
        for _ in 0..words {
            self.0.insert(0, 0);
        }
    }

    fn is_zero(&self) -> bool {
        self.0.iter().all(|&l| l == 0)
    }

    /// Divides in place by `d`; returns the remainder.
    fn div_small(&mut self, d: u32) -> u32 {
        let mut rem = 0u64;
        for l in self.0.iter_mut().rev() {
            let t = rem << 32 | *l as u64;
            *l = (t / d as u64) as u32;
            rem = t % d as u64;
        }
        while self.0.len() > 1 && *self.0.last().unwrap_or(&1) == 0 {
            self.0.pop();
        }
        rem as u32
    }

    /// Decimal digits (most significant first, no leading zeros).
    fn digits(mut self) -> Vec<u8> {
        let mut chunks = Vec::new();
        while !self.is_zero() {
            chunks.push(self.div_small(1_000_000_000));
        }
        let mut out = Vec::new();
        for (i, c) in chunks.iter().rev().enumerate() {
            let mut buf = [0u8; 9];
            let mut v = *c;
            for b in buf.iter_mut().rev() {
                *b = (v % 10) as u8;
                v /= 10;
            }
            if i == 0 {
                let first = buf.iter().position(|&d| d != 0).unwrap_or(8);
                out.extend_from_slice(&buf[first..]);
            } else {
                out.extend_from_slice(&buf);
            }
        }
        if out.is_empty() {
            out.push(0);
        }
        out
    }
}

/// Exact decimal expansion of a finite, positive `x`: digits `d` (no
/// leading or trailing zeros) and `decpt` with `x = 0.d × 10^decpt`.
fn exact_digits(x: f64) -> (Vec<u8>, i32) {
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (m, e) = if exp_bits == 0 {
        (frac, -1074)
    } else {
        (frac | 1 << 52, exp_bits - 1075)
    };
    let mut n = Big::from_u64(m);
    let scale;
    if e >= 0 {
        n.shl(e as u32);
        scale = 0;
    } else {
        for _ in 0..(-e) {
            n.mul_small(5);
        }
        scale = -e;
    }
    let mut d = n.digits();
    let decpt = d.len() as i32 - scale;
    while d.len() > 1 && *d.last().unwrap_or(&1) == 0 {
        d.pop();
    }
    (d, decpt)
}

/// Rounds digits to `n` significant digits (half to even on the exact
/// tail); returns the new digits and decpt. `n == 0` rounds to the unit
/// just above the first digit (empty digits for zero).
fn round_digits(d: &[u8], decpt: i32, n: usize) -> (Vec<u8>, i32) {
    round_digits_mode(d, decpt, n, false)
}

/// Rakudo's `sprintf` rounding: the shortest round-trip digits of the Num,
/// rounded half away from zero (`sprintf("%.2f", 2.675)` is `2.68`,
/// `sprintf("%.0f", 2.5)` is `3`).
fn raku_digits(a: f64, n: usize) -> (Vec<u8>, i32) {
    let (d, dp) = shortest_digits(a);
    round_digits_mode(&d, dp, n, true)
}

fn round_digits_mode(d: &[u8], decpt: i32, n: usize, half_up: bool) -> (Vec<u8>, i32) {
    if n >= d.len() {
        return (d.to_vec(), decpt);
    }
    let first = d[n];
    let rest_zero = d[n + 1..].iter().all(|&x| x == 0);
    let prev_odd = n > 0 && d[n - 1] % 2 == 1;
    let up = if half_up {
        first >= 5
    } else {
        first > 5 || (first == 5 && (!rest_zero || prev_odd))
    };
    if n == 0 {
        return if up {
            (alloc::vec![1], decpt + 1)
        } else {
            (Vec::new(), decpt)
        };
    }
    let mut out: Vec<u8> = d[..n].to_vec();
    let mut decpt = decpt;
    if up {
        let mut i = n;
        loop {
            if i == 0 {
                // Every digit was 9: 999 -> 1000.
                out.insert(0, 1);
                out.pop();
                decpt += 1;
                break;
            }
            i -= 1;
            if out[i] == 9 {
                out[i] = 0;
            } else {
                out[i] += 1;
                break;
            }
        }
    }
    while out.len() > 1 && *out.last().unwrap_or(&1) == 0 {
        out.pop();
    }
    (out, decpt)
}

fn parse_back(d: &[u8], decpt: i32) -> f64 {
    let mut s = String::with_capacity(d.len() + 8);
    s.push_str("0.");
    for &x in d {
        s.push((b'0' + x) as char);
    }
    s.push('e');
    push_i64(&mut s, decpt as i64);
    s.parse::<f64>().unwrap_or(f64::NAN)
}

/// Shortest digits that round-trip to `x` (finite, positive).
pub fn shortest_digits(x: f64) -> (Vec<u8>, i32) {
    let (d, decpt) = exact_digits(x);
    for p in 1..=17 {
        let (r, dp) = round_digits(&d, decpt, p);
        if parse_back(&r, dp) == x {
            return (r, dp);
        }
    }
    round_digits(&d, decpt, 17)
}

fn push_digits(out: &mut String, d: &[u8]) {
    for &x in d {
        out.push((b'0' + x) as char);
    }
}

fn push_exp(out: &mut String, e: i32, min_digits: usize) {
    out.push(if e < 0 { '-' } else { '+' });
    let mut s = String::new();
    push_u64(&mut s, e.unsigned_abs() as u64);
    for _ in s.len()..min_digits {
        out.push('0');
    }
    out.push_str(&s);
}

/// Appends a Num the way Rakudo's `Num.Str` does: shortest round-trip
/// digits; scientific notation (`1e+16`, `1e-05`) when the decimal
/// exponent is below −4 or at least 16; `NaN`, `Inf`, `-Inf`, `-0`.
pub fn push_num(out: &mut String, x: f64) {
    if x.is_nan() {
        out.push_str("NaN");
        return;
    }
    if x.is_infinite() {
        out.push_str(if x < 0.0 { "-Inf" } else { "Inf" });
        return;
    }
    if x == 0.0 {
        out.push_str(if x.is_sign_negative() { "-0" } else { "0" });
        return;
    }
    if x < 0.0 {
        out.push('-');
    }
    let (d, decpt) = shortest_digits(x.abs());
    let e = decpt - 1;
    if !(-4..16).contains(&e) {
        out.push((b'0' + d[0]) as char);
        if d.len() > 1 {
            out.push('.');
            push_digits(out, &d[1..]);
        }
        out.push('e');
        push_exp(out, e, 2);
        return;
    }
    let n = d.len() as i32;
    if decpt <= 0 {
        out.push_str("0.");
        for _ in 0..(-decpt) {
            out.push('0');
        }
        push_digits(out, &d);
    } else if decpt >= n {
        push_digits(out, &d);
        for _ in 0..(decpt - n) {
            out.push('0');
        }
    } else {
        push_digits(out, &d[..decpt as usize]);
        out.push('.');
        push_digits(out, &d[decpt as usize..]);
    }
}

/// Appends a Num as `.raku` does (`1e0`, `1.5e0`, `1e+20`).
pub fn push_num_raku(out: &mut String, x: f64) {
    let start = out.len();
    push_num(out, x);
    let s = &out[start..];
    if !s.contains('e') && !s.contains('N') && !s.contains('I') {
        out.push_str("e0");
    }
}

/// `%.Nf`: fixed notation with `prec` decimals, rounded like Rakudo (the
/// shortest round-trip digits, half away from zero).
pub fn push_fixed(out: &mut String, x: f64, prec: usize) {
    if !x.is_finite() {
        push_num(out, x);
        return;
    }
    if x.is_sign_negative() {
        out.push('-');
    }
    let a = x.abs();
    let (d, decpt) = if a == 0.0 {
        (Vec::new(), 0)
    } else {
        let (d, dp) = shortest_digits(a);
        let keep = dp + prec as i32;
        if keep < 0 {
            (Vec::new(), 0)
        } else {
            round_digits_mode(&d, dp, keep as usize, true)
        }
    };
    // Integer part.
    if decpt <= 0 || d.is_empty() {
        out.push('0');
    } else {
        for i in 0..decpt as usize {
            out.push((b'0' + d.get(i).copied().unwrap_or(0)) as char);
        }
    }
    if prec > 0 {
        out.push('.');
        for i in 0..prec as i32 {
            let idx = decpt + i;
            let digit = if idx < 0 || d.is_empty() {
                0
            } else {
                d.get(idx as usize).copied().unwrap_or(0)
            };
            out.push((b'0' + digit) as char);
        }
    }
}

/// `%.Ne`: scientific notation with `prec` decimals.
pub fn push_sci(out: &mut String, x: f64, prec: usize, upper: bool) {
    if !x.is_finite() {
        push_num(out, x);
        return;
    }
    if x.is_sign_negative() {
        out.push('-');
    }
    let a = x.abs();
    let (d, decpt) = if a == 0.0 {
        (alloc::vec![0], 1)
    } else {
        raku_digits(a, prec + 1)
    };
    out.push((b'0' + d[0]) as char);
    if prec > 0 {
        out.push('.');
        for i in 1..=prec {
            out.push((b'0' + d.get(i).copied().unwrap_or(0)) as char);
        }
    }
    out.push(if upper { 'E' } else { 'e' });
    push_exp(out, if a == 0.0 { 0 } else { decpt - 1 }, 2);
}

/// `%.Ng`: C's general format.
pub fn push_general(out: &mut String, x: f64, prec: usize, upper: bool, alt: bool) {
    if !x.is_finite() {
        push_num(out, x);
        return;
    }
    let p = if prec == 0 { 1 } else { prec };
    let a = x.abs();
    let exp = if a == 0.0 {
        0
    } else {
        let (_, dp2) = raku_digits(a, p);
        dp2 - 1
    };
    let mut s = String::new();
    if exp < -4 || exp >= p as i32 {
        push_sci(&mut s, x, p - 1, upper);
        if !alt {
            if let Some(epos) = s.find(['e', 'E']) {
                let (mant, rest) = s.split_at(epos);
                let mut m = String::from(mant);
                if m.contains('.') {
                    while m.ends_with('0') {
                        m.pop();
                    }
                    if m.ends_with('.') {
                        m.pop();
                    }
                }
                m.push_str(rest);
                s = m;
            }
        }
    } else {
        push_fixed(&mut s, x, (p as i32 - 1 - exp).max(0) as usize);
        if !alt && s.contains('.') {
            while s.ends_with('0') {
                s.pop();
            }
            if s.ends_with('.') {
                s.pop();
            }
        }
    }
    out.push_str(&s);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: f64) -> String {
        let mut o = String::new();
        push_num(&mut o, x);
        o
    }

    #[test]
    fn rakudo_num_str() {
        assert_eq!(s(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(s(1e3), "1000");
        assert_eq!(s(1.5), "1.5");
        assert_eq!(s(1.0 / 3.0), "0.3333333333333333");
        assert_eq!(s(2f64.sqrt()), "1.4142135623730951");
        assert_eq!(s(1e14), "100000000000000");
        assert_eq!(s(1e15), "1000000000000000");
        assert_eq!(s(1e16), "1e+16");
        assert_eq!(s(1.5e16), "1.5e+16");
        assert_eq!(s(1e20), "1e+20");
        assert_eq!(s(1e-4), "0.0001");
        assert_eq!(s(1e-5), "1e-05");
        assert_eq!(s(1.5e-7), "1.5e-07");
        assert_eq!(s(1e100), "1e+100");
        assert_eq!(s(-2.5), "-2.5");
        assert_eq!(s(0.0), "0");
        assert_eq!(s(-0.0), "-0");
        assert_eq!(s(f64::NAN), "NaN");
        assert_eq!(s(f64::NEG_INFINITY), "-Inf");
        assert_eq!(s(5e-324), "5e-324");
        assert_eq!(s(f64::MAX), "1.7976931348623157e+308");
        assert_eq!(s(123456.789), "123456.789");
        assert_eq!(s(0.001), "0.001");
    }

    #[test]
    fn fixed_and_sci() {
        let f = |x: f64, p: usize| {
            let mut o = String::new();
            push_fixed(&mut o, x, p);
            o
        };
        assert_eq!(f(3.14159, 2), "3.14");
        // Rakudo rounds the shortest digits half away from zero.
        assert_eq!(f(2.5, 0), "3");
        assert_eq!(f(0.125, 2), "0.13");
        assert_eq!(f(-1.005, 2), "-1.01");
        assert_eq!(f(2.675, 2), "2.68");
        assert_eq!(f(0.1, 20), "0.10000000000000000000");
        assert_eq!(f(0.0, 3), "0.000");
        assert_eq!(f(9.999, 2), "10.00");
        assert_eq!(f(0.0001, 2), "0.00");
        assert_eq!(f(123.456, 1), "123.5");
        let e = |x: f64, p: usize| {
            let mut o = String::new();
            push_sci(&mut o, x, p, false);
            o
        };
        assert_eq!(e(12345.678, 2), "1.23e+04");
        assert_eq!(e(0.0, 2), "0.00e+00");
        let g = |x: f64, p: usize| {
            let mut o = String::new();
            push_general(&mut o, x, p, false, false);
            o
        };
        assert_eq!(g(0.0001, 6), "0.0001");
        assert_eq!(g(1234567.0, 6), "1.23457e+06");
        assert_eq!(g(100.0, 6), "100");
    }

    #[test]
    fn round_trip_many() {
        let mut x: u64 = 0x1234_5678_9ABC_DEF0;
        for _ in 0..2000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let f = f64::from_bits(x);
            if !f.is_finite() {
                continue;
            }
            let t = s(f);
            assert_eq!(t.parse::<f64>().unwrap(), f, "{t}");
        }
    }
}

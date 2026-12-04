//! `sprintf`, `printf`, `.fmt`: printf-style formatting without
//! `core::fmt` (`%d %i %u %s %f %F %e %E %g %G %x %X %o %b %B %c %%`,
//! flags `- + space 0 #`, width and precision, `*`).

use alloc::string::String;
use alloc::vec::Vec;
use hal::Hal;
use vm_core::numfmt;
use vm_core::{Args, Bt, Native, Value, Vm, VmResult};

use crate::{as_list, text};

pub(crate) fn install(vm: &mut Vm) {
    static SUBS: &[Native] = &[
        Native::new("sprintf", sprintf_sub),
        Native::new("printf", printf_sub),
    ];
    vm.register_subs(SUBS);
    static COOL: &[Native] = &[Native::new("sprintf", sprintf_method)];
    vm.register_methods(Bt::Cool, COOL);
    static ANY: &[Native] = &[Native::new("fmt", fmt_method)];
    vm.register_methods(Bt::Any, ANY);
}

/// Formats `fmt` with `args`.
pub(crate) fn format(vm: &mut Vm, fmt: &str, args: &[Value]) -> VmResult<String> {
    let mut out = String::new();
    let b: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    let mut next = 0;
    let mut want = 0;
    let mut used_explicit = false;
    while i < b.len() {
        let c = b[i];
        if c != '%' {
            out.push(c);
            i += 1;
            continue;
        }
        i += 1;
        if i >= b.len() {
            return Err(vm.die_str("Invalid format: trailing %"));
        }
        if b[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        // An explicit argument index (`%2$s`).
        let mut explicit: Option<usize> = None;
        {
            let mut j = i;
            let mut n = 0usize;
            while j < b.len() && b[j].is_ascii_digit() {
                n = n
                    .saturating_mul(10)
                    .saturating_add(b[j] as usize - '0' as usize);
                j += 1;
            }
            if j > i && j < b.len() && b[j] == '$' {
                if n == 0 {
                    return Err(vm.die_str("Invalid format: argument index 0"));
                }
                explicit = Some(n - 1);
                i = j + 1;
            }
        }
        let (mut left, mut plus, mut space, mut zero, mut alt) =
            (false, false, false, false, false);
        while i < b.len() && "-+ 0#".contains(b[i]) {
            match b[i] {
                '-' => left = true,
                '+' => plus = true,
                ' ' => space = true,
                '0' => zero = true,
                _ => alt = true,
            }
            i += 1;
        }
        let mut width = 0usize;
        if i < b.len() && b[i] == '*' {
            want += 1;
            let w = args.get(next).copied().unwrap_or(Value::int(0));
            next += 1;
            let w = crate::int_arg(vm, w)?;
            if w < 0 {
                left = true;
            }
            width = usize::try_from(w.unsigned_abs()).unwrap_or(usize::MAX);
            i += 1;
        } else {
            while i < b.len() && b[i].is_ascii_digit() {
                width = width
                    .saturating_mul(10)
                    .saturating_add(b[i] as usize - '0' as usize);
                i += 1;
            }
        }
        let mut prec: Option<usize> = None;
        if i < b.len() && b[i] == '.' {
            i += 1;
            if i < b.len() && b[i] == '*' {
                want += 1;
                let p = args.get(next).copied().unwrap_or(Value::int(0));
                next += 1;
                let p = crate::int_arg(vm, p)?.max(0);
                prec = Some(usize::try_from(p).unwrap_or(usize::MAX));
                i += 1;
            } else {
                let mut p: usize = 0;
                while i < b.len() && b[i].is_ascii_digit() {
                    p = p
                        .saturating_mul(10)
                        .saturating_add(b[i] as usize - '0' as usize);
                    i += 1;
                }
                prec = Some(p);
            }
        }
        // Size modifiers are accepted and ignored.
        while i < b.len() && "hlqLV".contains(b[i]) {
            i += 1;
        }
        if i >= b.len() {
            return Err(vm.die_str("Invalid format: missing conversion"));
        }
        // Widths and precisions are bounded by the heap the result has to
        // fit in: a huge one is a clean out-of-memory, not a Rust abort.
        let limit = vm.heap.capacity();
        if width > limit || prec.map(|p| p > limit).unwrap_or(false) {
            return Err(vm.oom());
        }
        let conv = b[i];
        i += 1;
        want += 1;
        let ai = match explicit {
            Some(k) => k,
            None => {
                next += 1;
                next - 1
            }
        };
        if explicit.is_some() {
            used_explicit = true;
        }
        let arg = match args.get(ai) {
            Some(&a) => a,
            None => {
                return Err(count_mismatch(vm, fmt, count_directives(fmt), args.len()));
            }
        };
        let mut body = String::new();
        let mut sign = String::new();
        match conv {
            'd' | 'i' | 'u' => {
                let n = int_directive_arg(vm, arg, conv)?;
                if n < 0 && conv == 'u' {
                    // As Rakudo (first line of its message).
                    let mut m = String::from("negative value '");
                    numfmt::push_i64(&mut m, n);
                    m.push_str("' for %u in sprintf");
                    return Err(vm.die_str(&m));
                }
                if n < 0 {
                    sign.push('-');
                } else if plus {
                    sign.push('+');
                } else if space {
                    sign.push(' ');
                }
                numfmt::push_u64(&mut body, n.unsigned_abs());
                if let Some(p) = prec {
                    while body.len() < p {
                        body.insert(0, '0');
                    }
                }
            }
            'x' | 'X' | 'o' | 'b' | 'B' => {
                let n = int_directive_arg(vm, arg, conv)?;
                let radix = match conv {
                    'x' | 'X' => 16,
                    'o' => 8,
                    _ => 2,
                };
                if n < 0 {
                    sign.push('-');
                } else if plus {
                    sign.push('+');
                }
                // Sign and magnitude, as Rakudo: `%x` of -255 is `-ff`
                // (mask with `+& 0xFFFF_FFFF` for two's complement).
                numfmt::push_radix_u64(&mut body, n.unsigned_abs(), radix, conv == 'X');
                if let Some(p) = prec {
                    while body.len() < p {
                        body.insert(0, '0');
                    }
                }
                if alt && n != 0 {
                    let prefix = match conv {
                        'x' => "0x",
                        'X' => "0X",
                        'o' => "0",
                        'b' => "0b",
                        _ => "0B",
                    };
                    sign.push_str(prefix);
                }
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                let x = crate::num_arg(vm, arg)?;
                let p = prec.unwrap_or(6);
                let mut s = String::new();
                match conv {
                    'f' | 'F' => numfmt::push_fixed(&mut s, x, p),
                    'e' | 'E' => numfmt::push_sci(&mut s, x, p, conv == 'E'),
                    _ => numfmt::push_general(&mut s, x, p, conv == 'G', alt),
                }
                if let Some(rest) = s.strip_prefix('-') {
                    sign.push('-');
                    body.push_str(rest);
                } else {
                    if plus {
                        sign.push('+');
                    } else if space {
                        sign.push(' ');
                    }
                    body.push_str(&s);
                }
            }
            's' => {
                let t = text(vm, arg)?;
                match prec {
                    Some(p) => body.extend(t.chars().take(p)),
                    None => body.push_str(&t),
                }
            }
            'c' => {
                let n = int_directive_arg(vm, arg, conv)?;
                match u32::try_from(n).ok().and_then(char::from_u32) {
                    Some(c) => body.push(c),
                    None => return Err(not_applicable(vm, conv, "Int")),
                }
            }
            other => {
                let mut m = String::from("Unsupported printf directive '%");
                m.push(other);
                m.push('\'');
                return Err(vm.die_str(&m));
            }
        }
        let len = sign.chars().count() + body.chars().count();
        if len >= width {
            out.push_str(&sign);
            out.push_str(&body);
        } else if left {
            out.push_str(&sign);
            out.push_str(&body);
            for _ in len..width {
                out.push(' ');
            }
        } else if zero {
            out.push_str(&sign);
            for _ in len..width {
                out.push('0');
            }
            out.push_str(&body);
        } else {
            for _ in len..width {
                out.push(' ');
            }
            out.push_str(&sign);
            out.push_str(&body);
        }
    }
    if next < args.len() && !used_explicit {
        return Err(count_mismatch(vm, fmt, want, args.len()));
    }
    Ok(out)
}

fn count_directives(fmt: &str) -> usize {
    let b = fmt.as_bytes();
    let mut n = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 1 < b.len() && b[i + 1] == b'%' {
                i += 2;
                continue;
            }
            n += 1;
        }
        i += 1;
    }
    n
}

/// The arguments after `from`, with list arguments flattened (as Raku's
/// `*@args` does).
fn flat_args(vm: &mut Vm, a: &Args, from: usize) -> VmResult<(Value, Vec<Value>)> {
    let items = crate::rest(vm, a, from);
    let tmp = vm.new_list_from(0, &items)?;
    let mark = vm.heap.save();
    vm.root(tmp.0)?;
    let r = vm.new_list_cap(0, items.len()).and_then(|l| {
        vm.root(l.0)?;
        vm.flatten_into(l, tmp, false)?;
        Ok((l, vm.list_items(l)))
    });
    vm.heap.restore(mark);
    r
}

fn sprintf_sub(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let f = a.pos(vm, 0);
    let f = text(vm, f)?;
    let (keep, args) = flat_args(vm, a, 1)?;
    let mark = vm.heap.save();
    vm.root(keep.0)?;
    let s = format(vm, &f, &args);
    vm.heap.restore(mark);
    vm.new_string(s?)
}

fn printf_sub(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let s = sprintf_sub(vm, h, a)?;
    let b: Vec<u8> = vm.str_bytes(s).to_vec();
    h.console_write(&b);
    Ok(Value::TRUE)
}

/// `"%d-%s".sprintf(1, "a")`
fn sprintf_method(vm: &mut Vm, h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    sprintf_sub(vm, h, a)
}

/// `$x.fmt('%5d')`; for lists, each element joined by the separator
/// (default a space).
fn fmt_method(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let f = a.pos(vm, 1);
    let f = if f.is_empty() {
        String::from("%s")
    } else {
        text(vm, f)?
    };
    let d = v.decont();
    let k = vm.kind_of(d);
    if k == vm_core::object::kind::LIST
        || k == vm_core::object::kind::RANGE
        || k == vm_core::object::kind::HASH
    {
        let sep = a.pos(vm, 2);
        let sep = if sep.is_empty() {
            String::from(if k == vm_core::object::kind::HASH {
                "\n"
            } else {
                " "
            })
        } else {
            text(vm, sep)?
        };
        let l = as_list(vm, d)?;
        let mark = vm.heap.save();
        vm.root(l.0)?;
        let mut out = String::new();
        let mut r = Ok(());
        for i in 0..vm.list_len(l) {
            if i > 0 {
                out.push_str(&sep);
            }
            let x = vm.list_get(l, i);
            let parts = if vm.kind_of(x) == vm_core::object::kind::PAIR {
                alloc::vec![vm.pair_key(x), vm.pair_value(x)]
            } else {
                alloc::vec![x]
            };
            match format(vm, &f, &parts) {
                Ok(s) => out.push_str(&s),
                Err(e) => {
                    r = Err(e);
                    break;
                }
            }
        }
        vm.heap.restore(mark);
        r?;
        return vm.new_string(out);
    }
    let s = format(vm, &f, &[v])?;
    vm.new_string(s)
}

/// Rakudo's message for a directive/argument count mismatch.
fn count_mismatch(vm: &mut Vm, fmt: &str, want: usize, have: usize) -> vm_core::Ctl {
    let mut m = String::from("Your printf-style directives specify ");
    numfmt::push_u64(&mut m, want as u64);
    m.push_str(if want == 1 {
        " argument, but "
    } else {
        " arguments, but "
    });
    numfmt::push_u64(&mut m, have as u64);
    m.push_str(if have == 1 {
        " argument was\nsupplied"
    } else {
        " arguments were\nsupplied"
    });
    m.push_str(" to format '");
    m.push_str(fmt);
    m.push_str("'.");
    vm.die_str(&m)
}

/// The Int an integer directive (`%d %u %x %X %o %b %B %c`) formats: an
/// infinite or NaN Num is not applicable (Rakudo), and a finite Num
/// outside the 64-bit range throws `X::Numeric::Overflow` (`int_arg`),
/// never a saturated value.
fn int_directive_arg(vm: &mut Vm, arg: Value, conv: char) -> VmResult<i64> {
    if let Some(f) = vm.num_of(arg.decont()) {
        if !f.is_finite() {
            return Err(not_applicable(vm, conv, "Num"));
        }
    }
    crate::int_arg(vm, arg)
}

/// Rakudo's "Directive %d not applicable for value of type Num".
fn not_applicable(vm: &mut Vm, conv: char, ty: &str) -> vm_core::Ctl {
    let mut m = String::from("Directive %");
    m.push(conv);
    m.push_str(" not applicable for value of type ");
    m.push_str(ty);
    vm.die_str(&m)
}

//! String methods and subs (codepoint level, ASCII/Latin-1 case mapping as
//! the profile says).

use alloc::string::String;
use alloc::vec::Vec;
use hal::Hal;
use vm_core::{Args, Bt, Native, Value, Vm, VmResult};

use crate::{int_arg, prelude_call, text};

pub(crate) fn install(vm: &mut Vm) {
    static BOTH: &[Native] = &[
        Native::new("chars", chars),
        Native::new("uc", uc),
        Native::new("lc", lc),
        Native::new("tc", tc),
        Native::new("fc", lc),
        Native::new("tclc", tclc),
        Native::new("flip", flip),
        Native::new("substr", substr),
        Native::new("index", index),
        Native::new("rindex", rindex),
        Native::new("contains", contains),
        Native::new("starts-with", starts_with),
        Native::new("ends-with", ends_with),
        Native::new("trim", trim),
        Native::new("trim-leading", trim_leading),
        Native::new("trim-trailing", trim_trailing),
        Native::new("chomp", chomp),
        Native::new("chop", chop),
        Native::new("words", words),
        Native::new("lines", lines),
        Native::new("wordcase", wordcase),
        Native::new("indices", indices),
    ];
    vm.install_natives(BOTH, true, &[Bt::Cool]);
    static METHS: &[Native] = &[
        Native::new("codes", chars),
        Native::new("split", split),
        Native::new("comb", comb),
        Native::new("subst", subst),
        Native::new("trans", trans),
        Native::new("lcfirst", lcfirst),
        Native::new("ucfirst", tc),
        Native::new("Stringy", stringy),
        Native::new("substr-eq", substr_eq),
        Native::new("leading-whitespace", leading_ws),
    ];
    vm.register_methods(Bt::Cool, METHS);
}

fn s(vm: &mut Vm, a: &Args) -> VmResult<String> {
    let v = a.pos(vm, 0);
    text(vm, v)
}

/// Fast path for an ASCII invocant string: maps it byte by byte straight
/// into a new heap string (no Rust-heap copies).
fn ascii_map(vm: &mut Vm, a: &Args, f: fn(u8) -> u8) -> VmResult<Option<Value>> {
    let v = a.pos(vm, 0);
    if !vm.is_str(v) {
        return Ok(None);
    }
    vm.str_map_ascii(v, f)
}

fn ret(vm: &mut Vm, s: String) -> VmResult<Value> {
    vm.new_string(s)
}

/// Latin-1 aware upper-casing of one character.
fn upper(c: char, out: &mut String) {
    match c {
        'a'..='z' => out.push((c as u8 - 32) as char),
        'ß' => out.push_str("SS"),
        'ÿ' => out.push('Ÿ'),
        'µ' => out.push('Μ'),
        '\u{e0}'..='\u{fe}' if c != '÷' => out.push(char::from_u32(c as u32 - 32).unwrap_or(c)),
        _ => out.push(c),
    }
}

fn lower(c: char, out: &mut String) {
    match c {
        'A'..='Z' => out.push((c as u8 + 32) as char),
        'Ÿ' => out.push('ÿ'),
        '\u{c0}'..='\u{de}' if c != '×' => out.push(char::from_u32(c as u32 + 32).unwrap_or(c)),
        _ => out.push(c),
    }
}

fn chars(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    if let Some((_, n)) = vm.str_parts(v) {
        return Ok(Value::int(n as i32));
    }
    let t = text(vm, v)?;
    Ok(Value::int(t.chars().count() as i32))
}

fn uc(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if let Some(r) = ascii_map(vm, a, |b| b.to_ascii_uppercase())? {
        return Ok(r);
    }
    let t = s(vm, a)?;
    let mut o = String::with_capacity(t.len());
    for c in t.chars() {
        upper(c, &mut o);
    }
    ret(vm, o)
}

fn lc(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    if let Some(r) = ascii_map(vm, a, |b| b.to_ascii_lowercase())? {
        return Ok(r);
    }
    let t = s(vm, a)?;
    let mut o = String::with_capacity(t.len());
    for c in t.chars() {
        lower(c, &mut o);
    }
    ret(vm, o)
}

fn tc(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    let mut o = String::with_capacity(t.len());
    let mut it = t.chars();
    if let Some(c) = it.next() {
        upper(c, &mut o);
    }
    o.extend(it);
    ret(vm, o)
}

fn lcfirst(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    let mut o = String::with_capacity(t.len());
    let mut it = t.chars();
    if let Some(c) = it.next() {
        lower(c, &mut o);
    }
    o.extend(it);
    ret(vm, o)
}

fn tclc(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    let mut o = String::with_capacity(t.len());
    for (i, c) in t.chars().enumerate() {
        if i == 0 {
            upper(c, &mut o);
        } else {
            lower(c, &mut o);
        }
    }
    ret(vm, o)
}

fn wordcase(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    let mut o = String::with_capacity(t.len());
    let mut start = true;
    for c in t.chars() {
        if c.is_alphanumeric() {
            if start {
                upper(c, &mut o);
            } else {
                lower(c, &mut o);
            }
            start = false;
        } else {
            o.push(c);
            start = true;
        }
    }
    ret(vm, o)
}

// ---- in-place string access ----------------------------------------------------
//
// The natives below read their string arguments where they live (image or
// GC heap) instead of copying them to the Rust heap with `text`, and build
// results on the GC heap: a board's Rust heap leaves only tens of KB for
// temporaries (ports/qemu/src/heap.rs), less than one large string.

/// `v` as a Str value (its `.Str` if it is not one), pushed on the root
/// stack; the caller restores a mark taken before.
fn rooted_str(vm: &mut Vm, v: Value) -> VmResult<Value> {
    let s = vm.str_value(v)?;
    vm.root(s.0)?;
    Ok(s)
}

/// Runs `f` on the texts of `a` and `b` in place (no Rust-heap copies).
fn with_strs<R>(vm: &mut Vm, a: Value, b: Value, f: impl FnOnce(&str, &str) -> R) -> VmResult<R> {
    let mark = vm.heap.save();
    let r = rooted_str(vm, a).and_then(|a| {
        let b = rooted_str(vm, b)?;
        Ok(f(vm.str_of(a), vm.str_of(b)))
    });
    vm.heap.restore(mark);
    r
}

/// A UTF-8 lead byte (or ASCII): a char boundary.
fn is_boundary(b: u8) -> bool {
    b & 0xC0 != 0x80
}

fn flip(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let mark = vm.heap.save();
    let r = rooted_str(vm, v).and_then(|src| flip_str(vm, src));
    vm.heap.restore(mark);
    r
}

/// The codepoints of the rooted Str `src` in reverse order, built in place
/// on the GC heap: each chunk of up to 64 bytes (cut at a char boundary) is
/// reversed through a stack buffer and stored at the mirrored offset, since
/// reverse(AB) = reverse(B) reverse(A).
fn flip_str(vm: &mut Vm, src: Value) -> VmResult<Value> {
    let (len, chars) = vm.str_parts(src).map_or((0, 0), |(b, c)| (b.len(), c));
    if chars < 2 {
        return Ok(src);
    }
    let dst = vm.new_str_zeroed(len, chars)?;
    let mut chunk = [0u8; 64];
    let mut rev = [0u8; 64];
    let mut at = 0;
    while at < len {
        let k = {
            let b = vm.str_bytes(src);
            let mut k = (len - at).min(chunk.len());
            while at + k < len && !is_boundary(b[at + k]) {
                k -= 1;
            }
            chunk[..k].copy_from_slice(&b[at..at + k]);
            k
        };
        // Reverse the chunk's chars: walk back from its end, one char at a
        // time, appending each char's bytes in order.
        let mut out = 0;
        let mut end = k;
        while end > 0 {
            let mut start = end - 1;
            while start > 0 && !is_boundary(chunk[start]) {
                start -= 1;
            }
            rev[out..out + end - start].copy_from_slice(&chunk[start..end]);
            out += end - start;
            end = start;
        }
        if vm.str_write_bytes(dst, len - at - k, &rev[..k]).is_none() {
            return Err(vm.die_str("flip: string size changed"));
        }
        at += k;
    }
    Ok(dst)
}

/// Byte offset of codepoint `n` (clamped to the end).
fn byte_at(t: &str, n: usize) -> usize {
    t.char_indices().nth(n).map(|(i, _)| i).unwrap_or(t.len())
}

fn substr(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let v = a.pos(vm, 0);
    let from = a.pos(vm, 1);
    let len = a.pos(vm, 2);
    if vm.is_callable(from) || vm.is_callable(len) {
        return prelude_call(
            vm,
            "&__substr-wc",
            &[v, from, if len.is_empty() { Value::NIL } else { len }],
        );
    }
    let mark = vm.heap.save();
    let r = rooted_str(vm, v).and_then(|t| substr_of(vm, t, from, len));
    vm.heap.restore(mark);
    r
}

/// `substr` of the rooted Str `t`, sliced on the GC heap.
fn substr_of(vm: &mut Vm, t: Value, from: Value, len: Value) -> VmResult<Value> {
    let n = vm.str_parts(t).map_or(0, |(_, c)| c) as i64;
    let start = if from.is_empty() {
        0
    } else {
        int_arg(vm, from)?
    };
    if start < 0 || start > n {
        let mut m = String::from("Start argument to substr out of range. Is: ");
        vm_core::numfmt::push_i64(&mut m, start);
        m.push_str(", should be in 0..");
        vm_core::numfmt::push_i64(&mut m, n);
        return Err(vm.throw_bt(Bt::X_OutOfRange, &m));
    }
    let count = if len.is_empty() || len == Value::NIL || len == vm.whatever() {
        n - start
    } else {
        let l = int_arg(vm, len)?;
        l.clamp(0, n - start)
    };
    let (b0, b1) = {
        let s = vm.str_of(t);
        (
            byte_at(s, start as usize),
            byte_at(s, (start + count) as usize),
        )
    };
    if b0 == 0 && b1 == vm.str_bytes(t).len() {
        return Ok(t);
    }
    vm.str_slice(t, b0, b1)
}

fn substr_eq(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 2);
    let pos = if p.is_empty() {
        0
    } else {
        vm_core::ops::clamp_count(int_arg(vm, p)?)
    };
    let (t, needle) = (a.pos(vm, 0), a.pos(vm, 1));
    let r = with_strs(vm, t, needle, |t, needle| {
        let b = byte_at(t, pos);
        t[b..].starts_with(needle)
    })?;
    Ok(Value::bool(r))
}

fn char_index(t: &str, byte: usize) -> usize {
    t[..byte].chars().count()
}

/// An optional Int position argument (`None` when absent).
fn opt_pos(vm: &mut Vm, p: Value) -> VmResult<Option<usize>> {
    if p.is_empty() {
        Ok(None)
    } else {
        Ok(Some(vm_core::ops::clamp_count(int_arg(vm, p)?)))
    }
}

fn index_value(i: Option<usize>) -> Value {
    i.map_or(Value::NIL, |i| Value::int(i as i32))
}

fn index(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 2);
    let from = opt_pos(vm, p)?.unwrap_or(0);
    let (t, needle) = (a.pos(vm, 0), a.pos(vm, 1));
    let r = with_strs(vm, t, needle, |t, needle| {
        let b = byte_at(t, from);
        t[b..].find(needle).map(|i| char_index(t, b + i))
    })?;
    Ok(index_value(r))
}

fn rindex(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let p = a.pos(vm, 2);
    let upto = opt_pos(vm, p)?;
    let (t, needle) = (a.pos(vm, 0), a.pos(vm, 1));
    let r = with_strs(vm, t, needle, |t, needle| {
        let hay = match upto {
            None => t,
            Some(upto) => {
                let b = byte_at(t, upto + needle.chars().count());
                &t[..b.min(t.len())]
            }
        };
        hay.rfind(needle).map(|i| char_index(t, i))
    })?;
    Ok(index_value(r))
}

fn indices(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (t, needle) = (a.pos(vm, 0), a.pos(vm, 1));
    let mark = vm.heap.save();
    let r = rooted_str(vm, t).and_then(|t| {
        let needle = rooted_str(vm, needle)?;
        indices_of(vm, t, needle)
    });
    vm.heap.restore(mark);
    r
}

/// The codepoint offsets of the non-overlapping occurrences of the rooted
/// Str `needle` in the rooted Str `t`, as a Seq built on the GC heap. The
/// matches are counted first, so the list is allocated once at its final
/// size (no doubling, which needs twice the room in one piece); char
/// offsets are counted incrementally (linear in the length of `t`).
fn indices_of(vm: &mut Vm, t: Value, needle: Value) -> VmResult<Value> {
    let (needle_len, needle_chars) = vm.str_parts(needle).map_or((0, 0), |(b, c)| (b.len(), c));
    let mut count = 0;
    if needle_len > 0 {
        let (hay, nd) = (vm.str_bytes(t), vm.str_bytes(needle));
        let mut b = 0;
        while let Some(i) = find_bytes(&hay[b..], nd) {
            count += 1;
            b += i + needle_len;
        }
    }
    let out = vm.new_list_cap(vm_core::object::LF_SEQ, count)?;
    vm.root(out.0)?;
    // The strings are read as bytes, not `str_of`, which would validate the
    // whole haystack again for every match.
    let mut b = 0;
    let mut chars = 0;
    for _ in 0..count {
        let (i, skipped) = {
            let (hay, nd) = (vm.str_bytes(t), vm.str_bytes(needle));
            match find_bytes(&hay[b..], nd) {
                Some(i) => (i, hay[b..b + i].iter().filter(|&&x| is_boundary(x)).count()),
                None => break,
            }
        };
        chars += skipped;
        vm.list_push(out, Value::int(chars as i32))?;
        chars += needle_chars;
        b += i + needle_len;
    }
    Ok(out)
}

/// Byte offset of the first occurrence of the non-empty `needle` in `hay`.
/// Both are valid UTF-8, so a byte match is a char-aligned match.
fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    let first = *needle.first()?;
    let last_start = hay.len().checked_sub(needle.len())?;
    let mut i = 0;
    while i <= last_start {
        i += hay[i..=last_start].iter().position(|&x| x == first)?;
        if hay[i..i + needle.len()] == *needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn contains(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (t, needle) = (a.pos(vm, 0), a.pos(vm, 1));
    let r = with_strs(vm, t, needle, |t, needle| t.contains(needle))?;
    Ok(Value::bool(r))
}

fn starts_with(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (t, needle) = (a.pos(vm, 0), a.pos(vm, 1));
    let r = with_strs(vm, t, needle, |t, needle| t.starts_with(needle))?;
    Ok(Value::bool(r))
}

fn ends_with(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let (t, needle) = (a.pos(vm, 0), a.pos(vm, 1));
    let r = with_strs(vm, t, needle, |t, needle| t.ends_with(needle))?;
    Ok(Value::bool(r))
}

fn is_ws(c: char) -> bool {
    c.is_whitespace()
}

fn trim(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    ret(vm, String::from(t.trim_matches(is_ws)))
}

fn trim_leading(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    ret(vm, String::from(t.trim_start_matches(is_ws)))
}

fn trim_trailing(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    ret(vm, String::from(t.trim_end_matches(is_ws)))
}

fn leading_ws(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    let n = t.len() - t.trim_start_matches(is_ws).len();
    ret(vm, String::from(&t[..n]))
}

fn chomp(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let mut t = s(vm, a)?;
    if t.ends_with("\r\n") {
        t.truncate(t.len() - 2);
    } else if t.ends_with('\n') {
        t.pop();
    }
    ret(vm, t)
}

fn chop(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let mut t = s(vm, a)?;
    t.pop();
    ret(vm, t)
}

fn strings(vm: &mut Vm, parts: &[&str]) -> VmResult<Value> {
    let l = vm.new_list_cap(vm_core::object::LF_SEQ, parts.len())?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let mut r = Ok(());
    for p in parts {
        match vm.new_str(p) {
            Ok(v) => {
                if let Err(e) = vm.list_push(l, v) {
                    r = Err(e);
                    break;
                }
            }
            Err(e) => {
                r = Err(e);
                break;
            }
        }
    }
    vm.heap.restore(mark);
    r.map(|_| l)
}

fn split(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let d = a.pos(vm, 1);
    let skip_empty = a
        .named(vm, "skip-empty")
        .map(|v| vm.truthy(v))
        .unwrap_or(false);
    let limit = a.pos(vm, 2);
    let limit = if limit.is_empty() || limit == vm.whatever() {
        usize::MAX
    } else {
        vm_core::ops::clamp_count(int_arg(vm, limit)?)
    };
    let src = a.pos(vm, 0);
    if vm.is_str(src) && vm.is_str(d) && !vm.str_bytes(d).is_empty() {
        return split_str(vm, src, d, limit, skip_empty);
    }
    let t = s(vm, a)?;
    if vm.kind_of(d) == vm_core::object::kind::LIST {
        // Several delimiters.
        let mut delims = Vec::new();
        for i in 0..vm.list_len(d) {
            let x = vm.list_get(d, i);
            delims.push(text(vm, x)?);
        }
        let mut parts: Vec<&str> = Vec::new();
        let mut start = 0;
        let mut i = 0;
        while i < t.len() && parts.len() + 1 < limit {
            match delims
                .iter()
                .filter(|x| !x.is_empty())
                .find(|x| t[i..].starts_with(x.as_str()))
            {
                Some(x) => {
                    parts.push(&t[start..i]);
                    i += x.len();
                    start = i;
                }
                None => i += t[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1),
            }
        }
        parts.push(&t[start..]);
        if skip_empty {
            parts.retain(|p| !p.is_empty());
        }
        return strings(vm, &parts);
    }
    let src = a.pos(vm, 0);
    if vm.is_str(src) && vm.is_str(d) && !vm.str_bytes(d).is_empty() {
        return split_str(vm, src, d, limit, skip_empty);
    }
    let delim = text(vm, d)?;
    let mut parts: Vec<&str> = if delim.is_empty() {
        let mut v: Vec<&str> = alloc::vec![""];
        let mut prev = 0;
        for (i, c) in t.char_indices() {
            let _ = c;
            if i > 0 {
                v.push(&t[prev..i]);
                prev = i;
            }
        }
        if !t.is_empty() {
            v.push(&t[prev..]);
        }
        v.push("");
        v
    } else if limit == usize::MAX {
        t.split(&*delim).collect()
    } else {
        t.splitn(limit.max(1), &*delim).collect()
    };
    if skip_empty {
        parts.retain(|p| !p.is_empty());
    }
    strings(vm, &parts)
}

/// Byte length of the UTF-8 sequence starting with `lead`.
fn char_len(lead: u8) -> usize {
    match lead {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

/// True if the character at byte `p` of `b` is whitespace.
fn is_ws_byte_at(b: &[u8], p: usize) -> bool {
    let end = (p + char_len(b[p])).min(b.len());
    core::str::from_utf8(&b[p..end])
        .ok()
        .and_then(|s| s.chars().next())
        .map(is_ws)
        .unwrap_or(false)
}

/// A Seq of the parts of the Str `src` (rooted) that `next(bytes, pos)`
/// finds one after another (`(start, end)` byte ranges); each part is
/// copied straight from the source into a heap string, so big strings
/// need no Rust-heap buffers.
fn parts_by(
    vm: &mut Vm,
    src: Value,
    next: impl Fn(&[u8], usize) -> Option<(usize, usize)>,
) -> VmResult<Value> {
    let l = vm.new_list_cap(vm_core::object::LF_SEQ, 4)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let mut pos = 0;
    let r = loop {
        let Some((start, end)) = next(vm.str_bytes(src), pos) else {
            break Ok(l);
        };
        pos = end;
        let part = match vm.str_slice(src, start, end) {
            Ok(p) => p,
            Err(e) => break Err(e),
        };
        if let Err(e) = vm.list_push(l, part) {
            break Err(e);
        }
    };
    vm.heap.restore(mark);
    r
}

/// `.split` of a Str by a non-empty Str (both rooted): each part is copied
/// straight from the source into a new heap string, so splitting a large
/// string needs no Rust-heap buffers.
fn split_str(
    vm: &mut Vm,
    src: Value,
    delim: Value,
    limit: usize,
    skip_empty: bool,
) -> VmResult<Value> {
    let l = vm.new_list_cap(vm_core::object::LF_SEQ, 4)?;
    let mark = vm.heap.save();
    vm.root(l.0)?;
    let n = vm.str_bytes(src).len();
    let dlen = vm.str_bytes(delim).len();
    let mut start = 0;
    let mut count = 0usize;
    let r = loop {
        let found = if count.saturating_add(1) < limit {
            let (s, d) = (vm.str_bytes(src), vm.str_bytes(delim));
            s[start..]
                .windows(dlen)
                .position(|w| w == d)
                .map(|i| start + i)
        } else {
            None
        };
        let end = found.unwrap_or(n);
        if !(skip_empty && end == start) {
            let part = match vm.str_slice(src, start, end) {
                Ok(p) => p,
                Err(e) => break Err(e),
            };
            if let Err(e) = vm.list_push(l, part) {
                break Err(e);
            }
        }
        count += 1;
        match found {
            Some(i) => start = i + dlen,
            None => break Ok(l),
        }
    };
    vm.heap.restore(mark);
    r
}

fn comb(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let src = a.pos(vm, 0);
    if a.pos(vm, 1).is_empty() && vm.is_str(src) {
        // One part per character, copied straight from the source.
        return parts_by(vm, src, |b, p| {
            (p < b.len()).then(|| (p, p + char_len(b[p])))
        });
    }
    let t = s(vm, a)?;
    let arg = a.pos(vm, 1);
    if arg.is_empty() {
        let mut parts = Vec::new();
        let mut prev = 0;
        for (i, _) in t.char_indices().skip(1) {
            parts.push(&t[prev..i]);
            prev = i;
        }
        if !t.is_empty() {
            parts.push(&t[prev..]);
        }
        return strings(vm, &parts);
    }
    if let Some(n) = vm.int_of(arg) {
        let n = vm_core::ops::clamp_count(n).max(1);
        let cs: Vec<char> = t.chars().collect();
        let chunks: Vec<String> = cs.chunks(n).map(|c| c.iter().collect()).collect();
        let refs: Vec<&str> = chunks.iter().map(|s| s.as_str()).collect();
        return strings(vm, &refs);
    }
    let needle = text(vm, arg)?;
    let count = if needle.is_empty() {
        0
    } else {
        t.matches(&*needle).count()
    };
    let refs: Vec<&str> = (0..count).map(|_| needle.as_str()).collect();
    strings(vm, &refs)
}

fn words(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let src = a.pos(vm, 0);
    if vm.is_str(src) {
        return parts_by(vm, src, |b, mut p| {
            while p < b.len() && is_ws_byte_at(b, p) {
                p += char_len(b[p]);
            }
            if p >= b.len() {
                return None;
            }
            let start = p;
            while p < b.len() && !is_ws_byte_at(b, p) {
                p += char_len(b[p]);
            }
            Some((start, p))
        });
    }
    let t = s(vm, a)?;
    let parts: Vec<&str> = t.split(is_ws).filter(|p| !p.is_empty()).collect();
    strings(vm, &parts)
}

fn lines(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    let mut parts: Vec<&str> = t
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if t.ends_with('\n') {
        parts.pop();
    }
    if t.is_empty() {
        parts.clear();
    }
    strings(vm, &parts)
}

fn subst(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    let from = a.pos(vm, 1);
    let from = text(vm, from)?;
    let to = a.pos(vm, 2);
    let to = if to.is_empty() {
        String::new()
    } else {
        text(vm, to)?
    };
    let global = a
        .named(vm, "g")
        .or_else(|| a.named(vm, "global"))
        .map(|v| vm.truthy(v))
        .unwrap_or(false);
    let r = if from.is_empty() {
        t
    } else if global {
        t.replace(&*from, &to)
    } else {
        t.replacen(&*from, &to, 1)
    };
    ret(vm, r)
}

fn expand_ranges(s: &str) -> Vec<char> {
    let cs: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        if i + 3 < cs.len() + 1
            && i + 2 < cs.len()
            && cs[i + 1] == '.'
            && i + 3 < cs.len()
            && cs[i + 2] == '.'
        {
            let (a, b) = (cs[i] as u32, cs[i + 3] as u32);
            for c in a..=b {
                if let Some(ch) = char::from_u32(c) {
                    out.push(ch);
                }
            }
            i += 4;
        } else {
            out.push(cs[i]);
            i += 1;
        }
    }
    out
}

/// `.trans('a..z' => 'A..Z', 'x' => 'y')`: character mapping.
fn trans(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    let mut map: Vec<(char, Option<char>)> = Vec::new();
    for i in 1..a.len(vm) {
        let p = a.pos(vm, i);
        if vm.kind_of(p) != vm_core::object::kind::PAIR {
            continue;
        }
        let (k, v) = (vm.pair_key(p), vm.pair_value(p));
        let from = expand_ranges(&text(vm, k)?);
        let to = expand_ranges(&text(vm, v)?);
        for (j, c) in from.iter().enumerate() {
            let r = if to.is_empty() {
                None
            } else {
                Some(*to.get(j).unwrap_or(to.last().unwrap_or(c)))
            };
            map.push((*c, r));
        }
    }
    let mut o = String::with_capacity(t.len());
    for c in t.chars() {
        match map.iter().find(|(f, _)| *f == c) {
            Some((_, Some(r))) => o.push(*r),
            Some((_, None)) => {}
            None => o.push(c),
        }
    }
    ret(vm, o)
}

fn stringy(vm: &mut Vm, _h: &mut dyn Hal, a: &Args) -> VmResult<Value> {
    let t = s(vm, a)?;
    ret(vm, t)
}

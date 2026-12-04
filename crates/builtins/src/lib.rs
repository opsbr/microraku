//! `builtins`: microraku's builtin subs and methods written in Rust.
//!
//! [`install`] registers every native with a [`Vm`]: subs as exported
//! globals (`&say`, `&infix:<+>`), methods in the method tables of the
//! builtin classes (`Str.uc`, `Any.elems`). Closure-calling builtins
//! (`map`, `grep`, `sort` with a comparator, ...) are written in Raku in
//! the prelude; a native that meets user code (an object with its own
//! `gist`, a comparator) hands over to the prelude with a call request
//! instead of calling it.
#![no_std]
#![warn(missing_docs)]

extern crate alloc;

mod conc;
mod constant;
mod gc;
mod io;
mod list;
mod names;
mod num;
mod ops;
mod react;
mod sprintf;
mod str;
mod time;

use alloc::string::String;
use alloc::vec::Vec;

pub use names::NAMES;

use vm_core::object::kind;
use vm_core::{CallReq, Ctl, Value, Vm, VmResult};

/// Registers every builtin with the VM.
pub fn install(vm: &mut Vm) {
    let whatever = vm.whatever();
    vm.define_global("*", whatever);
    vm.define_global("$!", Value::NIL);
    vm.define_global("$/", Value::NIL);
    io::install(vm);
    ops::install(vm);
    num::install(vm);
    str::install(vm);
    list::install(vm);
    sprintf::install(vm);
    conc::install(vm);
    react::install(vm);
    time::install(vm);
    // Last: the MMIO natives (ADR 0011) are needed only by programs that
    // declare repr('MMIO') classes. Registering them before the others
    // shifts the boot heap's layout and cost every allocation-heavy loop
    // about 1% on the M33 (measured 2026-12-03).
    vm_core::mmio::install(vm);
    // The board natives (ADR 0014 D6) after them, for the same reason.
    react::install_board(vm);
    // The GC control natives (ADR 0015 D5) after them, for the same reason.
    gc::install(vm);
    // The constant natives (ADR 0016) after them: they run only while a
    // program is compiled and once when an image with an Array or Hash
    // constant starts.
    constant::install(vm);
}

// ---- helpers shared by the native modules ---------------------------------------

/// The text of a value's `.Str` (user `Str` methods are not called; use
/// [`str_or_slow`] where they must be).
pub(crate) fn text(vm: &mut Vm, v: Value) -> VmResult<String> {
    if let Some((b, _)) = vm.str_parts(v) {
        return Ok(String::from(core::str::from_utf8(b).unwrap_or("")));
    }
    let s = vm.str_value(v)?;
    Ok(String::from(vm.str_of(s)))
}

/// An Int argument (coerced). A Num is truncated as `.Int` does it: one
/// outside the 64-bit range throws `X::Numeric::Overflow` (never a
/// saturated value). `Inf`/`-Inf` alone saturate to `i64::MAX`/`MIN`, for
/// counts and positions (`.head(Inf)`, `substr($s, 0, Inf)`); natives
/// for which an infinite value is an error use [`int_arg_finite`].
pub(crate) fn int_arg(vm: &mut Vm, v: Value) -> VmResult<i64> {
    if v.is_small_int() {
        return Ok(v.as_int() as i64);
    }
    match vm.to_numeric(v)? {
        vm_core::ops::Numeric::I(i) => Ok(i),
        vm_core::ops::Numeric::F(f) => {
            if f.is_nan() {
                return Err(vm.die_str("Cannot convert NaN to Int"));
            }
            if f.is_infinite() {
                return Ok(if f > 0.0 { i64::MAX } else { i64::MIN });
            }
            vm.f64_to_i64(f)
        }
    }
}

/// The `char` of an Int code point, or Rakudo's out-of-bounds error naming
/// `what` (`chr`, `chrs`). Never truncates: `2**32 + 65` is out of bounds,
/// not `A`. Surrogates (which Rust `char` cannot hold) are refused too.
pub(crate) fn codepoint(vm: &mut Vm, n: i64, what: &str) -> VmResult<char> {
    match u32::try_from(n).ok().and_then(char::from_u32) {
        Some(c) => Ok(c),
        None => {
            let mut m = String::from("Codepoint ");
            vm_core::numfmt::push_i64(&mut m, n);
            m.push_str(" (0x");
            if n < 0 {
                m.push('-');
            }
            vm_core::numfmt::push_radix_u64(&mut m, n.unsigned_abs(), 16, true);
            m.push_str(") is out of bounds in '");
            m.push_str(what);
            m.push('\'');
            Err(vm.die_str(&m))
        }
    }
}

/// An Int argument that must be finite (`Inf`/`NaN` throw like Rakudo's
/// "Cannot coerce Inf to an Int"), for natives that do arithmetic on it.
pub(crate) fn int_arg_finite(vm: &mut Vm, v: Value) -> VmResult<i64> {
    if v.is_small_int() {
        return Ok(v.as_int() as i64);
    }
    if let vm_core::ops::Numeric::F(f) = vm.to_numeric(v)? {
        if f.is_infinite() {
            return Err(vm.die_str("Cannot coerce Inf to an Int"));
        }
    }
    int_arg(vm, v)
}

/// A Num argument (coerced).
pub(crate) fn num_arg(vm: &mut Vm, v: Value) -> VmResult<f64> {
    Ok(vm.to_numeric(v)?.f())
}

/// The elements of a value in list context, as a List or Array value
/// (rooted by the caller through the argument registers or the root
/// stack). Ranges and hashes are reified; a scalar is a one-element list.
pub(crate) fn as_list(vm: &mut Vm, v: Value) -> VmResult<Value> {
    let d = v.decont();
    match vm.kind_of(d) {
        kind::LIST => Ok(d),
        kind::SLIP => Ok(vm.field(d, 0)),
        kind::RANGE | kind::HASH => {
            let l = vm.new_list_cap(0, 4)?;
            let mark = vm.heap.save();
            vm.root(l.0)?;
            let r = vm.assign_items(l, d);
            vm.heap.restore(mark);
            r.map(|_| l)
        }
        _ => {
            if d == Value::NIL || d == Value::EMPTY_SLIP || d.is_type_object() {
                return vm.new_list_cap(0, 0);
            }
            vm.new_list_from(0, &[d])
        }
    }
}

/// A new List (Seq-flagged: gists like a List) from values that are rooted
/// elsewhere or are not heap values.
pub(crate) fn seq_from(vm: &mut Vm, items: &[Value]) -> VmResult<Value> {
    vm.new_list_from(vm_core::object::LF_SEQ, items)
}

/// Tail-calls a prelude function (for the slow, user-code-calling path).
pub(crate) fn prelude_call(vm: &mut Vm, name: &str, args: &[Value]) -> VmResult<Value> {
    match vm.global(name) {
        Some(f) => Err(Ctl::Call(CallReq::call(f, args, None))),
        None => {
            let mut m = String::from("prelude function ");
            m.push_str(name);
            m.push_str(" is missing");
            Err(vm.die_str(&m))
        }
    }
}

/// Collects positional arguments from index `from` (used by list-taking
/// subs such as `push(@a, 1, 2)`).
pub(crate) fn rest(vm: &Vm, a: &vm_core::Args, from: usize) -> Vec<Value> {
    (from..a.len(vm)).map(|i| a.pos(vm, i)).collect()
}

/// True for an Array.
pub(crate) fn is_array(vm: &Vm, v: Value) -> bool {
    vm.is_array(v)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use vm_core::{Bt, VmConfig};

    fn vm() -> Vm {
        let mut vm = Vm::new(VmConfig {
            builtin_names: Some(NAMES),
            ..VmConfig::default()
        });
        install(&mut vm);
        vm
    }

    /// `NAMES` lists exactly what a bare VM defines; with it, a VM keeps no
    /// builtin name in RAM. `MICRORAKU_UPDATE_NAMES=1` rewrites `names.rs`.
    #[test]
    fn names_table_is_current() {
        use std::string::ToString;
        let mut bare = Vm::new(VmConfig {
            builtin_names: None,
            ..VmConfig::default()
        });
        install(&mut bare);
        let want: Vec<(String, u32)> = bare
            .global_names()
            .map(|n| (n.to_string(), bare.global_slot(n).unwrap() as u32))
            .collect();
        let have: Vec<(String, u32)> = NAMES.iter().map(|(n, s)| (n.to_string(), s)).collect();
        if want != have {
            let mut src = String::from(
                "//! The builtins' global names and their slots: generated, do not edit.\n\
                 //!\n\
                 //! The exported names of a bare VM (`Vm::new` and [`install`](crate::install)),\n\
                 //! sorted, with the slots they get. A board reads them in place from flash\n\
                 //! instead of copying them into its Rust heap (ADR 0014, D3). `cargo test -p\n\
                 //! builtins` fails when they differ from what `install` defines;\n\
                 //! `MICRORAKU_UPDATE_NAMES=1 cargo test -p builtins names_table` rewrites\n\
                 //! this file.\n\
                 \n\
                 use vm_core::NameTable;\n\
                 \n\
                 /// The builtins' global names (`VmConfig::builtin_names`).\n\
                 pub static NAMES: NameTable<'static> = NameTable::from_pairs(&[\n",
            );
            for (n, s) in &want {
                src.push_str(&std::format!("    ({n:?}, {s}),\n"));
            }
            src.push_str("]);\n");
            if std::env::var_os("MICRORAKU_UPDATE_NAMES").is_some() {
                let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/names.rs");
                std::fs::write(path, src).unwrap();
                std::println!("rewrote {path}; build again");
            } else {
                panic!(
                    "builtins::NAMES differs from the builtins' names (a builtin was \
                     added, renamed or moved): run \
                     `MICRORAKU_UPDATE_NAMES=1 cargo test -p builtins names_table`"
                );
            }
            return;
        }
        let vm = vm();
        assert_eq!(
            vm.ram_global_names(),
            0,
            "every builtin name comes from NAMES"
        );
        let got: Vec<&str> = vm.global_names().collect();
        let bare_names: Vec<&str> = bare.global_names().collect();
        assert_eq!(got, bare_names);
        for (n, s) in NAMES.iter() {
            assert_eq!(vm.global_slot(n), Some(s as usize), "{n}");
        }
    }

    #[test]
    fn registers_subs_methods_and_operators() {
        let vm = vm();
        for g in [
            "&say",
            "&print",
            "&sprintf",
            "&infix:<+>",
            "&infix:<cmp>",
            "&elems",
            "*",
            "$!",
        ] {
            assert!(vm.global(g).is_some(), "{g}");
        }
        let s = vm.class_ref(Bt::Str);
        for m in [b"uc".as_slice(), b"substr", b"split", b"sprintf", b"chars"] {
            assert!(vm.find_method(s, m).is_some());
        }
        let a = vm.class_ref(Bt::Array);
        for m in [b"push".as_slice(), b"sort", b"join", b"elems", b"reverse"] {
            assert!(vm.find_method(a, m).is_some());
        }
    }

    fn fmt(vm: &mut Vm, f: &str, args: &[Value]) -> String {
        match sprintf::format(vm, f, args) {
            Ok(s) => s,
            Err(_) => String::from("<error>"),
        }
    }

    #[test]
    fn sprintf_directives() {
        let mut vm = vm();
        let ab = vm.new_str("ab").ok().unwrap();
        vm.define_global("$keep", ab);
        let pi = vm.new_num(3.14159).ok().unwrap();
        vm.define_global("$pi", pi);
        assert_eq!(
            fmt(&mut vm, "%d|%5d|%-5d|%05d", &[Value::int(42); 4]),
            "42|   42|42   |00042"
        );
        assert_eq!(fmt(&mut vm, "%s-%3s-%-3s.", &[ab, ab, ab]), "ab- ab-ab .");
        assert_eq!(
            fmt(&mut vm, "%.2f %08.3f %e", &[pi, pi, pi]),
            "3.14 0003.142 3.141590e+00"
        );
        assert_eq!(
            fmt(
                &mut vm,
                "%x %X %#o %b %c %%",
                &[
                    Value::int(255),
                    Value::int(255),
                    Value::int(8),
                    Value::int(5),
                    Value::int(65)
                ]
            ),
            "ff FF 010 101 A %"
        );
        assert_eq!(
            fmt(&mut vm, "%+d % d", &[Value::int(3), Value::int(3)]),
            "+3  3"
        );
        assert_eq!(fmt(&mut vm, "%d", &[]), "<error>");
        assert_eq!(
            fmt(&mut vm, "%d", &[Value::int(1), Value::int(2)]),
            "<error>"
        );
    }
}

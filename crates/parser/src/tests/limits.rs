//! Nesting limits, stack use and AST node sizes.

use alloc::string::String;
use alloc::vec::Vec;

use super::*;
use crate::{ParseContext, ParseOptions};

/// Inputs that nest without bound: `(prefix, repeated unit, suffix)`. Every
/// recursive path of the parser and every loop that builds a left-nested
/// tree is represented.
const DEEP: &[(&str, &str, &str)] = &[
    ("", "(", ""),
    ("", "{", ""),
    ("", "-> { ", ""),
    ("", "f(", ""),
    ("", "f ", "1"),
    ("", "-", "1"),
    ("", "[", ""),
    ("$h", "{", ""),
    ("", "if 1 { ", ""),
    ("", "1 ?? 2 !! ", "3"),
    ("", "$x = ", "1"),
    ("", "do ", "1"),
    ("", "a => ", "1"),
    ("", "\"{", ""),
    ("", "\"$x[", ""),
    ("", "\"$x.f(", ""),
    ("$x", ".f(", ""),
    ("", "[+] ", "1"),
    ("", ".[", ""),
    ("", "$x[", ""),
    ("", "%h{", ""),
    ("", ":a(", ""),
    // signatures and types
    ("sub f(", "[", ""),
    ("sub f(", "&c:(", ""),
    ("sub f(", ":a(", ""),
    ("sub f($x ", "where $x ", ""),
    ("my ", "Array[", ""),
    // regexes
    ("/", "[", ""),
    ("/", "(", ""),
    ("m/", "$<a>=", " b/"),
    ("/<", "a=", "b>/"),
    ("/", "<before ", ""),
    ("/", "[a|b||c&&d&e ", ""),
    // loops that build left-nested trees
    ("1", " + 1", ""),
    ("$x", ".a", ""),
    ("$x", "[0]", ""),
    ("say 1", " if 1", ""),
];

fn deep_src(pre: &str, unit: &str, post: &str, n: usize) -> String {
    let mut s = String::from(pre);
    for _ in 0..n {
        s.push_str(unit);
    }
    s.push_str(post);
    s
}

/// Parse every [`DEEP`] input (repeated `n` times) on a thread with a
/// `stack`-byte stack and return the rendered errors. A stack overflow
/// aborts the test binary, which is the failure this guards against.
fn parse_on_small_stack(n: usize, stack: usize, max_depth: u32) -> Vec<String> {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let mut errors = Vec::new();
            for (pre, unit, post) in DEEP {
                let src = deep_src(pre, unit, post, n);
                let mut ctx = ParseContext::with_options(ParseOptions { max_depth });
                match ctx.parse(&src) {
                    Ok(_) => errors.push(std::format!("{src:.40}: parsed")),
                    Err(e) => errors.push(std::format!("{src:.40}: {}", e.render())),
                }
            }
            errors
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn hostile_nesting_fails_cleanly_on_a_small_stack() {
    // 64 KiB holds 32 levels in an optimised build (about 1.3 KiB per level
    // on x86_64, see ADR 0004); unoptimised test builds get more room.
    let stack = if cfg!(debug_assertions) {
        256 * 1024
    } else {
        64 * 1024
    };
    let errors = parse_on_small_stack(20_000, stack, 32);
    for e in &errors {
        assert!(e.contains("Nesting too deep"), "{e}");
    }
}

#[test]
fn default_limit_fits_a_bounded_stack() {
    let depth = ParseOptions::default().max_depth;
    let stack = if cfg!(debug_assertions) {
        384 * 1024
    } else {
        128 * 1024
    };
    for e in parse_on_small_stack(5_000, stack, depth) {
        assert!(e.contains("Nesting too deep"), "{e}");
    }
}

#[test]
fn reviewer_overflow_cases() {
    // Paths that once recursed without a depth check: sub-signatures,
    // callable signatures, `where` chains, regex named-capture chains.
    for src in [
        deep_src("sub f(", "[", "", 50_000),
        deep_src("sub f(", "&c:(", "", 50_000),
        deep_src("sub f($x ", "where $x ", "", 50_000),
        deep_src("m/", "$<a>=", " b/", 50_000),
    ] {
        err(&src, "Nesting too deep");
    }
}

#[test]
fn limit_is_configurable() {
    let src = deep_src("", "(", "1", 10) + &")".repeat(10);
    let parse_with = |d: u32| ParseContext::with_options(ParseOptions { max_depth: d }).parse(&src);
    assert!(parse_with(48).is_ok());
    let e = parse_with(8).err().unwrap();
    assert!(e.render().contains("Nesting too deep"));
    // the limit is reported where it is hit
    assert_eq!(e.line(), 1);
    assert!(e.col() > 1);
}

#[test]
fn typical_nesting_fits_the_default() {
    let src = "class A {\n  method m($x) {\n    for 1..3 -> $i {\n      if $i > 1 {\n        \
               given $x {\n          when 1 { say \"{ $i + ($x * 2) }\" }\n        }\n      }\n    }\n  }\n}";
    assert!(parse(src).is_ok());
    // a long left-associative chain is fine up to the limit
    let chain = deep_src("1", " ~ 1", "", 40);
    assert!(parse(&chain).is_ok());
    err(&deep_src("1", " ~ 1", "", 60), "Nesting too deep");
}

#[test]
fn depth_is_restored_after_each_construct() {
    // Many siblings must not accumulate depth.
    let mut src = String::new();
    for _ in 0..500 {
        src.push_str("say ((1 + 2) * [3, 4][0]) ~ \"{ $x.f(1) }\" if $x.<k>;\n");
        src.push_str("sub f(Int $a where * > 0, [$b, $c]) { /[a|b] $<x>=(c)/ }\n");
    }
    assert!(parse(&src).is_ok());
}

#[test]
fn node_sizes_stay_small() {
    use crate::ast::*;
    use core::mem::size_of;
    if size_of::<usize>() != 8 {
        return;
    }
    // Upper bounds on x86_64 (32-bit targets are smaller). Large or rare
    // parts are boxed; see ADR 0004.
    let sizes = [
        ("Expr", size_of::<Expr>(), 72),
        ("Stmt", size_of::<Stmt>(), 128),
        ("StmtKind", size_of::<StmtKind>(), 88),
        ("Block", size_of::<Block>(), 80),
        ("Param", size_of::<Param>(), 192),
        ("Arg", size_of::<Arg>(), 104),
        ("RxNode", size_of::<RxNode>(), 48),
        ("VarName", size_of::<VarName>(), 40),
    ];
    for (name, got, max) in sizes {
        assert!(got <= max, "size_of::<{name}>() = {got}, expected <= {max}");
    }
}

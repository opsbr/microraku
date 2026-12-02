//! Compiler unit tests: every image must verify; codegen decisions
//! (boxing, immediates, simple signatures, hoisting) are checked on the
//! disassembly. Execution is tested end to end in `port-host` and
//! `t/spec`.

use alloc::string::String;
use alloc::vec::Vec;

use bytecode::image::{code, kind};
use bytecode::{disasm, Image};

use crate::*;

fn env() -> Env {
    let mut e = Env::new();
    for n in [
        "&say",
        "&print",
        "&infix:<+>",
        "Any",
        "Int",
        "Str",
        "Mu",
        "*",
        "$!",
        "&__class-new",
        "&__class-attr",
        "&__class-method",
        "&__class-compose",
        "&__class-parent",
        "&Test::ok",
        "&sprintf",
        "&__reduce-triangle",
        "&__react",
        "&__supply",
        "&__whenever",
        "&__emit",
        "&__done",
        "&__emit-outside",
        "&__done-outside",
        "&__quit-unhandled",
        "&__zip-with",
        "&__class-role",
        "&infix:<+>",
        "&Test::plan",
        "&__fail",
        "&__bind-failure",
        "&__multi-new",
        "Positional",
        "&__reduce",
        "&__xx-thunk",
        "&infix:<xx>",
        "&__end-phaser",
        "Associative",
    ] {
        e.add(n);
    }
    e
}

fn compile_ok(src: &str) -> Vec<u8> {
    match compile_str(src, &env(), &CompileOptions::default(), None) {
        Ok(img) => {
            if let Err(e) = Image::from_bytes(&img) {
                panic!("image does not verify: {}", e.render());
            }
            img
        }
        Err(e) => panic!("compile error: {}", e.render()),
    }
}

fn disasm_of(src: &str) -> String {
    let img = compile_ok(src);
    let view = Image::from_bytes(&img).ok().expect("verified");
    disasm::disassemble(&view)
}

fn compile_err(src: &str) -> CompileError {
    match compile_str(src, &env(), &CompileOptions::default(), None) {
        Ok(_) => panic!("expected a compile error for {src}"),
        Err(e) => e,
    }
}

#[test]
fn simple_programs_verify() {
    for src in [
        "say 1 + 2",
        "my $x = 5; say $x * 2",
        "my @a = 1, 2, 3; for @a -> $x { say $x }",
        "my %h = a => 1; say %h<a>",
        "sub f($a, $b = 2) { $a + $b }; say f(1)",
        "sub g(:$n = 1, *@rest) { $n }; say g(n => 2)",
        "my $i = 0; while $i < 3 { $i++ }",
        "loop (my $j = 0; $j < 3; $j++) { }",
        "given 5 { when 5 { say 'five' }; default { } }",
        "my $r = try { die 'x' }; say $!",
        "{ die 'y'; CATCH { default { say 1 } } }",
        "class P { has $.x; method m { $!x } }",
        "say (1..10).map(* + 1)",
        "my $c = do { 1; 2 }",
        "OUTER: for 1..2 { for 1..2 { next OUTER } }",
        "say 'interp {1 + 1} done'",
    ] {
        compile_ok(src);
    }
}

#[test]
fn errors_have_positions() {
    let e = compile_err("say 1;\nsay $nope;");
    assert_eq!(e.line, 2);
    assert_eq!(e.col, 5);
    assert!(
        e.message.contains("'$nope' is not declared"),
        "{}",
        e.message
    );
    let e = compile_err("undefined-sub(1)");
    assert!(e.message.contains("Undeclared routine"), "{}", e.message);
    let e = compile_err("last");
    assert!(e.message.contains("outside of a loop"), "{}", e.message);
    let e = compile_err("say 99999999999999999999");
    assert!(e.message.contains("out of range"), "{}", e.message);
    assert!(e.render().starts_with("1:"));
}

#[test]
fn captured_and_mutated_variables_are_boxed() {
    // $n is captured and mutated: boxed. $k is captured but never
    // assigned: captured by value.
    let d = disasm_of("sub mk { my $n = 0; my $k = 5; return { $n++ + $k } }");
    assert!(d.contains("NEWBOX"), "{d}");
    assert!(d.contains("GETUPBOX"), "{d}");
    assert!(d.contains("SETUPBOX"), "{d}");
    assert!(d.contains("GETUPVAL"), "{d}");
    // Nothing captured: no boxes.
    let d = disasm_of("sub f { my $n = 0; $n++; $n }");
    assert!(!d.contains("NEWBOX"), "{d}");
}

#[test]
fn immediates_and_call_results_keep_frames_small() {
    let d = disasm_of("sub r($n) { $n == 0 ?? 0 !! 1 + r($n - 1) }");
    assert!(d.contains("EQI"), "{d}");
    assert!(d.contains("ADDI"), "{d}");
    assert!(d.contains("code r @"), "{d}");
    assert!(d.contains("regs=4"), "{d}");
}

#[test]
fn constant_folding() {
    let d = disasm_of("say 2 * 3 + 4");
    assert!(d.contains("LOADI r") && d.contains(" 10"), "{d}");
    assert!(!d.contains("MUL"), "{d}");
    // Overflowing folds are left to run time (which throws).
    let d = disasm_of("say 1073741823 + 1");
    assert!(d.contains("ADDI"), "{d}");
    let d = disasm_of("constant N = 6; say N * 7");
    assert!(d.contains(" 42"), "{d}");
}

#[test]
fn simple_signatures_copy_arguments() {
    let img = compile_ok("sub add($a, $b) { $a + $b }; sub named(:$x) { $x }");
    let view = Image::from_bytes(&img).ok().expect("verified");
    let mut found = 0;
    for (off, k) in view.objects() {
        if k != kind::CODE {
            continue;
        }
        let c = view.code_at(off);
        match c.name() {
            Some("add") => {
                assert!(c.flags() & code::F_SIMPLE != 0);
                assert_eq!(c.nreq(), 2);
                found += 1;
            }
            Some("named") => {
                assert!(
                    c.flags() & code::F_SIMPLE == 0,
                    "named params need the argument object"
                );
                found += 1;
            }
            _ => {}
        }
    }
    assert_eq!(found, 2);
}

#[test]
fn top_level_lexicals_are_exported_globals() {
    let img = compile_ok("my $x = 1; sub f { $x }");
    let view = Image::from_bytes(&img).ok().expect("verified");
    let names: Vec<&str> = (0..view.global_count())
        .map(|i| view.global(i).name)
        .collect();
    assert!(names.contains(&"$x"), "{names:?}");
    assert!(names.contains(&"&f"), "{names:?}");
    // A REPL line sees them through the environment.
    let mut env = env();
    env.add_exports(&img);
    let opts = CompileOptions {
        source_name: "<repl>".into(),
        kind: UnitKind::Repl,
    };
    assert!(compile_str("say $x + f()", &env, &opts, None).is_ok());
}

#[test]
fn library_units_export_only_routines() {
    let opts = CompileOptions {
        source_name: "lib".into(),
        kind: UnitKind::Library,
    };
    let img = compile_str(
        "unit module M; my $private = 1; sub pub() is export { $private }; sub helper { }",
        &env(),
        &opts,
        None,
    )
    .ok()
    .expect("compiles");
    let view = Image::from_bytes(&img).ok().expect("verified");
    let exported: Vec<&str> = (0..view.global_count())
        .map(|i| view.global(i))
        .filter(|g| g.flags & bytecode::image::global::EXPORT != 0)
        .map(|g| g.name)
        .collect();
    assert_eq!(exported, ["&M::pub"]);
}

#[test]
fn subs_are_hoisted() {
    // Calling a sub declared later, and mutual recursion.
    compile_ok("say f(); sub f { g() }; sub g { 1 }");
}

#[test]
fn use_module_imports_aliases() {
    compile_ok("use Test; plan 1; ok 1");
    let e = compile_err("ok 1");
    assert!(e.message.contains("Undeclared routine"));
    let e = compile_err("use Nope;");
    assert!(e.message.contains("Could not find Nope"));
}

struct FixedEval;

impl Evaluator for FixedEval {
    fn eval(&mut self, image: Vec<u8>) -> Result<ConstVal, String> {
        assert!(Image::from_bytes(&image).is_ok());
        Ok(ConstVal::Int(1234))
    }
}

#[test]
fn begin_and_constants_use_the_evaluator() {
    let mut ev = FixedEval;
    let img = compile_str(
        "constant C = (1..10).map(* + 1); say C",
        &env(),
        &CompileOptions::default(),
        Some(&mut ev),
    )
    .ok()
    .expect("compiles");
    let view = Image::from_bytes(&img).ok().expect("verified");
    let d = disasm::disassemble(&view);
    assert!(d.contains("1234"), "{d}");
}

#[test]
fn every_statement_kind_compiles_to_a_valid_image() {
    // A larger program touching most code paths.
    compile_ok(
        r#"
        my @a = 1..5;
        my %h = a => 1, b => 2;
        my ($p, $q) = 1, 2;
        ($p, $q) = ($q, $p);
        @a[0] = 10; %h<c> = 3; %h<n><m> = 1;
        @a.push(6); %h<l>.push(1);
        my $s = "x" ~ @a.elems ~ "{%h<a>}";
        unless $s { say 'no' }
        with $s -> $v { say $v } else { say 'none' }
        repeat { $p++ } while $p < 5;
        for %h.kv -> $k, $v { next if $k eq 'a'; last if $v > 5 }
        for @a { $_ *= 2 }
        my @sq = do for 1..3 { $_ * $_ };
        sub opt($x?, :$y = 2, *%rest) { $x // $y }
        sub slurp(*@all) { [+] @all }
        multi m(Int $x) { 1 }
        multi m(Str $x) { 2 }
        my $wc = * + 1;
        my $blk = { $^a + $^b };
        my $str = sprintf('%d', 1) if False;
        say [\+] 1..3 if False;
        my $t = (1, 2) Z+ (3, 4) if False;
        class Point { has $.x = 0; has @.l; method len { $!x } }
        role R { method r { 1 } }
        class Q is Point does R { }
        given 1 { when Int { } }
        say 1 if 1 < 2 < 3;
        "#,
    );
}

// ---- regressions from the review of the core ------------------------------

#[test]
fn errors_in_nested_code_objects_do_not_unbalance_the_compiler() {
    // An undeclared variable in a WhateverCode inside `try` inside a block
    // used to leave the routine stack unbalanced (a panic in pop_scope).
    let e = compile_err("{ try { * + $s } }");
    assert!(e.message.contains("not declared"), "{}", e.message);
    let e = compile_err("sub f { my &g = -> { { $nope } }; g() }");
    assert!(e.message.contains("not declared"), "{}", e.message);
}

#[test]
fn state_variables_in_mainline_blocks_use_hidden_globals() {
    let d = disasm_of("for ^3 { state $s = 10; $s++; say $s }");
    assert!(!d.contains("GETSTATE"), "{d}");
    assert!(d.contains("!state:$s"), "{d}");
    compile_ok("my $i = 0; while $i < 3 { state @seen; @seen.push($i); $i++ }");
}

#[test]
fn constants_are_visible_in_hoisted_subs() {
    compile_ok("constant N = 10; sub f { N * 2 }; say f()");
    compile_ok("constant $N = 10; sub f { $N }; say f()");
    // Folded into the sub: no global for N.
    let d = disasm_of("sub f { N + 1 }; constant N = 41; say f()");
    assert!(!d.contains("; N"), "{d}");
}

#[test]
fn closures_in_their_own_initialiser_capture_the_box() {
    let d = disasm_of("sub o { my &r = -> $k { $k ?? r($k - 1) !! 0 }; r(3) }");
    assert!(d.contains("NEWBOX") && d.contains("GETUPBOX"), "{d}");
}

#[test]
fn typed_scalars_check_assignments() {
    let d = disasm_of("my Int $x = 1; $x = 2; $x += 1");
    assert_eq!(d.matches("TYPEASSIGN").count(), 3, "{d}");
    let d = disasm_of("my $y = 1; $y = Nil");
    assert!(!d.contains("TYPEASSIGN") && d.contains("ITEMASSIGN"), "{d}");
}

#[test]
fn rw_parameters_bind_the_callers_container() {
    let d = disasm_of("sub inc($x is rw) { $x++ }; my $v = 1; inc($v)");
    assert!(d.contains("RWPARAM"), "{d}");
    assert!(d.contains("NEWBOX") && d.contains("GETBOX"), "{d}");
}

#[test]
fn xx_thunks_non_literal_left_sides() {
    let d = disasm_of("say [0] xx 3");
    assert!(d.contains("__xx-thunk"), "{d}");
    let d = disasm_of("say 0 xx 3");
    assert!(!d.contains("__xx-thunk"), "{d}");
}

#[test]
fn whatever_code_is_flagged() {
    let img = compile_ok("my $f = * + 1");
    let view = Image::from_bytes(&img).ok().expect("verified");
    assert!(view
        .objects()
        .filter(|&(_, k)| k == kind::CODE)
        .any(|(o, _)| view.code_at(o).flags() & code::F_WHATEVER != 0));
}

#[test]
fn end_phasers_are_registered_closures() {
    let d = disasm_of("END { say 1 }; say 2");
    assert!(d.contains("__end-phaser"), "{d}");
}

#[test]
fn react_whenever_emit_and_done() {
    // `whenever`, `emit` and `done` find the react/supply state lexically,
    // through nested closures and loops.
    compile_ok("react { whenever 1 { done }; for 1..2 { whenever 2 -> $x { say $x } } }");
    compile_ok("my $s = supply { whenever 1 { emit $_; LAST { say 1 }; QUIT { default { } } }; emit 2; done }");
    compile_ok("react { whenever 1 { react { whenever 2 { done } } } }");
    // Outside: whenever is a compile error, emit/done fail at run time.
    let e = compile_err("whenever 1 { }");
    assert!(e
        .message
        .contains("outside the scope of a 'supply' or 'react' block"));
    let e = compile_err("sub f { whenever 1 { } }; react { f() }");
    assert!(e.message.contains("outside the scope"));
    compile_ok("emit 1; done");
}

#[test]
fn module_classes_are_qualified_globals() {
    let opts = CompileOptions {
        source_name: "lib".into(),
        kind: UnitKind::Library,
    };
    let img = compile_str(
        "unit module M; class Thing is export { method m { Thing } }",
        &env(),
        &opts,
        None,
    )
    .ok()
    .expect("compiles");
    let view = Image::from_bytes(&img).ok().expect("verified");
    let names: Vec<&str> = (0..view.global_count())
        .map(|i| view.global(i).name)
        .collect();
    assert!(names.contains(&"M::Thing"));
    assert!(!names.contains(&"Thing"));
}

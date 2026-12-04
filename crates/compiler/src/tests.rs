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
        "&Test::EXPORT::DEFAULT::ok",
        "?mod Test",
        "&sprintf",
        "&__reduce-triangle",
        "&__const-prep",
        "&__const-copy",
        "&__const-positional",
        "&__const-associative",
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
        "&Test::EXPORT::DEFAULT::plan",
        "&__fail",
        "&__bind-failure",
        "&__multi-new",
        "Positional",
        "&__reduce",
        "&__xx-thunk",
        "&infix:<xx>",
        "&__end-phaser",
        "Associative",
        "Num",
        "&__mmio-class",
        "&__mmio-register",
        "Array",
        "&__const-positional",
        "&__const-associative",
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
    // Folds beyond the small range give 64-bit image constants
    // (ADR 0011); folds overflowing i64 are left to run time (which
    // throws).
    let d = disasm_of("say 1073741823 + 1");
    assert!(d.contains("LOADK") && d.contains("1073741824"), "{d}");
    let d = disasm_of("say 2 ** 62 * 2");
    assert!(d.contains("MUL"), "{d}");
    let d = disasm_of("say -9223372036854775808");
    assert!(
        d.contains("-9223372036854775808") && !d.contains("NEG"),
        "{d}"
    );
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
        ..Default::default()
    };
    assert!(compile_str("say $x + f()", &env, &opts, None).is_ok());
}

#[test]
fn library_units_export_only_routines() {
    let opts = CompileOptions {
        source_name: "lib".into(),
        kind: UnitKind::Library,
        ..Default::default()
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
    assert_eq!(exported, ["?mod M", "&M::EXPORT::DEFAULT::pub"]);
    // Module-private names (ADR 0013): DEFINE only, prefixed with `!M!`.
    let private: Vec<&str> = (0..view.global_count())
        .map(|i| view.global(i))
        .filter(|g| g.flags == bytecode::image::global::DEFINE)
        .map(|g| g.name)
        .collect();
    assert_eq!(private, ["!M!$private", "!M!&helper"]);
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
    fn eval(
        &mut self,
        image: Vec<u8>,
        _out: &mut bytecode::image::ImageBuilder,
        _mirror: &[(u32, u32)],
    ) -> Result<ConstVal, crate::EvalError> {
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

/// Returns a two-element List written into the image being compiled (or,
/// with `foreign`, into another builder; `mutable` marks it an Array).
struct ListEval {
    foreign: bool,
    mutable: bool,
}

impl Evaluator for ListEval {
    fn eval(
        &mut self,
        _image: Vec<u8>,
        out: &mut bytecode::image::ImageBuilder,
        _mirror: &[(u32, u32)],
    ) -> Result<ConstVal, crate::EvalError> {
        use bytecode::image::{list, small_int, ImageBuilder};
        let mut other = ImageBuilder::new();
        let b = if self.foreign { &mut other } else { out };
        let flags = if self.mutable { list::ARRAY } else { 0 };
        let l = b.begin_list(2, flags).ok().expect("list");
        b.set_slot(l, 0, small_int(1)).ok().expect("slot");
        b.set_slot(l, 1, small_int(2)).ok().expect("slot");
        Ok(ConstVal::Word {
            word: l,
            mutable: self.mutable,
            builder: b.id(),
        })
    }
}

fn disasm_with(src: &str, ev: &mut dyn Evaluator) -> Result<String, CompileError> {
    let img = compile_str(src, &env(), &CompileOptions::default(), Some(ev))?;
    let view = Image::from_bytes(&img).ok().expect("verified");
    Ok(disasm::disassemble(&view))
}

#[test]
fn container_constants_are_image_words() {
    // ADR 0016 D7 (F1): the container is loaded with LOADK, not built.
    let mut ev = ListEval {
        foreign: false,
        mutable: false,
    };
    let d = disasm_with("constant @T = 1; say @T; say @T[1]", &mut ev).expect("compiles");
    assert!(d.contains("List(2)") && d.contains("LOADK"), "{d}");
    assert!(!d.contains("NEWLIST") && !d.contains("__const-copy"), "{d}");
    // An Array (D5): the program copies it once into the constant's global.
    let mut ev = ListEval {
        foreign: false,
        mutable: true,
    };
    let d = disasm_with("constant @A = 1; @A.push(3)", &mut ev).expect("compiles");
    assert!(d.contains("Array(2)") && d.contains("&__const-copy"), "{d}");
    assert!(d.contains("SETGLOBAL"), "{d}");
    // Inside a sub: a hidden global, copied the first time.
    let d = disasm_with("sub f { constant @A = 1; @A }", &mut ev).expect("compiles");
    assert!(d.contains("&__const-copy") && d.contains("JT r"), "{d}");
}

/// An evaluator that cannot load anything, keeping the notes it gets.
#[derive(Default)]
struct NoLoad {
    notes: Vec<alloc::string::String>,
}

impl Evaluator for NoLoad {
    fn eval(
        &mut self,
        _image: Vec<u8>,
        _out: &mut bytecode::image::ImageBuilder,
        _mirror: &[(u32, u32)],
    ) -> Result<ConstVal, crate::EvalError> {
        Err(crate::EvalError::Unavailable("no such global".into()))
    }

    fn note(&mut self, note: &str) {
        self.notes.push(note.into());
    }
}

#[test]
fn an_unavailable_evaluator_leaves_the_constant_to_run_time() {
    // ADR 0016 D8's backstop: never a compile error.
    let mut ev = NoLoad::default();
    let d = disasm_with("constant @T = 1; say @T", &mut ev).expect("compiles");
    assert!(d.contains("&__const-positional"), "{d}");
    assert_eq!(
        ev.notes,
        ["constant @T at run time: evaluator unavailable: no such global"]
    );
}

#[test]
fn a_container_of_another_builder_is_refused() {
    let mut ev = ListEval {
        foreign: true,
        mutable: false,
    };
    let e = disasm_with("constant @T = 1; say @T", &mut ev).expect_err("refused");
    assert!(e.message.contains("another image"), "{}", e.message);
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
    let d = disasm_of("my Int $x = 1; $x = 2; $x += 1.5");
    assert_eq!(d.matches("TYPEASSIGN").count(), 3, "{d}");
    // An Int step of an Int variable cannot change its type: unchecked.
    let d = disasm_of("my Int $x = 1; $x += 1; $x -= 2; $x++; --$x");
    assert_eq!(d.matches("TYPEASSIGN").count(), 1, "{d}");
    // Natives still wrap, and other types are still checked.
    let d = disasm_of("my uint8 $u; $u += 1; $u++");
    assert_eq!(d.matches("NCOERCE").count(), 2, "{d}");
    let d = disasm_of("my Str $s = 'a'; $s++");
    assert_eq!(d.matches("TYPEASSIGN").count(), 2, "{d}");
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
        ..Default::default()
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

// ---- native types and repr('MMIO') (ADR 0011) ------------------------------------

#[test]
fn native_stores_compile_to_ncoerce() {
    // Declaration, assignment, op=, ++, closures, parameters, attributes.
    let d = disasm_of("my uint8 $x = 300; $x += 1; $x++; my &f = { $x = 5 }");
    assert_eq!(d.matches("NCOERCE").count(), 4, "{d}");
    assert!(
        d.contains("NCOERCE r") && d.contains("uint8 ; \"$x\""),
        "{d}"
    );
    let d = disasm_of("sub f(int16 $v) { $v }");
    assert!(d.contains("int16 ; \"$v\""), "{d}");
    let d = disasm_of("class A { has int8 $.v is rw; method m { $!v = 1 } }");
    assert_eq!(d.matches("NCOERCE").count(), 2, "setter and $!v: {d}");
    // Defaults are 0 and 0e0, not type objects (no global is loaded).
    let d = disasm_of("my int32 $a; my num32 $b;");
    assert!(
        d.contains("LOADI") && d.contains("<num>") && !d.contains("GETGLOBAL"),
        "{d}"
    );
    // Plain Ints get no coercion.
    assert!(!disasm_of("my Int $x = 1; $x++").contains("NCOERCE"));
}

#[test]
fn native_declaration_errors() {
    for (src, want) in [
        ("my uint64 $x", "uint64 is not supported"),
        ("my uint $x", "uint64 is not supported"),
        ("my atomicint $x", "atomicint is not supported"),
        ("my uint8 @a", "Native arrays"),
        ("class A { has uint8 @.buf }", "Native arrays"),
        (
            "my int8 $x := 3",
            "Cannot bind to natively typed variable '$x'",
        ),
        ("my int8 $x is default(5)", "is default' on a native"),
        ("our int8 $x = 1", "cannot be 'our'"),
        (
            "my int8 $k = 3.7e0",
            "Cannot assign a literal of type Num (3.7e0) to a native variable ($k) of type int",
        ),
        (
            "my num $n = 1",
            "Cannot assign a literal of type Int (1) to a native variable ($n) of type num",
        ),
        ("my int8 $k; $k = 1e0", "literal of type Num"),
        (
            "say uint8",
            "Native type uint8 can only be the declared type",
        ),
        ("say 5 ~~ int8", "Native type int8"),
        ("my $x = 1; say $x ~~ uint8", "Int where 0..255"),
        // The message names the declaration as written.
        ("my int8 %h", "(my int8 %h); use a Hash of Int"),
        ("class A { has uint8 @.buf }", "(has uint8 @.buf)"),
        // Rakudo's full literal message: the coercions, the truncation.
        (
            "my uint8 $k = 3.7e0",
            "coerce the value with 3.7e0.Int or Int(3.7e0), or just write the value as 3.",
        ),
        ("my int8 $k = 3.5", "literal of type Rat (3.5)"),
        ("my num32 $k = 3", "coerce the value with 3.Num or Num(3)."),
        // Native names are not values: `of`, type arguments, multis.
        ("my @a of uint8", "(my uint8 @a); use an Array of Int"),
        ("my $a of uint8", "Native type uint8 can only be"),
        ("my Array[uint8] $a", "Native type uint8 can only be"),
        ("sub f(Array[int8] $a) { }", "Native type int8 can only be"),
        ("my (Array[uint8] $a, $b)", "Native type uint8 can only be"),
        (
            "class A { has Array[uint8] $.a }",
            "Native type uint8 can only be",
        ),
        (
            "multi f(uint8 $x) { }; multi f(Int $x) { }",
            "Native type uint8 can only be",
        ),
        (
            "class A { multi method f(uint16 $x) { } }",
            "Native type uint16 can only be",
        ),
        (
            "sub f(uint8 @a) { }",
            "Native arrays and hashes are not supported yet (uint8 @a)",
        ),
        ("sub f(int8 %h) { }", "(int8 %h); use a Hash of Int"),
        ("for 1 -> uint8 @a { }", "Native arrays"),
    ] {
        let e = compile_err(src);
        assert!(e.message.contains(want), "{src}: {}", e.message);
    }
}

#[test]
fn mmio_class_layout_and_static_access() {
    let src = "class SIO is repr('MMIO') is address(0xD000_0000) {
        has uint32 $.cpuid;
        has uint32 $.gpio-in;
        has uint32 $.gpio-out is rw is offset(0x10);
        has int32 $!priv;
        method out { $!gpio-out }
        method put($v) { $!priv = $v }
    }
    say SIO.cpuid; SIO.gpio-out = 1; say SIO.gpio-out";
    let d = disasm_of(src);
    assert!(
        d.contains("MMIOREAD r") && d.contains("\"SIO.cpuid\" +0"),
        "{d}"
    );
    assert!(
        d.contains("MMIOWRITE") && d.contains("\"SIO.gpio-out\" +16"),
        "{d}"
    );
    // The private register follows gpio-out: 0x14, signed.
    assert!(d.contains("int32 ; \"SIO.priv\" +20"), "{d}");
    // Public accessors are registered for the dynamic path.
    assert_eq!(d.matches("__mmio-register").count(), 3, "{d}");
    // No method call for a static register read.
    assert!(!d.contains("CALLM r2 pos=0 named=0 ; \"cpuid\""), "{d}");
}

#[test]
fn mmio_compile_errors() {
    for (src, want) in [
        ("class A is repr('CStruct') { }", "only repr('MMIO')"),
        ("class A is address(4) { }", "needs 'is repr('MMIO')'"),
        (
            "class A is repr('MMIO') is address(2) { }",
            "4-byte aligned",
        ),
        (
            "class A is repr('MMIO') is address(0x1_0000_0000) { }",
            "below 2**32",
        ),
        (
            "class A is repr('MMIO') is Any { }",
            "MMIO classes are final",
        ),
        (
            "role R { }; class A is repr('MMIO') does R { }",
            "MMIO classes are final",
        ),
        (
            "class A is repr('MMIO') { has uint8 $.x }",
            "uint8 is not supported; registers are 32-bit (declare it uint32 and mask",
        ),
        (
            "class A is repr('MMIO') { has $.x }",
            "needs a type: uint32",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.x = 5 }",
            "cannot have defaults",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.x is required }",
            "only is rw and is offset",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.x is offset(2) }",
            "multiple of 4",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.x is offset(0x10000) }",
            "0xFFFC",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.x is offset(8); has uint32 $.y is offset(4) }",
            "must increase",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.x; has uint32 $.y is offset(0) }",
            "must increase",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.address }",
            "'address' is reserved",
        ),
        (
            "class A is repr('MMIO') { has uint32 @.r }",
            "register arrays",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.x; method x { 1 } }",
            "conflicts with the accessor",
        ),
        (
            "my $o = 4; class A is repr('MMIO') { has uint32 $.x is offset($o) }",
            "known at compile time",
        ),
        (
            "class A is repr('MMIO') is address(0) { has uint32 $.x }; A.x = 1",
            "Cannot modify A.x: the register is not declared 'is rw'",
        ),
        // Copy-paste mistakes the layout rules catch.
        (
            "class A is repr('MMIO') is address(0) is address(4) { }",
            "only one 'is address'",
        ),
        (
            "class A is repr('MMIO') { has uint32 $.x is offset(4) is offset(8) }",
            "MMIO register $.x has more than one 'is offset'",
        ),
        (
            "class A is repr('MMIO') { has uint32 $!x is rw }",
            "'is rw' on private MMIO register $!x has no effect",
        ),
        (
            "class A { has uint32 $.x is offset(4) }",
            "'is offset' needs 'is repr('MMIO')' on the class",
        ),
    ] {
        let e = compile_err(src);
        assert!(e.message.contains(want), "{src}: {}", e.message);
    }
    // Constants work for offsets and addresses.
    let d = disasm_of("constant BASE = 0x4000_0000; constant OFF = 8; class A is repr('MMIO') is address(BASE) { has uint32 $.x is offset(OFF) }; say A.x");
    assert!(d.contains("\"A.x\" +8"), "{d}");
}

/// `CompileOptions::imports`: a REPL line compiles as if it began with
/// the `use` statements of earlier lines; a module that is gone is
/// skipped.
#[test]
fn imports_option_makes_module_exports_visible() {
    let mut opts = CompileOptions {
        source_name: "<repl-2>".into(),
        kind: UnitKind::Repl,
        ..Default::default()
    };
    let e = compile_str("ok 1", &env(), &opts, None).err().expect("undeclared");
    assert!(e.message.contains("ok"), "{}", e.message);
    opts.imports.push("Test".into());
    opts.imports.push("Gone".into());
    let img = compile_str("ok 1", &env(), &opts, None)
        .ok()
        .expect("ok is Test::ok");
    let view = Image::from_bytes(&img).ok().expect("verified");
    let names: Vec<&str> = (0..view.global_count())
        .map(|i| view.global(i).name)
        .collect();
    assert!(names.contains(&"&Test::EXPORT::DEFAULT::ok"), "{names:?}");
}

/// The compiler only asks the `Globals` trait: a board implements it over
/// its VM's own table instead of building an `Env`.
#[test]
fn any_globals_implementation_works() {
    struct Fixed(Vec<&'static str>);
    impl Globals for Fixed {
        fn knows(&self, name: &str) -> bool {
            self.0.contains(&name)
        }
        fn each_with_prefix(&self, prefix: &str, f: &mut dyn FnMut(&str)) {
            let mut v: Vec<&str> = self.0.iter().copied().filter(|n| n.starts_with(prefix)).collect();
            v.sort_unstable();
            for n in v {
                f(n);
            }
        }
        fn redefinable(&self, name: &str) -> bool {
            name == "$x"
        }
    }
    let g = Fixed(alloc::vec!["&say", "Any", "&Test::EXPORT::DEFAULT::ok", "?mod Test", "$x"]);
    let opts = CompileOptions {
        source_name: "<repl-3>".into(),
        kind: UnitKind::Repl,
        ..Default::default()
    };
    assert!(compile_str("use Test; ok 1; say 2", &g, &opts, None).is_ok());
    // A redeclaration of an earlier line's `$x` reuses its slot: the
    // image imports `$x` instead of defining it.
    let img = compile_str("my $x = 5", &g, &opts, None).ok().expect("compiles");
    let view = Image::from_bytes(&img).ok().expect("verified");
    let x = (0..view.global_count())
        .map(|i| view.global(i))
        .find(|g| g.name == "$x")
        .expect("$x");
    assert_eq!(x.flags & bytecode::image::global::DEFINE, 0);
    assert!(compile_str("say $nope", &g, &opts, None).is_err());
}

std::thread_local! {
    static CHECKS: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
    static STOP_AT: core::cell::Cell<u32> = const { core::cell::Cell::new(u32::MAX) };
}

fn stop_hook() -> Option<&'static str> {
    let n = CHECKS.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    (n >= STOP_AT.with(|s| s.get())).then_some("stopped by the test")
}

/// The abort hook is polled at every statement and expression; when it
/// fires the compile stops with its message.
#[test]
fn abort_hook_stops_the_compile() {
    let src = "my $x = 1;\nsub f($n) { $n * 2 + $x }\nsay f(3) + f(4);\n".repeat(10);
    let opts = CompileOptions {
        abort: Some(stop_hook),
        ..Default::default()
    };
    let unit = parser::parse(&src).ok().expect("parses");
    CHECKS.with(|c| c.set(0));
    STOP_AT.with(|s| s.set(u32::MAX));
    assert!(compile(&unit, &env(), &opts, None).is_ok());
    let checks = CHECKS.with(|c| c.get());
    assert!(checks > 100, "polled {checks} times");
    for stop in [1, checks / 3, checks] {
        CHECKS.with(|c| c.set(0));
        STOP_AT.with(|s| s.set(stop));
        let e = compile(&unit, &env(), &opts, None).err().expect("stopped");
        assert_eq!(e.message, "stopped by the test");
        assert_eq!(CHECKS.with(|c| c.get()), stop);
    }
}

/// ADR 0014 D7: `?abi` in program images compiled with
/// `CompileOptions::abi`; `?mmio <chip>` only in images with MMIO compiled
/// for a known chip.
#[test]
fn abi_and_mmio_metadata() {
    let abi = bytecode::meta::Abi {
        build_id: 0x5c49_1a8e,
        prelude_crc: 0x77aa_0e13,
    };
    let compile = |src: &str, kind: UnitKind, abi: Option<bytecode::meta::Abi>, chip: Option<&'static str>| {
        let opts = CompileOptions {
            kind,
            abi,
            chip,
            ..Default::default()
        };
        compile_str(src, &env(), &opts, None).ok().expect("compiles")
    };
    let read = |img: &[u8]| {
        let view = Image::from_bytes(img).ok().expect("verified");
        (
            bytecode::meta::abi(&view),
            bytecode::meta::mmio_chip(&view).map(String::from),
        )
    };
    let mmio = "class SIO is repr('MMIO') is address(0xD000_0000) { has uint32 $.cpuid }; say SIO.cpuid";
    // A program: both, when asked for.
    assert!(read(&compile(mmio, UnitKind::Program, Some(abi), Some("rp2350"))) == (Some(abi), Some(String::from("rp2350"))));
    // Without a known chip the image stays chip-neutral.
    assert!(read(&compile(mmio, UnitKind::Program, Some(abi), None)) == (Some(abi), None));
    // No MMIO: no `?mmio`, whatever the chip.
    assert!(read(&compile("say 1", UnitKind::Program, None, Some("rp2040"))) == (None, None));
    // A REPL line never carries `?abi` (it dies with its session), but
    // its MMIO is tagged like a program's.
    assert!(read(&compile(mmio, UnitKind::Repl, Some(abi), Some("rp2040"))) == (None, Some(String::from("rp2040"))));
    // A declaration alone carries the register map: tagged too.
    let decl = "class SIO is repr('MMIO') is address(0xD000_0000) { has uint32 $.cpuid }";
    assert_eq!(read(&compile(decl, UnitKind::Program, None, Some("rp2350"))).1.as_deref(), Some("rp2350"));
}

#[test]
fn long_literal_lists_compile() {
    // ADR 0016 F6: more than 200 elements are built in chunks, so any
    // length fits in the 255 registers of a frame.
    let join = |f: &dyn Fn(usize) -> String, n: usize, sep: &str| {
        (0..n).map(f).collect::<Vec<_>>().join(sep)
    };
    let ints = join(&|i| alloc::format!("{i}"), 1000, ", ");
    let words = join(&|i| alloc::format!("w{i}"), 1000, " ");
    let pairs = join(&|i| alloc::format!("{i} => 1"), 300, ", ");
    for src in [
        alloc::format!("say ({ints});"),
        alloc::format!("say [{ints}];"),
        alloc::format!("my @a = {ints}; say @a;"),
        alloc::format!("say <{words}>;"),
        alloc::format!("say %({pairs});"),
    ] {
        compile_ok(&src);
    }
    let d = disasm_of(&alloc::format!("say ({ints});"));
    assert_eq!(d.matches("NEWLIST").count(), 1 + 1000usize.div_ceil(64), "{d}");
}

#[test]
#[cfg(feature = "image-lists")]
fn image_lists_mode_writes_literal_containers() {
    // ADR 0016 D10: the stress mode turns literal Lists, Pairs and `.Map`s
    // of literal Pairs into image constants; anything else (a variable
    // inside, an Array composer) is compiled as usual.
    let src = "my $x = 1; say (1, (2, 3), $(4, 5), \"s\", 2.5e0, -7); say (k => (1, 2)); \
               say (b => 2, a => 1).Map; say <p q r>; say (1, $x); say [1, 2]";
    let mut opts = CompileOptions::default();
    let plain = compile_str(src, &env(), &opts, None)
        .ok()
        .expect("compiles");
    let pv = Image::from_bytes(&plain).ok().expect("verified");
    assert_eq!(pv.version() & 0xFFFF, 2, "without the mode: still 1.2");
    opts.image_lists = true;
    let img = compile_str(src, &env(), &opts, None)
        .ok()
        .expect("compiles");
    let view = Image::from_bytes(&img).ok().expect("verified");
    assert_eq!(view.version() & 0xFFFF, 3);
    let text = disasm::disassemble(&view);
    for want in ["; List(6)", "; Pair", "; Map(2)", "; List(3)"] {
        assert!(text.contains(want), "{want} in\n{text}");
    }
    // `(1, $x)` and `[1, 2]` build their containers at run time.
    assert!(text.contains("NEWARRAY"), "{text}");
    let lists = view.objects().filter(|&(_, k)| k == kind::LIST).count();
    // (1, (2, 3), $(4, 5), ...), (2, 3), (4, 5), (1, 2), <p q r>.
    assert_eq!(lists, 5, "{text}");
    // The itemized element keeps its I bit.
    let outer = view
        .objects()
        .find(|&(o, k)| k == kind::LIST && view.list_len(o) == 6)
        .map(|(o, _)| o)
        .expect("the outer list");
    let it = view.list_elem(outer, 2);
    assert_ne!(it & bytecode::image::REF_I, 0);
    assert_eq!(view.list_elem(outer, 5), bytecode::image::small_int(-7));
}

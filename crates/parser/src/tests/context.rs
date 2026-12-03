//! `ParseContext`: declarations that persist across parses (REPL sessions,
//! names seeded from the prelude or `use`d modules).

use alloc::string::String;

use crate::ast::{Trait, TraitVerb, TypeRef};
use crate::dump::dump_unit;
use crate::{ParseContext, ReplParse};

fn complete(ctx: &mut ParseContext, src: &str) -> String {
    match ctx.parse_repl(src) {
        ReplParse::Complete(u) => dump_unit(&u),
        ReplParse::Incomplete(e) => panic!("{src:?} incomplete: {}", e.render()),
        ReplParse::Error(e) => panic!("{src:?} failed: {}", e.render()),
    }
}

#[test]
fn repl_lines_see_earlier_operators() {
    let mut ctx = ParseContext::new();
    complete(&mut ctx, "sub infix:<+++>($a, $b) { $a + $b }");
    assert_eq!(complete(&mut ctx, "say 1 +++ 2"), "(call say (+++ 1 2))");
    complete(&mut ctx, "sub postfix:<!>($n) { [*] 1..$n }");
    assert_eq!(complete(&mut ctx, "say 5!"), "(call say (post:! 5))");
    complete(&mut ctx, "sub prefix:<√>($n) { $n.sqrt }");
    assert_eq!(complete(&mut ctx, "√4"), "(pre:√ 4)");
    // user operators take the assignment form too
    assert_eq!(complete(&mut ctx, "$x +++= 1"), "(+++= $x 1)");
    // a fresh context does not know them
    assert_eq!(
        dump_unit(&crate::parse("say 1 +++ 2").unwrap()),
        "(call say (+ 1 (pre:++ 2)))"
    );
}

#[test]
fn repl_lines_see_earlier_terms() {
    let mut ctx = ParseContext::new();
    complete(&mut ctx, "enum Mode <off on>");
    assert_eq!(complete(&mut ctx, "say on"), "(call say on)");
    assert_eq!(complete(&mut ctx, "on + 1"), "(+ on 1)");
    complete(&mut ctx, "my \\x = 3");
    assert_eq!(complete(&mut ctx, "say x - 1"), "(call say (- x 1))");
    complete(&mut ctx, "constant answer = 42");
    assert_eq!(complete(&mut ctx, "answer + 1"), "(+ answer 1)");
}

#[test]
fn failed_or_incomplete_input_declares_nothing() {
    let mut ctx = ParseContext::new();
    // incomplete: the declaration is not committed yet
    assert!(matches!(
        ctx.parse_repl("sub infix:<+++>($a, $b) {"),
        ReplParse::Incomplete(_)
    ));
    assert!(matches!(
        ctx.parse_repl("enum E <aa bb>; 1 1"),
        ReplParse::Error(_)
    ));
    assert_eq!(complete(&mut ctx, "1 +++ 2"), "(+ 1 (pre:++ 2))");
    assert!(!ctx.is_term("aa"));
    // completing the input commits it
    complete(&mut ctx, "sub infix:<+++>($a, $b) {\n$a\n}");
    assert_eq!(complete(&mut ctx, "1 +++ 2"), "(+++ 1 2)");
}

#[test]
fn seeding_from_the_prelude_or_modules() {
    let mut ctx = ParseContext::new();
    ctx.declare_term("on");
    assert!(ctx.is_term("on"));
    assert!(ctx.declare_operator("infix:<⊕>", &[]));
    assert!(!ctx.declare_operator("frobnicate", &[]));
    // `is equiv(&infix:<*>)` as a module's exported sub would carry
    let equiv = Trait {
        verb: TraitVerb::Is,
        ty: Some(TypeRef {
            name: "equiv".into(),
            params: alloc::vec::Vec::new(),
            smiley: crate::ast::Smiley::None,
            coerce_from: None,
            capture: false,
            span: Default::default(),
        }),
        arg: Some(alloc::boxed::Box::new(
            crate::parse("&infix:<*>")
                .ok()
                .and_then(|mut u| match u.stmts.pop()?.kind {
                    crate::ast::StmtKind::Expr(e) => Some(e),
                    _ => None,
                })
                .unwrap(),
        )),
        span: Default::default(),
    };
    assert!(ctx.declare_operator("infix:<⊗>", &[equiv]));
    let u = ctx.parse("say on; 1 ⊕ 2 ⊗ 3 + 4").unwrap();
    assert_eq!(dump_unit(&u), "(call say on)\n(+ (⊕ 1 (⊗ 2 3)) 4)");
}

#[test]
fn regexes_and_options_through_the_context() {
    let mut ctx = ParseContext::new();
    ctx.declare_term("limit");
    let r = ctx.parse_regex("\\d+ <?{ $/ < limit }>", Default::default());
    assert!(r.is_ok());
    let mut shallow = ParseContext::with_options(crate::ParseOptions::with_max_depth(4));
    assert!(shallow.parse("((((((1))))))").is_err());
    shallow.options.max_depth = 64;
    assert!(shallow.parse("((((((1))))))").is_ok());
}

//! Error messages, locations and REPL classification.

use super::*;
use crate::ErrorKind;

#[test]
fn error_locations() {
    assert_eq!(
        err("say 1 1", "Two terms in a row"),
        "1:7: Two terms in a row"
    );
    assert_eq!(
        err("my $x = 1;\nsay $x $y", "Two terms"),
        "2:8: Two terms in a row"
    );
    assert_eq!(
        err("say 1 +)", "Expected a term"),
        "1:8: Expected a term but found ')'"
    );
    assert_eq!(
        err("  if $x { } else if $y { }", "elsif"),
        "1:18: Please use 'elsif' instead of 'else if'"
    );
    assert_eq!(
        err("\t\tfoo(1 2)", "argument list"),
        "1:9: Expected ')' or ',' in argument list but found '2)'"
    );
    // columns count codepoints, not bytes
    assert_eq!(err("'é' 1", "Two terms"), "1:5: Two terms in a row");
    assert_eq!(
        err("#comment\n\n   ]", "Expected a term"),
        "3:4: Expected a term but found ']'"
    );
}

#[test]
fn syntax_errors() {
    err("1 .. 2 .. 3", "non-associative");
    err("1 <=> 2 cmp 3", "non-associative");
    err("$x ?? 1 : 2", "Expected '!!' in ternary");
    err("my Foo;", "Expected a variable after the declarator");
    err("$x = 08abc", "Malformed number");
    err("sub f { } say 2", "Strange text after block");
    err(
        "class A {\n  has $.x\n  method y { }\n}",
        "Two terms in a row",
    );
    err("say 1 2", "Two terms in a row");
    err("**", "HyperWhatever");
    err("\\(1, 2)", "Capture literals");
    err("::('Foo')", "Indirect names");
    err(":16<FF>", "Numeric colonpairs");
    err("if $x { }\nelse { }\nelse { }", "without a preceding 'if'");
    err("x = 1 +", "Unexpected end of input");
    err("foo(", "Unterminated argument list");
    err("(1, 2", "Unterminated parenthesis");
    err("[1, 2", "Unterminated array composer");
    err("@a[1", "Unterminated subscript");
    err("sub f(", "Unterminated signature");
    err("sub f($x $y) { }", "Expected ')' to close signature");
    err("sub f", "a routine body");
    err("class A", "a package body");
    err("loop (1; 2) { }", "';' in loop specification");
    err("repeat { }", "'while' or 'until'");
    err("for @a", "a block");
    err("$x.", "Unexpected '.'");
    err("my int8 @a[2", "Unterminated array shape");
    err("enum", "expected a term");
    err("$<a", "Malformed $<name>");
    err("&", "Expected a name after '&'");
    err("say 'a' if", "Unexpected end of input");
    err("1 = ", "Unexpected end of input");
    err("my $x = 1 if", "Unexpected end of input");
    err("say 1;\n}", "Expected a term but found '}'");
}

#[test]
fn incomplete_input() {
    let incomplete = [
        "if $x {",
        "if $x { say 1;",
        "sub foo {\n  1",
        "for @a -> $x {\n",
        "my $x = ",
        "1 +",
        "foo(1, 2",
        "(1",
        "[1, 2",
        "%h{",
        "\"abc",
        "'abc",
        "q{a",
        "/abc",
        "rx{ a",
        "class A {\n  has $.x;\n",
        "#`( unclosed comment",
        "say q:to/END/;\nline",
        "if $x",
        "while $x",
        "sub foo(",
        "sub foo($x,",
        "my @a = <a b",
        "$x ?? 1",
        "$x ?? 1 !!",
        "react {\n  whenever $s {",
        "\"{ 1 + ",
        "-> $x",
        "given $x {\n  when 1 {",
    ];
    for src in incomplete {
        assert_eq!(repl(src), Some(false), "expected incomplete: {src:?}");
    }
}

#[test]
fn complete_and_error_input() {
    for src in [
        "say 1",
        "if $x { say 1 }",
        "sub f { }\n",
        "",
        "  ",
        "# comment",
        "my @a = 1, 2;",
    ] {
        assert_eq!(repl(src), Some(true), "expected complete: {src:?}");
    }
    for src in [
        "say 1 1",
        "1 +)",
        "}",
        "if $x { } else if",
        "sub f($x $y) {",
        "say )",
    ] {
        assert_eq!(repl(src), None, "expected error: {src:?}");
    }
}

#[test]
fn error_kind_and_render() {
    let e = crate::parse("foo(").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Incomplete);
    assert!(e.is_incomplete());
    let e = crate::parse("1 1").unwrap_err();
    assert_eq!(e.kind, ErrorKind::Syntax);
    assert_eq!((e.line(), e.col()), (1, 3));
    assert_eq!(e.render(), "1:3: Two terms in a row");
    assert_eq!(std::format!("{e}"), "1:3: Two terms in a row");
}

#[test]
fn nesting_limit() {
    let deep = "(".repeat(500) + &")".repeat(500);
    err(&deep, "Nesting too deep");
    let ok = "(".repeat(20) + "1" + &")".repeat(20);
    check(&ok, "1");
    let blocks = "{".repeat(300) + &"}".repeat(300);
    err(&blocks, "Nesting too deep");
}

#[test]
fn spans() {
    use crate::ast::{ExprKind, StmtKind};
    let src = "say 1 +\n    foo($x);";
    let u = crate::parse(src).unwrap();
    let StmtKind::Expr(e) = &u.stmts[0].kind else {
        panic!()
    };
    let ExprKind::Call { args, .. } = &e.kind else {
        panic!()
    };
    let crate::ast::Arg::Pos(sum) = &args[0] else {
        panic!()
    };
    assert_eq!(
        &src[sum.span.start as usize..sum.span.end as usize],
        "1 +\n    foo($x)"
    );
    let ExprKind::Infix { rhs, .. } = &sum.kind else {
        panic!()
    };
    assert_eq!((rhs.span.line, rhs.span.col), (2, 5));
    assert_eq!(
        &src[rhs.span.start as usize..rhs.span.end as usize],
        "foo($x)"
    );
    assert_eq!(u.span.end as usize, src.len());
}

#[test]
fn unsupported_syntax_is_an_error() {
    err("@a ==> say", "Feed operators");
    err("say <== @a", "Feed operators");
    err("@a».[0]", "Expected a method name");
}

#[test]
fn name_and_variable_spans() {
    use crate::ast::{DeclTarget, ExprKind, StmtKind};
    let src = "OUTER: for @a { next OUTER }\nmy $x = 1;\nsub foo($y, :$z) { $^a }\nclass Bar { }";
    let u = crate::parse(src).unwrap();
    let text = |s: crate::ast::Span| &src[s.start as usize..s.end as usize];
    // label
    let l = &u.stmts[0].labels[0];
    assert_eq!((text(l.span), l.span.line, l.span.col), ("OUTER", 1, 1));
    // `next OUTER`
    let StmtKind::For(f) = &u.stmts[0].kind else {
        panic!()
    };
    let StmtKind::Expr(e) = &f.body.stmts[0].kind else {
        panic!()
    };
    let ExprKind::Control(c) = &e.kind else {
        panic!()
    };
    assert_eq!(text(c.label.as_ref().unwrap().span), "OUTER");
    // declared variable
    let StmtKind::Expr(e) = &u.stmts[1].kind else {
        panic!()
    };
    let ExprKind::VarDecl(d) = &e.kind else {
        panic!()
    };
    let DeclTarget::Var(v) = &d.target else {
        panic!()
    };
    assert_eq!((text(v.span), v.span.line, v.span.col), ("$x", 2, 4));
    // routine name, parameters, placeholders
    let StmtKind::Expr(e) = &u.stmts[2].kind else {
        panic!()
    };
    let ExprKind::Routine(r) = &e.kind else {
        panic!()
    };
    assert_eq!(text(r.name.as_ref().unwrap().span), "foo");
    let sig = r.sig.as_ref().unwrap();
    assert_eq!(text(sig.params[0].var.as_ref().unwrap().span), "$y");
    assert_eq!(text(sig.params[1].var.as_ref().unwrap().span), "$z");
    assert_eq!(text(r.body.placeholders[0].span), "$^a");
    // package name
    let StmtKind::Expr(e) = &u.stmts[3].kind else {
        panic!()
    };
    let ExprKind::Package(p) = &e.kind else {
        panic!()
    };
    let n = p.name.as_ref().unwrap();
    assert_eq!((text(n.span), n.span.line, n.span.col), ("Bar", 4, 7));
}

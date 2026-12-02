//! Whitespace sensitivity, comments, POD, unspace and statement ends.

use super::*;

#[test]
fn postfix_needs_no_whitespace() {
    check_all(&[
        ("$a<b>", "({} $a (words b))"),
        ("$a < b", "(< $a (call b))"),
        ("$a <b", "(< $a (call b))"),
        ("$a<$b", "(< $a $b)"),
    ]);
    err("$a<5 && $b>3", "Two terms in a row");
    check_all(&[
        ("%h{x}", "({} %h (call x))"),
        ("@a[0]", "([] @a 0)"),
        ("foo(1)", "(call foo 1)"),
        ("foo (1)", "(call foo 1)"),
        ("foo (1), 2", "(call foo 1 2)"),
        ("foo(1), 2", "(list (call foo 1) 2)"),
        ("$x++", "(post:++ $x)"),
        ("$x.foo", "(.foo $x)"),
        ("$x\\ .foo", "(.foo $x)"),
        ("foo\\ (1)", "(call foo 1)"),
        ("@a\\ [0]", "([] @a 0)"),
        ("$x\n  .foo\n  .bar", "(.bar (.foo $x))"),
        ("$x .foo(1)", "(.foo $x 1)"),
    ]);
    err("$a [0]", "Two terms in a row");
    err("$a (1)", "Two terms in a row");
}

#[test]
fn block_vs_condition() {
    check_all(&[
        ("if $x { 1 }", "(if $x (block 1))"),
        ("if foo { 1 }", "(if (call foo) (block 1))"),
        ("if foo() { 1 }", "(if (call foo) (block 1))"),
        (
            "if $x == { a => 1 }<a> { }",
            "(if (== $x ({} (hash (=> \"a\" 1)) (words a))) (block))",
        ),
        ("if %h{1} { }", "(if ({} %h 1) (block))"),
        (
            "for @a.map({ $_ }) { }",
            "(for (.map @a (block $_)) (block))",
        ),
        ("for foo -> $x { }", "(for (call foo) (-> (sig $x)))"),
        ("while $x-- { }", "(while (post:-- $x) (block))"),
        (
            "with foo() -> $v { say $v }",
            "(with (call foo) (-> (sig $v) (call say $v)))",
        ),
    ]);
}

#[test]
fn closing_brace_ends_statement() {
    check_all(&[
        ("sub f { 1 }\nsay 2", "(sub f (block 1))\n(call say 2)"),
        (
            "my $f = sub { 1 }\nsay 2",
            "(my $f (= (sub (block 1))))\n(call say 2)",
        ),
        (
            "my $c = { 1 }\nsay 2",
            "(my $c (= (block 1)))\n(call say 2)",
        ),
        (
            "class A { }\nclass B { }",
            "(class A (block))\n(class B (block))",
        ),
        ("if 1 { }\nfor @a { }", "(if 1 (block))\n(for @a (block))"),
        ("sub f { }  # comment\nf", "(sub f (block))\n(call f)"),
        ("sub f { }\nfor @a { }", "(sub f (block))\n(for @a (block))"),
        (
            "my @a = map { $_ }, @b;",
            "(my @a (= (call map (block $_) @b)))",
        ),
        ("foo({\n 1\n},\n 2)", "(call foo (block 1) 2)"),
        (
            "@a.map: {\n  $_\n}\nsay 1",
            "(.map @a (block $_))\n(call say 1)",
        ),
        ("{ 1 }\n{ 2 }", "(block 1)\n(block 2)"),
        ("{ 1 }; { 2 }", "(block 1)\n(block 2)"),
        ("do { 1 } while $x", "(while-mod $x (do (block 1)))"),
        ("my $x = do { 1 } + 1", "(my $x (= (+ (do (block 1)) 1)))"),
    ]);
    err("sub f { } f", "Strange text after block");
    err("if 1 { } say 2", "Strange text after block");
}

#[test]
fn comments_and_pod() {
    check_all(&[
        ("1 # comment", "1"),
        ("# only a comment", ""),
        ("1 + #`(inline) 2", "(+ 1 2)"),
        ("1 + #`[ nested [ ] ] 2", "(+ 1 2)"),
        ("1 + #`{{ double }} 2", "(+ 1 2)"),
        (
            "say 1;\n#`(\nmulti\nline\n)\nsay 2",
            "(call say 1)\n(call say 2)",
        ),
        ("=begin pod\nstuff\n=end pod\nsay 1", "(call say 1)"),
        (
            "say 1;\n=begin comment\nsay 2;\n=end comment\nsay 3",
            "(call say 1)\n(call say 3)",
        ),
        ("=head1 Title\nText here\n\nsay 1", "(call say 1)"),
        ("=for comment\nblah\n\nsay 1", "(call say 1)"),
        ("say 1;\n=finish\nanything ) goes", "(call say 1)"),
        ("  =begin pod\n  x\n  =end pod\nsay 1", "(call say 1)"),
        ("#| doc comment\nsub f { }", "(sub f (block))"),
        ("sub f { } #= trailing doc", "(sub f (block))"),
        ("my $x\n= 5;", "(my $x (= 5))"),
        ("say 1\n;", "(call say 1)"),
        ("say\n1", "(call say 1)"),
        ("1 +\n2", "(+ 1 2)"),
        ("$x\r\n+ 1", "(+ $x 1)"),
        ("\u{a0}1", "1"),
    ]);
}

#[test]
fn identifiers_with_dashes() {
    check_all(&[
        ("is-prime(7)", "(call is-prime 7)"),
        ("$a-b", "$a-b"),
        ("$a - b", "(- $a (call b))"),
        ("$a-1", "(- $a 1)"),
        ("foo-bar-baz", "(call foo-bar-baz)"),
        ("don't()", "(call don't)"),
    ]);
    err("$a--1", "Two terms in a row");
}

#[test]
fn statement_separators() {
    check_all(&[
        ("1; 2; 3", "1\n2\n3"),
        ("1;;; 2", "1\n2"),
        (";", ""),
        ("", ""),
        ("   \n\n  ", ""),
        ("{ 1; 2 }", "(block 1 2)"),
        ("{ 1; 2; }", "(block 1 2)"),
        ("{ }", "(block)"),
    ]);
}

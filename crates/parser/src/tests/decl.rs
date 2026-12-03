//! Declarations: variables, routines, signatures, packages, enums, grammars.

use super::*;

#[test]
fn variable_declarations() {
    check_all(&[
        ("my $x", "(my $x)"),
        ("my $x = 1", "(my $x (= 1))"),
        ("my $x := 1", "(my $x (:= 1))"),
        ("my @a = 1, 2", "(my @a (= (list 1 2)))"),
        ("my %h = a => 1", "(my %h (= (=> \"a\" 1)))"),
        ("my &f = sub { }", "(my &f (= (sub (block))))"),
        ("my Int $x = 5", "(my Int $x (= 5))"),
        ("my Int:D $x = 5", "(my Int:D $x (= 5))"),
        ("my int8 $x = -1", "(my int8 $x (= (pre:- 1)))"),
        ("my uint32 $reg", "(my uint32 $reg)"),
        ("my num32 $f = 1.5e0", "(my num32 $f (= 1.5e0))"),
        ("my Str @names", "(my Str @names)"),
        ("my Array[Int] $a", "(my Array[Int] $a)"),
        ("my Foo::Bar $x", "(my Foo::Bar $x)"),
        ("my ($a, $b)", "(my (sig $a $b))"),
        ("my ($a, $b) = 1, 2", "(my (sig $a $b) (= (list 1 2)))"),
        (
            "my (Int $a, @rest) = 1, 2, 3",
            "(my (sig (Int $a) @rest) (= (list 1 2 3)))",
        ),
        ("my \\x = 5", "(my \\x (= 5))"),
        ("my \\x = 5; x + 1", "(my \\x (= 5))\n(+ x 1)"),
        ("my $", "(my $)"),
        ("my int8 @buf[16]", "(my int8 @buf [16])"),
        (
            "my @grid[3; 3]",
            "ERROR 1:11: Expected ']' but found '; 3]'",
        ),
        ("my $x is default(0)", "(my $x (is default 0))"),
        ("my @a is List = 1, 2", "(my @a (is List) (= (list 1 2)))"),
        ("our $VERSION = '1.0'", "(our $VERSION (= \"1.0\"))"),
        ("state $count = 0", "(state $count (= 0))"),
        ("state @cache", "(state @cache)"),
        ("my $*DYN = 1", "(my $*DYN (= 1))"),
        ("my Foo $x .= new(1)", "(my Foo $x (.= (.=new _ 1)))"),
        ("my $x = my $y = 1", "(my $x (= (my $y (= 1))))"),
        ("(my $x = 1) + 1", "(+ (my $x (= 1)) 1)"),
        ("my $x; my $y", "(my $x)\n(my $y)"),
        ("my $x += 1", "(+= (my $x) 1)"),
    ]);
}

#[test]
fn constants() {
    check_all(&[
        ("constant PI = 3.14", "(our-constant PI (= 3.14))"),
        (
            "constant PI = 3.14; PI * 2",
            "(our-constant PI (= 3.14))\n(* PI 2)",
        ),
        (
            "constant answer = 42; answer + 1",
            "(our-constant answer (= 42))\n(+ answer 1)",
        ),
        (
            "constant LIST = 1, 2, 3",
            "(our-constant LIST (= (list 1 2 3)))",
        ),
        ("my constant X = 1", "(my-constant X (= 1))"),
        ("constant $c = 5", "(our-constant $c (= 5))"),
        (
            "constant @primes = 2, 3, 5",
            "(our-constant @primes (= (list 2 3 5)))",
        ),
        ("constant Int N = 5", "(our-constant Int N (= 5))"),
        ("constant X := 5", "(our-constant X (:= 5))"),
        (
            "constant X is export = 5",
            "(our-constant X (is export) (= 5))",
        ),
    ]);
    err("constant X;", "Expected '=' after constant name");
}

#[test]
fn subs() {
    check_all(&[
        ("sub foo { }", "(sub foo (block))"),
        ("sub foo() { 1 }", "(sub foo (sig) (block 1))"),
        ("sub foo ($x) { }", "(sub foo (sig $x) (block))"),
        (
            "sub foo($x, $y) { $x + $y }",
            "(sub foo (sig $x $y) (block (+ $x $y)))",
        ),
        ("sub foo(--> Int) { }", "(sub foo (sig --> Int) (block))"),
        (
            "sub foo($x --> Str:D) { }",
            "(sub foo (sig $x --> Str:D) (block))",
        ),
        (
            "sub foo() returns Int { }",
            "(sub foo (sig) (returns Int) (block))",
        ),
        ("sub foo() of Int { }", "(sub foo (sig) (of Int) (block))"),
        ("sub foo is export { }", "(sub foo (is export) (block))"),
        (
            "sub foo is export(:DEFAULT) { }",
            "(sub foo (is export (=> \"DEFAULT\" True)) (block))",
        ),
        (
            "sub foo() is pure is export { }",
            "(sub foo (sig) (is pure) (is export) (block))",
        ),
        ("my sub foo { }", "(my-sub foo (block))"),
        ("our sub foo { }", "(our-sub foo (block))"),
        (
            "multi sub foo(Int $x) { }",
            "(multi-sub foo (sig (Int $x)) (block))",
        ),
        (
            "multi foo(Str $x) { }",
            "(multi-sub foo (sig (Str $x)) (block))",
        ),
        ("proto sub foo(|) {*}", "(proto-sub foo (sig |) {*})"),
        ("proto foo($) {*}", "(proto-sub foo (sig $) {*})"),
        (
            "proto sub foo($x) { say 1; {*} }",
            "(proto-sub foo (sig $x) (block (call say 1) (block *)))",
        ),
        ("only sub foo { }", "(only-sub foo (block))"),
        ("sub foo { ... }", "(sub foo (block ...))"),
        ("sub foo { @_.sum }", "(sub foo (block (.sum @_)))"),
        (
            "sub foo { $^a + $^b }",
            "(sub foo (block (ph $^a $^b) (+ $^a $^b)))",
        ),
        (
            "sub is-even($n) { $n %% 2 }",
            "(sub is-even (sig $n) (block (%% $n 2)))",
        ),
        ("sub Foo::bar { }", "(sub Foo::bar (block))"),
        (
            "sub MAIN($file, :$verbose) { }",
            "(sub MAIN (sig $file :$verbose) (block))",
        ),
        (
            "my $f = sub ($x) { $x }",
            "(my $f (= (sub (sig $x) (block $x))))",
        ),
        ("sub foo { }; foo 1, 2", "(sub foo (block))\n(call foo 1 2)"),
    ]);
}

#[test]
fn signatures() {
    check_all(&[
        ("sub f($x) { }", "(sub f (sig $x) (block))"),
        ("sub f($x?) { }", "(sub f (sig $x?) (block))"),
        ("sub f($x!) { }", "(sub f (sig $x) (block))"),
        ("sub f($x = 5) { }", "(sub f (sig ($x = 5)) (block))"),
        (
            "sub f($x = 1 + 2, $y = 3) { }",
            "(sub f (sig ($x = (+ 1 2)) ($y = 3)) (block))",
        ),
        ("sub f(Int $x) { }", "(sub f (sig (Int $x)) (block))"),
        ("sub f(Int:D $x) { }", "(sub f (sig (Int:D $x)) (block))"),
        ("sub f(Int:U $x) { }", "(sub f (sig (Int:U $x)) (block))"),
        (
            "sub f(Int(Str) $x) { }",
            "(sub f (sig (Int(Str) $x)) (block))",
        ),
        ("sub f(Int() $x) { }", "(sub f (sig (Int(Any) $x)) (block))"),
        ("sub f(Int) { }", "(sub f (sig Int) (block))"),
        ("sub f(Int $) { }", "(sub f (sig (Int $)) (block))"),
        ("sub f($, $) { }", "(sub f (sig $ $) (block))"),
        ("sub f(@a, %h, &cb) { }", "(sub f (sig @a %h &cb) (block))"),
        ("sub f(:$x) { }", "(sub f (sig :$x) (block))"),
        ("sub f(:$x!) { }", "(sub f (sig :$x!) (block))"),
        ("sub f(:$x = 1) { }", "(sub f (sig (:$x = 1)) (block))"),
        ("sub f(:x($y)) { }", "(sub f (sig :x($y)) (block))"),
        ("sub f(:x(:$y)) { }", "(sub f (sig :x:y($y)) (block))"),
        ("sub f(:x(:y($z))) { }", "(sub f (sig :x:y($z)) (block))"),
        ("sub f(Int :$x) { }", "(sub f (sig (Int :$x)) (block))"),
        ("sub f(:@list) { }", "(sub f (sig :@list) (block))"),
        ("sub f(*@a) { }", "(sub f (sig *@a) (block))"),
        ("sub f(*%h) { }", "(sub f (sig *%h) (block))"),
        ("sub f(**@a) { }", "(sub f (sig **@a) (block))"),
        ("sub f(+@a) { }", "(sub f (sig +@a) (block))"),
        ("sub f(+a) { }", "(sub f (sig +\\a) (block))"),
        ("sub f(|c) { }", "(sub f (sig |c) (block))"),
        ("sub f(|) { }", "(sub f (sig |) (block))"),
        ("sub f(\\x) { x }", "(sub f (sig \\x) (block x))"),
        ("sub f($x is rw) { }", "(sub f (sig ($x (is rw))) (block))"),
        (
            "sub f($x is copy) { }",
            "(sub f (sig ($x (is copy))) (block))",
        ),
        (
            "sub f($x is raw) { }",
            "(sub f (sig ($x (is raw))) (block))",
        ),
        (
            "sub f($x where * > 0) { }",
            "(sub f (sig ($x where (wc 1 (> *0 0)))) (block))",
        ),
        (
            "sub f(Int $x where { $_ > 0 }) { }",
            "(sub f (sig (Int $x where (block (> $_ 0)))) (block))",
        ),
        (
            "sub f($x where Int|Str) { }",
            "(sub f (sig ($x where (| Int Str))) (block))",
        ),
        (
            "sub f($x where $_ > 0 = 5) { }",
            "(sub f (sig ($x where (> $_ 0) = 5)) (block))",
        ),
        ("sub f(0) { }", "(sub f (sig 0) (block))"),
        ("sub f(-1) { }", "(sub f (sig (pre:- 1)) (block))"),
        ("sub f('x') { }", "(sub f (sig \"x\") (block))"),
        (
            "sub f(Int $x, Str $y --> Bool) { }",
            "(sub f (sig (Int $x) (Str $y) --> Bool) (block))",
        ),
        (
            "sub f(::T $x, T $y) { }",
            "(sub f (sig (::T $x) (T $y)) (block))",
        ),
        (
            "sub f(@a [$first, *@rest]) { }",
            "(sub f (sig (@a (sig $first *@rest))) (block))",
        ),
        ("sub f([$a, $b]) { }", "(sub f (sig (sig $a $b)) (block))"),
        (
            "sub f(% (:$a, :$b)) { }",
            "(sub f (sig (% (sig :$a :$b))) (block))",
        ),
        ("sub f($a;; $b) { }", "(sub f (sig $a $b) (block))"),
        ("sub f(\n  $a,\n  $b,\n) { }", "(sub f (sig $a $b) (block))"),
        (
            "method m($self: $x) { }",
            "(method m (sig $self: $x) (block))",
        ),
        (
            "method m(Foo:D $self:) { }",
            "(method m (sig (Foo:D $self:)) (block))",
        ),
        (
            "submethod BUILD(:$!x, :$.y) { }",
            "(submethod BUILD (sig :$!x :$.y) (block))",
        ),
        (
            "sub f($x, :$y, *%rest) { }",
            "(sub f (sig $x :$y *%rest) (block))",
        ),
        (
            "sub f(&cb:(Int --> Str)) { }",
            "(sub f (sig (&cb (sig Int --> Str))) (block))",
        ),
    ]);
}

#[test]
fn placeholders() {
    use crate::ast::{ExprKind, StmtKind, Twigil};
    let u = crate::parse("{ $:y + $^b + $^a + $^b }").unwrap();
    let StmtKind::Block(b) = &u.stmts[0].kind else {
        panic!()
    };
    let names: Vec<(&str, bool)> = b
        .placeholders
        .iter()
        .map(|v| (&*v.name, v.twigil == Twigil::NamedPlaceholder))
        .collect();
    assert_eq!(names, [("a", false), ("b", false), ("y", true)]);
    // placeholders belong to the innermost block
    let u = crate::parse("{ $^outer; { $^inner } }").unwrap();
    let StmtKind::Block(b) = &u.stmts[0].kind else {
        panic!()
    };
    assert_eq!(b.placeholders.len(), 1);
    assert_eq!(&*b.placeholders[0].name, "outer");
    let StmtKind::Block(inner) = &b.stmts[1].kind else {
        panic!()
    };
    assert_eq!(&*inner.placeholders[0].name, "inner");
    let _ = ExprKind::Whatever;
}

#[test]
fn classes() {
    check_all(&[
        ("class Foo { }", "(class Foo (block))"),
        ("class Foo is Bar { }", "(class Foo (is Bar) (block))"),
        ("class Foo is Bar is Baz does R1 does R2 { }", "(class Foo (is Bar) (is Baz) (does R1) (does R2) (block))"),
        ("class Foo does Role[Int] { }", "(class Foo (does Role[Int]) (block))"),
        ("my class Foo { }", "(my-class Foo (block))"),
        ("our class Foo { }", "(our-class Foo (block))"),
        ("class Foo::Bar { }", "(class Foo::Bar (block))"),
        ("class { }", "(class (block))"),
        ("my $c = class { has $.x }", "(my $c (= (class (block (has $.x)))))"),
        ("class Foo:ver<1.0> { }", "(class Foo (block))"),
        (
            "class SIO is repr('MMIO') is address(0xD000_0000) {\n    has uint32 $.cpuid;\n    has uint32 $.gpio-in;\n}",
            "(class SIO (is repr \"MMIO\") (is address 0xD0000000) (block (has uint32 $.cpuid) (has uint32 $.gpio-in)))",
        ),
        ("class A { has $.x; has $!y; has @.items; has %!map }", "(class A (block (has $.x) (has $!y) (has @.items) (has %!map)))"),
        ("class A { has $.x = 5 }", "(class A (block (has $.x (= 5))))"),
        ("class A { has $.x is rw = 5 }", "(class A (block (has $.x (is rw) (= 5))))"),
        // repr('MMIO') register traits (ADR 0011): stacked traits, an
        // offset argument, int32 views and private registers.
        (
            "class U is repr('MMIO') { has uint32 $.dr is rw is offset(0x10); has int32 $!fr is offset(OFF) }",
            "(class U (is repr \"MMIO\") (block (has uint32 $.dr (is rw) (is offset 0x10)) (has int32 $!fr (is offset OFF))))",
        ),
        ("my uint8 $b = 255", "(my uint8 $b (= 255))"),
        ("sub f(int16 $x, num32 :$y) { }", "(sub f (sig (int16 $x) (num32 :$y)) (block))"),
        ("class A { has Int $.x is required }", "(class A (block (has Int $.x (is required))))"),
        ("class A { has @.a = 1, 2 }", "(class A (block (has @.a (= (list 1 2)))))"),
        ("class A { has $.x handles <a b> }", "(class A (block (has $.x (handles (words a b)))))"),
        ("class A { has $x }", "(class A (block (has $x)))"),
        ("class A { method m { } }", "(class A (block (method m (block))))"),
        ("class A { method m($x) { self.n($x) } }", "(class A (block (method m (sig $x) (block (.n self $x)))))"),
        ("class A { method !secret { } }", "(class A (block (method !secret (block))))"),
        ("class A { method ^meta { } }", "(class A (block (method ^meta (block))))"),
        ("class A { multi method m(Int $x) { } }", "(class A (block (multi-method m (sig (Int $x)) (block))))"),
        ("class A { proto method m(|) {*} }", "(class A (block (proto-method m (sig |) {*})))"),
        ("class A { submethod BUILD { } }", "(class A (block (submethod BUILD (block))))"),
        ("class A { method new(*%args) { self.bless(|%args) } }", "(class A (block (method new (sig *%args) (block (.bless self (pre:| %args))))))"),
        ("class A { also is B; also does R; }", "(class A (block (also (is B)) (also (does R))))"),
        ("class A { has $.x; method x2 { $!x * 2 } }", "(class A (block (has $.x) (method x2 (block (* $!x 2)))))"),
        ("class Point { has $.x; has $.y };\nPoint.new(x => 1, y => 2)", "(class Point (block (has $.x) (has $.y)))\n(.new Point (:x 1) (:y 2))"),
        ("class foo { }; foo.new", "(class foo (block))\n(.new foo)"),
    ]);
    check(
        "unit class Foo;\nhas $.x;\nmethod m { }",
        "(unit-class Foo (has $.x) (method m (block)))",
    );
}

#[test]
fn roles_and_others() {
    check_all(&[
        (
            "role R { method m { } }",
            "(role R (block (method m (block))))",
        ),
        (
            "role R[::T] { has T $.x }",
            "(role R (sig ::T) (block (has T $.x)))",
        ),
        ("role R[$n = 1] { }", "(role R (sig ($n = 1)) (block))"),
        (
            "module M { sub f is export { } }",
            "(module M (block (sub f (is export) (block))))",
        ),
        ("package P { }", "(package P (block))"),
        (
            "unit module M;\nsub f { }",
            "(unit-module M (sub f (block)))",
        ),
    ]);
}

#[test]
fn enums_and_subsets() {
    check_all(&[
        (
            "enum Color <Red Green Blue>",
            "(enum Color (words Red Green Blue))",
        ),
        (
            "enum Color <red green>; say red",
            "(enum Color (words red green))\n(call say red)",
        ),
        (
            "enum E (a => 1, b => 2)",
            "(enum E (list (=> \"a\" 1) (=> \"b\" 2)))",
        ),
        (
            "enum E (a => 1, b => 2); a + b",
            "(enum E (list (=> \"a\" 1) (=> \"b\" 2)))\n(+ a b)",
        ),
        ("enum E «x y»", "(enum E (words x y))"),
        ("enum E of uint8 <A B>", "(enum E (of uint8) (words A B))"),
        ("enum E is export <A B>", "(enum E (is export) (words A B))"),
        ("my enum E <A>", "(my-enum E (words A))"),
        ("enum <A B>", "(enum (words A B))"),
        ("enum E ('x', 'y'); x", "(enum E (list \"x\" \"y\"))\nx"),
        (
            "subset Pos of Int where * > 0",
            "(subset Pos (of Int) (where (wc 1 (> *0 0))))",
        ),
        (
            "subset Even where { $_ %% 2 }",
            "(subset Even (where (block (%% $_ 2))))",
        ),
        ("subset Small of Int", "(subset Small (of Int))"),
        (
            "my subset S of Str where .chars > 2",
            "(subset S (of Str) (where (> (.chars _) 2)))",
        ),
        (
            "subset odd of Int where * % 2; my odd $x",
            "(subset odd (of Int) (where (wc 1 (% *0 2))))\n(my odd $x)",
        ),
    ]);
}

#[test]
fn grammars() {
    check_all(&[
        (
            "grammar G { token TOP { <a> } }",
            "(grammar G (block (token TOP <a>)))",
        ),
        (
            "grammar G { rule TOP { <a> <b> } }",
            "(grammar G (block (rule TOP (seq <a> <.ws> <b> <.ws>))))",
        ),
        (
            "grammar G { regex r { a+ } }",
            "(grammar G (block (regex r (+ 'a'))))",
        ),
        (
            "grammar G { token t { a+ } }",
            "(grammar G (block (token t (+: 'a'))))",
        ),
        (
            "grammar G { token t($x) { a } }",
            "(grammar G (block (token t (sig $x) 'a')))",
        ),
        (
            "grammar G { proto token term {*} }",
            "(grammar G (block (proto-token term {*})))",
        ),
        (
            "grammar G { token term:sym<num> { \\d+ } }",
            "(grammar G (block (token term:sym<num> (+: \\d))))",
        ),
        (
            "grammar G { multi token t { a } }",
            "(grammar G (block (multi-token t 'a')))",
        ),
        ("grammar G is Base { }", "(grammar G (is Base) (block))"),
        (
            "grammar G { token a { x } token b { y } }",
            "ERROR 1:27: Strange text after block (missing semicolon or comma?)",
        ),
        (
            "grammar G {\n  token a { x }\n  token b { y }\n}",
            "(grammar G (block (token a 'x') (token b 'y')))",
        ),
        (
            "grammar G { method m { } }",
            "(grammar G (block (method m (block))))",
        ),
        ("my token t { a }", "(my-token t 'a')"),
        ("token t { a }", "(token t 'a')"),
        (
            "grammar G { token TOP { <x> }; token x { 'x' } }",
            "(grammar G (block (token TOP <x>) (token x 'x')))",
        ),
    ]);
}

#[test]
fn decl_spans() {
    use crate::ast::{ExprKind, StmtKind};
    let src = "my $x = 1;\n  sub foo { }";
    let u = crate::parse(src).unwrap();
    let s1 = &u.stmts[1];
    assert_eq!((s1.span.line, s1.span.col), (2, 3));
    assert_eq!(
        &src[s1.span.start as usize..s1.span.end as usize],
        "sub foo { }"
    );
    let StmtKind::Expr(e) = &u.stmts[0].kind else {
        panic!()
    };
    let ExprKind::VarDecl(d) = &e.kind else {
        panic!()
    };
    let Some(crate::ast::VarInit::Assign(v)) = &d.init else {
        panic!()
    };
    assert_eq!(
        (v.span.line, v.span.col, v.span.start, v.span.end),
        (1, 9, 8, 9)
    );
}

#[test]
fn compile_time_type_names() {
    check_all(&[
        (
            "method m(::?CLASS:D: $x) { }",
            "(method m (sig (::?CLASS:D :) $x) (block))",
        ),
        (
            "method m(::?CLASS $obj) { }",
            "(method m (sig (::?CLASS $obj)) (block))",
        ),
        (
            "method m(Foo:D: Int $x) { }",
            "(method m (sig (Foo:D :) (Int $x)) (block))",
        ),
        ("my ::?CLASS $x", "(my ::?CLASS $x)"),
        ("::?CLASS.new", "(.new ::?CLASS)"),
        ("::?ROLE", "::?ROLE"),
    ]);
    err("::?FOO", "Indirect names");
}

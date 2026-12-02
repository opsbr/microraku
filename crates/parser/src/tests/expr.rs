//! Expressions: precedence, associativity, operators and metaoperators.

use super::*;

#[test]
fn literals() {
    check_all(&[
        ("42", "42"),
        ("1_000_000", "1000000"),
        ("0x1F", "0x1F"),
        ("0xD000_0000", "0xD0000000"),
        ("0o17", "0o17"),
        ("0b1010_1010", "0b10101010"),
        ("0d99", "99"),
        ("1.5", "1.5"),
        ("1e3", "1e3"),
        ("1.5e-3", "1.5e-3"),
        ("2E+10", "2e+10"),
        ("3.14159", "3.14159"),
        ("'abc'", "\"abc\""),
        ("\"abc\"", "\"abc\""),
        ("<a b c>", "(words a b c)"),
        ("<a>", "(words a)"),
        ("<>", "(words)"),
        ("*", "*"),
        ("...", "..."),
        ("!!!", "!!!"),
        ("???", "???"),
        ("∞", "Inf"),
        ("Inf", "Inf"),
        ("NaN", "NaN"),
        ("Nil", "Nil"),
        ("True", "True"),
        ("self", "self"),
        ("now", "now"),
        ("time", "time"),
        ("pi", "pi"),
        ("π", "π"),
        ("e", "e"),
        ("rand", "rand"),
    ]);
}

#[test]
fn int_literal_value() {
    use crate::ast::{ExprKind, StmtKind};
    let u = crate::parse("0xFF; 1_000; 0b11; 99999999999999999999999").unwrap();
    let vals: Vec<Option<u64>> = u
        .stmts
        .iter()
        .map(|s| match &s.kind {
            StmtKind::Expr(e) => match &e.kind {
                ExprKind::Int(i) => i.to_u64(),
                _ => panic!(),
            },
            _ => panic!(),
        })
        .collect();
    assert_eq!(vals, [Some(255), Some(1000), Some(3), None]);
    assert_eq!(crate::ast::num_value("1.5e3"), 1500.0);
}

#[test]
fn variables() {
    check_all(&[
        ("$x", "$x"),
        ("@a", "@a"),
        ("%h", "%h"),
        ("&f", "&f"),
        ("$!attr", "$!attr"),
        ("$.attr", "$.attr"),
        ("@!items", "@!items"),
        ("$*OUT", "$*OUT"),
        ("%*ENV", "%*ENV"),
        ("$?FILE", "$?FILE"),
        ("$_", "$_"),
        ("@_", "@_"),
        ("%_", "%_"),
        ("$/", "$/"),
        ("$!", "$!"),
        ("$0", "$0"),
        ("$12", "$12"),
        ("$<name>", "$<name>"),
        ("$foo-bar", "$foo-bar"),
        ("$don't", "$don't"),
        ("$Foo::bar", "$Foo::bar"),
        ("&infix:<+>", "&infix:<+>"),
        ("&infix:«+»", "&infix:<+>"),
        ("&[+]", "&infix:<+>"),
        ("$x-1", "(- $x 1)"),
        ("@$x", "(ctx@ $x)"),
        ("$@a", "(ctx$ @a)"),
        ("%$h", "(ctx% $h)"),
        ("$(1, 2)", "(ctx$ (list 1 2))"),
        ("@(1, 2)", "(ctx@ (list 1 2))"),
        ("%(a => 1)", "(hash (=> \"a\" 1))"),
        ("%()", "(hash)"),
        ("$", "$"),
    ]);
}

#[test]
fn arithmetic_precedence() {
    check_all(&[
        ("1 + 2 * 3", "(+ 1 (* 2 3))"),
        ("1 * 2 + 3", "(+ (* 1 2) 3)"),
        ("1 - 2 - 3", "(- (- 1 2) 3)"),
        ("2 ** 3 ** 2", "(** 2 (** 3 2))"),
        ("-2 ** 2", "(pre:- (** 2 2))"),
        ("2 ** -1", "(** 2 (pre:- 1))"),
        ("(1 + 2) * 3", "(* (+ 1 2) 3)"),
        ("10 div 3", "(div 10 3)"),
        ("10 mod 3", "(mod 10 3)"),
        ("10 % 3", "(% 10 3)"),
        ("10 %% 2", "(%% 10 2)"),
        ("$a +& $b +| $c", "(+| (+& $a $b) $c)"),
        ("1 +< 4", "(+< 1 4)"),
        ("$x +> 2", "(+> $x 2)"),
        ("$a +^ $b", "(+^ $a $b)"),
        ("12 gcd 8", "(gcd 12 8)"),
        ("4 lcm 6", "(lcm 4 6)"),
        ("1 + 2 ~ 3", "(~ (+ 1 2) 3)"),
        ("'a' x 3 ~ 'b'", "(~ (x \"a\" 3) \"b\")"),
        ("1 xx 3", "(xx 1 3)"),
        ("2 × 3 ÷ 4", "(/ (* 2 3) 4)"),
        ("5 − 3", "(- 5 3)"),
        ("+$x", "(pre:+ $x)"),
        ("-$x", "(pre:- $x)"),
        ("~$x", "(pre:~ $x)"),
        ("?$x", "(pre:? $x)"),
        ("!$x", "(pre:! $x)"),
        ("+^$x", "(pre:+^ $x)"),
        ("^10", "(pre:^ 10)"),
        ("|@a", "(pre:| @a)"),
        ("- -$x", "(pre:- (pre:- $x))"),
        ("!!$x", "(pre:! (pre:! $x))"),
        ("−1", "(pre:- 1)"),
    ]);
}

#[test]
fn unary_vs_binary_precedence() {
    check_all(&[
        ("!$a == $b", "(== (pre:! $a) $b)"),
        ("-$x.abs", "(pre:- (.abs $x))"),
        ("-$x .abs", "(.abs (pre:- $x))"),
        ("++$i", "(pre:++ $i)"),
        ("$i++", "(post:++ $i)"),
        ("$i--", "(post:-- $i)"),
        ("--$i", "(pre:-- $i)"),
        ("-$i++", "(pre:- (post:++ $i))"),
        ("$a++ + 1", "(+ (post:++ $a) 1)"),
        ("^$n - 1", "(- (pre:^ $n) 1)"),
        ("so $a && $b", "(pre:so (&& $a $b))"),
        ("not $a == $b", "(pre:not (== $a $b))"),
        ("not $a, $b", "(list (pre:not $a) $b)"),
        ("not($x)", "(pre:not $x)"),
        ("so $x = 1", "(pre:so (= $x 1))"),
    ]);
}

#[test]
fn comparison_and_chaining() {
    check_all(&[
        ("$a == $b", "(== $a $b)"),
        ("$a != $b", "(!= $a $b)"),
        ("$a < $b", "(< $a $b)"),
        ("$a <= $b", "(<= $a $b)"),
        ("$a > $b", "(> $a $b)"),
        ("$a >= $b", "(>= $a $b)"),
        ("$a ≤ $b", "(<= $a $b)"),
        ("$a ≥ $b", "(>= $a $b)"),
        ("$a ≠ $b", "(!= $a $b)"),
        ("$a eq $b", "(eq $a $b)"),
        ("$a ne $b", "(ne $a $b)"),
        ("$a lt $b", "(lt $a $b)"),
        ("$a le $b", "(le $a $b)"),
        ("$a gt $b", "(gt $a $b)"),
        ("$a ge $b", "(ge $a $b)"),
        ("$a === $b", "(=== $a $b)"),
        ("$a eqv $b", "(eqv $a $b)"),
        ("$a ~~ $b", "(~~ $a $b)"),
        ("$a !~~ $b", "(!~~ $a $b)"),
        ("$a =~= $b", "(=~= $a $b)"),
        ("$a =:= $b", "(=:= $a $b)"),
        ("$a before $b", "(before $a $b)"),
        ("$a after $b", "(after $a $b)"),
        ("1 < $x < 10", "(chain 1 < $x < 10)"),
        ("1 <= $x < $y <= 10", "(chain 1 <= $x < $y <= 10)"),
        ("$a == $b != $c", "(chain $a == $b != $c)"),
        ("$a <=> $b", "(<=> $a $b)"),
        ("$a cmp $b", "(cmp $a $b)"),
        ("$a leg $b", "(leg $a $b)"),
        ("$x (elem) @s", "((elem) $x @s)"),
        ("$x ∈ @s", "((elem) $x @s)"),
        ("$x ∉ @s", "(∉ $x @s)"),
        ("$a + 1 == $b * 2", "(== (+ $a 1) (* $b 2))"),
        ("$a == 1 && $b == 2", "(&& (== $a 1) (== $b 2))"),
    ]);
}

#[test]
fn logical_operators() {
    check_all(&[
        ("$a && $b || $c", "(|| (&& $a $b) $c)"),
        ("$a || $b && $c", "(|| $a (&& $b $c))"),
        ("$a // $b", "(// $a $b)"),
        ("$a ^^ $b", "(^^ $a $b)"),
        ("$a ^^ $b ^^ $c", "(^^ $a $b $c)"),
        ("$a min $b", "(min $a $b)"),
        ("$a max $b max $c", "(max (max $a $b) $c)"),
        ("$a and $b or $c", "(or (and $a $b) $c)"),
        ("$a or $b and $c", "(or $a (and $b $c))"),
        ("$a xor $b", "(xor $a $b)"),
        ("$a andthen $b", "(andthen $a $b)"),
        ("$a orelse $b", "(orelse $a $b)"),
        ("$a notandthen $b", "(notandthen $a $b)"),
        ("$x = $a || $b", "(= $x (|| $a $b))"),
        ("$x = $a or $b", "(or (= $x $a) $b)"),
        ("$a ?? $b !! $c", "(?? $a $b $c)"),
        ("$a ?? $b !! $c ?? $d !! $e", "(?? $a $b (?? $c $d $e))"),
        ("$x = $a ?? 1 !! 2", "(= $x (?? $a 1 2))"),
        ("$a || $b ?? 1 !! 2", "(?? (|| $a $b) 1 2)"),
        ("$a ?? $x = 1 !! 2", "(?? $a (= $x 1) 2)"),
    ]);
}

#[test]
fn junctions() {
    check_all(&[
        ("1 | 2 | 3", "(| 1 2 3)"),
        ("1 & 2", "(& 1 2)"),
        ("1 ^ 2 ^ 3", "(^ 1 2 3)"),
        ("1 | 2 & 3", "(| 1 (& 2 3))"),
        ("$x == 1|2", "(== $x (| 1 2))"),
        ("1 | 2 ^ 3", "(^ (| 1 2) 3)"),
    ]);
}

#[test]
fn ranges_and_sequences() {
    check_all(&[
        ("1..10", "(.. 1 10)"),
        ("1 .. 10", "(.. 1 10)"),
        ("1^..10", "(^.. 1 10)"),
        ("1..^10", "(..^ 1 10)"),
        ("1^..^10", "(^..^ 1 10)"),
        ("0..*", "(.. 0 *)"),
        ("0..$n - 1", "(.. 0 (- $n 1))"),
        ("1, 2 ... 10", "(... (list 1 2) 10)"),
        ("1, 2, 4 ... *", "(... (list 1 2 4) *)"),
        ("1 ...^ 10", "(...^ 1 10)"),
        ("1 … 5", "(... 1 5)"),
        ("'a'..'e'", "(.. \"a\" \"e\")"),
        ("@a minmax @b", "(minmax @a @b)"),
    ]);
}

#[test]
fn assignment() {
    check_all(&[
        ("$x = 1", "(= $x 1)"),
        ("$x = 1, 2", "(list (= $x 1) 2)"),
        ("@a = 1, 2", "(=list @a (list 1 2))"),
        (
            "%h = a => 1, b => 2",
            "(=list %h (list (=> \"a\" 1) (=> \"b\" 2)))",
        ),
        ("($a, $b) = 1, 2", "(=list (list $a $b) (list 1 2))"),
        ("($a, $b) = ($b, $a)", "(=list (list $a $b) (list $b $a))"),
        ("@a[0] = 1, 2", "(=list ([] @a 0) (list 1 2))"),
        ("%h<a> = 1, 2", "(=list ({} %h (words a)) (list 1 2))"),
        ("$x[0] = 1, 2", "(list (= ([] $x 0) 1) 2)"),
        ("$a = $b = 3", "(= $a (= $b 3))"),
        ("$x += 1", "(+= $x 1)"),
        ("$x -= 1", "(-= $x 1)"),
        ("$x *= 2", "(*= $x 2)"),
        ("$x /= 2", "(/= $x 2)"),
        ("$x **= 2", "(**= $x 2)"),
        ("$x ~= 'a'", "(~= $x \"a\")"),
        ("$x //= 5", "(//= $x 5)"),
        ("$x ||= 5", "(||= $x 5)"),
        ("$x &&= 5", "(&&= $x 5)"),
        ("$x %= 3", "(%= $x 3)"),
        ("$x x= 3", "(x= $x 3)"),
        ("@a xx= 2", "(xx= @a 2)"),
        ("$x min= 3", "(min= $x 3)"),
        ("$x max= 3", "(max= $x 3)"),
        ("$x +|= 1", "(+|= $x 1)"),
        ("$x := 5", "(:= $x 5)"),
        ("$x ::= 5", "(::= $x 5)"),
        ("@a := 1, 2", "(:= @a (list 1 2))"),
        ("$x.=succ", "(.=succ $x)"),
        ("$x .= succ", "(.=succ $x)"),
        ("@a = 1, 2 Z 3, 4", "(=list @a (Z (list 1 2) (list 3 4)))"),
        (
            "@a = 1, 2 and say 3",
            "(and (=list @a (list 1 2)) (call say 3))",
        ),
    ]);
}

#[test]
fn pairs() {
    check_all(&[
        ("a => 1", "(=> \"a\" 1)"),
        ("'a' => 1", "(=> \"a\" 1)"),
        ("$k => $v", "(=> $k $v)"),
        ("a => 1, b => 2", "(list (=> \"a\" 1) (=> \"b\" 2))"),
        ("a => b => c", "(=> \"a\" (=> \"b\" (call c)))"),
        ("if => 1", "(=> \"if\" 1)"),
        (":a", "(=> \"a\" True)"),
        (":!a", "(=> \"a\" False)"),
        (":a(1)", "(=> \"a\" 1)"),
        (":a(1, 2)", "(=> \"a\" (list 1 2))"),
        (":a<x>", "(=> \"a\" (words x))"),
        (":a<x y>", "(=> \"a\" (words x y))"),
        (":a[1, 2]", "(=> \"a\" (array (list 1 2)))"),
        (":a{ b => 1 }", "(=> \"a\" (hash (=> \"b\" 1)))"),
        (":$a", "(=> \"a\" $a)"),
        (":@list", "(=> \"list\" @list)"),
        (":$!attr", "(=> \"attr\" $!attr)"),
        (":pull-up", "(=> \"pull-up\" True)"),
        ("(a => 1)", "(=> \"a\" 1)"),
        ("a => 1 + 2", "(=> \"a\" (+ 1 2))"),
    ]);
}

#[test]
fn lists_and_composers() {
    check_all(&[
        ("1, 2, 3", "(list 1 2 3)"),
        ("(1, 2, 3)", "(list 1 2 3)"),
        ("(1,)", "(list 1)"),
        ("1,", "(list 1)"),
        ("()", "(list)"),
        ("(1)", "1"),
        ("((1, 2), (3, 4))", "(list (list 1 2) (list 3 4))"),
        ("[1, 2, 3]", "(array (list 1 2 3))"),
        ("[]", "(array)"),
        ("[1]", "(array 1)"),
        (
            "[[1, 2], [3]]",
            "(array (list (array (list 1 2)) (array 3)))",
        ),
        ("{}", "(block)"),
        ("({})", "(hash)"),
        ("{ a => 1 }", "(block (=> \"a\" 1))"),
        (
            "my %h = { a => 1, b => 2 }",
            "(my %h (= (hash (list (=> \"a\" 1) (=> \"b\" 2)))))",
        ),
        (
            "my $h = { :a, :b(2) }",
            "(my $h (= (hash (list (=> \"a\" True) (=> \"b\" 2)))))",
        ),
        (
            "my $h = { %defaults, a => 1 }",
            "(my $h (= (hash (list %defaults (=> \"a\" 1)))))",
        ),
        ("my $c = { $_ => 1 }", "(my $c (= (block (=> $_ 1))))"),
        ("my $c = { 1 + 1 }", "(my $c (= (block (+ 1 1))))"),
        (
            "my $c = { $^a + $^b }",
            "(my $c (= (block (ph $^a $^b) (+ $^a $^b))))",
        ),
        (
            "my $c = { a => $^x }",
            "(my $c (= (block (ph $^x) (=> \"a\" $^x))))",
        ),
        ("my $c = {}", "(my $c (= (hash)))"),
        ("my $c = -> { 1 }", "(my $c (= (-> (sig) 1)))"),
        ("my $h = { 'x' => 1 }", "(my $h (= (hash (=> \"x\" 1))))"),
        (
            "my $c = { .abs => $_ }",
            "(my $c (= (block (=> (.abs _) $_))))",
        ),
        (
            "my $c = { a => .abs }",
            "(my $c (= (block (=> \"a\" (.abs _)))))",
        ),
        (
            "my $c = { a => 1, b => $_ }",
            "(my $c (= (block (list (=> \"a\" 1) (=> \"b\" $_)))))",
        ),
        (
            "my $c = { \"a\" => \"{$_}\" }",
            "(my $c (= (hash (=> \"a\" (interp (do (block $_)))))))",
        ),
        (
            "my $c = { a => { $_ } }",
            "(my $c (= (hash (=> \"a\" (block $_)))))",
        ),
        ("my $c = { %h }", "(my $c (= (hash %h)))"),
        (
            "my $c = { %(a => 1) }",
            "(my $c (= (block (hash (=> \"a\" 1)))))",
        ),
    ]);
}

#[test]
fn whatever_currying() {
    check_all(&[
        ("* + 1", "(wc 1 (+ *0 1))"),
        ("1 + *", "(wc 1 (+ 1 *0))"),
        ("* + *", "(wc 2 (+ *0 *1))"),
        ("* + * * 2", "(wc 2 (+ *0 (* *1 2)))"),
        ("* * 2 + *", "(wc 2 (+ (* *0 2) *1))"),
        ("*.abs", "(wc 1 (.abs *0))"),
        ("*.abs.sqrt", "(wc 1 (.sqrt (.abs *0)))"),
        ("*.foo(1)", "(wc 1 (.foo *0 1))"),
        ("-*", "(wc 1 (pre:- *0))"),
        ("*[0]", "(wc 1 ([] *0 0))"),
        ("*<a>", "(wc 1 ({} *0 (words a)))"),
        // `~~` and `xx` curry WhateverCode operands only (Rakudo's
        // `%curried` value 1), like ranges
        ("* ~~ Int", "(~~ * Int)"),
        ("5 ~~ *", "(~~ 5 *)"),
        ("*.abs ~~ Int", "(wc 1 (~~ (.abs *0) Int))"),
        ("$x ~~ * + 1", "(wc 1 (~~ $x (+ *0 1)))"),
        ("* !~~ Int", "(!~~ * Int)"),
        ("*.abs xx 2", "(wc 1 (xx (.abs *0) 2))"),
        ("* => 1", "(wc 1 (=> *0 1))"),
        ("0 < * < 10", "(wc 1 (chain 0 < *0 < 10))"),
        ("* && 1", "(&& * 1)"),
        ("* || 1", "(|| * 1)"),
        ("* // 1", "(// * 1)"),
        ("* xx 2", "(xx * 2)"),
        ("1 .. *", "(.. 1 *)"),
        ("* .. 3", "(.. * 3)"),
        ("0 .. *-1", "(wc 1 (.. 0 (- *0 1)))"),
        ("1, 2 ... *", "(... (list 1 2) *)"),
        ("(* + 1)(2)", "(callexpr (wc 1 (+ *0 1)) 2)"),
        ("@a[*-1]", "([] @a (wc 1 (- *0 1)))"),
        ("@a.map(* * 2)", "(.map @a (wc 1 (* *0 2)))"),
        ("@a.grep(*.is-prime)", "(.grep @a (wc 1 (.is-prime *0)))"),
        ("foo(*)", "(call foo *)"),
        ("$x = *", "(= $x *)"),
        ("* Z+ 1", "(wc 1 (Z+ *0 1))"),
        ("* ^^ 1", "(wc 1 (^^ *0 1))"),
        ("* orelse 1", "(orelse * 1)"),
        ("so *", "(wc 1 (pre:so *0))"),
        ("|*", "(wc 1 (pre:| *0))"),
    ]);
}

#[test]
fn metaoperators() {
    check_all(&[
        ("[+] @a", "(reduce+ @a)"),
        ("[+] 1, 2, 3", "(reduce+ 1 2 3)"),
        ("[*] 1..5", "(reduce* (.. 1 5))"),
        ("[\\+] 1..5", "(reduce\\+ (.. 1 5))"),
        ("[~] @a", "(reduce~ @a)"),
        ("[<] 1, 2, 3", "(reduce< 1 2 3)"),
        ("[max] @a", "(reducemax @a)"),
        ("[||] @a", "(reduce|| @a)"),
        ("[+](1, 2)", "(reduce+ 1 2)"),
        ("[+]", "(reduce+)"),
        ("[R-] 1, 2", "(reduceR- 1 2)"),
        ("[Z+] @a, @b", "(reduceZ+ @a @b)"),
        ("[-1]", "(array (pre:- 1))"),
        ("[+1, 2]", "(array (list (pre:+ 1) 2))"),
        ("@a Z @b", "(Z @a @b)"),
        ("@a Z @b Z @c", "(Z @a @b @c)"),
        ("@a Z+ @b", "(Z+ @a @b)"),
        ("@a Z=> @b", "(Z=> @a @b)"),
        ("@a Z~ @b", "(Z~ @a @b)"),
        ("@a X @b", "(X @a @b)"),
        ("@a X~ @b", "(X~ @a @b)"),
        ("@a X* @b", "(X* @a @b)"),
        ("@a Xeq @b", "(Xeq @a @b)"),
        ("@a X, @b", "(X, @a @b)"),
        ("1 R- 2", "(R- 1 2)"),
        ("1 Rcmp 2", "(Rcmp 1 2)"),
        ("$a !== $b", "(!== $a $b)"),
        ("$a !eq $b", "(!eq $a $b)"),
        ("$a !=== $b", "(!=== $a $b)"),
        ("$a !eqv $b", "(!eqv $a $b)"),
        ("$a !< $b", "(!< $a $b)"),
        ("@a >>+<< @b", "(»+« @a @b)"),
        ("@a »+« @b", "(»+« @a @b)"),
        ("@a «+» @b", "(«+» @a @b)"),
        ("@a >>*>> 2", "(»*» @a 2)"),
        ("@a <<~<< 'x'", "(«~« @a \"x\")"),
        ("@a >>-<< @b", "(»-« @a @b)"),
        ("@a »~» '!'", "(»~» @a \"!\")"),
        ("@a >>+>> 1", "(»+» @a 1)"),
        ("[»+«] @a, @b", "(reduce»+« @a @b)"),
    ]);
}

#[test]
fn method_calls() {
    check_all(&[
        ("$x.foo", "(.foo $x)"),
        ("$x.foo()", "(.foo $x)"),
        ("$x.foo(1, 2)", "(.foo $x 1 2)"),
        ("$x.foo: 1, 2", "(.foo $x 1 2)"),
        ("$x.foo: 1, :b", "(.foo $x 1 (:b True))"),
        ("$x.foo.bar", "(.bar (.foo $x))"),
        ("$x.foo(1).bar(2)", "(.bar (.foo $x 1) 2)"),
        ("$x.?foo", "(.?foo $x)"),
        ("$x.+foo", "(.+foo $x)"),
        ("$x.*foo", "(.*foo $x)"),
        ("$x.^name", "(.^name $x)"),
        ("$x.^methods(:local)", "(.^methods $x (:local True))"),
        ("$x!priv", "(!priv $x)"),
        ("self!priv(1)", "(!priv self 1)"),
        ("$x.Foo::bar", "(.Foo::bar $x)"),
        ("$x.&code", "(.(code &code) $x)"),
        ("$x.&code(1)", "(.(code &code) $x 1)"),
        ("$x.$meth(1)", "(.(code $meth) $x 1)"),
        ("$x.\"name\"()", "(.(indirect \"name\") $x)"),
        ("$x.\"$n\"(1)", "(.(indirect (interp $n)) $x 1)"),
        ("@a».foo", "(».foo @a)"),
        ("@a>>.foo", "(».foo @a)"),
        ("@a».foo(1)", "(».foo @a 1)"),
        ("@a>>.say", "(».say @a)"),
        (".say", "(.say _)"),
        (".foo(1)", "(.foo _ 1)"),
        (".^name", "(.^name _)"),
        ("Foo.new", "(.new Foo)"),
        ("Foo::Bar.new(a => 1)", "(.new Foo::Bar (:a 1))"),
        (
            "X::AdHoc.new(:payload<x>)",
            "(.new X::AdHoc (:payload (words x)))",
        ),
        ("1.succ", "(.succ 1)"),
        ("1.5.floor", "(.floor 1.5)"),
        ("'abc'.uc", "(.uc \"abc\")"),
        ("(1, 2).sum", "(.sum (list 1 2))"),
        ("$x.is-prime", "(.is-prime $x)"),
        ("$x.foo-bar(1)", "(.foo-bar $x 1)"),
        ("$obj.method: { $_ }", "(.method $obj (block $_))"),
        ("$x.WHAT", "(.WHAT $x)"),
        ("$x .foo .bar", "(.bar (.foo $x))"),
        ("$f()", "(callexpr $f)"),
        ("$f(1, 2)", "(callexpr $f 1 2)"),
        ("&f(1)", "(callexpr &f 1)"),
        ("$f.(1)", "(callexpr $f 1)"),
        ("$x.[0]", "([] $x 0)"),
        ("$x.{'k'}", "({} $x \"k\")"),
        ("$x.<k>", "({} $x (words k))"),
    ]);
}

#[test]
fn subscripts() {
    check_all(&[
        ("@a[0]", "([] @a 0)"),
        ("@a[0][1]", "([] ([] @a 0) 1)"),
        ("@a[1, 2]", "([] @a (list 1 2))"),
        ("@a[1..3]", "([] @a (.. 1 3))"),
        ("@a[]", "([] @a)"),
        ("%h{'k'}", "({} %h \"k\")"),
        ("%h{$k}", "({} %h $k)"),
        ("%h{}", "({} %h)"),
        ("%h<k>", "({} %h (words k))"),
        ("%h<a b>", "({} %h (words a b))"),
        ("%h«$k»", "({} %h (interp-words $k))"),
        ("%h<<a $k>>", "({} %h (interp-words \"a \" $k))"),
        ("%h<a><b>", "({} ({} %h (words a)) (words b))"),
        ("$h<a>{'b'}[0]", "([] ({} ({} $h (words a)) \"b\") 0)"),
        ("%h<k>:exists", "({} %h (words k) (:exists True))"),
        ("%h{$k}:delete", "({} %h $k (:delete True))"),
        ("@a[0]:exists", "([] @a 0 (:exists True))"),
        ("%h<k>:!exists", "({} %h (words k) (:exists False))"),
        ("%h<a>:kv", "({} %h (words a) (:kv True))"),
        ("$0[1]", "([] $0 1)"),
        ("$<x><y>", "({} $<x> (words y))"),
        ("$/<x>", "({} $/ (words x))"),
        ("@a[$i + 1]", "([] @a (+ $i 1))"),
        ("@a[@a - 1]", "([] @a (- @a 1))"),
        ("%h{a => 1}", "({} %h (=> \"a\" 1))"),
    ]);
}

#[test]
fn calls_and_listops() {
    check_all(&[
        ("foo", "(call foo)"),
        ("foo()", "(call foo)"),
        ("foo(1)", "(call foo 1)"),
        ("foo(1, 2)", "(call foo 1 2)"),
        ("foo 1, 2", "(call foo 1 2)"),
        ("foo (1, 2)", "(call foo (list 1 2))"),
        ("foo (1), 2", "(call foo 1 2)"),
        ("foo(1)(2)", "(callexpr (call foo 1) 2)"),
        ("say 1 + 2", "(call say (+ 1 2))"),
        ("say(1) + 2", "(+ (call say 1) 2)"),
        ("say (1) + 2", "(call say (+ 1 2))"),
        ("foo + 1", "(call foo (pre:+ 1))"),
        ("foo -1", "(call foo (pre:- 1))"),
        ("foo; bar", "(call foo)\n(call bar)"),
        ("foo.bar", "(.bar (call foo))"),
        ("foo == 1", "(== (call foo) 1)"),
        ("foo eq 'x'", "(eq (call foo) \"x\")"),
        ("foo x 3", "(x (call foo) 3)"),
        ("foo and bar", "(and (call foo) (call bar))"),
        ("foo or die", "(or (call foo) (call die))"),
        ("foo // 1", "(// (call foo) 1)"),
        ("foo ?? 1 !! 2", "(?? (call foo) 1 2)"),
        ("foo .. 3", "(.. (call foo) 3)"),
        ("say foo 1", "(call say (call foo 1))"),
        ("say foo(1), 2", "(call say (call foo 1) 2)"),
        ("say $x, $y", "(call say $x $y)"),
        ("say <a b>", "(call say (words a b))"),
        ("say .foo", "(call say (.foo _))"),
        ("say -1", "(call say (pre:- 1))"),
        ("say ^10", "(call say (pre:^ 10))"),
        ("say |@a", "(call say (pre:| @a))"),
        ("say ~@a", "(call say (pre:~ @a))"),
        ("say !$x", "(call say (pre:! $x))"),
        ("say &foo", "(call say &foo)"),
        ("say %h", "(call say %h)"),
        ("say *", "(call say *)"),
        ("say :a", "(call say (:a True))"),
        ("say [1, 2]", "(call say (array (list 1 2)))"),
        ("say 1 if $x", "(if-mod $x (call say 1))"),
        ("say if $x", "(if-mod $x (call say))"),
        ("die 'oops'", "(call die \"oops\")"),
        ("die X::AdHoc.new", "(call die (.new X::AdHoc))"),
        ("push @a, 1, 2", "(call push @a 1 2)"),
        ("map { $_ * 2 }, @a", "(call map (block (* $_ 2)) @a)"),
        ("grep * > 1, @a", "(call grep (wc 1 (> *0 1)) @a)"),
        ("say 1, 2 Z 3, 4", "(call say (Z (list 1 2) (list 3 4)))"),
        ("say 1, 2 and say 3", "(and (call say 1 2) (call say 3))"),
        ("foo(1, 2 and 3)", "(call foo (and (list 1 2) 3))"),
        ("foo(a => 1)", "(call foo (:a 1))"),
        ("foo(:a(1), :b)", "(call foo (:a 1) (:b True))"),
        ("foo((a => 1))", "(call foo (=> \"a\" 1))"),
        ("foo('a' => 1)", "(call foo (=> \"a\" 1))"),
        ("foo($k => 1)", "(call foo (=> $k 1))"),
        ("foo(|@a, |%h)", "(call foo (pre:| @a) (pre:| %h))"),
        ("foo 1, :x(2)", "(call foo 1 (:x 2))"),
        ("Int('42')", "(call Int \"42\")"),
        ("Foo::bar(1)", "(call Foo::bar 1)"),
        ("infix:<+>(1, 2)", "(call infix:<+> 1 2)"),
        ("EVAL 'x'", "(call EVAL \"x\")"),
        (
            "await start { 1 }, start { 2 }",
            "(call await (start (block 1)) (start (block 2)))",
        ),
        ("now - $t", "(- now $t)"),
        ("rand * 10", "(* rand 10)"),
        ("time + 1", "(+ time 1)"),
    ]);
}

#[test]
fn types_as_terms() {
    check_all(&[
        ("Int", "Int"),
        ("Int:D", "(type Int:D)"),
        ("Int:U", "(type Int:U)"),
        ("Int:_", "(type Int:_)"),
        ("Array[Int]", "(type Array[Int])"),
        ("Array[Int].new", "(.new (type Array[Int]))"),
        ("Hash[Int, Str]", "(type Hash[Int,Str])"),
        ("X::AdHoc", "X::AdHoc"),
        ("int8", "int8"),
        ("uint32", "uint32"),
        ("num64", "num64"),
        ("$x ~~ Int:D", "(~~ $x (type Int:D))"),
        (
            "Foo:: ",
            "ERROR 1:4: Unexpected ':: ' (missing semicolon or operator?)",
        ),
    ]);
}

#[test]
fn user_operators() {
    check_all(&[
        (
            "sub infix:<⊕>($a, $b) { $a + $b }; 1 ⊕ 2",
            "(sub infix:<⊕> (sig $a $b) (block (+ $a $b)))\n(⊕ 1 2)",
        ),
        (
            "sub infix:<⊕>($a, $b) is equiv(&infix:<*>) { }; 1 ⊕ 2 + 3",
            "(sub infix:<⊕> (sig $a $b) (is equiv &infix:<*>) (block))\n(+ (⊕ 1 2) 3)",
        ),
        (
            "sub infix:<⊕>($a, $b) is looser(&infix:<+>) { }; 1 ⊕ 2 + 3",
            "(sub infix:<⊕> (sig $a $b) (is looser &infix:<+>) (block))\n(⊕ 1 (+ 2 3))",
        ),
        (
            "sub postfix:<!>($n) { [*] 1..$n }; say 5!",
            "(sub postfix:<!> (sig $n) (block (reduce* (.. 1 $n))))\n(call say (post:! 5))",
        ),
        (
            "sub prefix:<√>($n) { $n.sqrt }; say √16",
            "(sub prefix:<√> (sig $n) (block (.sqrt $n)))\n(call say (pre:√ 16))",
        ),
        (
            "sub infix:<mymax>($a, $b) { }; 1 mymax 2",
            "(sub infix:<mymax> (sig $a $b) (block))\n(mymax 1 2)",
        ),
        (
            "sub infix:<⊕>($a, $b) { }; [⊕] 1, 2",
            "(sub infix:<⊕> (sig $a $b) (block))\n(reduce⊕ 1 2)",
        ),
    ]);
}

#[test]
fn closures_and_lambdas() {
    check_all(&[
        ("-> $x { $x }", "(-> (sig $x) $x)"),
        ("-> $x, $y { }", "(-> (sig $x $y))"),
        ("-> { }", "(-> (sig))"),
        ("<-> $x { }", "(-> (sig ($x (is rw))))"),
        ("sub ($x) { $x }", "(sub (sig $x) (block $x))"),
        ("sub { 1 }", "(sub (block 1))"),
        ("{ $^a + $^b }", "(block (ph $^a $^b) (+ $^a $^b))"),
        (
            "my $c = { $^b - $^a }",
            "(my $c (= (block (ph $^a $^b) (- $^b $^a))))",
        ),
        (
            "my $c = { $:x + $^a }",
            "(my $c (= (block (ph $^a $:x) (+ $:x $^a))))",
        ),
        ("my $c = { @_.sum }", "(my $c (= (block (.sum @_))))"),
        (
            "{ $^a + { $^b }() }",
            "(block (ph $^a) (+ $^a (callexpr (block (ph $^b) $^b))))",
        ),
        (
            "my &f = -> $x { $x * 2 }",
            "(my &f (= (-> (sig $x) (* $x 2))))",
        ),
        ("-> ($a, $b) { }", "(-> (sig (sig $a $b)))"),
        ("-> $x --> Int { }", "(-> (sig $x --> Int))"),
        ("-> $x where foo { }", "(-> (sig ($x where (call foo))))"),
        ("-> $x = bar { }", "(-> (sig ($x = (call bar))))"),
    ]);
}

#[test]
fn topic_postcircumfix() {
    check_all(&[
        (".<name>", "({} $_ (words name))"),
        (".[0]", "([] $_ 0)"),
        (".{'a'}", "({} $_ \"a\")"),
        (".«a b»", "({} $_ (words a b))"),
        (".(1, 2)", "(callexpr $_ 1 2)"),
        (".[0].<k>", "({} ([] $_ 0) (words k))"),
        (".<a>:exists", "({} $_ (words a) (:exists True))"),
        ("say .<name>", "(call say ({} $_ (words name)))"),
        ("say .[0] for @a", "(for-mod @a (call say ([] $_ 0)))"),
        (
            "for @h { say .<name> }",
            "(for @h (block (call say ({} $_ (words name)))))",
        ),
        (".<k> = 5", "(= ({} $_ (words k)) 5)"),
        ("say .{$k}", "(call say ({} $_ $k))"),
    ]);
}

#[test]
fn listop_argument_terms() {
    check_all(&[
        ("say &[+](1, 2)", "(call say (callexpr &infix:<+> 1 2))"),
        ("say &[+]", "(call say &infix:<+>)"),
        ("foo &infix:<+>", "(call foo &infix:<+>)"),
        ("my \\x = 3; say x", "(my \\x (= 3))\n(call say x)"),
        (
            "my \\x = 3; say x - 1",
            "(my \\x (= 3))\n(call say (- x 1))",
        ),
        ("my \\x = 3; x x 2", "(my \\x (= 3))\n(x x 2)"),
        (
            "constant X = 1; say X",
            "(our-constant X (= 1))\n(call say X)",
        ),
        ("say 1 x 3", "(call say (x 1 3))"),
        // `min`/`max` are routines in term position after a listop.
        ("say max(1, 2)", "(call say (call max 1 2))"),
        ("say max 4, 2", "(call say (call max 4 2))"),
        ("return min @a", "(return (call min @a))"),
        ("say 1 max 2", "(call say (max 1 2))"),
    ]);
}

#[test]
fn metaop_assignment() {
    check_all(&[
        ("$x R-= 1", "(R-= $x 1)"),
        ("$x R~= 'a'", "(R~= $x \"a\")"),
        ("@a Z= @b", "(Z= @a @b)"),
        ("($a, $b) Z= (1, 2)", "(Z= (list $a $b) (list 1 2))"),
        ("@a X= 1", "(X= @a 1)"),
        ("$x Rxx= 2", "(Rxx= $x 2)"),
        ("@a Z=> @b", "(Z=> @a @b)"),
        ("@a Z== @b", "(Z== @a @b)"),
        ("$x min= 3", "(min= $x 3)"),
    ]);
}

#[test]
fn adjacent_colonpairs() {
    check_all(&[
        ("foo(:a :b)", "(call foo (:a True) (:b True))"),
        (
            "foo(:a :!b :c(1))",
            "(call foo (:a True) (:b False) (:c 1))",
        ),
        ("foo :a :b", "(call foo (:a True) (:b True))"),
        ("foo(1, :a :b, 2)", "(call foo 1 (:a True) (:b True) 2)"),
        ("$x.foo(:a :$b)", "(.foo $x (:a True) (:b $b))"),
    ]);
    err("foo(a => 1 :b)", "Expected ')' or ','");
}

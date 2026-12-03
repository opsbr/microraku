//! Statements: control flow, modifiers, labels, phasers, statement prefixes.

use super::*;

#[test]
fn conditionals() {
    check_all(&[
        ("if $x { 1 }", "(if $x (block 1))"),
        (
            "if $x { 1 } else { 2 }",
            "(if $x (block 1) (else (block 2)))",
        ),
        (
            "if $a { 1 } elsif $b { 2 } elsif $c { 3 } else { 4 }",
            "(if $a (block 1) (elsif $b (block 2)) (elsif $c (block 3)) (else (block 4)))",
        ),
        (
            "if $x {\n  1\n}\nelse {\n  2\n}",
            "(if $x (block 1) (else (block 2)))",
        ),
        ("unless $x { 1 }", "(unless $x (block 1))"),
        ("with $x { .say }", "(with $x (block (.say _)))"),
        ("with $x -> $v { $v }", "(with $x (-> (sig $v) $v))"),
        (
            "with $a { 1 } orwith $b { 2 } else { 3 }",
            "(with $a (block 1) (orwith $b (block 2)) (else (block 3)))",
        ),
        ("without $x { 1 }", "(without $x (block 1))"),
        ("if ($x) { }", "(if $x (block))"),
        ("if $x -> $v { }", "(if $x (-> (sig $v)))"),
        ("if $a && $b || $c { }", "(if (|| (&& $a $b) $c) (block))"),
        (
            "if $x == 1 { } if $y { }",
            "ERROR 1:16: Strange text after block (missing semicolon or comma?)",
        ),
    ]);
    err("unless $x { } else { }", "cannot take 'else'");
    err("unless $x { } elsif $y { }", "cannot take 'elsif'");
    err("if $x { } else if $y { }", "Please use 'elsif'");
    err("else { }", "without a preceding 'if'");
    err("if $x say 1", "Expected a block");
}

#[test]
fn loops() {
    check_all(&[
        ("while $x { }", "(while $x (block))"),
        ("until $x { }", "(until $x (block))"),
        (
            "while my $line = get() { }",
            "(while (my $line (= (call get))) (block))",
        ),
        ("while $x -> $v { }", "(while $x (-> (sig $v)))"),
        ("repeat { 1 } while $x", "(repeat-while (block 1) $x)"),
        ("repeat { 1 } until $x;", "(repeat-until (block 1) $x)"),
        ("repeat while $x { 1 }", "(repeat-while (block 1) $x)"),
        ("repeat until $x { 1 }", "(repeat-until (block 1) $x)"),
        ("repeat {\n 1\n}\nwhile $x;", "(repeat-while (block 1) $x)"),
        ("loop { }", "(loop _ _ _ (block))"),
        (
            "loop (my $i = 0; $i < 10; $i++) { }",
            "(loop (my $i (= 0)) (< $i 10) (post:++ $i) (block))",
        ),
        ("loop (;;) { }", "(loop _ _ _ (block))"),
        ("loop (; $x; ) { }", "(loop _ $x _ (block))"),
        ("for @a { .say }", "(for @a (block (.say _)))"),
        ("for @a -> $x { }", "(for @a (-> (sig $x)))"),
        ("for @a -> $x, $y { }", "(for @a (-> (sig $x $y)))"),
        ("for %h.kv -> $k, $v { }", "(for (.kv %h) (-> (sig $k $v)))"),
        (
            "for @a <-> $x { $x++ }",
            "(for @a (-> (sig ($x (is rw))) (post:++ $x)))",
        ),
        ("for 1..10 { }", "(for (.. 1 10) (block))"),
        ("for ^10 { }", "(for (pre:^ 10) (block))"),
        ("for @a, @b -> $x { }", "(for (list @a @b) (-> (sig $x)))"),
        (
            "for @a Z @b -> ($x, $y) { }",
            "(for (Z @a @b) (-> (sig (sig $x $y))))",
        ),
        ("for @a.kv -> $i, $_ { }", "(for (.kv @a) (-> (sig $i $_)))"),
        ("for @a -> Int $x { }", "(for @a (-> (sig (Int $x))))"),
        (
            "for @a { last; next; redo }",
            "(for @a (block (last) (next) (redo)))",
        ),
    ]);
}

#[test]
fn labels() {
    check_all(&[
        ("OUTER: for @a { }", "(label OUTER (for @a (block)))"),
        (
            "OUTER: for @a { for @b { next OUTER } }",
            "(label OUTER (for @a (block (for @b (block (next OUTER))))))",
        ),
        (
            "L1: L2: loop { last L1 }",
            "(label L1 (label L2 (loop _ _ _ (block (last L1)))))",
        ),
        ("last OUTER if $x", "(if-mod $x (last OUTER))"),
        ("next if $x", "(if-mod $x (next))"),
        ("last", "(last)"),
        ("redo LOOP", "(redo LOOP)"),
    ]);
}

#[test]
fn given_when() {
    check_all(&[
        (
            "given $x {\n  when 1 { 'one' }\n  when Int { 'int' }\n  default { 'other' }\n}",
            "(given $x (block (when 1 (block \"one\")) (when Int (block \"int\")) (default (block \"other\"))))",
        ),
        ("given $x -> $y { }", "(given $x (-> (sig $y)))"),
        ("when 1 | 2 { }", "(when (| 1 2) (block))"),
        ("when * > 5 { }", "(when (wc 1 (> *0 5)) (block))"),
        ("when /a/ { }", "(when (rx 'a') (block))"),
        ("say 'x' when 5", "(when-mod 5 (call say \"x\"))"),
        ("succeed 5", "(succeed 5)"),
        ("proceed", "(proceed)"),
        ("for @a { when 1 { proceed } }", "(for @a (block (when 1 (block (proceed)))))"),
    ]);
}

#[test]
fn statement_modifiers() {
    check_all(&[
        ("say 1 if $x", "(if-mod $x (call say 1))"),
        ("say 1 unless $x", "(unless-mod $x (call say 1))"),
        ("say $_ for @a", "(for-mod @a (call say $_))"),
        ("$i++ while $i < 10", "(while-mod (< $i 10) (post:++ $i))"),
        ("$i++ until $i > 10", "(until-mod (> $i 10) (post:++ $i))"),
        (".say given $x", "(given-mod $x (.say _))"),
        (".say with $x", "(with-mod $x (.say _))"),
        ("say 1 without $x", "(without-mod $x (call say 1))"),
        (
            "say $_ if $_ %% 2 for 1..10",
            "(for-mod (.. 1 10) (if-mod (%% $_ 2) (call say $_)))",
        ),
        ("my $x = 5 if $y", "(if-mod $y (my $x (= 5)))"),
        ("return 1 if $x", "(if-mod $x (return 1))"),
        ("say 1, 2 if $x", "(if-mod $x (call say 1 2))"),
        ("say 1 if $x and $y", "(if-mod (and $x $y) (call say 1))"),
        ("do { 1 } until $x", "(until-mod $x (do (block 1)))"),
    ]);
    err("{ 1 } if $x", "Strange text after block");
}

#[test]
fn statement_prefixes() {
    check_all(&[
        ("do { 1 }", "(do (block 1))"),
        ("my $x = do { 1 }", "(my $x (= (do (block 1))))"),
        (
            "my $x = do if $a { 1 } else { 2 }",
            "(my $x (= (do (if $a (block 1) (else (block 2))))))",
        ),
        (
            "my @x = do for 1..3 { $_ }",
            "(my @x (= (do (for (.. 1 3) (block $_)))))",
        ),
        (
            "my @x = do $_ * 2 for 1..3",
            "(my @x (= (do (for-mod (.. 1 3) (* $_ 2)))))",
        ),
        ("try { die 'x' }", "(try (block (call die \"x\")))"),
        ("my $r = try foo();", "(my $r (= (try (call foo))))"),
        ("try die 'x';", "(try (call die \"x\"))"),
        (
            "my @a = gather { take 1; take 2 }",
            "(my @a (= (gather (block (take 1) (take 2)))))",
        ),
        (
            "my @a = gather for @b { take $_ if $_ > 1 }",
            "(my @a (= (gather (for @b (block (if-mod (> $_ 1) (take $_)))))))",
        ),
        ("my $p = start { 42 }", "(my $p (= (start (block 42))))"),
        ("await start { 1 }", "(call await (start (block 1)))"),
        (
            "react { whenever $s { } }",
            "(react (block (whenever $s (block))))",
        ),
        (
            "my $s = supply { emit 1; done }",
            "(my $s (= (supply (block (emit 1) (done)))))",
        ),
        ("lazy 1..*", "(lazy (.. 1 *))"),
        ("eager @a.map(*)", "(eager (.map @a *))"),
        (
            "quietly { warn 'x' }",
            "(quietly (block (call warn \"x\")))",
        ),
        ("sink foo()", "(sink (call foo))"),
        ("once { say 1 }", "(once (block (call say 1)))"),
        ("do();", "(call do)"),
        ("start;", "(call start)"),
    ]);
}

#[test]
fn react_whenever() {
    check_all(&[
        (
            "react {\n    whenever Supply.interval(0.5) { $led.toggle }\n    whenever $button.falling { say \"pressed\" }\n}",
            "(react (block (whenever (.interval Supply 0.5) (block (.toggle $led))) (whenever (.falling $button) (block (call say \"pressed\")))))",
        ),
        ("whenever $s -> $v { emit $v * 2 }", "(whenever $s (-> (sig $v) (emit (* $v 2))))"),
        ("whenever $s { LAST { done } QUIT { } }", "ERROR 1:29: Strange text after block (missing semicolon or comma?)"),
        ("whenever $s {\n  LAST { done }\n  QUIT { }\n}", "(whenever $s (block (LAST (block (done))) (QUIT (block))))"),
        ("whenever Promise.in(1) { done }", "(whenever (.in Promise 1) (block (done)))"),
    ]);
}

#[test]
fn control() {
    check_all(&[
        ("return", "(return)"),
        ("return;", "(return)"),
        ("return 1", "(return 1)"),
        ("return 1, 2", "(return (list 1 2))"),
        ("return(1)", "(return 1)"),
        ("return $x + 1", "(return (+ $x 1))"),
        ("return a => 1", "(return (=> \"a\" 1))"),
        ("$x or return", "(or $x (return))"),
        ("$x // return 5", "(// $x (return 5))"),
        ("take $_", "(take $_)"),
        ("take 1, 2", "(take (list 1 2))"),
        ("emit $x", "(emit $x)"),
        ("done", "(done)"),
        ("die 'x' unless $ok", "(unless-mod $ok (call die \"x\"))"),
        ("fail 'x'", "(call fail \"x\")"),
        ("{ return }", "(block (return))"),
    ]);
}

#[test]
fn phasers() {
    check_all(&[
        ("BEGIN { say 1 }", "(BEGIN (block (call say 1)))"),
        ("BEGIN say 1", "(BEGIN (call say 1))"),
        ("my $t = BEGIN now", "(my $t (= (BEGIN now)))"),
        ("END { }", "(END (block))"),
        ("INIT { }", "(INIT (block))"),
        ("CHECK { }", "(CHECK (block))"),
        ("ENTER { }", "(ENTER (block))"),
        ("LEAVE { say 'bye' }", "(LEAVE (block (call say \"bye\")))"),
        ("KEEP { }", "(KEEP (block))"),
        ("UNDO { }", "(UNDO (block))"),
        ("FIRST { }", "(FIRST (block))"),
        ("NEXT { }", "(NEXT (block))"),
        ("LAST { }", "(LAST (block))"),
        ("PRE { $x > 0 }", "(PRE (block (> $x 0)))"),
        ("POST { }", "(POST (block))"),
        ("CLOSE { }", "(CLOSE (block))"),
        ("CATCH { default { .say } }", "(CATCH (block (default (block (.say _)))))"),
        ("CATCH { when X::AdHoc { } }", "(CATCH (block (when X::AdHoc (block))))"),
        ("CONTROL { }", "(CONTROL (block))"),
        (
            "try {\n  die 'x';\n  CATCH {\n    default { say .message }\n  }\n}",
            "(try (block (call die \"x\") (CATCH (block (default (block (call say (.message _))))))))",
        ),
        ("for @a { FIRST { } NEXT { } LAST { } }", "ERROR 1:20: Strange text after block (missing semicolon or comma?)"),
    ]);
}

#[test]
fn use_statements() {
    check_all(&[
        ("use Test;", "(use Test)"),
        ("use v6;", "(use v6)"),
        ("use v6.d;", "(use v6.d)"),
        ("use Board::Pins;", "(use Board::Pins)"),
        ("use Foo <a b>;", "(use Foo (words a b))"),
        ("use lib 'lib';", "(use lib \"lib\")"),
        ("need Foo;", "(need Foo)"),
        ("import Foo;", "(import Foo)"),
        ("no strict;", "(no strict)"),
        ("use Foo:ver<1.0>;", "(use Foo:ver<1.0>)"),
        (
            "use Foo::Bar:ver<1.2+>:auth<zef:alice>:api<1> :DEFAULT;",
            "(use Foo::Bar:ver<1.2+>:auth<zef:alice>:api<1> (list (=> \"DEFAULT\" True)))",
        ),
        ("need Foo:from<Perl5>;", "(need Foo:from<Perl5>)"),
        ("use M :a :b;", "(use M (list (=> \"a\" True) (=> \"b\" True)))"),
        ("use M :a, :!b;", "(use M (list (=> \"a\" True) (=> \"b\" False)))"),
        ("use M ();", "(use M (list))"),
        ("use Foo:ver(1);", "(use Foo:ver(?))"),
        ("{ use Test; }", "(block (use Test))"),
    ]);
}

#[test]
fn bare_blocks() {
    check_all(&[
        ("{ say 1 }", "(block (call say 1))"),
        ("{ }", "(block)"),
        ("{ a => 1 }", "(block (=> \"a\" 1))"),
        ("{ { 1 } }", "(block (block 1))"),
        (
            "{ my $x = 1; { my $x = 2 } }",
            "(block (my $x (= 1)) (block (my $x (= 2))))",
        ),
    ]);
}

/// A [`crate::UseHook`] that records the statements it sees and declares
/// a term and an operator for `use Ops`.
struct Recorder {
    seen: Vec<String>,
}

impl crate::UseHook for Recorder {
    fn used(
        &mut self,
        u: &crate::ast::UseStmt,
        span: crate::ast::Span,
    ) -> Result<crate::UseDecls, String> {
        let mut s = std::format!("{}@{}:{}", u.module, span.line, span.col);
        for a in &u.adverbs {
            s.push_str(&std::format!(" {}={:?}", a.name, a.value.as_deref()));
        }
        self.seen.push(s);
        match &*u.module {
            "Ops" => {
                // `sub infix:<+++> is tighter(&infix:<*>)` and `constant answer`.
                let unit = crate::parse("sub infix:<+++>($a, $b) is tighter(&infix:<*>) { }")
                    .map_err(|e| e.message)?;
                let crate::ast::StmtKind::Expr(e) = &unit.stmts[0].kind else {
                    unreachable!()
                };
                let crate::ast::ExprKind::Routine(r) = &e.kind else {
                    unreachable!()
                };
                Ok(crate::UseDecls {
                    terms: alloc::vec![String::from("answer")],
                    operators: alloc::vec![(String::from("infix:<+++>"), r.traits.clone())],
                })
            }
            "Bad" => Err(String::from("Could not find Bad in:\n    lib")),
            _ => Ok(crate::UseDecls::default()),
        }
    }
}

#[test]
fn use_hook_declares_terms_and_operators() {
    let mut hook = Recorder { seen: Vec::new() };
    let mut ctx = crate::ParseContext::new();
    let src = "say 1;\nuse Ops:ver<1+>;\nsay answer + 1;\nsay 2 +++ 3 * 4;\n{ need Foo::Bar }\n";
    let u = ctx.parse_with_hook(src, &mut hook).expect("parses");
    assert_eq!(
        hook.seen,
        ["Ops@2:1 ver=Some(\"1+\")", "Foo::Bar@5:3"],
        "the hook sees each statement once, with its position and adverbs"
    );
    let dump = dump_unit(&u);
    // `answer + 1` is an addition, not `answer(+1)`; `+++` binds tighter
    // than `*`.
    assert!(dump.contains("(call say (+ answer 1))"), "{dump}");
    assert!(dump.contains("(call say (* (+++ 2 3) 4))"), "{dump}");
    // Without the hook the same text parses `answer` as a listop call.
    let plain = d("say answer + 1;");
    assert!(!plain.contains("(+ answer 1)"), "{plain}");
}

#[test]
fn use_hook_error_stops_the_parse_at_the_statement() {
    let mut hook = Recorder { seen: Vec::new() };
    let mut ctx = crate::ParseContext::new();
    let e = match ctx.parse_with_hook("say 1;\n  use Bad;\nsay 2", &mut hook) {
        Ok(_) => panic!("parse should fail"),
        Err(e) => e,
    };
    assert_eq!(e.message, "Could not find Bad in:\n    lib");
    assert_eq!((e.span.line, e.span.col), (2, 3));
    assert!(!e.is_incomplete());
    // A failed parse leaves the context unchanged.
    assert!(!ctx.is_term("answer"));
    // REPL entry point: the hook is called for complete input only once.
    let mut hook = Recorder { seen: Vec::new() };
    match ctx.parse_repl_with_hook("use Ops; say answer", &mut hook) {
        crate::ReplParse::Complete(_) => {}
        _ => panic!("complete"),
    }
    assert!(ctx.is_term("answer"), "declared terms persist in the context");
}

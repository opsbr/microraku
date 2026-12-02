//! Strings, escapes, interpolation, word lists, q-forms and heredocs.

use super::*;

#[test]
fn single_quotes() {
    check_all(&[
        ("'abc'", "\"abc\""),
        ("''", "\"\""),
        ("'it\\'s'", "\"it's\""),
        ("'back\\\\slash'", "\"back\\\\slash\""),
        ("'no \\n escape'", "\"no \\\\n escape\""),
        ("'$x @a {1}'", "\"$x @a {1}\""),
        ("q{a {nested} b}", "\"a {nested} b\""),
        ("q[x]", "\"x\""),
        ("q<x>", "\"x\""),
        ("q/x/", "\"x\""),
        ("q!x!", "\"x\""),
        ("q|a\\|b|", "\"a|b\""),
        ("‘curly’", "\"curly\""),
        ("Q[raw \\n $x]", "\"raw \\\\n $x\""),
        ("「raw $x」", "\"raw $x\""),
        ("'multi\nline'", "\"multi\\nline\""),
    ]);
}

#[test]
fn double_quotes_and_escapes() {
    check_all(&[
        ("\"abc\"", "\"abc\""),
        ("\"\"", "\"\""),
        ("\"a\\nb\\tc\"", "\"a\\nb\\tc\""),
        ("\"\\r\\0\\e\"", "\"\\r\\0\\e\""),
        ("\"\\\"q\\\"\"", "\"\\\"q\\\"\""),
        ("\"\\\\\"", "\"\\\\\""),
        ("\"\\$x \\@a \\{ \\}\"", "\"$x @a { }\""),
        ("\"\\x41\"", "\"A\""),
        ("\"\\x[41]\"", "\"A\""),
        ("\"\\x[41,42, 43]\"", "\"ABC\""),
        ("\"\\x[263A]\"", "\"☺\""),
        ("\"\\o101\"", "\"A\""),
        ("\"\\o[101]\"", "\"A\""),
        ("\"\\c[65]\"", "\"A\""),
        ("\"\\c[LF]\"", "\"\\n\""),
        ("\"\\c[SPACE, 65]\"", "\" A\""),
        ("\"\\c[LINE FEED]\"", "\"\\n\""),
        ("“smart $x”", "(interp \"smart \" $x)"),
        ("qq{a $x}", "(interp \"a \" $x)"),
        ("qq[$x]", "(interp $x)"),
        ("qq/a\\/b/", "\"a/b\""),
    ]);
    err("\"\\q\"", "Unrecognized backslash sequence");
    err("\"\\c[NOPE]\"", "Unknown character name");
}

#[test]
fn interpolation() {
    check_all(&[
        ("\"$x\"", "(interp $x)"),
        ("\"a $x b\"", "(interp \"a \" $x \" b\")"),
        ("\"$x$y\"", "(interp $x $y)"),
        ("\"$!attr\"", "(interp $!attr)"),
        ("\"$.attr\"", "(interp $.attr)"),
        ("\"$*PID\"", "(interp $*PID)"),
        ("\"$^a\"", "(interp $^a)"),
        ("\"$0 and $1\"", "(interp $0 \" and \" $1)"),
        ("\"$<name>\"", "(interp $<name>)"),
        ("\"$/\"", "(interp $/)"),
        ("\"error: $!\"", "(interp \"error: \" $!)"),
        ("\"$x[0]\"", "(interp ([] $x 0))"),
        ("\"$x[0][1]\"", "(interp ([] ([] $x 0) 1))"),
        ("\"$h{'k'}\"", "(interp ({} $h \"k\"))"),
        ("\"$h<k>\"", "(interp ({} $h (words k)))"),
        ("\"$h<k><j>\"", "(interp ({} ({} $h (words k)) (words j)))"),
        ("\"$x.foo()\"", "(interp (.foo $x))"),
        ("\"$x.foo(1, 2)\"", "(interp (.foo $x 1 2))"),
        ("\"$x.foo\"", "(interp $x \".foo\")"),
        ("\"$x.foo.bar()\"", "(interp $x \".foo.bar()\")"),
        ("\"$x.foo().bar()\"", "(interp (.bar (.foo $x)))"),
        ("\"$x.^name()\"", "(interp (.^name $x))"),
        ("\"$x.\"", "(interp $x \".\")"),
        ("\"$x's\"", "(interp $x's)"),
        ("\"@a[]\"", "(interp ([] @a))"),
        ("\"@a[0]\"", "(interp ([] @a 0))"),
        ("\"@a.join(',')\"", "(interp (.join @a \",\"))"),
        ("\"@a\"", "\"@a\""),
        ("\"user@example.com\"", "\"user@example.com\""),
        ("\"%h{}\"", "(interp ({} %h))"),
        ("\"%h<a>\"", "(interp ({} %h (words a)))"),
        ("\"%h\"", "\"%h\""),
        ("\"50%\"", "\"50%\""),
        ("\"&f(1)\"", "(interp (callexpr &f 1))"),
        ("\"&f\"", "\"&f\""),
        ("\"a & b\"", "\"a & b\""),
        ("\"$ 5\"", "\"$ 5\""),
        ("\"cost: $\"", "\"cost: $\""),
        ("\"$(1 + 2)\"", "(interp (ctx$ (+ 1 2)))"),
        ("\"@(1, 2)\"", "(interp (ctx@ (list 1 2)))"),
        ("\"{1 + 2}\"", "(interp (do (block (+ 1 2))))"),
        ("\"a{$x}b\"", "(interp \"a\" (do (block $x)) \"b\")"),
        ("\"{ \"}\" }\"", "(interp (do (block \"}\")))"),
        ("\"{}\"", "(interp (do (block)))"),
        ("\"x $x<y> z\"", "(interp \"x \" ({} $x (words y)) \" z\")"),
        ("\"<$x>\"", "(interp \"<\" $x \">\")"),
        ("\"($x)\"", "(interp \"(\" $x \")\")"),
        ("\"[$x]\"", "(interp \"[\" $x \"]\")"),
        ("\"$x, $y\"", "(interp $x \", \" $y)"),
        ("\"$x-y\"", "(interp $x-y)"),
        ("\"$x -y\"", "(interp $x \" -y\")"),
        (
            "\"pressed at {now}\"",
            "(interp \"pressed at \" (do (block now)))",
        ),
        (
            "say \"Hello, $name!\"",
            "(call say (interp \"Hello, \" $name \"!\"))",
        ),
    ]);
}

#[test]
fn word_lists() {
    check_all(&[
        ("<a b c>", "(words a b c)"),
        ("<  a\n  b  >", "(words a b)"),
        ("<1 2 3>", "(words 1 2 3)"),
        ("< a\\ b >", "(words a b)"),
        ("qw<a b>", "(words a b)"),
        ("qw[a b]", "(words a b)"),
        ("qw{a b}", "(words a b)"),
        ("«a b»", "(words a b)"),
        ("«a $x b»", "(interp-words \"a \" $x \" b\")"),
        ("<<a $x>>", "(interp-words \"a \" $x)"),
        ("qqw<a $x>", "(interp-words \"a \" $x)"),
        ("q:w<a b>", "(words a b)"),
        ("my @a = <x y z>;", "(my @a (= (words x y z)))"),
    ]);
}

#[test]
fn heredocs() {
    check_all(&[
        (
            "say q:to/END/;\nhello\nEND\nsay 2",
            "(call say \"hello\\n\")\n(call say 2)",
        ),
        (
            "say q:to/END/;\n  a\n    b\n  END\n",
            "(call say \"a\\n  b\\n\")",
        ),
        (
            "say qq:to/END/;\n  Hi $name!\n  END",
            "(call say (interp \"Hi \" $name \"!\\n\"))",
        ),
        ("say q:heredoc/EOT/;\nx\nEOT", "(call say \"x\\n\")"),
        (
            "my $t = q:to/END/;\nEND\nsay 1",
            "(my $t (= \"\"))\n(call say 1)",
        ),
        (
            "foo(q:to/A/, q:to/B/);\na\nA\nb\nB\nsay 3",
            "(call foo \"a\\n\" \"b\\n\")\n(call say 3)",
        ),
        (
            "say q:to/END/ ~ 'x';\n y\nEND",
            "(call say (~ \" y\\n\" \"x\"))",
        ),
        (
            "say qq:to/END/;\n  {1 + 2}\n  END",
            "(call say (interp (do (block (+ 1 2))) \"\\n\"))",
        ),
    ]);
}

#[test]
fn quote_errors() {
    err("\"abc", "Unterminated string");
    err("'abc", "Unterminated string");
    err("q{abc", "Unterminated string");
    err("say q:to/END/;\nabc\n", "Unterminated heredoc");
    err("<a b", "Unterminated word list");
    err("q:zz/x/", "Unsupported quote adverb");
    assert_eq!(repl("\"abc"), Some(false));
    assert_eq!(repl("say q:to/END/;\nabc"), Some(false));
}

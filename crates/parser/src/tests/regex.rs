//! Regex literals and the regex AST.

use super::*;
use crate::ast::RxKind;
use crate::dump::dump_regex;
use crate::{parse_regex, RxFlags};

/// Dump a standalone pattern.
fn rx(src: &str) -> String {
    match parse_regex(src, RxFlags::default()) {
        Ok(r) => dump_regex(&r),
        Err(e) => {
            let mut s = String::from("ERROR ");
            s.push_str(&e.render());
            s
        }
    }
}

#[track_caller]
fn rx_all(cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (src, want) in cases {
        let got = rx(src);
        if got != *want {
            failures.push(std::format!(
                "  pattern:  {src:?}\n  expected: {want}\n  got:      {got}"
            ));
        }
    }
    if !failures.is_empty() {
        panic!(
            "{} of {} cases failed:\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n\n")
        );
    }
}

#[test]
fn atoms_and_literals() {
    rx_all(&[
        ("abc", "'abc'"),
        ("a b c", "'abc'"),
        ("", "(empty)"),
        ("  ", "(empty)"),
        ("'a b'", "'a b'"),
        ("\"a b\"", "'a b'"),
        ("'.' x", "'.x'"),
        (".", "."),
        ("\\.", "'.'"),
        ("\\/", "'/'"),
        ("\\ ", "' '"),
        ("\\x41", "'A'"),
        ("\\x[263A]", "'☺'"),
        ("\\c[LF]", "'\\n'"),
        ("é", "'é'"),
        ("a # comment\n b", "'ab'"),
        ("\"$x\"", "(interp (interp $x))"),
    ]);
}

#[test]
fn backslash_classes() {
    rx_all(&[
        ("\\d", "\\d"),
        ("\\D", "\\D"),
        ("\\w\\W", "(seq \\w \\W)"),
        ("\\s \\S", "(seq \\s \\S)"),
        ("\\h\\v", "(seq \\h \\v)"),
        ("\\n \\N", "(seq \\n \\N)"),
        ("\\t\\T", "(seq \\t \\T)"),
        ("\\r \\e \\f", "(seq \\r \\e \\f)"),
    ]);
    assert!(rx("\\q").contains("Unrecognized backslash sequence"));
}

#[test]
fn quantifiers() {
    rx_all(&[
        ("a*", "(* 'a')"),
        ("a+", "(+ 'a')"),
        ("a?", "(? 'a')"),
        ("ab+", "(seq 'a' (+ 'b'))"),
        ("a*?", "(*? 'a')"),
        ("a+?", "(+? 'a')"),
        ("a+!", "(+ 'a')"),
        ("a+:", "(+: 'a')"),
        ("a ** 3", "(** 3 'a')"),
        ("a**2..5", "(** 2..5 'a')"),
        ("a ** 2..*", "(** 2..* 'a')"),
        ("a ** ^3", "(** 0..2 'a')"),
        ("\\d+ % ','", "(+ \\d % ',')"),
        ("\\d+ %% ','", "(+ \\d %% ',')"),
        (
            "<item>* % [',' \\s*]",
            "(* <item> % (group (seq ',' (* \\s))))",
        ),
        ("[ab]+", "(+ (group 'ab'))"),
        ("(a)?", "(? (cap 'a'))"),
        ("a +", "(+ 'a')"),
        (".*", "(* .)"),
    ]);
}

#[test]
fn alternation_and_grouping() {
    rx_all(&[
        ("a | b", "(| 'a' 'b')"),
        ("a || b", "(|| 'a' 'b')"),
        ("| a | b", "(| 'a' 'b')"),
        ("|| a || b", "(|| 'a' 'b')"),
        ("a | b || c", "(|| (| 'a' 'b') 'c')"),
        ("a & b", "(& 'a' 'b')"),
        ("a && b", "(&& 'a' 'b')"),
        ("a | b & c", "(| 'a' (& 'b' 'c'))"),
        ("ab | cd", "(| 'ab' 'cd')"),
        ("[a | b] c", "(seq (group (| 'a' 'b')) 'c')"),
        ("(a | b) c", "(seq (cap (| 'a' 'b')) 'c')"),
        ("((a)(b))", "(cap (seq (cap 'a') (cap 'b')))"),
        ("[ [ a ] ]", "(group (group 'a'))"),
        ("[]", "(group (empty))"),
    ]);
}

#[test]
fn anchors() {
    rx_all(&[
        ("^ a $", "(seq ^ 'a' $)"),
        ("^^ a $$", "(seq ^^ 'a' $$)"),
        ("<< a >>", "(seq << 'a' >>)"),
        ("« a »", "(seq << 'a' >>)"),
        ("<|w> a <!|w>", "(seq <|w> 'a' <!|w>)"),
    ]);
}

#[test]
fn character_classes() {
    rx_all(&[
        ("<[abc]>", "(class +[a b c])"),
        ("<[a..z]>", "(class +[a..z])"),
        ("<[a..z A..Z 0..9 _]>", "(class +[a..z A..Z 0..9 _])"),
        ("<-[aeiou]>", "(class -[a e i o u])"),
        ("<+[a]>", "(class +[a])"),
        ("<[\\d _]>", "(class +[_ \\d])"),
        ("<[\\]\\\\]>", "(class +[\\] \\\\])"),
        ("<[\\n\\t]>", "(class +[\\n \\t])"),
        ("<[\\x41..\\x43]>", "(class +[A..C])"),
        ("<[a..z] - [aeiou]>", "(class +[a..z] -[a e i o u])"),
        ("<[a] + [b]>", "(class +[a] +[b])"),
        ("<alpha + [_]>", "(class +alpha +[_])"),
        ("<alpha+[_]>", "(class +alpha +[_])"),
        ("<-alpha>", "(class -alpha)"),
        ("<:L>", "(class +:L)"),
        ("<:Lu + :Ll>", "(class +:Lu +:Ll)"),
        ("<:!L>", "(class +:!L)"),
        ("<-:N>", "(class -:N)"),
        ("<[a..z]>+", "(+ (class +[a..z]))"),
    ]);
}

#[test]
fn subrules_and_assertions() {
    rx_all(&[
        ("<foo>", "<foo>"),
        ("<.ws>", "<.ws>"),
        ("<&lex>", "<&lex>"),
        ("<Foo::bar>", "<Foo::bar>"),
        ("<sym>", "<sym>"),
        ("<foo(1, 'x')>", "<foo(1 \"x\")>"),
        ("<foo=bar>", "<foo=bar>"),
        ("<foo=.bar>", "<foo=bar>"),
        ("<digits=[0..9]>", "(= digits (class +[0..9]))"),
        ("<?before \\d>", "<?before \\d>"),
        ("<!before x>", "<!before 'x'>"),
        ("<?after a b>", "<?after 'ab'>"),
        ("<?alpha>", "<?alpha>"),
        ("<!alpha>", "<!alpha>"),
        ("<before a>", "<before 'a'>"),
        ("<?[a]>", "<?before (class +[a])>"),
        ("<![a]>", "<!before (class +[a])>"),
        ("<?>", "<?>"),
        ("<!>", "<!>"),
        ("<?{ $x > 1 }>", "(<?{}> (block (> $x 1)))"),
        ("<!{ $x }>", "(<!{}> (block $x))"),
        ("<$re>", "(interp-rx $re)"),
        ("<@alts>", "(interp-rx @alts)"),
        ("<{ $x }>", "(interp-rx (do (block $x)))"),
        ("<'lit'>", "'lit'"),
        ("<~~>", "<.~~>"),
        ("a <( b )> c", "(seq 'a' <( 'b' )> 'c')"),
    ]);
}

#[test]
fn captures_variables_and_code() {
    rx_all(&[
        ("(\\d+)", "(cap (+ \\d))"),
        ("$<num>=\\d+", "(= num (+ \\d))"),
        ("$<num> = [\\d+]", "(= num (group (+ \\d)))"),
        ("$<pair>=(\\w+)", "(= pair (cap (+ \\w)))"),
        ("(a) $0", "(seq (cap 'a') $0)"),
        ("$<x>=a $<x>", "(seq (= x 'a') $<x>)"),
        ("$var", "(interp $var)"),
        ("$var+", "(+ (interp $var))"),
        ("@alts", "(interp @alts)"),
        ("$!attr", "(interp $!attr)"),
        ("a { say 1 } b", "(seq 'a' (code (block (call say 1))) 'b')"),
        (":my $x = 1; a", "(seq (decl (my $x (= 1))) 'a')"),
        ("'(' ~ ')' <expr>", "(seq '(' <expr> ')')"),
        ("a $", "(seq 'a' $)"),
    ]);
}

#[test]
fn modifiers() {
    rx_all(&[
        (":i abc", "'abc'i"),
        ("a :i b", "(seq 'a' 'b'i)"),
        (":i [a] b", "(seq (group 'a'i) 'b'i)"),
        ("[:i a] b", "(seq (group 'a'i) 'b')"),
        (":i <[a]>", "(class +[a] :i)"),
        (":s a b", "(seq 'a' <.ws> 'b')"),
        (":sigspace a b ", "(seq 'a' <.ws> 'b' <.ws>)"),
        (":s a+ b", "(seq (+ 'a') <.ws> 'b')"),
        (":r a+", "(+: 'a')"),
        (":r a+!", "(+ 'a')"),
        (":r a+?", "(+? 'a')"),
        (":!i a", "'a'"),
        (":ignorecase a", "'a'i"),
    ]);
    assert!(rx(":zz a").contains("Unsupported regex modifier"));
}

#[test]
fn regex_literals() {
    check_all(&[
        ("/abc/", "(rx 'abc')"),
        ("rx/abc/", "(rx 'abc')"),
        ("rx{abc}", "(rx 'abc')"),
        ("rx[a [b]]", "(rx (seq 'a' (group 'b')))"),
        ("rx:i/abc/", "(rx (:i True) 'abc'i)"),
        ("rx:s/a b/", "(rx (:s True) (seq 'a' <.ws> 'b'))"),
        ("m/abc/", "(m 'abc')"),
        ("m:g/a/", "(m (:g True) 'a')"),
        ("m:i:g/a/", "(m (:i True) (:g True) 'a'i)"),
        ("m{a}", "(m 'a')"),
        ("s/a/b/", "(s 'a' \"b\")"),
        ("s:g/a/b/", "(s (:g True) 'a' \"b\")"),
        ("s/(\\w)/$0$0/", "(s (cap \\w) (interp $0 $0))"),
        ("s/a/{ 1 + 1 }/", "(s 'a' (interp (do (block (+ 1 1)))))"),
        ("s{a}{b}", "(s 'a' \"b\")"),
        ("s{a} = 'b' ~ 'c'", "(s 'a' (~ \"b\" \"c\"))"),
        ("s[a] = 1", "(s 'a' 1)"),
        ("S/a/b/", "(S 'a' \"b\")"),
        ("s/a//", "(s 'a' \"\")"),
        ("$x ~~ /\\d+/", "(~~ $x (rx (+ \\d)))"),
        ("$x ~~ s/a/b/", "(~~ $x (s 'a' \"b\"))"),
        ("$x ~~ m:g/a/", "(~~ $x (m (:g True) 'a'))"),
        (
            "when /^ \\d+ $/ { }",
            "(when (rx (seq ^ (+ \\d) $)) (block))",
        ),
        ("grep /a/, @a", "(call grep (rx 'a') @a)"),
        ("split /','/, $s", "(call split (rx ',') $s)"),
        ("$s.match(/a/)", "(.match $s (rx 'a'))"),
        ("@a.grep(/x/)", "(.grep @a (rx 'x'))"),
        (
            "my $r = rx/ <[a..z]>+ /;",
            "(my $r (= (rx (+ (class +[a..z])))))",
        ),
        ("$x / 2", "(/ $x 2)"),
        ("$x /2/ 3", "(/ (/ $x 2) 3)"),
        ("m", "(call m)"),
        ("s(1)", "(call s 1)"),
        (
            "my %h = s => 1, m => 2;",
            "(my %h (= (list (=> \"s\" 1) (=> \"m\" 2))))",
        ),
    ]);
}

#[test]
fn regex_errors() {
    err("/abc", "Unterminated regex");
    err("/ a ! /", "Unrecognized regex metacharacter '!'");
    err("/ (a /", "Expected ')' to close capture group");
    err("/ (a", "Unterminated regex");
    err("/ [a /", "Expected ']' to close group");
    err("/ <foo /", "Expected '>' to close subrule");
    err("/ <[a /", "Unterminated character class");
    err("/ a ** /", "repetition count");
    err("/ : /", "Backtracking control");
    assert_eq!(repl("/abc"), Some(false));
    assert!(rx("a )").contains("Unexpected ')' in regex"));
}

#[test]
fn regex_ast_shape() {
    let r = parse_regex(
        "a+",
        RxFlags {
            ratchet: true,
            ..RxFlags::default()
        },
    )
    .unwrap();
    assert!(r.ratchet);
    match r.node.kind {
        RxKind::Quant(q) => {
            assert_eq!(q.min, 1);
            assert_eq!(q.max, None);
            assert_eq!(q.greed, crate::ast::Greed::Possessive);
        }
        _ => panic!("expected a quantifier"),
    }
    let r = parse_regex(
        "abc",
        RxFlags {
            sigspace: true,
            ..RxFlags::default()
        },
    )
    .unwrap();
    assert_eq!(dump_regex(&r), "'abc'");
}

#[test]
fn quantifier_backtracking_after_count() {
    check_all(&[
        ("/\\d**?2..5/", "(rx (** 2..5? \\d))"),
        ("/\\d**!2..5/", "(rx (** 2..5 \\d))"),
        ("/\\d**:2/", "(rx (** 2: \\d))"),
        ("/\\d ** ? 2/", "(rx (** 2? \\d))"),
    ]);
}

#[test]
fn regex_node_spans() {
    use crate::ast::{RxKind, RxNode};
    fn walk<'a>(n: &'a RxNode, out: &mut Vec<&'a RxNode>) {
        out.push(n);
        match &n.kind {
            RxKind::Seq(v)
            | RxKind::Alt(v)
            | RxKind::AltSeq(v)
            | RxKind::Conj(v)
            | RxKind::ConjSeq(v) => v.iter().for_each(|c| walk(c, out)),
            RxKind::Group(c) | RxKind::Capture(c) => walk(c, out),
            RxKind::Named { node, .. } => walk(node, out),
            RxKind::Quant(q) => {
                walk(&q.atom, out);
                if let Some(s) = &q.sep {
                    walk(s, out);
                }
            }
            _ => {}
        }
    }
    let src = "ab+ [c | $<x>=<foo>]\n  <bar> \\d";
    let r = parse_regex(src, RxFlags::default()).unwrap();
    let mut nodes = Vec::new();
    walk(&r.node, &mut nodes);
    let text = |n: &RxNode| &src[n.span.start as usize..n.span.end as usize];
    let find = |want: &str| {
        nodes
            .iter()
            .find(|n| text(n) == want)
            .unwrap_or_else(|| panic!("no node spans {want:?}"))
    };
    assert_eq!(text(&r.node), src.trim_end());
    find("b+");
    find("[c | $<x>=<foo>]");
    find("c");
    find("$<x>=<foo>");
    find("<foo>");
    let bar = find("<bar>");
    assert_eq!((bar.span.line, bar.span.col), (2, 3));
    let d = find("\\d");
    assert_eq!((d.span.line, d.span.col), (2, 9));
    // `a` and `b+` are separate (the quantifier binds to `b` only)
    find("a");
    // sigspace `<.ws>` spans the whitespace it stands for
    let r = parse_regex(
        "a  b",
        RxFlags {
            sigspace: true,
            ..RxFlags::default()
        },
    )
    .unwrap();
    let RxKind::Seq(items) = &r.node.kind else {
        panic!("expected a sequence")
    };
    assert_eq!((items[1].span.start, items[1].span.end), (1, 3));
}

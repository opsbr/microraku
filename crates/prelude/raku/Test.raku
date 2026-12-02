# microraku's Test module: TAP output compatible with Rakudo's Test.
#
#   use Test;
#   plan 3;
#   ok 1 == 1, 'ones';
#   is 1 + 1, 2, 'addition';
#   is-deeply [1, 2], [1, 2], 'arrays';
#   done-testing;
#
# Subtests are indented by four spaces per level; failure diagnostics go to
# standard error as `# ...` lines.

unit module Test;

my $planned = -1;
my $tests-run = 0;
my $tests-failed = 0;
my $todo-upto = 0;
my $todo-reason = '';
my $indent = '';
my @saved;
my $summary-done = False;

sub _emit($line) { say $indent ~ $line }

sub _diag($msg) {
    for $msg.Str.lines -> $l { note $indent ~ '# ' ~ $l }
}

sub _proclaim($cond, $desc) {
    $tests-run++;
    my $ok = ?$cond;
    my $d = $desc.defined ?? $desc.Str !! '';
    my $line = ($ok ?? 'ok ' !! 'not ok ') ~ $tests-run;
    $line ~= ' - ' ~ $d.subst('#', '\\#', :g) if $d ne '';
    if $tests-run <= $todo-upto {
        $line ~= ' # TODO ' ~ $todo-reason;
    } elsif !$ok {
        $tests-failed++;
    }
    _emit($line);
    unless $ok {
        _diag($d ne '' ?? "Failed test '$d'" !! 'Failed test');
    }
    $ok
}

sub _show($v) {
    $v.defined ?? "'" ~ $v.Str ~ "'" !! '(' ~ $v.^name ~ ')'
}

sub plan($n) is export {
    $planned = $n;
    _emit("1..$n");
}

sub done-testing() is export {
    if $planned < 0 {
        _emit("1..$tests-run");
        $planned = $tests-run;
    }
    if $tests-failed && $indent eq '' {
        _diag("You failed $tests-failed test{$tests-failed == 1 ?? '' !! 's'} of $tests-run");
        $summary-done = True;
    }
    $tests-failed == 0
}

# At program end (like Rakudo's Test): report a plan mismatch or failures
# and exit with 255 or the number of failed tests (at most 254).
END {
    if $indent eq '' {
        if $planned >= 0 && $tests-run != $planned {
            _diag("You planned $planned test{$planned == 1 ?? '' !! 's'}, but ran $tests-run");
            exit 255;
        }
        if $tests-failed {
            if $planned >= 0 && !$summary-done {
                _diag("You failed $tests-failed test{$tests-failed == 1 ?? '' !! 's'} of $tests-run");
            }
            exit($tests-failed min 254);
        }
    }
}

sub ok($cond, $desc = '') is export { _proclaim($cond, $desc) }
sub nok($cond, $desc = '') is export { _proclaim(!$cond, $desc) }
sub pass($desc = '') is export { _proclaim(True, $desc) }
sub flunk($desc = '') is export { _proclaim(False, $desc) }

sub is($got, $expected, $desc = '') is export {
    my $ok;
    if $got.defined && $expected.defined {
        $ok = $got eq $expected;
    } elsif !$got.defined && !$expected.defined {
        $ok = $got.WHAT === $expected.WHAT;
    } else {
        $ok = False;
    }
    my $r = _proclaim($ok, $desc);
    unless $ok {
        _diag('expected: ' ~ _show($expected));
        _diag('     got: ' ~ _show($got));
    }
    $r
}

sub isnt($got, $expected, $desc = '') is export {
    my $same;
    if $got.defined && $expected.defined {
        $same = $got eq $expected;
    } else {
        $same = !$got.defined && !$expected.defined && $got.WHAT === $expected.WHAT;
    }
    my $r = _proclaim(!$same, $desc);
    unless $r {
        _diag('twice: ' ~ _show($got));
    }
    $r
}

sub _deseq($v) { $v ~~ Seq ?? $v.List !! $v }

sub is-deeply($got, $expected, $desc = '') is export {
    my $g = _deseq($got);
    my $e = _deseq($expected);
    my $ok = $g eqv $e;
    my $r = _proclaim($ok, $desc);
    unless $ok {
        _diag('expected: ' ~ $e.raku);
        _diag('     got: ' ~ $g.raku);
    }
    $r
}

sub _cmp-op($op) {
    my %ops =
        '==' => &[==], '!=' => &[!=], '<' => &[<], '<=' => &[<=],
        '>' => &[>], '>=' => &[>=], 'eq' => &[eq], 'ne' => &[ne],
        'lt' => &[lt], 'le' => &[le], 'gt' => &[gt], 'ge' => &[ge],
        '~~' => &[~~], 'eqv' => &[eqv], '===' => &[===];
    %ops{$op}
}

sub cmp-ok($got, $op, $expected, $desc = '') is export {
    my $f = $op ~~ Callable ?? $op !! _cmp-op($op);
    my $ok = $f.defined ?? ?$f($got, $expected) !! False;
    my $r = _proclaim($ok, $desc);
    unless $ok {
        _diag('expected: ' ~ _show($expected));
        _diag(' matcher: ' ~ $op.Str);
        _diag('     got: ' ~ _show($got));
    }
    $r
}

sub is-approx($got, $expected, $desc = '') is export {
    my $ok = abs($got - $expected) <= 1e-5 * (1 max abs($expected));
    my $r = _proclaim($ok, $desc);
    unless $ok {
        _diag('expected approximately: ' ~ $expected.Str);
        _diag('                   got: ' ~ $got.Str);
    }
    $r
}

sub isa-ok($obj, $type, $desc = '') is export {
    my $name = $type ~~ Str ?? $type !! $type.^name;
    _proclaim($obj.isa($type), $desc ne '' ?? $desc !! "The object is-a '$name'")
}

sub can-ok($obj, $method, $desc = '') is export {
    _proclaim($obj.can($method), $desc ne '' ?? $desc !! "The object can '$method'")
}

sub does-ok($obj, $role, $desc = '') is export {
    _proclaim($obj ~~ $role, $desc ne '' ?? $desc !! "The object does role '{$role.^name}'")
}

sub like($got, $expected, $desc = '') is export {
    my $ok = $expected ~~ Str ?? $got.Str.contains($expected) !! ?($got ~~ $expected);
    _proclaim($ok, $desc)
}

sub unlike($got, $expected, $desc = '') is export {
    my $ok = $expected ~~ Str ?? !$got.Str.contains($expected) !! !($got ~~ $expected);
    _proclaim($ok, $desc)
}

sub dies-ok($code, $desc = '') is export {
    my $died = True;
    try {
        $code();
        $died = False;
    }
    _proclaim($died, $desc)
}

sub lives-ok($code, $desc = '') is export {
    my $lived = False;
    my $err;
    try {
        $code();
        $lived = True;
    }
    $err = $! unless $lived;
    my $r = _proclaim($lived, $desc);
    _diag('Error: ' ~ $err.message) unless $lived;
    $r
}

sub throws-like($code, $type, $desc = '', *%matcher) is export {
    my $d = $desc ne '' ?? $desc !! "did we throws-like {$type.^name}?";
    subtest $d => {
        plan 2 + %matcher.elems;
        my $died = True;
        try {
            $code();
            $died = False;
        }
        my $exc = $!;
        ok $died, 'code dies';
        if $died {
            ok $exc ~~ $type, "right exception type ({$type.^name})";
            for %matcher.keys.sort -> $k {
                my $want = %matcher{$k};
                my $got = __call-method($exc, $k);
                my $m = $want ~~ Callable ?? ?$want($got) !! ?($got ~~ $want);
                ok $m, ".$k matches {$want.Str}";
                unless $m { _diag("Expected: {$want.Str}\nGot: {$got.Str}") }
            }
        } else {
            skip 'code did not die', 1 + %matcher.elems;
        }
    }
}

sub fails-like($code, $type, $desc = '', *%matcher) is export {
    throws-like({ my $r = $code(); $r.exception.throw if $r ~~ Failure; $r }, $type, $desc, |%matcher)
}

sub subtest(*@args) is export {
    my $desc = '';
    my $code;
    for @args -> $a {
        if $a ~~ Pair { $desc = $a.key; $code = $a.value }
        elsif $a ~~ Callable { $code = $a }
        else { $desc = $a }
    }
    _emit("# Subtest: $desc");
    @saved.push([$planned, $tests-run, $tests-failed, $todo-upto, $todo-reason, $indent]);
    $planned = -1;
    $tests-run = 0;
    $tests-failed = 0;
    $todo-upto = 0;
    $todo-reason = '';
    $indent = $indent ~ '    ';
    $code();
    done-testing() if $planned < 0;
    my $ok = $tests-failed == 0 && $planned == $tests-run;
    my @s = @saved.pop.list;
    $planned = @s[0];
    $tests-run = @s[1];
    $tests-failed = @s[2];
    $todo-upto = @s[3];
    $todo-reason = @s[4];
    $indent = @s[5];
    _proclaim($ok, $desc)
}

sub diag($msg) is export { _diag($msg) }

sub skip($reason = '', $count = 1) is export {
    for ^$count {
        $tests-run++;
        _emit("ok $tests-run - # SKIP $reason");
    }
}

sub skip-rest($reason = '') is export {
    skip($reason, $planned - $tests-run) if $planned > $tests-run;
}

sub todo($reason, $count = 1) is export {
    $todo-upto = $tests-run + $count;
    $todo-reason = $reason;
}

sub bail-out($reason = '') is export {
    _emit("Bail out! $reason");
    exit 255;
}

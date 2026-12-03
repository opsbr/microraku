# requires: gc-free 88000
# gather/take: lazy Seqs produced by a coroutine (ADR 0008).
use Test;
plan 62;

# ---- basics ---------------------------------------------------------------------
my @a = gather { take 1; take 2; take 3 };
is-deeply @a, [1, 2, 3], 'list assignment reifies a gather';
is (gather { take 'x' }).WHAT.^name, 'Seq', 'a gather is a Seq';
is (gather { }).elems, 0, 'an empty gather';
is-deeply (gather for 1..5 { take $_ * 2 }).List, (2, 4, 6, 8, 10), 'gather as a statement prefix on for';
my @b = gather for ^5 { take $_ * 2 };
is-deeply @b, [0, 2, 4, 6, 8], 'gather for in list assignment';
is (gather { take 1, 2; take 3 }).elems, 2, 'take of a list takes one element';
is (gather { take |(1, 2); take 3 }).elems, 2, 'take |@x takes a List, as in Rakudo';
is (gather { my $r = take 5; take $r + 1 }).List, (5, 6), 'take returns its argument';
is (gather { take 1 if False; take 2 unless False }).List, (2,), 'take with statement modifiers';

# ---- laziness -------------------------------------------------------------------
my @log;
my $s = gather { @log.push('a'); take 1; @log.push('b'); take 2; @log.push('c') };
is @log.elems, 0, 'the body does not run until an element is needed';
is $s[0], 1, 'first element';
is @log.join, 'a', 'the body ran only up to the first take';
is $s[1], 2, 'second element';
is @log.join, 'ab', 'and on to the second take';
is $s.elems, 2, '.elems reifies the rest';
is @log.join, 'abc', 'the body finished';
is $s[0], 1, 'reified elements are cached';

my @order;
my $g = gather { for 1..3 { @order.push("g$_"); take $_ } };
for $g.list -> $x { @order.push("f$x") }
is @order.join(' '), 'g1 f1 g2 f2 g3 f3', 'a for loop pulls one element at a time';

my @mo;
my $src = gather { for 1..2 { @mo.push("g$_"); take $_ } };
for $src.map({ @mo.push("m$_"); $_ * 10 }) -> $x { @mo.push("f$x") }
is @mo.join(' '), 'g1 m1 f10 g2 m2 f20', '.map over a gather is lazy too';

# ---- infinite gathers -----------------------------------------------------------
my $evens = gather { my $i = 0; loop { take $i; $i += 2 } };
is-deeply $evens[^5].List, (0, 2, 4, 6, 8), 'slice of an infinite gather';
is $evens[10], 20, 'index into an infinite gather';
is-deeply $evens.head(3).List, (0, 2, 4), '.head';
is $evens.first(* > 15), 16, '.first';
is-deeply $evens.map(* + 1).head(3).List, (1, 3, 5), '.map(...).head';
is-deeply $evens.grep(* %% 3).head(3).List, (0, 6, 12), '.grep(...).head';
my $n = 0;
for $evens.list -> $x { last if $x > 6; $n++ }
is $n, 4, 'for with last over an infinite gather';
ok so (gather loop { take 1 }), 'truthiness needs one element only';
is (gather loop { take 1 }).gist.chars, 205, '.gist shows 100 elements and ...';

sub primes() {
    gather for 2..* -> $p {
        take $p if (2..$p.sqrt.Int).grep($p %% *).elems == 0;
    }
}
is-deeply primes()[^8].List, (2, 3, 5, 7, 11, 13, 17, 19), 'primes';

# ---- dynamic scope ----------------------------------------------------------------
sub helper($x) { take $x * 100 }
is-deeply (gather { helper(1); helper(2) }).List, (100, 200), 'take in a sub called from the gather';
sub rec($k) { if $k > 0 { take $k; rec($k - 1) } }
is (gather rec(3)).List, (3, 2, 1), 'take from recursive calls';
is (gather { take 1; my @inner = gather { take 'a'; take 'b' }; take @inner.elems; take 3 }).List,
    (1, 2, 3), 'take goes to the innermost gather';
my $outer = gather { for (gather { take 1; take 2 }) -> $x { take $x * 10 } };
is $outer.List, (10, 20), 'a gather consuming another one';
sub deep($k) { $k == 0 ?? 0 !! 1 + deep($k - 1) }
is (gather { take deep(3000) }).List, (3000,), 'deep recursion inside a generator';

# ---- topic ----------------------------------------------------------------------------
my @tops;
for 1..2 {
    my $seq = gather { take $_ * 10 };
    @tops.push($seq[0]);
    @tops.push($_);
}
is @tops.join(','), '10,1,20,2', '$_ inside and outside a gather';
given 'outer' {
    my $t = gather { for <x y> { take $_ } };
    is $t.List, <x y>, 'the gather has its own $_';
    is $_, 'outer', 'the consumer keeps its $_';
}

# ---- exceptions ----------------------------------------------------------------------------
my $bad = gather { take 1; die 'boom' };
is $bad[0], 1, 'elements before the exception';
throws-like { $bad[1] }, X::AdHoc, message => 'boom', 'an exception reaches the consumer';
my $caught = 0;
my @r = gather { take 1; die 'x'; CATCH { default { $caught++; take 'caught' } } };
is-deeply @r, [1, 'caught'], 'CATCH inside the gather body';
is $caught, 1, 'the handler ran once';
my $res = try { my @x = gather { take 1; die 'later' }; 'not reached' };
nok $res.defined, 'try around list assignment';
is $!.message, 'later', '$! is set';
throws-like { take 1 }, X::ControlFlow, message => 'take without gather', 'take outside gather';
sub thrower() { die 'from sub' }
throws-like { (gather { take 1; thrower() }).elems }, X::AdHoc, message => 'from sub',
    'exception from a sub called by the body';

# ---- abandoned generators ------------------------------------------------------------------
my $sum = 0;
for ^300 -> $i {
    my $inf = gather { my $k = $i; loop { take $k++ } };
    $sum += $inf[2];
}
is $sum, (^300).map(* + 2).sum, 'many partially consumed generators are collected';

# ---- take in callbacks reaches the consumer's gather ---------------------------------------
my $g1 = gather { take 1; take 2; take 3 };
is-deeply (gather { $g1.map({ take $_ }).eager; take 9 }).List, (1, 2, 3, 9),
    'take in a lazy .map callback';
my $g2 = gather { take 1; take 2; take 3 };
is-deeply (gather { $g2.map({ take $_ }) }).head(2).List, (1, 2),
    'a lazy .map as the last statement of a gather is sunk';
is-deeply (gather { (1..*).grep({ take $_ if $_ %% 2; $_ > 5 }).head(1).eager }).List, (2, 4, 6),
    'take in a lazy .grep test';
is-deeply (1, { take 100; $_ + 1 } ... *).head(5).List, (1, 100, 2, 100, 3),
    'take in a sequence generator block adds to the sequence (as in Rakudo)';
is-deeply (gather { ((take 7) + 1 xx *).head(2).eager }).List, (7, 7), 'take in an xx * thunk';

# ---- sink context ----------------------------------------------------------------------------
my @sunk;
gather { @sunk.push('stmt'); take 1 };
sub returns-gather { gather { @sunk.push('sub'); take 1 } }
returns-gather();
(gather { take 1; @sunk.push('paren') });
for ^2 { gather { @sunk.push("loop $_"); take $_ } }
lazy gather { @sunk.push('lazy') };
is-deeply @sunk, ['stmt', 'sub', 'paren', 'loop 0', 'loop 1', 'lazy'], 'a gather in sink context runs';
my $sum-sunk = 0;
(1..1000).lazy.map({ $sum-sunk += $_ });
is $sum-sunk, 500500, 'a lazy map in sink context runs';

# ---- take of a Slip ----------------------------------------------------------------------------
is-deeply (gather { take slip(1, 2); take 3 }).List, (1, 2, 3), 'take slip(...) flattens';
is-deeply (gather { take |(5,) }).List, (5,), 'take |@x with one element takes it';

# ---- a generator that died --------------------------------------------------------------------
my $dead = gather { take 1; die 'boom' };
throws-like { $dead[1] }, X::AdHoc, message => 'boom', 'the first read past the end throws';
throws-like { $dead[2] }, X::AdHoc, message => 'boom', 'so does the next one (not Any)';
throws-like { $dead.elems }, X::AdHoc, '.elems too';
is $dead[0], 1, 'what it took can still be read';
my $dead-map = (1..5).lazy.map({ die 'in map' if $_ == 3; $_ });
throws-like { $dead-map[4] }, X::AdHoc, message => 'in map', 'a lazy map whose callback died';
# (Rakudo's lazy map goes on after the failed element instead.)
throws-like { $dead-map[4] }, X::AdHoc, message => 'in map', 'throws again';
is $dead-map[1], 2, 'what it produced can still be read';

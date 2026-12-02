# Lazy lists: infinite sequences, lazy map/grep, .lazy/.eager, lazy Arrays
# (ADR 0008).
use Test;
plan 69;

# ---- the sequence operator without an end point ---------------------------------
my $pow = (1, 2, 4 ... *);
ok $pow.is-lazy, '1, 2, 4 ... * is lazy';
is-deeply $pow[^6].List, (1, 2, 4, 8, 16, 32), 'geometric, sliced';
is-deeply $pow.head(3).List, (1, 2, 4), '.head';
is $pow.first(* > 100), 128, '.first';
is $pow[10], 1024, 'index';
is $pow.gist, '(...)', '.gist of a lazy list';
is ~(1, 2 ... *), '...', '.Str of a lazy list';
is ~$pow, '1 2 4 8 16 32 64 128 256 512 1024 ...', '.Str shows what is reified';
is-deeply (1, 3 ... *).head(4).List, (1, 3, 5, 7), 'arithmetic';
is-deeply (5 ... *).head(3).List, (5, 6, 7), 'one start value counts up';
is-deeply (1, 1, * + * ... *)[^10].List, (1, 1, 2, 3, 5, 8, 13, 21, 34, 55), 'Fibonacci';
is-deeply ('a', 'b', *.succ ... *).head(4).List, <a b c d>, 'a generator of one argument';
is-deeply (1, 2 ... Inf).head(3).List, (1, 2, 3), '... Inf';
is-deeply (1, 2 ... 5).List, (1, 2, 3, 4, 5), 'finite sequences stay eager';

# ---- lazy Arrays --------------------------------------------------------------------
my @fib = 1, 1, * + * ... *;
is-deeply @fib[^8].List, (1, 1, 2, 3, 5, 8, 13, 21), 'an Array assigned a lazy sequence';
ok @fib.is-lazy, 'the Array is lazy';
is @fib[20], 10946, 'it reifies on demand';
my @nat = 1..*;
is @nat[4], 5, 'an Array assigned an infinite Range';
@fib = 1, 2, 3;
is @fib.elems, 3, 'assigning a finite list makes it eager again';
nok @fib.is-lazy, 'and not lazy';

# ---- map / grep over infinite sources ----------------------------------------------------
is-deeply (1..*).map(* * 2).head(3).List, (2, 4, 6), 'map over an infinite Range';
ok (1..*).map(* * 2).is-lazy, 'which is lazy';
is-deeply (1..*).grep(*.is-prime).head(5).List, (2, 3, 5, 7, 11), 'grep over an infinite Range';
is-deeply (1, 2 ... *).map({ $_ * $_ }).grep(* %% 2)[^3].List, (4, 16, 36), 'chains';
is-deeply (1..*).map({ |($_, -$_) }).head(4).List, (1, -1, 2, -2), 'map with slips';

# ---- .lazy / .eager / lazy / eager ---------------------------------------------------------
my $l = (1, 2, 3).lazy;
ok $l.is-lazy, '.lazy';
is-deeply $l.eager.List, (1, 2, 3), '.eager';
ok (lazy 1..3).is-lazy, 'lazy prefix';
is-deeply (eager gather { take 1; take 2 }).List, (1, 2), 'eager prefix';
nok (1, 2, 3).is-lazy, 'a List is not lazy';
nok (gather { take 1 }).is-lazy, 'a gather is not .is-lazy (but reifies lazily)';

# ---- refusing to reify infinite lists ---------------------------------------------------------
throws-like { (1, 2 ... *).elems }, X::Cannot::Lazy, message => 'Cannot .elems a lazy list',
    '.elems of an infinite sequence';
throws-like { (1, 2 ... *).sum }, X::Cannot::Lazy, '.sum of an infinite sequence';

# ---- xx with Whatever ------------------------------------------------------------------------
is-deeply (0 xx *).head(3).List, (0, 0, 0), 'x xx *';
my $count = 0;
is-deeply ((++$count) xx *).head(3).List, (1, 2, 3), 'the thunk runs once per element';

# ---- list methods on infinite lists stay lazy -------------------------------------------------
is-deeply (1, 2 ... *).batch(2).head(2).List, ((1, 2), (3, 4)), '.batch';
is-deeply (1, 2 ... *).rotor(2).head(2).List, ((1, 2), (3, 4)), '.rotor';
is-deeply (1, 2 ... *).kv.head(4).List, (0, 1, 1, 2), '.kv';
is-deeply (1..*).pairs.head(2).List, (0 => 1, 1 => 2), '.pairs';
is-deeply (1, 2 ... *).flat.head(2).List, (1, 2), '.flat';
is-deeply (1..*).map(* div 2).unique.head(3).List, (0, 1, 2), '.unique';
is-deeply (1..*).unique(:as(* % 3)).head(3).List, (1, 2, 3), '.unique(:as)';
ok (1, 2 ... *).Array.is-lazy, '.Array of a lazy list is a lazy Array';
is (1, 2 ... *).join(','), '...', '.join of a lazy list';
is-deeply (1..*).skip(2).head(2).List, (3, 4), '.skip';
is-deeply (1, 2, 3).skip.List, (2, 3), '.skip of a finite list';
ok (1, 2 ... *).kv.is-lazy, 'the results are lazy';
throws-like { (1, 2 ... *).categorize(* %% 2) }, X::Cannot::Lazy, '.categorize refuses';
throws-like { (1, 2 ... *).classify(* %% 2) }, X::Cannot::Lazy, '.classify refuses';
throws-like { (1..*).elems }, X::Cannot::Lazy, '.elems of an infinite Range';

# ---- zip stops at the shortest operand --------------------------------------------------------
is-deeply (<a b> Z=> 1..*).List, (a => 1, b => 2), 'Z=> with an infinite Range';
is-deeply ((1, 2 ... *) Z <a b>).List, ((1, 'a'), (2, 'b')), 'Z with an infinite sequence';
is-deeply ((gather loop { take 1 }) Z <a b>).List, ((1, 'a'), (1, 'b')), 'Z with an infinite gather';
ok ((1..*) Z (1..*)).is-lazy, 'Z of infinite operands is lazy';
nok (<a b> Z 1..*).is-lazy, 'Z with a finite operand is not';
my @zipped;
for <a b c> Z 1..* -> ($x, $y) { @zipped.push("$x$y") }
is-deeply @zipped, ['a1', 'b2', 'c3'], 'for over Z with an infinite Range';
ok (gather loop { take 1 })[5]:exists, ':exists reifies only up to the index';

# ---- the lazy prefix delays its expression ----------------------------------------------------
my @seen;
my @lz = lazy (1..3).map({ @seen.push($_); $_ });
is-deeply @seen, [], 'lazy EXPR does not run EXPR at once';
is @lz[0], 1, 'reading an element runs it';
is @lz.gist, '[...]', 'a lazy Array prints as [...]';

# ---- streaming: for consumes a lazy Seq without keeping its elements --------------------------
my $n = 0;
for gather { my $i = 0; loop { take $i++ } } { $n++; last if $_ >= 20000 }
is $n, 20001, 'for over an infinite gather';
my \sq = gather { take 1; take 2 };
my @got = do for sq { $_ };
is-deeply @got, [1, 2], 'for over a sigilless Seq';
throws-like { sq.elems }, X::Seq::Consumed, 'a Seq iterated by for is consumed';
my $cached = gather { take 1; take 2 };
for $cached.cache { }
is $cached.elems, 2, '.cache keeps the elements';
sub count-twice(@x) { my $c = 0; for @x { $c++ }; $c + @x.elems }
is count-twice(gather { take 1; take 2 }), 4, 'a Seq bound to @ is cached';
my \read = gather { take 1; take 2 };
is read[0], 1, 'indexing caches';
is-deeply (do for read { $_ }).List, (1, 2), 'so for iterates the cache';
is read.elems, 2, 'and the Seq can be read again';
my $ctx = gather { take 1; take 2 };
for @$ctx { }
is $ctx.elems, 2, '@$seq caches too';

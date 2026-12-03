# requires: gc-free 146000
# Big data stays on the GC heap, deep structures throw instead of
# overflowing the stack, and hostile arguments are clean exceptions (these
# used to panic or leak roots; spec-stress exercises their rooting).
use Test;

plan 22;

is (1..5000).Str.chars, 23892, 'Str of a big Int range';
my $r = 1..3000;
is "$r".words.elems, 3000, 'interpolating a big range';
is ((1..2) xx 3000).flat.elems, 6000, 'flattening many ranges';
is minmax((1..2) xx 2000).gist, '1..2', 'minmax over many ranges';
is ({ a => 1 } xx 500).flat.elems, 500, 'flattening many hashes';
is (^10000).list.elems, 10000, 'a big Int range reified on the GC heap';
is ('x' x 30000).uc.chars, 30000, 'uc of a big string';
is (('ab,') x 5000).split(',').elems, 5001, 'split of a big string';
is (^2000).map({ (2000 - $_) }).sort.head, 1, 'sort of 2000 elements';
is ('a'..'e').list.join, 'abcde', 'string range';
is (1.5..4).list.join(','), '1.5,2.5,3.5', 'Num range';

my $a = 1; $a = [$a] for ^100;
my $b = 1; $b = [$b] for ^100;
dies-ok { $a eqv $b }, 'eqv of 100-deep nesting throws (stack bound)';
dies-ok { $a cmp $b }, 'cmp of 100-deep nesting throws';
my $c = 1; $c = [$c] for ^10;
my $d = 1; $d = [$d] for ^10;
ok $c eqv $d, 'eqv of moderate nesting works';

dies-ok { 'ff'.parse-base(37) }, 'parse-base with a bad radix';
dies-ok { (-Inf).polymod(-1) }, 'polymod of -Inf';
dies-ok { 'ab' x Inf }, 'x Inf';
dies-ok { Inf.is-prime }, 'Inf.is-prime';
dies-ok { sprintf('%2000000000d', 1) }, 'a huge sprintf width';
dies-ok { (1..10).roll(1073741823) }, 'a huge roll count';
dies-ok { 'ab' x 100000000 }, 'a huge repetition';
is 27.roots(3).elems, 1, 'roots result survives GC';

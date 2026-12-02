# for loops: ranges, arrays, multiple params, hashes, destructuring.
use Test;
plan 15;

my @r;
for 1..3 { @r.push($_ * 2) }
is @r.join(','), '2,4,6', 'topic';
@r = ();
for ^3 -> $i { @r.push($i) }
is @r.join(','), '0,1,2', 'upto range';
@r = ();
for 1..6 -> $a, $b { @r.push("$a$b") }
is @r.join(' '), '12 34 56', 'two at a time';
my %h = a => 1, b => 2;
@r = ();
for %h.kv -> $k, $v { @r.push("$k=$v") }
is @r.sort.join(','), 'a=1,b=2', '.kv';
@r = ();
for %h.pairs -> $p { @r.push($p.key ~ $p.value) }
is @r.sort.join(','), 'a1,b2', '.pairs';
@r = ();
for %h.keys.sort -> $k { @r.push($k) }
is @r.join(','), 'a,b', '.keys';
@r = ();
for (1, 2), (3, 4) -> ($x, $y) { @r.push($x + $y) }
is @r.join(','), '3,7', 'destructuring';
my @a = 1, 2, 3;
for @a { $_ *= 10 }
is @a.join(','), '10,20,30', 'aliasing writes back';
@r = ();
for 'a'..'e' { @r.push($_) }
is @r.join, 'abcde', 'string range';
@r = ();
for 10...7 { @r.push($_) }
is @r.join(','), '10,9,8,7', 'descending sequence';
my @squares = do for 1..4 { $_ * $_ };
is @squares.join(','), '1,4,9,16', 'do for collects values';
@r = ();
for @a.kv -> $i, $v { @r.push("$i:$v") }
is @r.join(' '), '0:10 1:20 2:30', 'array .kv';
my $count = 0;
for () { $count++ }
is $count, 0, 'empty list';
my $item = [1, 2, 3];
$count = 0;
for $item { $count++ }
is $count, 1, 'itemized array is one item';
$count = 0;
for @$item { $count++ }
is $count, 3, 'deitemized iterates elements';

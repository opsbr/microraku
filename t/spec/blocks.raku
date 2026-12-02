# Anonymous subs, pointy blocks, placeholders, WhateverCode.
use Test;
plan 14;

my $sq = { $_ * $_ };
is $sq(9), 81, 'block with topic';
my $add = -> $a, $b { $a + $b };
is $add(2, 3), 5, 'pointy block';
my $anon = sub ($x) { $x * 3 };
is $anon(4), 12, 'anonymous sub';
is (1..4).reduce({ $^a * $^b }), 24, 'placeholders';
is { $^b - $^a }(1, 10), 9, 'placeholders sort by name';
my &inc = * + 1;
is inc(41), 42, 'WhateverCode';
is (* * 2)(21), 42, 'WhateverCode called directly';
is (1..5).map(* ** 2).join(','), '1,4,9,16,25', 'WhateverCode in map';
is (1..10).grep(* %% 3).join(','), '3,6,9', 'WhateverCode in grep';
my $two = * + *;
is $two(3, 4), 7, 'two-parameter WhateverCode';
is ('b', 'a').map(*.uc).join, 'BA', 'method WhateverCode';
is &inc.arity, 1, 'arity';
my $r = do { 1; 2; 3 };
is $r, 3, 'do block value';
my $called = 0;
{ $called++ }
is $called, 1, 'bare block runs once';

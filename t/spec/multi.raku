# Multi subs dispatched by type, arity, value and where clauses.
use Test;
plan 9;

multi describe(Int $x) { "Int $x" }
multi describe(Str $x) { "Str $x" }
multi describe(@xs) { "List of {@xs.elems}" }
multi describe($x, $y) { "Two: $x, $y" }
is describe(42), 'Int 42', 'Int candidate';
is describe('hi'), 'Str hi', 'Str candidate';
is describe([1, 2, 3]), 'List of 3', 'Positional candidate';
is describe(1, 2), 'Two: 1, 2', 'arity';
multi fact(0) { 1 }
multi fact(Int $n) { $n * fact($n - 1) }
is fact(6), 720, 'value candidate and recursion';
multi sgn(Int $n where * > 0) { 'positive' }
multi sgn(Int $n where * < 0) { 'negative' }
multi sgn(0) { 'zero' }
is (-3, 0, 5).map(&sgn).join(' '), 'negative zero positive', 'where clauses';
my $num = 1.5e0;
dies-ok { describe($num) }, 'no matching candidate';
multi greet(:$name!) { "hello $name" }
multi greet() { 'hello' }
is greet(name => 'x'), 'hello x', 'named candidate';
is greet(), 'hello', 'nullary candidate';

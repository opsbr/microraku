# Subroutines: positional, optional, default, named, slurpy, return.
use Test;
plan 22;

sub add($a, $b) { $a + $b }
is add(2, 3), 5, 'positional';
sub greet($name, $greeting = 'Hello') { "$greeting, $name!" }
is greet('Ann'), 'Hello, Ann!', 'default';
is greet('Bob', 'Hi'), 'Hi, Bob!', 'default overridden';
sub opt($x?) { $x.defined ?? 'got' !! 'none' }
is opt(), 'none', 'optional';
is opt(1), 'got', 'optional given';
sub area(:$width = 1, :$height = 1) { $width * $height }
is area(width => 3, height => 4), 12, 'named';
is area(:height(5)), 5, 'colonpair named';
is area(), 1, 'named defaults';
sub req(:$x!) { $x }
is req(x => 9), 9, 'required named';
my &req-ind = &req;
dies-ok { req-ind() }, 'missing required named dies';
sub total(*@xs) { [+] @xs }
is total(1, 2, 3, 4), 10, 'slurpy';
is total(), 0, 'empty slurpy';
my @nums = 1, 2;
is total(@nums, 3), 6, 'slurpy flattens arrays';
sub opts(*%o) { %o.keys.sort.join(',') }
is opts(a => 1, b => 2), 'a,b', 'slurpy hash';
sub early($x) { return 'neg' if $x < 0; 'non-neg' }
is early(-1), 'neg', 'return';
is early(1), 'non-neg', 'implicit return';
sub multi-ret() { return 1, 2, 3 }
is multi-ret().elems, 3, 'return a list';
sub typed(Int $n) { $n * 2 }
is typed(4), 8, 'typed parameter';
my &typed-ind = &typed;
throws-like { typed-ind('x') }, X::TypeCheck::Binding, 'type check';
my &add-ind = &add;
dies-ok { add-ind(1) }, 'too few arguments';
dies-ok { add-ind(1, 2, 3) }, 'too many arguments';
sub where-pos(Int $n where * > 0) { $n }
dies-ok { where-pos(-1) }, 'where constraint';

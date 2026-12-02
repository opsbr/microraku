# `state` in mainline blocks, constants used by subs, closures that refer
# to the variable they initialise.
use Test;

plan 14;

my @out;
for ^3 { state $s = 10; $s++; @out.push($s) }
is @out.join(','), '11,12,13', 'state in a mainline for loop';
my @w;
my $c = 0;
while True { state $i = 0; last if ++$i > 2; @w.push($i) }
is @w.join(','), '1,2', 'state in a mainline while loop';
my @arr;
for ^2 { state @seen; @seen.push($_); @arr = @seen }
is @arr.join(','), '0,1', 'state array in a mainline loop';
my @fresh = (^3).map({ my $f = { state $n = 0; ++$n }; $f() });
is @fresh.join(','), '1,1,1', 'each closure clone has its own state';
sub counter { state $k = 0; ++$k }
counter() for ^3;
is counter(), 4, 'state in a sub';

constant N = 10;
sub twice { N * 2 }
is twice(), 20, 'a constant is visible in a hoisted sub';
constant $M = 7;
sub m { $M + 1 }
is m(), 8, 'a sigilled constant in a sub';
constant %C = a => 1, b => 2;
sub cb { %C<b> }
is cb(), 2, 'a hash constant';
constant L = <x y z>;
sub ll { L.elems }
is ll(), 3, 'a list constant';

sub fact-closure {
    my &f = -> $n { $n <= 1 ?? 1 !! $n * f($n - 1) };
    f(5)
}
is fact-closure(), 120, 'a closure calling itself through its variable';
for 1 {
    my $sum = -> $n { $n ?? $n + $sum($n - 1) !! 0 };
    is $sum(4), 10, 'self-reference in a loop body';
}
sub memo-fib {
    my %memo;
    my &fib = -> $n { %memo{$n} //= $n < 2 ?? $n !! fib($n - 1) + fib($n - 2) };
    fib(30)
}
is memo-fib(), 832040, 'memoised recursion through a closure';
my &top = -> $n { $n ?? top($n - 1) + 1 !! 0 };
is top(5), 5, 'at the top level';
is (sub ($n) { $n }).(3), 3, 'anonymous sub';

# Ranges.
use Test;
plan 18;

is (1..5).list.join(','), '1,2,3,4,5', '..';
is (1^..5).list.join(','), '2,3,4,5', '^..';
is (1..^5).list.join(','), '1,2,3,4', '..^';
is (1^..^5).list.join(','), '2,3,4', '^..^';
is (^4).list.join(','), '0,1,2,3', '^n';
is (1..10).elems, 10, 'elems';
is (1..100).sum, 5050, 'sum';
is (1..5).reverse.join, '54321', 'reverse';
is (1..5).min, 1, 'min';
is (1..5).max, 5, 'max';
ok 3 ~~ 1..5, 'smartmatch inside';
nok 7 ~~ 1..5, 'smartmatch outside';
ok 2.5e0 ~~ 1..5, 'non-integer inside';
is (1..5).gist, '1..5', 'gist';
is (^5).gist, '^5', 'gist of ^n';
is ('a'..'c').list.join, 'abc', 'string range';
is (5..1).elems, 0, 'empty range';
my @a = 1..3;
is @a.elems, 3, 'assigning a range fills an array';

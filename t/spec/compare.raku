# Comparison operators.
use Test;
plan 20;

ok 3 == 3, '==';
ok 3 != 4, '!=';
ok 2 < 3, '<';
ok 3 <= 3, '<=';
ok 4 > 3, '>';
ok 4 >= 4, '>=';
is 5 <=> 3, More, '<=> More';
is 3 <=> 5, Less, '<=> Less';
is 4 <=> 4, Same, '<=> Same';
is 1 cmp 2, Less, 'cmp numbers';
is 'a' cmp 'b', Less, 'cmp strings';
is (1, 2) cmp (1, 3), Less, 'cmp lists';
ok 1 === 1, '=== value types';
nok 1 === 1e0, '=== different types';
ok [1, 2] eqv [1, 2], 'eqv arrays';
nok [1, 2] eqv (1, 2), 'eqv distinguishes Array and List';
ok 1 before 2, 'before';
ok 'b' after 'a', 'after';
is (3 min 5), 3, 'min';
is (3 max 5), 5, 'max';

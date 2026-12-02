# Simplified smartmatch.
use Test;
plan 18;

ok 5 ~~ Int, 'type';
nok 'x' ~~ Int, 'type mismatch';
ok 'x' ~~ Str, 'Str type';
ok 5 ~~ Numeric, 'role';
ok 3 ~~ 1..5, 'range';
ok 'b' ~~ 'a'..'c', 'string range';
ok 'abc' ~~ 'abc', 'string equality';
nok 'abc' ~~ 'abd', 'string inequality';
ok 4 ~~ 4.0e0, 'numeric equality';
ok 10 ~~ * > 5, 'WhateverCode';
ok 3 ~~ { $_ %% 3 }, 'block';
ok Nil ~~ Nil, 'Nil';
ok 1 ~~ True, 'True matches anything';
nok 1 ~~ False, 'False matches nothing';
ok [1, 2] ~~ [1, 2], 'arrays';
ok 'a' ~~ { a => 1 }, 'hash key existence';
nok 5 !~~ Int, '!~~';
ok (1, 2) ~~ List, 'List type';

# Bool values and operators.
use Test;
plan 14;

ok True, 'True';
nok False, 'False';
is !True, False, '!';
is (True && False), False, '&&';
is (False || True), True, '||';
is (True ^^ False), True, '^^';
is (True ^^ True), Nil, '^^ both true';
is so(1), True, 'so';
is not(1), False, 'not';
is True.Int, 1, 'Bool numifies';
is False.Str, 'False', 'Bool stringifies';
ok True ~~ Bool, 'Bool type';
ok True ~~ Int, 'Bool is an Int';
is (0 or 'x'), 'x', 'loose or';

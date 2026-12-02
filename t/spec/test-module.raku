# The Test module itself.
use Test;
plan 12;

ok True, 'ok';
nok False, 'nok';
is 'a', 'a', 'is';
isnt 'a', 'b', 'isnt';
is-deeply { a => [1, 2] }, { a => [1, 2] }, 'is-deeply';
is-deeply (1, 2).map(* + 1), (2, 3), 'is-deeply compares a Seq as a List';
cmp-ok 1, '<', 2, 'cmp-ok';
is-approx 0.1e0 + 0.2e0, 0.3e0, 'is-approx';
skip 'skipping one';
todo 'not implemented';
flunk 'this one is marked TODO';
subtest 'nested' => {
    plan 1;
    pass 'inside';
}
lives-ok { 1 }, 'lives-ok';

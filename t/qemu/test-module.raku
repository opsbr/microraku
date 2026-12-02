# The Raku Test module from the prelude, running on the M33: the TAP this
# program prints is compared line for line with the host's.
use Test;

plan 8;

ok 1 + 1 == 2, 'arithmetic';
is 'raku'.uc, 'RAKU', 'string method';
is-deeply [1, 2, 3].map(* * 2).Array, [2, 4, 6], 'map';
isnt 1, 2, 'isnt';
cmp-ok 10, '>', 3, 'cmp-ok';
throws-like { die 'oops' }, X::AdHoc, 'throws-like';
subtest 'hashes' => {
    plan 2;
    my %h = a => 1, b => 2;
    is %h.elems, 2, 'elems';
    is-deeply %h.keys.sort.List, ('a', 'b'), 'keys';
}
lives-ok { my @a = ^100; @a.sum }, 'lives-ok';

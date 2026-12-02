# Pairs.
use Test;
plan 10;

my $p = x => 10;
is $p.key, 'x', 'key';
is $p.value, 10, 'value';
is $p.gist, 'x => 10', 'gist';
is $p.raku, ':x(10)', 'raku';
is (a => True).raku, ':a', 'raku of True value';
is $p.antipair.key, 10, 'antipair';
is $p.kv.join(','), 'x,10', 'kv';
my $q = :answer(42);
is $q.value, 42, 'colonpair';
is ('k' => 'v').Str, "k\tv", 'Str';
ok (a => 1) eqv (a => 1), 'eqv';

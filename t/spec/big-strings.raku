# requires: gc-free 261000
# String natives keep big strings on the GC heap. A board's Rust heap
# leaves only tens of KB for temporaries once a VM has booted
# (ports/qemu/src/heap.rs), and `just spec` / tools/run-qemu run with a
# 32 KiB limit, so each of these used to abort on the host and panic the
# QEMU firmware by building its result (or a copy of its input) in a Rust
# String or Vec.
use Test;

plan 21;

my $j = (1..10000).join(',');
is $j.chars, 48893, 'join of a long range';
is $j.substr(0, 10), '1,2,3,4,5,', 'its start';
is $j.substr(*-10), '9999,10000', 'its end';
is (1..10000).join.chars, 38894, 'join without a separator';
is join('-', 'a' xx 10000).chars, 19999, 'join sub';
$j = '';

my $s = 'ab' x 20000;
my $f = $s.flip;
is $f.chars, 40000, 'flip of a big string';
is $f.substr(0, 4), 'baba', 'flip reverses';
is $f.substr(*-4), 'baba', 'flip reverses (end)';
is ('a' x 40000 ~ 'é').flip.substr(0, 2), 'éa', 'flip keeps multi-byte chars whole';
is ('é' x 20000 ~ 'xyz').flip.substr(0, 4), 'zyxé', 'flip across chunk boundaries';
$f = '';

is $s.substr(1, 35000).chars, 35000, 'substr of a big string';
is $s.substr(39990), 'ababababab', 'substr to the end';
is $s.index('ba', 30000), 30001, 'index with a start position';
is $s.rindex('ab'), 39998, 'rindex';
ok $s.contains('bab'), 'contains';
ok $s.starts-with('abab'), 'starts-with';
ok $s.ends-with('abab'), 'ends-with';
ok $s.substr-eq('ba', 39997), 'substr-eq';
is $s.indices('ab').elems, 20000, 'indices of many matches';
is $s.indices('ab').tail, 39998, 'the last match';
is ('é' x 10000).indices('é')[9999], 9999, 'indices count chars, not bytes';

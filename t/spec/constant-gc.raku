# Constant tables and the collector together (ADR 0016 D3, D5 with ADR
# 0015 D4-D7): image constants and the heap copies of Array and Hash
# constants stored into objects sealed at boot (the Test module's own
# variables: `todo` stores its reason in a box, `subtest` pushes onto an
# Array), with collections and lazy sweeping in between. Under `just
# spec-stress` every collection also checks the sealed objects' remembered
# set exactly (`Heap::verify`). crates/port-host/tests/cli.rs checks the
# TODO lines below, which print what the sealed box holds after the
# collections. Those two tests fail on purpose (`flunk`): a TODO test that
# passes is reported as passing unexpectedly, which would hide a real one.
use Test;
use GC;

plan 9;

constant @T = (^64).map({ ($_, $_ * 2) });
constant %M = (a => (1, 2, 3), b => 2).Map;
constant $P = led => (25, 26);
constant @A = [1, [2, 3], (4, 5)];
constant %H = { x => [1, 2] };

class Held { has $.v; method Str { $!v.raku } }

# Garbage, then a full collection.
sub churn() {
    my $s = 0;
    for ^300 { my @g = $_ xx 6; $s += @g.elems }
    GC::collect;
    $s
}

# A value that only Test's `$todo-reason` (a box sealed at boot) holds:
# image constants, the heap copies themselves, and fresh copies of them.
todo Held.new(v => (@T[5], %M<a>, $P, [@A, %H], @A.clone, %H.clone)), 1;
churn();
churn();
flunk 'a sealed box holds image constants and heap copies';

# The heap copy grows (its buffer moves) while the sealed box holds it.
@A.push($_) for ^20;
%H{"k$_"} = [$_] for ^20;
churn();
is @A.elems, 23, 'the Array constant grew';
is %H.elems, 21, 'the Hash constant grew';

# `subtest` pushes the Test state, with the box's value, onto a sealed
# Array and pops it afterwards.
subtest 'inside a subtest' => {
    plan 3;
    churn();
    is @T[63][1], 126, 'the image table';
    is-deeply @A[1], [2, 3], 'the heap copy';
    is %H<x>.raku, '[1, 2]', 'the Hash copy';
};
churn();
todo Held.new(v => (@T[1], %M<b>, $P.value, [@A[^3], %H<x>])), 1;
churn();
flunk 'the box after the subtest';

is-deeply @A[^3], (1, [2, 3], (4, 5)), 'the Array constant after collections';
is %M<a>.raku, '(1, 2, 3)', 'an image Map read after collections';
is $P.value.raku, '(25, 26)', 'an image Pair read after collections';
ok GC::info()<heap-sealed> > 0, 'the boot objects are sealed';

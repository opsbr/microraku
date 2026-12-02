use v6;
use Test;

plan 14;

# A helper that runs two tests, registered with #?DOES.
#?DOES 2
sub check-pair($a, $b) {
    is $a, $b, "pair $a";
    ok $a eq $b, "eq $a";
}

#?rakudo skip 'only for rakudo'
ok 0, 'rakudo-only skip must not apply';

#?microraku skip 'no frobnication'
is frob(1),
   2,
   'multi-line statement';

#?microraku 2 skip 'two statements'
my $setup = 1;
ok $setup, 'first';
check-pair(1, 1);

#?microraku todo 'unicode names', :by<6.e>
is "\c[LATIN SMALL LETTER A]", 'a', 'todo statement';

#?microraku skip 'whole block'
{
    my @a = 1, 2;
    is @a.elems, 2, 'in block';
    check-pair(@a[0], 1);
    #?DOES 3
    triple();
}

#?microraku todo 'block of todos'
{
    ok 1, 'todo one';
    nok 0, 'todo two';
}

#?v6.e+ skip 'needs a newer language version'
ok 1, 'version gated';

# `emit #` comments out the next line (the emitted text has no newline).
#?microraku emit #
ok 0, 'commented out by emit';
#?microraku emit my $emitted = 1;
ok 1, 'after emit';

#!microraku skip 'not for us'
ok 1, 'negated directive does not apply';

# vim: expandtab shiftwidth=4

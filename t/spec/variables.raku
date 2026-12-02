# my, our, state, constants and scoping.
use Test;
plan 16;

my $x = 5;
is $x, 5, 'my';
{
    my $x = 10;
    is $x, 10, 'shadowed in a block';
}
is $x, 5, 'outer restored';
my $u;
nok $u.defined, 'uninitialised scalar is undefined';
is $u.^name, 'Any', 'and is Any';
my Int $i;
is $i.^name, 'Int', 'typed declaration starts as the type object';
our $o = 'ours';
is $o, 'ours', 'our';
constant N = 7;
is N, 7, 'constant';
constant GREETING = 'hi' ~ '!';
is GREETING, 'hi!', 'folded constant';
my $total = 0;
$total += $_ for 1..4;
is $total, 10, 'compound assignment';
my ($a, $b) = 1, 2;
is "$a $b", '1 2', 'list declaration';
($a, $b) = ($b, $a);
is "$a $b", '2 1', 'swap';
sub counter { state $n = 0; ++$n }
counter() for ^3;
is counter(), 4, 'state persists across calls';
my $s = 'x';
$s ~= 'y';
is $s, 'xy', '~=';
my $d;
$d //= 'default';
is $d, 'default', '//=';
my $z = 0;
$z ||= 3;
is $z, 3, '||=';

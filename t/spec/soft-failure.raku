# Non-numeric strings give soft Failures in numeric operators; `try`
# handles a Failure value; `fail` in the mainline.
use Test;

plan 14;

my $n = +'abc';
ok !$n.defined, '+"abc" is an undefined Failure';
is $n.WHAT.^name, 'Failure', 'of type Failure';
my $r = 'x' < 0;
is $r.WHAT.^name, 'Failure', 'comparison with a bad string';
ok !(so $r), 'a Failure is false';
is ('abc'.Numeric // 42), 42, '.Numeric // default';
is (+'3.5'), 3.5, 'a good string still numifies';
my $f = 'x' * 2;
is $f.^name, 'Failure', 'arithmetic with a bad string';
try { my $z = 'abc' + 1; say $z };
is $!.^name, 'X::Str::Numeric', 'using the Failure throws';
dies-ok { my $q = 'q' - 1; $q + 0 }, 'arithmetic on the Failure throws';

my @e;
my $x = try { @e.pop };
is $!.^name, 'X::Cannot::Empty', 'try handles a Failure value';
ok !$x.defined, 'and returns Nil';
my $y = try { fail 'boo' };
is $!.message, 'boo', 'fail inside try in the mainline';
sub f { fail 'inner'; 'not reached' }
my $v = f();
is $v.WHAT.^name, 'Failure', 'fail returns a Failure from the sub';
my $w = try f();
is $!.message, 'inner', 'try of a call returning a Failure';

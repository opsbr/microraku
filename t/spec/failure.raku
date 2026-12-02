# Failure and soft failures.
use Test;
plan 11;

my $n = "abc".Int;
nok $n.defined, 'a failed conversion is undefined';
ok $n ~~ Failure, 'it is a Failure';
is "42".Int, 42, 'good conversion';
is " 12 ".Int, 12, 'whitespace is allowed';
is "0x1F".Int, 31, 'radix prefixes';
is "3.7".Int, 3, 'decimal truncates';
my $f = "x".Int;
throws-like { $f + 1 }, X::Str::Numeric, 'using a Failure throws';
sub soft($x) { fail "bad input" if $x < 0; $x }
my $s = soft(-1);
nok $s.defined, 'fail returns a Failure';
is $s.exception.message, 'bad input', '.exception';
is soft(5), 5, 'no failure';
throws-like { soft(-2); 1 }, X::AdHoc, 'a sunk Failure throws';

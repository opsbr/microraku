# String interpolation.
use Test;
plan 12;

my $name = 'Raku';
my @a = 1, 2, 3;
my %h = a => 1, b => 2;
class P { has $.x; method double { $!x * 2 } }
my $p = P.new(x => 21);

is "Hi $name", 'Hi Raku', 'scalar';
is 'Hi $name', 'Hi $name', 'single quotes do not interpolate';
is "sum {1 + 2}", 'sum 3', 'block';
is "@a[]", '1 2 3', 'zen slice';
is "@a[1]", '2', 'element';
is "%h<b>", '2', 'hash element';
is "%h{'a'}", '1', 'hash element with braces';
is "{$p.double}", '42', 'method call in block';
is "$p.double()", '42', 'method call';
is "tab\there", "tab\there", 'escapes';
is "\x41\x42", 'AB', 'hex escapes';
is "a{'b' x 2}c", 'abbc', 'expression';

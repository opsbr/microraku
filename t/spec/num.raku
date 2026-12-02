# Num (double) values and Rakudo-compatible formatting.
use Test;
plan 25;

is (0.1 + 0.2).Str, '0.30000000000000004', 'decimal literals are Num here (Rat is out of profile)';
is 1e3.Str, '1000', 'whole Num prints without exponent';
is 1.5e0.Str, '1.5', '1.5';
is 1e16.Str, '1e+16', 'large exponent';
is 1e15.Str, '1000000000000000', 'below the exponent threshold';
is 1e-5.Str, '1e-05', 'small exponent';
is 0.0001e0.Str, '0.0001', 'small fixed';
is (1/3).Str, '0.3333333333333333', 'shortest round trip';
is (3/2).Str, '1.5', '3/2 is a Num';
is (4/2).Str, '2', 'exact division';
is 2e0.sqrt.Str, '1.4142135623730951', 'sqrt';
is 100.sqrt, 10, 'sqrt of Int';
is 3.5e0.floor, 3, 'floor';
is 3.5e0.ceiling, 4, 'ceiling';
is (-2.5e0).abs, 2.5, 'abs';
is 2.5e0.round, 3, 'round half up';
is (-2.5e0).round, -2, 'round negative half up';
is 3.14159e0.round(0.01e0).Str, '3.14', 'round to scale';
is (10e0 ** -3).Str, '0.001', 'negative power';
is (2 ** -1).Str, '0.5', 'Int to negative power is Num';
is (1e10 * 1e10).Str, '1e+20', 'product';
is Inf.Str, 'Inf', 'Inf';
is (-Inf).Str, '-Inf', '-Inf';
is NaN.Str, 'NaN', 'NaN';
is 1e0.raku, '1e0', 'raku of Num';

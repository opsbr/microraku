# Int arithmetic: small Ints and boxed 64-bit Ints (no bignum in this
# build; ADR 0011). The boundaries are in t/spec/int64.raku.
use Test;
plan 29;

is 1 + 2 * 3, 7, 'precedence';
is (1 + 2) * 3, 9, 'parentheses';
is 7 - 10, -3, 'negative result';
is 17 div 5, 3, 'div';
is -17 div 5, -4, 'div floors';
is 17 % 5, 2, 'mod';
is -17 % 5, 3, '% takes the sign of the divisor';
is 17 % -5, -3, '% with negative divisor';
is 17 mod 5, 2, 'mod operator';
is 2 ** 10, 1024, 'power';
is 2 ** 0, 1, 'power zero';
is (-2) ** 3, -8, 'negative base';
is 6 gcd 4, 2, 'gcd';
is 6 lcm 4, 12, 'lcm';
is abs(-42), 42, 'abs sub';
is (-7).abs, 7, 'abs method';
ok 10 %% 5, '%% divisible';
nok 10 %% 3, '%% not divisible';
is 0x1F + 0b101 + 0o17, 51, 'radix literals';
is 1_000_000 + 1, 1000001, 'underscores';
is 5 +& 3, 1, 'bitwise and';
is 5 +| 3, 7, 'bitwise or';
is 5 +^ 3, 6, 'bitwise xor';
is 1 +< 4, 16, 'shift left';
is 7.succ, 8, 'succ';
is 7.pred, 6, 'pred';
is 2 ** 40, 1099511627776, 'past 31 bits: a boxed Int';
throws-like { my $x = 2 ** 64 }, X::Numeric::Overflow, 'past 64 bits throws instead of wrapping';
throws-like { 1 div 0 }, X::Numeric::DivideByZero, 'div by zero';

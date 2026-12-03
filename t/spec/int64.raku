# The 64-bit Int (ADR 0011): small Ints (31 bits, unboxed) and boxed i64
# values behave as one type across the 2**30, 2**31, 2**32 and 2**63
# boundaries. Every expectation was checked against Rakudo, except the
# overflow tests at the end: without bignum, results past 64 bits throw
# X::Numeric::Overflow (Rakudo promotes to a bigint).
use Test;
plan 128;

# ---- literals and printing -------------------------------------------------------
is 0xD000_0000, 3489660928, 'hex literal above 2**31';
is 1073741823 + 1, 1073741824, 'small max + 1 leaves the small range';
is -1073741824 - 1, -1073741825, 'small min - 1';
is 9223372036854775807, 9223372036854775807, 'i64::MAX literal';
is -9223372036854775808, -9223372036854775807 - 1, 'i64::MIN literal folds';
is (2**40).Str, '1099511627776', '.Str';
is (2**40).gist, '1099511627776', '.gist';
is (-2**40).raku, '-1099511627776', '.raku';
is "{2**33}", '8589934592', 'interpolation';
is (2**40).WHAT.^name, 'Int', '.WHAT is Int';
isa-ok 2**62, Int, 'isa Int';
ok 2**40 ~~ Int, 'smartmatch against Int';
is (2**40).WHICH, 'Int|1099511627776', '.WHICH by value';
is 1.5e0.WHICH, 'Num|1.5', 'Num .WHICH by value';
is ('a' ~ 'b').WHICH, 'Str|ab', 'computed Str .WHICH by value';

# ---- arithmetic across the boundaries -------------------------------------------------
is 2**30, 1073741824, '2**30';
is 2**31, 2147483648, '2**31';
is 2**32, 4294967296, '2**32';
is 2**62, 4611686018427387904, '2**62';
is 2**62 - 1 + 2**62, 9223372036854775807, 'up to i64::MAX';
is (-2)**63, -9223372036854775808, '(-2)**63 is i64::MIN';
is 0xFFFF_FFFF * 0xFFFF, 281470681677825, 'multiplication';
is 10**18 div 7, 142857142857142857, 'div';
is -10**18 div 7, -142857142857142858, 'div floors';
is 10**18 % 7, 1, '%';
is -10**18 % 7, 6, '% takes the sign of the divisor';
is 10**18 mod -7, -6, 'mod with a negative divisor';
ok 2**40 %% 2**20, '%%';
is 2**40 gcd 6**20, 1048576, 'gcd';
is 2**20 lcm 3**10, 61917364224, 'lcm';
is (2**40).abs, 1099511627776, 'abs';
is (-2**40).abs, 1099511627776, 'abs of a negative';
is -(2**40), -1099511627776, 'negation';
is (2**40).succ, 1099511627777, 'succ';
is (-2**40).pred, -1099511627777, 'pred';
my $i = 1073741823; $i++;
is $i, 1073741824, '++ past the small range';
$i--; $i--;
is $i, 1073741822, '-- back into it';
my $j = 2**40; $j += 2**40;
is $j, 2199023255552, '+=';
is 2**40 / 2**20, 1048576, '/ gives a Num';
is (2**53 + 1).Num, 9007199254740992e0, '.Num rounds';
is 1e10.Int, 10000000000, 'Num.Int';
is (-1e18).Int, -1000000000000000000, 'negative Num.Int';
is 1e15.narrow.^name, 'Int', 'narrow';
is (2**40).sqrt, 1048576e0, 'sqrt';
is (2**40 + 1500).round(1000), 1099511629000, 'round to a scale';
is (-1500).round(1000), -1000, 'round half up';

# ---- comparisons and identity -------------------------------------------------------------
ok 2**40 == 2**40, '==';
ok 2**40 === 2**40, '=== compares boxed values';
ok 2**40 eqv 2**40, 'eqv';
nok 2**40 === 2**40 + 1, '=== differs';
ok 2**31 > 2**30, '>';
ok -2**40 < 2**30, 'boxed < small';
is 2**40 <=> 2**41, Less, '<=>';
is 2**40 cmp 5, More, 'cmp';
is (5, 2**40, -2**40, 0).sort, (-2**40, 0, 5, 2**40), 'sort';
is (3, 2**40, 7).max, 2**40, 'max';
ok ?(2**40), 'a boxed Int is true';
my %h; %h{2**40} = 'big';
is %h{'1099511627776'}, 'big', 'hash keys are strings';
is (2**40, 2**40, 2**41).unique.elems, 2, 'unique compares by value';

# ---- bit operators --------------------------------------------------------------------------
is 1 +< 31, 2147483648, '+< past 31 bits';
is 1 +< 62, 4611686018427387904, '+< to bit 62';
is 0xFFFF_FFFF +& 0xFF00, 65280, '+&';
is 0xD000_0000 +| 0x28, 3489660968, '+|';
is 0xFFFF_FFFF +^ 0xF0F0_F0F0, 252645135, '+^';
is +^0, -1, '+^ (prefix)';
is +^0xFFFF_FFFF, -4294967296, '+^ of a 32-bit mask';
is +^-4294967296, 4294967295, '+^ back';
is -2**40 +> 4, -68719476736, '+> is arithmetic';
is 2**40 +> 100, 0, '+> by more than 63';
is (2**40).msb, 40, '.msb';
is (-2).msb, 1, '.msb of a negative';
is (-129).msb, 8, '.msb of -129';
is (2**40).lsb, 40, '.lsb';
is (-8).lsb, 3, '.lsb of a negative';

# ---- conversions and formatting -----------------------------------------------------------
is "9999999999".Int, 9999999999, 'Str.Int';
is +"0xD0000000", 3489660928, 'numeric hex string';
is "-8000000000000000".parse-base(16), -9223372036854775808, 'parse-base to i64::MIN';
is (2**40).base(16), '10000000000', '.base';
is (-255).base(16), '-FF', '.base of a negative';
is (-9223372036854775808).base(16), '-8000000000000000', '.base of i64::MIN';
is sprintf('%x', 2**40), '10000000000', '%x';
is sprintf('%X', 0xDEAD_BEEF), 'DEADBEEF', '%X';
is sprintf('%08X', 0xBEEF), '0000BEEF', '%08X';
is sprintf('%d', -2**40), '-1099511627776', '%d';
is sprintf('%u', 2**40), '1099511627776', '%u';
is sprintf('%x', -255), '-ff', '%x of a negative is sign and magnitude';
is sprintf('%b', 2**33), '1000000000000000000000000000000000', '%b';
is sprintf('%o', 2**33), '100000000000', '%o';

# ---- ranges and sequences -------------------------------------------------------------------------
is (0xD000_0000..0xD000_0003).list, (3489660928, 3489660929, 3489660930, 3489660931), 'range with boxed bounds';
is (2**40 ..^ 2**40 + 3).elems, 3, '.elems';
is (2**40 .. 2**40 + 2).sum, 3298534883331, '.sum';
my @seen;
for 2**31 - 1 .. 2**31 + 1 { @seen.push($_) }
is @seen, [2147483647, 2147483648, 2147483649], 'for over the 2**31 boundary';
is (2**40, 2**40 + 1 ... 2**40 + 3).list, (1099511627776, 1099511627777, 1099511627778, 1099511627779), 'sequence';
is (1..2**40).elems, 1099511627776, '.elems of a huge range';
is (0..^5000000000).raku, '^5000000000', '.raku';
is (2**40 .. *).head(2), (1099511627776, 1099511627777), 'infinite boxed range';
is (2**62).polymod(10 xx 3), (4, 0, 9, 4611686018427387), 'polymod';

# ---- overflow (microraku without bignum; Rakudo promotes) ----------------------------------
throws-like { 2**63 }, X::Numeric::Overflow,
    message => 'Integer overflow: 2 ** 63 does not fit in a 64-bit Int (this build has no bignum support)',
    '2**63 overflows';
throws-like { 2**62 * 2 }, X::Numeric::Overflow, '* overflows';
throws-like { 9223372036854775807 + 1 }, X::Numeric::Overflow, '+ overflows';
throws-like { -(-9223372036854775807 - 1) }, X::Numeric::Overflow, 'negating i64::MIN overflows';

# ---- strings at the i64 edges: exact, or an overflow (never rounded) -----------------------
is "-9223372036854775808".Int, -9223372036854775808, 'decimal i64::MIN parses';
is "-0x8000000000000000".Int, -9223372036854775808, 'hex i64::MIN parses';
is "0x7FFF_FFFF_FFFF_FFFF" + 0, 9223372036854775807, 'hex i64::MAX numifies';
throws-like { "-9223372036854775809".Int }, X::Numeric::Overflow,
    message => "Integer overflow: '-9223372036854775809' does not fit in a 64-bit Int (this build has no bignum support)",
    'one below i64::MIN overflows';
throws-like { Int.new("-9223372036854775900") }, X::Numeric::Overflow, 'Int.new overflows too';
throws-like { "-0x8000_0000_0000_0001" + 0 }, X::Numeric::Overflow, 'negative hex past i64 overflows';
throws-like { "9223372036854775808" + 0 }, X::Numeric::Overflow, 'decimal past i64::MAX overflows';
is "12345678901234567890".Num, 1.2345678901234567e19, '.Num of a long integer string';

# ---- Ints never truncate in natives ---------------------------------------------------------
throws-like { (2**32 + 65).chr }, Exception,
    message => "Codepoint 4294967361 (0x100000041) is out of bounds in 'chr'", 'chr';
throws-like { chrs(2**32 + 66, 67) }, Exception, 'chrs';
throws-like { sprintf("%c", 2**32 + 65) }, Exception, 'sprintf %c';
throws-like { sprintf("%d", 1e19) }, X::Numeric::Overflow, 'sprintf %d of a Num past i64';
throws-like { sprintf("%d", Inf) }, Exception,
    message => 'Directive %d not applicable for value of type Num', 'sprintf %d of Inf';
throws-like { 1e19.base(16) }, X::Numeric::Overflow, '.base of a Num past i64';
my @del = 10, 20, 30;
is @del[2**32]:delete, Any, ':delete past the end (2**32 must not wrap to 0)';
is @del, [10, 20, 30], 'and nothing was deleted';

# ---- ranges at the i64 limits --------------------------------------------------------------
is (9223372036854775807^..9223372036854775807).elems, 0, 'MAX^..MAX is empty';
is (9223372036854775807^..9223372036854775807).list, (), 'and lists nothing';
is (-9223372036854775808..^-9223372036854775808).elems, 0, 'MIN..^MIN is empty';
my $iters = 0;
$iters++ for 9223372036854775807^..9223372036854775807;
is $iters, 0, 'for over MAX^..MAX runs no iteration';
throws-like { (9223372036854775807^..*).head(2) }, X::Numeric::Overflow, '.head of MAX^..* overflows';
throws-like { (9223372036854775805..*).head(4) }, X::Numeric::Overflow, '.head past i64::MAX overflows';
is (9223372036854775805..*).head(3).elems, 3, '.head up to i64::MAX';
throws-like { (2**62..*)[2**62] }, X::Numeric::Overflow, 'an index past i64 into an infinite range overflows';
is (1..*)[2**40], 1099511627777, 'a boxed index into an infinite range';

# ---- === agrees with .WHICH ------------------------------------------------------------------
nok 0e0 === -0e0, '0e0 and -0e0 are not ===';
ok NaN === NaN, 'NaN === NaN';

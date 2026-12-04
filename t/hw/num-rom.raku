# requires: chip rp2040
# Tier 2, a Pico 1 only: Num arithmetic through the RP2040 boot ROM (ADR
# 0014 D4). The firmware's own add/sub/mul/div shims call the ROM's
# double routines when both operands are zero or normal (and the divisor
# is not zero) and compiler-builtins otherwise, so:
#
# * the ROM flushes subnormal results to zero: the documented RP2040
#   divergence (docs/board.md), recorded here, not in
#   known-divergences.txt (the host is right); subnormal operands, which
#   the ROM would read as zero, take the IEEE fallback (M6 review);
# * Inf, NaN and division by zero take the IEEE fallback (the ROM treats
#   NaN as an infinity, and embassy-rp's wrapper gives NaN for Inf / 0);
# * conversions never use the ROM (its double-to-int rounds towards -Inf);
# * ROM v1 (B0 silicon) has no doubles: such a board starts no VM and says
#   why, so this program running at all means boot ROM v2 or later.
#
# Every operand comes through `id` so the compiler folds nothing: each
# operation runs on the board.
use Test;
plan 19;

sub id($x) { $x }

# ---- normal doubles: the ROM's results are IEEE-exact -------------------------------
is (id(0.1e0) + id(0.2e0)).Str, '0.30000000000000004', '0.1 + 0.2 through the ROM';
is (id(1e0) / id(3e0)).Str, '0.3333333333333333', '1 / 3';
is (id(1.5e0) * id(-4e0)).Str, '-6', '1.5 * -4';
is (id(1e0) - id(1e-16)).Str, '0.9999999999999999', '1 - 1e-16';

# ---- subnormals flushed to zero (the divergence) ------------------------------------
my $min-normal = id(2.2250738585072014e-308);
ok id($min-normal / id(2e0)) == 0, 'a subnormal quotient is flushed to zero (host: 1.1125369292536007e-308)';
ok id($min-normal * id(0.5e0)) == 0, 'a subnormal product is flushed to zero';
my $next-normal = id($min-normal * id(1.0000000000000002e0));
ok id($next-normal - $min-normal) == 0, 'a subnormal difference of two normals is flushed to zero (host: 5e-324)';
# ---- subnormal operands: the IEEE fallback --------------------------------------------
is ($min-normal - id(2.2250738585072009e-308)).Str, '5e-324', 'a subnormal operand is not read as zero';
is (id(1e-310) * id(1e10)).Str, '9.999999999999969e-301', 'a subnormal times 1e10 is about 1e-300, not 0';
is (id(1e-310) / id(1e-10)).Str, '9.999999999999969e-301', 'a subnormal over 1e-10 is about 1e-300, not 0';
ok ($min-normal * id(1e0)) == $min-normal, 'the smallest normal survives';

# ---- non-finite operands and division by zero: the IEEE fallback -------------------
is (id(Inf) + id(1e0)).Str, 'Inf', 'Inf + 1';
is (id(Inf) - id(Inf)).Str, 'NaN', 'Inf - Inf is NaN';
is (id(NaN) * id(2e0)).Str, 'NaN', 'NaN * 2 is NaN (the ROM would treat it as Inf)';
is (id(-1e0) / id(Inf)).Str, '-0', '-1 / Inf';
throws-like { say id(Inf) / id(0e0) }, X::Numeric::DivideByZero, 'Inf / 0 is an error, not NaN';
is (id(1e308) * id(10e0)).Str, 'Inf', 'overflow is Inf';

# ---- conversions: towards zero, never the ROM's rounding towards -Inf --------------
is id(-3.7e0).Int, -3, '(-3.7e0).Int is -3';
is id(-2.5e0).truncate, -2, '(-2.5e0).truncate is -2';

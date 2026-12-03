# Num edge cases where a board's float routines could go wrong (ADR 0014
# D4): truncation towards zero (the RP2040 boot ROM's conversions round
# towards -Inf, so the firmware never uses them), the floored `%`,
# division by zero (refused before any division routine runs), Inf and
# NaN through add/sub/mul/div (the RP2040's ROM shims send non-finite
# operands to compiler-builtins), NaN in comparisons and conversions.
# Every tier runs it; a Pico 1 runs it through its ROM shims (t/hw has the
# ROM's own checks, num-rom.raku). Subnormals are left out: the RP2040's
# ROM flushes them to zero, a documented divergence (docs/board.md).
use Test;
plan 41;

# ---- to Int: towards zero --------------------------------------------------------
is (-3.7e0).Int, -3, '(-3.7e0).Int truncates towards zero';
is 3.7e0.Int, 3, '3.7e0.Int';
is (-2.5e0).truncate, -2, '(-2.5e0).truncate';
is (-2.5e0).Int, -2, '(-2.5e0).Int';
is Int(-0.5e0), 0, 'Int(-0.5e0) is 0';
is (-0.5e0).Int, 0, '(-0.5e0).Int is 0';
is (-1e18).Int, -1000000000000000000, 'a large negative Num to Int';
is 9.2e18.Int, 9200000000000000000, 'near the top of the 64-bit range';
is (-3.7e0).floor, -4, 'floor goes down';
is (-3.2e0).ceiling, -3, 'ceiling goes up';
is (-2.5e0).round, -2, 'round: half up, also below zero';
is (-3.5e0).round, -3, '(-3.5e0).round';
is (-0.4e0).round, 0, '(-0.4e0).round';
is 2.5e0.round, 3, '2.5e0.round';

# ---- % is floored: the result has the divisor's sign -----------------------------
is (-7e0 % 3e0).Str, '2', '-7e0 % 3e0';
is (7e0 % -3e0).Str, '-2', '7e0 % -3e0';
is (-7.5e0 % 2e0).Str, '0.5', '-7.5e0 % 2e0';
is (7.5e0 % 2e0).Str, '1.5', '7.5e0 % 2e0';

# ---- division by zero is an error, whatever the dividend --------------------------
throws-like { say 1e0 / 0e0 }, X::Numeric::DivideByZero, '1e0 / 0e0';
throws-like { say Inf / 0e0 }, X::Numeric::DivideByZero, 'Inf / 0e0';
throws-like { say -Inf / 0e0 }, X::Numeric::DivideByZero, '-Inf / 0e0';
throws-like { say 0e0 / 0e0 }, X::Numeric::DivideByZero, '0e0 / 0e0';
throws-like { say 5e0 % 0e0 }, X::Numeric::DivideByZero, '5e0 % 0e0';

# ---- Inf and NaN through the arithmetic --------------------------------------------
is (1e308 * 10).Str, 'Inf', 'overflow is Inf';
is (-1e308 * 10).Str, '-Inf', 'and -Inf';
is (Inf * 0e0).Str, 'NaN', 'Inf * 0 is NaN';
is (Inf + -Inf).Str, 'NaN', 'Inf + -Inf is NaN';
is (Inf - 1e300).Str, 'Inf', 'Inf - finite';
is (-1e0 / Inf).Str, '-0', 'finite / Inf is a signed zero';
is (0e0 * -1).Str, '-0', '0 * -1 is -0';
is (NaN + 1).Str, 'NaN', 'NaN + 1';
is (NaN / 2e0).Str, 'NaN', 'NaN / 2';

# ---- NaN in comparisons and conversions -------------------------------------------
nok NaN == NaN, 'NaN == NaN is False';
ok NaN != NaN, 'NaN != NaN is True';
nok NaN < 1, 'NaN < 1 is False';
nok NaN > 1, 'NaN > 1 is False';
nok NaN <= NaN, 'NaN <= NaN is False';
is NaN.Str, 'NaN', 'NaN.Str';
dies-ok { NaN.Int }, 'NaN.Int dies';
dies-ok { Inf.Int }, 'Inf.Int dies';
dies-ok { (-Inf).Int }, '(-Inf).Int dies';

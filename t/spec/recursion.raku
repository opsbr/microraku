# requires: gc-free 247000
# Recursion: deep Raku recursion grows heap frames, not the Rust stack.
use Test;
plan 6;

sub fib($n) { $n < 2 ?? $n !! fib($n - 1) + fib($n - 2) }
is fib(25), 75025, 'fib(25)';
sub depth($n) { $n == 0 ?? 0 !! 1 + depth($n - 1) }
# 8,000 since 2026-12-03 (was 10,000): the M33 boards' GC heap is 320 KiB
# since the compiler went onto the board (ADR 0012), and tier 1 runs this
# file with the same heap; about 8,700 levels of this sub fit.
is depth(8_000), 8_000, '8_000 deep recursion';

sub fact(Int $n) { $n <= 1 ?? 1 !! $n * fact($n - 1) }
is fact(10), 3628800, 'factorial';
sub is-even($n) { $n == 0 ?? True !! is-odd($n - 1) }
sub is-odd($n) { $n == 0 ?? False !! is-even($n - 1) }
ok is-even(100), 'mutual recursion';
sub ackermann($m, $n) {
    $m == 0 ?? $n + 1 !! $n == 0 ?? ackermann($m - 1, 1) !! ackermann($m - 1, ackermann($m, $n - 1))
}
is ackermann(2, 3), 9, 'ackermann';
sub outer($n) {
    my sub inner($k) { $k <= 0 ?? 'done' !! inner($k - 1) }
    inner($n)
}
is outer(50), 'done', 'nested recursive sub';

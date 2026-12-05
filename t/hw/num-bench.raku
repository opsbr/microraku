# Tier 2: Num (double) micro-benchmarks (ADR 0014 D4), every board. Each
# loop runs its body N times and reports the time per iteration in
# microseconds, loop included (`num_base_assign` is the loop with a plain
# assignment, the baseline the others compare with, `num_base_int_add`
# the same with a small Int add): Num add, multiply,
# divide, compare, sqrt, sin and Num to Str. On the Pico 2 the M33's
# double routines (compiler-builtins on the FPU-less double path) run
# them; on a Pico the boot ROM's add/sub/mul/div (ADR 0014 D4), so the
# two boards' tables differ by design. tools/run-hw checks each
# `# metric hw.num_*` line against boards/<board>/budgets.toml [hw.<board>]
# (the worst of four runs plus 25%, as the other timings).
#
# Every operand goes through a variable, so the compiler folds nothing.
use Test;
plan 3;

sub per-iter($n, $t) { sprintf("%.2f", $t * 1e6 / $n) }

my $N = 5000;
my %us;
{ my $t0 = now; my $x = 0; for ^$N { $x = $x }; %us<num_base_assign> = per-iter($N, now - $t0) }
{ my $t0 = now; my $x = 0; for ^$N { $x = $x + 1 }; %us<num_base_int_add> = per-iter($N, now - $t0) }
my $acc = 0e0;
{ my $t0 = now; my $x = 0e0; for ^$N { $x = $x + 0.5e0 }; %us<num_add> = per-iter($N, now - $t0); $acc += $x }
{ my $t0 = now; my $x = 1e0; for ^$N { $x = $x * 1.0001e0 }; %us<num_mul> = per-iter($N, now - $t0); $acc += $x }
{ my $t0 = now; my $x = 1e0; for ^$N { $x = $x / 1.0001e0 }; %us<num_div> = per-iter($N, now - $t0); $acc += $x }
{ my $t0 = now; my $x = 1e0; my $c = 0; for ^$N { $c = $c + 1 if $x < 2e0 }; %us<num_cmp> = per-iter($N, now - $t0); $acc += $c }
{ my $t0 = now; my $x = 2e0; my $y = 0e0; for ^500 { $y = sqrt($x) }; %us<num_sqrt> = per-iter(500, now - $t0); $acc += $y }
{ my $t0 = now; my $x = 2e0; my $y = 0e0; for ^100 { $y = sin($x) }; %us<num_sin> = per-iter(100, now - $t0); $acc += $y }
{ my $t0 = now; my $s = ''; for ^200 { $s = 1.2345678e0 ~ '' }; %us<num_to_str> = per-iter(200, now - $t0); $acc += $s.chars }

# The loops computed what they should (so none was skipped).
my $want = 2500e0 + 1.0001e0 ** 5000 + 1.0001e0 ** -5000 + 5000 + 2e0.sqrt + 2e0.sin + 9;
ok abs($acc - $want) < 1e-6 * $want, "every loop ran";
ok %us<num_add> > %us<num_base_assign>, 'a Num add costs more than the loop alone';
ok %us.values.grep(* > 0).elems == %us.elems, 'every timing is positive';

for %us.keys.sort -> $k {
    say "# metric hw.{$k}_us %us{$k}";
}

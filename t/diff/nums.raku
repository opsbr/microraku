# difftest: num-digits=12
# Num (double) arithmetic; rounding hides last-digit formatting differences.
say 1e0 / 3;
say 0.1e0 + 0.2e0;
say 2e0.sqrt;
say 1e10 * 1e10;
say 3.5e0.floor, ' ', 3.5e0.ceiling, ' ', (-2.5e0).abs;
say 10e0 ** -3;
say pi.round(0.001e0);

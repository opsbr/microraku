# Instant and Duration: types of the arithmetic and how they print
# (`now` itself differs: Rakudo counts TAI seconds since 1970, microraku
# the HAL clock since boot).
my $d = Duration.new(1.5);
say $d;
say $d.raku;
say Duration.new(2).raku;
say $d.WHAT;
say ($d + 1).WHAT, ' ', $d + 1;
say ($d - $d).WHAT;
say (3 - $d).WHAT;
say $d ~~ Real;
my $t = now;
say $t.WHAT;
say ($t + 1).WHAT, ($t - 1).WHAT, (1 + $t).WHAT, ($t + $d).WHAT;
say ($t - $t).WHAT;
say $t + 0.5 - $t;
say $t < $t + 1, ' ', $t == $t, ' ', $t ~~ Real;
say (now - $t) >= 0;
say ($t + 2 - $t).Int;

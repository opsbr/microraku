# requires: gc-free 177000
# Allocation churn: far more garbage than the 400 KB GC heap holds, so the
# collector runs repeatedly on the M33 (see `gc-runs` in the stats line).

my $kept = 0;
for ^60 -> $round {
    my @tmp = (^100).map({ "s$_" ~ $round });
    my %idx = @tmp.kv.map(-> $k, $v { $v => $k });
    $kept += %idx.elems;
}
say "built and dropped {$kept} strings";

my @live;
for ^2000 { @live.push: [$_, $_ * 2, "x$_"] }
say @live.elems, ' ', @live[1999][2], ' ', @live.map(*[1]).sum;

my $s = '';
$s ~= $_ for ^500;
say $s.chars;

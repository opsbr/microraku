# requires: gc-free 134000
# Tier 2: the longest garbage-collection pause on the board with 100 KB
# of live data (a 25,000-slot array) in the 320 KiB GC heap (384 KiB before M4), while a loop
# drops 1.6 KB arrays (about ten collections). The pause is the VM's own
# measurement (`gc-max-pause-us` of `microraku --board --info`, timed on
# the 1 MHz system timer); the line below tells tools/run-hw to read it
# after the program and check it against budgets.toml [gc.<board>] max_pause_us:
#
# hw-info-metric: gc.max_pause_us gc-max-pause-us
#
# `hw.gc_stall_max_us` is the same seen from Raku: the longest gap
# between two iterations (a pause plus one iteration).
use Test;
plan 2;

my @live;
@live[24_999] = 0;

sub churn() {
    my @junk;
    @junk[399] = 1;
    @junk.elems
}

my $t = now;
my $stall = 0;
my $dropped = 0;
for ^1500 {
    $dropped += churn();
    my $t2 = now;
    $stall = $t2 - $t if $t2 - $t > $stall;
    $t = $t2;
}
is $dropped, 600_000, '1500 arrays of 400 slots dropped';
is @live.elems, 25_000, 'the live set survived every collection';
say "# metric hw.gc_stall_max_us {($stall * 1e6).round}";

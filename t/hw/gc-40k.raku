# requires: gc-free 68000
# Tier 2: the longest garbage-collection pause with 40 KB of live data (a
# 10,000-slot array), the live set ADR 0014 D3 asks the Pico (RP2040) to
# hold, while a loop drops 1.6 KB arrays: every board runs it (gc.raku's
# 100 KB live needs more GC heap than the Pico has). On the Pico 2 that is
# a few collections of a big heap; on the Pico, many of a small one. The
# pause is the VM's own measurement (`gc-max-pause-us` of `microraku
# --board --info`); tools/run-hw reads it after the program and checks it
# against boards/<board>/budgets.toml [gc.<board>] max_pause_40k_us:
#
# hw-info-metric: gc.max_pause_40k_us gc-max-pause-us
#
# The longest mark (roots, drain and overflow rescan) and sweep (ADR 0015
# D9):
#
# hw-info-metric: gc.max_mark_40k_us gc-max-mark-us
# hw-info-metric: gc.max_sweep_40k_us gc-max-sweep-us
#
# `hw.gc_40k_stall_max_us` is the same seen from Raku: the longest gap
# between two iterations (a pause plus one iteration).
use Test;
plan 2;

my @live;
@live[9_999] = 0;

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
is @live.elems, 10_000, 'the live set survived every collection';
say "# metric hw.gc_40k_stall_max_us {($stall * 1e6).round}";

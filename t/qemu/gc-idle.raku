# requires: gc-free 142000
# ADR 0015 D5 on tier 1: idle-time collection. A react loop ticks every
# 0.3 s of virtual time (2.3M instructions at QEMU's 128 ns each) and
# drops four 4 KB arrays per tick next to 100 KB of live data, so the heap
# fills up between ticks while the board sleeps most of the time. With
# GC::idle on, the collection that the allocations would otherwise make
# inside a tick runs at idle instead: when the heap is near full (3/4 of
# the last free space allocated since the last collection) and the next
# tick is far enough away (at least twice the expected pause and 10 ms).
#
# The suite runner logs the program's GC intervals; `xtask budgets`
# turns them into `gc-idle-idle-share_min`, the permille of its
# collections that ran at idle (budgets.toml [qemu], D10: >= 900). The
# tether board and tier 2 run it in real time: 24 ticks, 7 s. A quarter of
# the free space must hold a tick's garbage, or the heap runs out inside a
# tick before the idle collection is due; small arrays need no long free
# run.
use GC;

GC::idle(True);

sub churn($n) {
    my @junk;
    @junk[999] = $n;
    @junk.elems
}

my @live;
@live[24_999] = 0;
my $ticks = 0;
my $dropped = 0;
react {
    whenever Supply.interval(0.3) -> $n {
        $dropped += churn($n) for ^4;
        done if ++$ticks == 24;
    }
}
say "ticked $ticks times, dropped $dropped slots, kept {@live.elems}";
say "idle collection was on: {GC::idle()}";

# requires: gc-free 74000
# Tier 2: edge latency while the collector runs, as latency-gc.raku but
# next to 40 KB of live data (a 10,000-slot array), the live set ADR 0014
# D3 asks the Pico (RP2040) to hold, so every board runs it (latency-gc's
# 100 KB needs more GC heap than the Pico has; the tag is this program's
# need on the host less the host VM's boot heap, as D8 measures them).
# GPIO 2 must be unconnected. A timer body flips its pull every 10 ms (200
# edges); a second timer drops a 400-slot array (1.6 KB) every 4.7 ms, so
# collections run during the phase and delay whatever is queued behind
# them.
#
# This phase runs in a VM of its own, first thing after the live data is
# made: it measures how fast an edge reaches its body while collections
# run, not what an earlier phase left in the heap. And it must not
# saturate the CPU, or the median measures a growing queue instead of the
# event path: tools/run-hw reads the share of the run the CPU slept from
# `--info` and checks it against budgets.toml [hw.<board>] (a run with no sleep
# at all fails):
#
# hw-info-metric: hw.edge_gc_40k_idle_pct_min idle-pct
#
# Prints TAP and `# metric hw.KEY VALUE` lines (budgets.toml [hw.<board>]).
use Test;
use Board;
plan 3;

my $EDGES = 200;
my $p = Pin.new(2, :in, :pull-down);

sub us($d) { ($d * 1e6).round }
sub median(@xs) { my @s = @xs.sort; @s[@s.elems div 2] }

# Garbage, dropped on return (as in t/qemu/react-blink.raku).
sub churn($n) {
    my @junk;
    @junk[$n - 1] = 1;
    @junk.elems
}

my @live;
@live[9_999] = 0;

# The times the stimulus was given, in place: the window from `now` to
# the edge (the lag) holds no allocation but `now`'s Instant, so a
# collection cannot land inside it because @pulled grew (ADR 0015 step 1
# measured that as a 4.3 ms lag on the 40 KB program, one whole pause).
my @pulled;
@pulled[$EDGES - 1] = 0;
my (@lag, @lat);
my $made = 0;
my $churned = 0;
my $d0 = $p.dropped;
react {
    whenever $p.edges -> $e {
        my $t = now;
        @lat.push(us($t - $e.at));
        @lag.push(us($e.at - @pulled[@lat.elems - 1]));
        done if @lat == $EDGES;
    }
    whenever Supply.interval(0.01) {
        if $made < $EDGES {
            @pulled[$made] = now;
            $p.pull($made++ %% 2 ?? 'up' !! 'down');
        }
    }
    # 4.7 ms, not 5: a period dividing the 10 ms stimulus would always put
    # the churn bodies at the same place against the edges (t/hw/mmio-edges.raku).
    whenever Supply.interval(0.0047) { $churned += churn(400) }
    whenever Promise.in($EDGES * 0.01 + 2) { done }
}
is @lat.elems, $EDGES, 'every edge arrived';
is $p.dropped - $d0, 0, 'none dropped';
ok @live.elems == 10_000, 'the live set survived';
say "# metric hw.edge_gc_40k_latency_median_us {median(@lat)}";
say "# metric hw.edge_gc_40k_latency_max_us {@lat.max}";
say "# metric hw.edge_gc_40k_lag_max_us {@lag.max}";
say "# gc: latency min {@lat.min} median {median(@lat)} max {@lat.max} us; "
    ~ "lag min {@lag.min} median {median(@lag)} max {@lag.max} us; {$churned div 400} arrays dropped";
$p = Pin.new(2, :in, :pull-down);

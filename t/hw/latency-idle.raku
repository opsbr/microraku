# Tier 2: how long a real pin edge takes to reach its `whenever` body on
# an idle board. Its test pin `TEST0` must be unconnected (see
# edges.raku): a timer body flips its pull, the pad changes, and the GPIO
# interrupt's edge task stamps the edge (`Edge.at`) and queues it.
# Measured, in microseconds of the board's clock:
#
#   lag      `now` before the pull call -> Edge.at (the native call and
#            the interrupt path to the stamp)
#   latency  Edge.at -> `now` at the start of the whenever body (the end
#            of the timer body, the scheduler's drain of the EventRing,
#            the Supply pump, Edge.new and the react's lock)
#
# 200 edges, one every 10 ms. latency-gc.raku measures the same under
# collector load, in a VM of its own: run in one program, the second
# phase's numbers depended on the heap the first one left behind.
# Prints TAP and `# metric hw.KEY VALUE` lines, which tools/run-hw checks
# against boards/<board>/budgets.toml [hw.<board>].
use Test;
use Board;
plan 2;

my $EDGES = 200;
my $p = Pin.new('TEST0', :in, :pull-down);

sub us($d) { ($d * 1e6).round }
sub median(@xs) { my @s = @xs.sort; @s[@s.elems div 2] }

my @pulled;
my (@lag, @lat);
my $made = 0;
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
            @pulled.push(now);
            $p.pull($made++ %% 2 ?? 'up' !! 'down');
        }
    }
    whenever Promise.in($EDGES * 0.01 + 2) { done }
}
is @lat.elems, $EDGES, 'every edge arrived';
is $p.dropped - $d0, 0, 'none dropped';
say "# metric hw.edge_idle_latency_median_us {median(@lat)}";
say "# metric hw.edge_idle_latency_max_us {@lat.max}";
say "# metric hw.edge_idle_lag_max_us {@lag.max}";
say "# idle: latency min {@lat.min} median {median(@lat)} max {@lat.max} us; "
    ~ "lag min {@lag.min} median {median(@lag)} max {@lag.max} us";
$p = Pin.new('TEST0', :in, :pull-down);

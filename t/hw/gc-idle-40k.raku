# requires: chip rp2040
# Tier 2, ADR 0015 D5: t/hw/gc-idle.raku with 40 KB of live data (a
# 10,000-slot array), the live set ADR 0014 D3 asks the Pico (RP2040) to
# hold. A timer ticks every 50 ms and its body drops an 8 KB array; the
# board sleeps most of the time while the heap fills up, and with GC::idle
# on the collection runs at idle, when the heap is near full and the next
# tick is at least 10 ms (and twice the expected pause) away.
#
# Prints `# metric` lines (budgets.toml [gc.<board>], [hw.<board>]):
#   gc.idle_share_40k_pct_min          the share of the collections made at idle
#   gc.idle_overruns_40k_max           idle collections that outlasted their slack
#   hw.gc_idle_40k_timer_late_max_us   the latest tick against its schedule
use Test;
use GC;
plan 4;

sub us($d) { ($d * 1e6).round }

sub churn($n) {
    my @junk;
    @junk[1_999] = $n;
    @junk.elems
}

my @live;
@live[9_999] = 0;
my $TICKS = 200;
my @t;
@t[$TICKS - 1] = 0;
my $was = GC::idle(True);
GC::trace(512);
my %i0 = GC::info();
react {
    whenever Supply.interval(0.05) -> $n {
        @t[$n] = now;
        churn($n);
        done if $n == $TICKS - 1;
    }
}
my %i = GC::info();
my @log = GC::trace-log();
GC::trace(0);
GC::idle($was);
my $runs = %i<gc-runs> - %i0<gc-runs>;
my $idle = %i<gc-idle-runs> - %i0<gc-idle-runs>;
my $over = %i<gc-idle-overruns> - %i0<gc-idle-overruns>;
ok $runs > 0, "the heap filled up and was collected";
ok $idle * 10 >= $runs * 9, "at least 90% of the collections at idle";
is $over, 0, 'no idle collection outlasted its slack';
ok @live.elems == 10_000, 'the live set survived';
# Tick 0 fires as the interval starts; the schedule counts from tick 1.
my @late = (1 ..^ $TICKS).map({ us(@t[$_] - @t[1] - ($_ - 1) * 0.05) });
my $floor = @late.min;
@late = @late.map(* - $floor);
say "# metric gc.idle_share_40k_pct_min {($idle * 100 div ($runs max 1))}";
say "# metric gc.idle_overruns_40k_max $over";
say "# metric hw.gc_idle_40k_timer_late_max_us {@late.max}";
my @pauses = @log.grep({ $_[2] ne 'sweep' }).map({ $_[1] - $_[0] });
say "# gc-idle-40k: $runs collections, $idle at idle, pauses {@pauses.join(' ')} us; "
    ~ "tick lateness max {@late.max} us";

# requires: chip rp2040|esp32c3|esp32s3
# (The chips whose boards have less GC heap free after boot than
# t/hw/gc-idle.raku's `gc-free 200000` but enough for a 40 KB live set:
# the Pico, the ESP32-C3 boards (about 155 KB) and the S3 boards with
# their GC heap in internal RAM (about 152 KB). A requirement tag has no
# upper bound, so this is by chip: an S3's `gc-psram` build runs both
# programs; the Pico 2 and the C6 run t/hw/gc-idle.raku.)
# Tier 2, ADR 0015 D5: t/hw/gc-idle.raku with 40 KB of live data (a
# 10,000-slot array), the live set ADR 0014 D3 asks the Pico (RP2040) to
# hold. A timer ticks every 50 ms and its body drops an 8 KB array; the
# board sleeps most of the time while the heap fills up, and with GC::idle
# on the collection runs at idle, when the heap is near full and the next
# tick is at least 10 ms (and twice the expected pause) away.
#
# A heap with more free space than an internal-RAM heap of these chips
# gets a ballast string first that leaves 160 KiB free (the C3's 155,312 B
# and the PaperS3's 152,144 B after boot, the Pico's ~80-92 KB, get
# none): on a PSRAM heap (an S3's `gc-psram` build, 8 MiB) 200 ticks of 8
# KB would never fill it (no collection at all), and with the ballast it
# collects about as often as the same board's internal heap, so the
# metrics stay comparable (as t/hw/gc-idle.raku's ballast does with the
# Pico 2). The array's 10,000 slots take 64 KiB (16,384 slots of 4 B),
# each tick's 2,000 about 9 KB.
#
# Prints `# metric` lines (budgets.toml [gc.<board>], [hw.<board>]):
#   gc.idle_share_40k_pct_min          the share of the collections made at idle
#   gc.idle_overruns_40k_max           idle collections that outlasted their slack
#   hw.gc_idle_40k_timer_late_max_us   the latest tick against its schedule
use Test;
use GC;
plan 4;

sub us($d) { ($d * 1e6).round }

# The free space the ballast leaves: 160 KiB, above any internal heap's
# here. `heap-free` counts the garbage of the program's start as in use,
# as on a board without a ballast (no collection first: one would leave
# its holes below the ballast); the ballast takes one piece of the
# largest free run.
my $FREE_CAP = 163_840;
my $extra = GC::info()<heap-free> - $FREE_CAP;
$extra = $extra min (GC::info()<largest-free> - 64) if $extra > 0;
my $ballast = $extra > 0 ?? 'x' x $extra !! '';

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
        # The tick's time as an Int of microseconds: a small Int is no heap
        # object, while a Num kept per tick would fragment the free heap
        # between the ticks' 8 KB arrays (on an ESP32-S3 with 88 KB free,
        # allocation had to collect from tick ~180 on, M9 step 10).
        @t[$n] = us(now);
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
my @late = (1 ..^ $TICKS).map({ @t[$_] - @t[1] - ($_ - 1) * 50_000 });
my $floor = @late.min;
@late = @late.map(* - $floor);
say "# metric gc.idle_share_40k_pct_min {($idle * 100 div ($runs max 1))}";
say "# metric gc.idle_overruns_40k_max $over";
say "# metric hw.gc_idle_40k_timer_late_max_us {@late.max}";
my @pauses = @log.grep({ $_[2] ne 'sweep' }).map({ $_[1] - $_[0] });
say "# gc-idle-40k: $runs collections, $idle at idle, pauses {@pauses.join(' ')} us; "
    ~ "tick lateness max {@late.max} us; ballast {$ballast.chars} B";

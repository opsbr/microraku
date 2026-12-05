# Tier 2: how punctual timers and `sleep` are on the board's real clock.
#
#   Supply.interval(0.01), 300 ticks (3 s): a HAL timer on the 1 MHz
#   system timer with an absolute schedule, so the k-th body should start
#   at start + k * 10 ms plus a constant path latency. `lateness` is each
#   tick's `now` minus that schedule, relative to the earliest tick
#   (the schedule's start is not visible to Raku):
#     timer_jitter_max_us   the spread: max lateness
#     timer_drift_us        mean lateness of the last 50 ticks minus the
#                           first 50: an absolute schedule does not drift
#   sleep 0.01, 50 times: how much later than asked it returns
#     sleep_overshoot_median_us / _max_us
#
# tools/run-hw checks the `# metric` lines against
# boards/<board>/budgets.toml [hw.<board>].
use Test;
use Board;
plan 4;

sub us($d) { ($d * 1e6).round }
sub median(@xs) { my @s = @xs.sort; @s[@s.elems div 2] }
sub mean(@xs) { @xs.sum / @xs.elems }

my @t;
react {
    whenever Supply.interval(0.01) -> $i {
        @t.push(now);
        done if $i == 299;
    }
}
is @t.elems, 300, '300 ticks of Supply.interval(0.01)';
# Tick 0 fires as the interval starts, while the react is still setting
# up; the schedule is measured from tick 1.
my @late = (1..299).map({ us(@t[$_] - @t[1] - ($_ - 1) * 0.01) });
my $floor = @late.min;
@late = @late.map(* - $floor);
my $drift = (mean(@late.tail(50)) - mean(@late.head(50))).round;
cmp-ok abs($drift), '<', 1000, 'no drift over 3 s (absolute schedule)';
say "# metric hw.timer_jitter_max_us {@late.max}";
say "# metric hw.timer_drift_us {abs $drift}";
say "# interval: lateness median {median(@late)} max {@late.max} us above the earliest; drift $drift us";

my @over;
for ^50 {
    my $a = now;
    sleep 0.01;
    @over.push(us(now - $a - 0.01));
}
ok @over.min >= 0, 'sleep never returns early';
say "# metric hw.sleep_overshoot_median_us {median(@over)}";
say "# metric hw.sleep_overshoot_max_us {@over.max}";
say "# sleep 0.01: overshoot min {@over.min} median {median(@over)} max {@over.max} us";

# Promise.in on the scheduler's own timers: also never early.
my $a = now;
await Promise.in(0.05);
ok us(now - $a) >= 50_000, 'Promise.in(0.05) is kept no earlier than 50 ms';

# Tier 2: an idle board sleeps. The program waits 3 s in a react whose
# only work is a 10 Hz timer; the firmware counts the time its main loop
# spends in WFI (`idle-ms` of `microraku --board --info`), and
# tools/run-hw turns the counts before and after the run into the share
# of the run the CPU slept (`idle-pct`, which also covers sending the
# program and booting its VM) and checks it against
# boards/<board>/budgets.toml [hw.<board>]:
#
# hw-info-metric: hw.idle_pct_min idle-pct
#
# A board that polled instead of sleeping would show close to 0.
use Test;
plan 1;

my $ticks = 0;
react {
    whenever Supply.interval(0.1) { $ticks++ }
    whenever Promise.in(3) { done }
}
cmp-ok $ticks, '>=', 30, 'the timer kept ticking while the board slept';

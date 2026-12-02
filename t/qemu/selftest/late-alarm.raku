# tools/test-run-qemu: a correct program that the board runs with every
# alarm 5 ms late (the suite's `late-alarm` flag; ports/qemu/src/hal.rs,
# LATE_ALARM_US). It sleeps toward a deadline, awaits a HAL timer and
# reacts to a periodic one, but prints no time and writes no pin, so its
# output matches the host's and only the board's punctuality check can
# catch the late alarms: tools/run-qemu must fail it with "the board acted
# late".
# qemu-flags: late-alarm
sleep 0.05;
await Promise.in(0.1);
my $ticks = 0;
react {
    whenever Supply.interval(0.1) -> $n {
        done if ++$ticks == 4;
    }
}
say "slept, awaited and ticked $ticks times";

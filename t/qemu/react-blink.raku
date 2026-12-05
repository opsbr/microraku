# requires: gc-free 142000, led
# The tier-1 rehearsal of M2's blink: a react loop on the board's event
# path. Supply.interval runs on a HAL timer, so every tick is the alarm
# interrupt pushing TimerFired into the EventRing, the scheduler draining
# it and the whenever body toggling the LED (`'LED'`: GPIO 25 on the
# Picos and QEMU, the board's own on an ESP board). Each tick also
# drops an 8 KB array, so the GC runs inside the loop, with 100 KB of live
# data to mark.
#
# tools/run-qemu compares the output and the LED's timeline with the
# host's, and the firmware reports `# icount react-blink-event-latency-max`
# (interrupt to the toggle, on an idle board) and
# `# icount react-blink-gc-max-pause` (budgets.toml [qemu]).
use Board;

# Garbage: an array grown to 2000 slots, dropped on return. A sub, so its
# cost comes after the toggle that the latency is measured to.
sub churn($n) {
    my @junk;
    @junk[1_999] = $n;
    @junk.elems
}

my $led = Pin.new('LED', :out);
my @live;
@live[24_999] = 0;
my $ticks = 0;
my $dropped = 0;
react {
    whenever Supply.interval(0.1) -> $n {
        $led.toggle;
        $dropped += churn($n);
        done if ++$ticks == 40;
    }
}
say "toggled $ticks times; the LED is {$led.read ?? 'on' !! 'off'}";
say "dropped $dropped slots, kept {@live.elems}";

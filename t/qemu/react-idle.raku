# requires: led
# The tier-1 event path at its leanest: a react loop whose whenever body
# toggles the LED (`'LED'`: GPIO 25 on the Picos and QEMU) first and allocates almost nothing, so the
# board is idle and the heap quiet whenever the alarm interrupt fires.
#
# Its ratchets (budgets.toml [qemu]) measure the event path alone:
# `react-idle-event-poll-max` from the alarm interrupt to the scheduler's
# drain of the EventRing (interrupt entry, the handler, the wake-up from
# WFI and `Events::poll_event`), and `react-idle-event-latency-max` on to
# the toggle (the Supply pump, the react lock and the body's start).
# react-blink.raku measures the same after a garbage-heavy body.
use Board;

my $led = Pin.new('LED', :out);
react {
    whenever Supply.interval(0.05) -> $n {
        $led.toggle;
        done if $n == 19;
    }
}
say "toggled 20 times; the LED is {$led.read ?? 'on' !! 'off'}";

# MicroRaku::Blinky 0.2.0 (fixture package for t/pkg): says each step.
unit module MicroRaku::Blinky;

use Board;
use MicroRaku::Timing;

#| Blinks the LED on GPIO $pin $times times, saying each step.
sub blink($pin, :$times = 3, :$ms = 100) is export {
    my $led = Pin.new($pin, :out);
    for 1..$times -> $i {
        $led.high;
        say "blink $i: on";
        pause-ms($ms);
        $led.low;
        say "blink $i: off";
        pause-ms($ms);
    }
}

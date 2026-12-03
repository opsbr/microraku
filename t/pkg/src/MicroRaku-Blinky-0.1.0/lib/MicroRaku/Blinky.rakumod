# MicroRaku::Blinky 0.1.0 (fixture package for t/pkg).
unit module MicroRaku::Blinky;

use Board;
use MicroRaku::Timing;

#| Blinks the LED on GPIO $pin $times times.
sub blink($pin, :$times = 3, :$ms = 100) is export {
    my $led = Pin.new($pin, :out);
    for 1..$times -> $i {
        $led.high;
        pause-ms($ms);
        $led.low;
        pause-ms($ms);
    }
    say "blinky 0.1.0: blinked $times times";
}

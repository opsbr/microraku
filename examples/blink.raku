# Blink: toggle the Pico 2's LED (GPIO 25) every half second, five times.
#
#   microraku examples/blink.raku
#   microraku --trace-pins examples/blink.raku   # + the LED's timeline
#
# On the host the pins and the clock are hal-fake's (a virtual clock: the
# program finishes at once, and the pin log shows the virtual times).
use Board;

my $led = Pin.new(25, :out);

react {
    whenever Supply.interval(0.5) -> $n {
        $led.toggle;
        done if $n == 9;
    }
}
say "blinked 5 times; the LED is {$led.read ?? 'on' !! 'off'}";

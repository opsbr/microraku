# Blink: toggle the board's LED every half second, five times. `'LED'` is
# the board's own name for it (GPIO 25 on a Pico 2 and a Pico, and on the
# host's simulated board), so the same program runs on every board.
#
#   microraku examples/blink.raku
#   microraku --trace-pins examples/blink.raku   # + the LED's timeline
#
# On a board (docs/board.md) the real LED blinks, in real time:
#
#   microraku --board auto examples/blink.raku
#   microraku --board auto --install examples/blink.raku   # at every power-up
#
# On the host the pins and the clock are hal-fake's (a virtual clock: the
# program finishes at once, and the pin log shows the virtual times).
# A board without an `LED` pin (the Nesso N1's LED is behind an I/O
# expander) skips it: tools/run-hw installs a program without one there.
# requires: led
use Board;

my $led = Pin.new('LED', :out);

react {
    whenever Supply.interval(0.5) -> $n {
        $led.toggle;
        done if $n == 9;
    }
}
say "blinked 5 times; the LED is {$led.read ?? 'on' !! 'off'}";

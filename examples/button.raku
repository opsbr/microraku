# The README example: blink the LED (GPIO 25) and report presses of a
# button on GPIO 15 (pulled up: a press pulls it low). The last whenever
# ends the demo after 3 seconds; on a board you would leave it out.
#
#   microraku --events examples/button.events examples/button.raku
#   microraku --trace-pins --events examples/button.events examples/button.raku
#
# On a Pico 2, with a push button between GPIO 15 and GND, press it while
# the LED blinks (`--board` takes no event script: the presses are real):
#
#   microraku --board auto examples/button.raku
#
# button.events scripts the presses on hal-fake's virtual clock, so the
# output is the same every run. The body prints the edge's own time (the
# Instant the interrupt recorded), not `now`: `now` is a little later on a
# real board (tools/run-qemu runs this on QEMU and compares the output).
use Board;

my $led    = Pin.new(25, :out);
my $button = Pin.new(15, :in, :pull-up);

react {
    whenever Supply.interval(0.5)   { $led.toggle }
    whenever $button.falling -> $at { say "pressed at $at" }
    whenever Promise.in(3)          { done }
}
say "presses lost to a full event queue: {$button.dropped}";

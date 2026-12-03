# A sample package module (fixture): blinks a pin through Board, timed by
# its dependency MicroRaku::Timing.
unit module MicroRaku::Blinky;
use Board;
use MicroRaku::Timing;

sub blink(Pin $p, Int $times) is export {
    my @log;
    for ^$times {
        $p.toggle;
        @log.push: +$p.read;
        pause(1);
    }
    @log
}
sub blinky-source() is export { $?FILE }

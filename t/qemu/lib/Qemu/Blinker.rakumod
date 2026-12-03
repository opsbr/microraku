# A module that drives a pin through Board and keeps state of its own.
unit module Qemu::Blinker;
use Board;
use Qemu::Regs;
say 'Blinker mainline';
my $toggles = 0;
sub blink(Pin $p, Int $n) is export {
    for ^$n { $p.toggle; $toggles++; count-read() }
    $toggles
}
sub toggles() is export { $toggles }

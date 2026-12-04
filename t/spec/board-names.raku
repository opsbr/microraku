# requires: chip rp2350|rp2040
# The board as programs see it (ADR 0014 D6): `Board::name()`,
# `Board::chip()` and pins named as the board names them. The host's
# simulated board is `sim`, QEMU's `qemu`, the browser playground's
# `playground` (ADR 0017); all have an RP2350's register map (the chip a
# program sees) and a Pico 2's pin names. tools/run-hw
# runs it on the boards too (`pico2`, `pico`), against the host's output,
# so no test names the board in its description. The ESP boards have
# names, chips and an `LED` of their own (ADR 0018 D11): not this file's.
use Test;
use Board;
plan 9;

my %chip-of = sim => 'rp2350', qemu => 'rp2350', playground => 'rp2350',
             pico2 => 'rp2350', pico => 'rp2040';
ok %chip-of{Board::name()}.defined, 'Board::name() names a known board';
is Board::chip(), %chip-of{Board::name()}, "Board::chip() is that board's register map";
isa-ok Board::name(), Str, 'the name is a Str';

my $led = Pin.new('LED', :out);
is $led.number, 25, "Pin.new('LED') is the board's LED, GPIO 25";
is $led.gist, 'Pin(25, :out)', 'a pin by name is an ordinary pin';
$led.high;
ok $led.read, 'and drives it';
is Pin.new('GP15', :in, :pull-up).number, 15, 'GP15 is a header pin';

my $m = '';
try { Pin.new('GP29', :out); CATCH { default { $m = .message } } }
ok $m.ends-with(') has no pin named GP29'), 'a name the board does not have dies';
ok $m.starts-with('this board ('), 'naming the board';

# requires: chip rp2350|rp2040, led
# The board as programs see it (ADR 0014 D6): `Board::name()`,
# `Board::chip()` and pins named as the board names them. The host's
# simulated board is `sim`, QEMU's `qemu`, the browser playground's
# `playground` (ADR 0017); all have an RP2350's register map (the chip a
# program sees) and a Pico 2's pin names. tools/run-hw runs it on the
# boards too (`pico2`, `pico`, `nano-rp2040`), against the host's output,
# so no test names the board, a pin number or a pin name in its
# description: each board's facts come from the tables below, keyed by
# `Board::name()` (the boards' definitions: ports/rp2/logic/src/boards.rs).
# The ESP boards have names, chips and an `LED` of their own (ADR 0018
# D11): not this file's.
use Test;
use Board;
plan 12;

# The register map each board has.
my %chip-of = sim => 'rp2350', qemu => 'rp2350', playground => 'rp2350',
              pico2 => 'rp2350', pico => 'rp2040', nano-rp2040 => 'rp2040';
# `LED`'s GPIO: a Pico's is GPIO 25, the Nano RP2040 Connect's D13 GPIO 6.
my %led-of = sim => 25, qemu => 25, playground => 25,
             pico2 => 25, pico => 25, nano-rp2040 => 6;
# The last `GP` pin: a Pico's header ends at GP28, the Nano names every
# GPIO (A3 is GPIO 29).
my %last-of = sim => 28, qemu => 28, playground => 28,
              pico2 => 28, pico => 28, nano-rp2040 => 29;
# `TEST0` and `TEST1`: GPIO 2 and 3 on a Pico, D2 and D3 (GPIO 25 and 15)
# on the Nano.
my %test0-of = sim => 2, qemu => 2, playground => 2,
               pico2 => 2, pico => 2, nano-rp2040 => 25;
my %test1-of = sim => 3, qemu => 3, playground => 3,
               pico2 => 3, pico => 3, nano-rp2040 => 15;

my $board = Board::name();
isa-ok $board, Str, 'the name is a Str';
ok %chip-of{$board}.defined, 'Board::name() names a known board';
is Board::chip(), %chip-of{$board}, "Board::chip() is that board's register map";

my $led = Pin.new('LED', :out);
is $led.number, %led-of{$board}, "Pin.new('LED') is the board's LED";
is $led.gist, "Pin(%led-of{$board}, :out)", 'a pin by name is an ordinary pin';
$led.high;
ok $led.read, 'and drives it';

is Pin.new('GP15', :in, :pull-up).number, 15, 'GP15 is a header pin';
my $last = %last-of{$board};
is Pin.new("GP$last", :in, :pull-up).number, $last, "the board's last pin by name";
is Pin.new('TEST0', :in, :pull-up).number, %test0-of{$board}, "TEST0 is the board's first test pin";
is Pin.new('TEST1', :in, :pull-up).number, %test1-of{$board}, "TEST1 is the board's second test pin";

my $beyond = 'GP' ~ ($last + 1);
my $m = '';
try { Pin.new($beyond, :out); CATCH { default { $m = .message } } }
ok $m.ends-with(") has no pin named $beyond"), 'a name the board does not have dies';
ok $m.starts-with('this board ('), 'naming the board';

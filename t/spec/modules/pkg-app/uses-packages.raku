# requires: pads, led
# A project with packages (ADR 0013): `use` finds modules of the packages
# in microraku.lock, installed in .microraku/dists/<sha256>/ (this is a
# hand-made cache; `microraku pkg install` writes the real one). The
# package reads the LED back after each step: `pads` (ADR 0018 D12), on
# the board's `LED` pin: `led`.
use Test;
use Board;
use MicroRaku::Blinky:ver<0.2+>:auth<zef:microraku>;
use MicroRaku::Timing:api<1>;

plan 4;

my $led = Pin.new('LED', :out);
is blink($led, 4).join(','), '1,0,1,0', 'a package module drives a pin';
is ticks(), 4, 'through its locked dependency';
ok blinky-source().contains('lib/MicroRaku/Blinky.rakumod (MicroRaku::Blinky:ver<0.2.0>:auth<zef:microraku>)'), '$?FILE names the package file and its identity';
ok True, 'adverbs matched the locked packages';

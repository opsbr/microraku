# requires: chip rp2350
# repr('MMIO') (ADR 0011): register maps reached through the board's HAL.
# On the host, hal-fake simulates the RP2350 blocks with the Pico 2's
# access rules (SIO GPIO registers, IO_BANK0, PADS_BANK0, TIMER0); on
# QEMU the board simulates the same, and tools/run-qemu checks that both
# print the same and write the same pins.
use Test;
use Board;
plan 55;

class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;                                   # 0x000
    has uint32 $.gpio-in;                                 # 0x004
    has uint32 $.gpio-hi-in;                              # 0x008
    has uint32 $.gpio-out      is rw is offset(0x010);    # gap at 0x00C
    has uint32 $!gpio-hi-out;                             # 0x014 (denied)
    has uint32 $.gpio-out-set  is rw is offset(0x018);
    has uint32 $.gpio-out-clr  is rw is offset(0x020);
    has uint32 $.gpio-out-xor  is rw is offset(0x028);
    has uint32 $.gpio-oe       is rw is offset(0x030);
    has uint32 $.gpio-oe-set   is rw is offset(0x038);
    has uint32 $.gpio-oe-clr   is rw is offset(0x040);
    has int32  $.cpuid-signed  is offset(0x100);          # a spinlock (denied)

    method toggle(Int $pin) { self.gpio-out-xor = 1 +< $pin }
    method out() { $!gpio-out }
    method hi-out($v) { $!gpio-hi-out = $v }
    # Read-modify-write through the private view: two accesses.
    method set-bit(Int $pin) { $!gpio-out = $!gpio-out +| (1 +< $pin) }
}

# One pad of PADS_BANK0: instances cover repeated registers.
class Pad is repr('MMIO') {
    has uint32 $.ctrl is rw;
}
sub pad(Int $n) { Pad.new(address => 0x4003_8004 + 4 * $n) }

# IO_BANK0's GPIOn_STATUS / GPIOn_CTRL pair.
class IoGpio is repr('MMIO') {
    has uint32 $.status;
    has uint32 $.ctrl is rw;
}

# ---- static access (the class is known here) ------------------------------------------
is SIO.cpuid, 0, 'CPUID reads 0 on core 0';
is SIO.address, 0xD000_0000, '.address of the type object';
my $led = Pin.new(25, :out);
nok SIO.gpio-out +& (1 +< 25), 'the LED starts low';
SIO.toggle(25);
ok $led.read, 'GPIO_OUT_XOR toggled the LED (seen through Pin)';
ok SIO.gpio-out +& (1 +< 25), 'GPIO_OUT shows it';
ok SIO.gpio-in +& (1 +< 25), 'GPIO_IN shows the driven pad';
ok SIO.gpio-oe +& (1 +< 25), 'GPIO_OE: Pin.new(25, :out) enabled the output';
is (SIO.gpio-out-clr = 1 +< 25), 1 +< 25, 'an assignment gives the value written';
nok $led.read, 'GPIO_OUT_CLR cleared it';
SIO.gpio-out-set = 1 +< 25;
ok $led.read, 'GPIO_OUT_SET';
SIO.gpio-out = 0;
is SIO.out, 0, '$!gpio-out reads inside the class';
SIO.set-bit(25);
ok $led.read, 'read-modify-write through $!gpio-out';
SIO.gpio-out-clr = +^0;
nok $led.read, 'a write coerces like a uint32 store: +^0 is 0xFFFFFFFF';

# ---- dynamic access (through a variable: bound natives) ------------------------------------
my $sio = SIO;
is $sio.cpuid, 0, 'a register through a variable';
$sio.gpio-out-xor = 1 +< 25;
ok $led.read, 'a setter through a variable';
is ($sio.gpio-out-xor = 1 +< 25), 1 +< 25, 'its value is the value written';
nok $led.read, 'and it toggled back';
is $sio.^name, 'SIO', '.^name';
ok SIO.can('gpio-out'), '.can sees the accessors';
nok SIO.can('gpio-hi-out'), 'private registers have none';

# ---- errors -------------------------------------------------------------------------------------
throws-like { SIO.hi-out(1) }, X::MMIO, message => 'Cannot write SIO.gpio-hi-out at 0xD0000014: this board does not allow writing this register',
    'GPIO_HI_OUT (the QSPI pins) is denied';
throws-like { SIO.cpuid-signed }, X::MMIO, 'a spinlock read is denied';
try { SIO.cpuid-signed }; my $err = $!;
is $err.register, 'SIO.cpuid-signed', 'X::MMIO.register';
is $err.address, 0xD000_0100, 'X::MMIO.address';
is $err.access, 'read', 'X::MMIO.access';
class Nowhere is repr('MMIO') is address(0x5000_0000) { has uint32 $.reg is rw }
throws-like { Nowhere.reg }, X::MMIO,
    message => 'Cannot read Nowhere.reg at 0x50000000: no register at this address on this board (not in its MMIO allow-list)',
    'an unlisted address';
throws-like { Nowhere.reg = 1 }, X::MMIO,
    message => 'Cannot write Nowhere.reg at 0x50000000: no register at this address on this board (not in its MMIO allow-list)',
    'and a write there';
throws-like { $sio.cpuid = 1 }, X::Method::NotFound, 'no setter without is rw';
throws-like { SIO.gpio-out = "x" }, X::TypeCheck::Assignment, 'a Str is not written';
throws-like { Pad.ctrl }, X::MMIO,
    message => "Cannot read Pad.ctrl: Pad has no address (declare it with 'is address(...)', or create an instance with Pad.new(address => ...))",
    'a class without an address needs an instance';

# ---- instances ----------------------------------------------------------------------------------
my $p2 = pad(2);
is $p2.address, 0x4003_800C, 'an instance has its address';
is $p2.raku, 'Pad.new(address => 1073971212)', '.raku shows the address, reads nothing';
is $p2.gist, 'Pad.new(address => 1073971212)', '.gist too';
my $button = Pin.new(2, :in);
my $g2 = IoGpio.new(address => 0x4002_8010);
is $g2.ctrl +& 0x1F, 5, 'IO_BANK0 FUNCSEL is SIO after Pin.new';
is $p2.ctrl +& 0b1100, 0, 'no pulls on an input without :pull-up';
ok $p2.ctrl +& 0x40, 'input enabled';
$p2.ctrl = ($p2.ctrl +& +^0b1100) +| 0b1000;
ok $button.read, 'PUE pulls the unconnected pin up';
ok SIO.gpio-in +& 0b100, 'GPIO_IN bit 2 follows';
ok $g2.status +& (1 +< 17), 'GPIO2_STATUS INFROMPAD follows';
$p2.ctrl = ($p2.ctrl +& +^0b1100) +| 0b0100;
nok $button.read, 'PDE pulls it down';
throws-like { Pad.new(address => 0x4003_8002) }, X::MMIO, 'a misaligned instance address';
throws-like { Pad.new(address => 2**32) }, X::MMIO, 'an address past 32 bits';
throws-like { Pad.new(ctrl => 5) }, X::AdHoc,
    message => 'Pad.new: MMIO classes take only :address (registers are written by assignment), not :ctrl',
    'registers are not .new arguments';
# `.clone` checks :address as `.new` does (the address is the only state).
is $p2.clone.address, $p2.address, ".clone keeps the address";
is $p2.clone(address => 0x4003_8010).address, 0x4003_8010, ".clone(:address) moves it";
throws-like { $p2.clone(address => 0x4003_8002) }, X::MMIO, ".clone refuses a misaligned address";
throws-like { $p2.clone(ctrl => 5) }, X::AdHoc,
    message => "Pad.clone: MMIO classes take only :address (registers are written by assignment), not :ctrl",
    "registers are not .clone arguments";
ok SIO.new.cpuid == 0, 'an instance of a class with an address';
isa-ok SIO.new, SIO, 'isa';

# ---- what Pin and the registers agree on (host, QEMU and the Pico 2) -------------------------
my $g25 = IoGpio.new(address => 0x4002_8000 + 8 * 25);
$led.high;
is $g25.status +& (1 +< 9 +| 1 +< 13), 1 +< 9 +| 1 +< 13, 'GPIO25_STATUS: OUTTOPAD and OETOPAD of a driven pin';
$led.low;
is $g25.status +& (1 +< 9), 0, 'OUTTOPAD follows the latch';
is $g2.status +& (1 +< 13), 0, 'an input has no OETOPAD';
$button.pull('up');
is $p2.ctrl +& 0b1100, 0b1000, 'Pin.pull shows in the pad register';
throws-like { $g2.ctrl = 5 +| 1 +< 28 }, X::MMIO, 'GPIOn_CTRL.IRQOVER is never written',
    message => 'Cannot write IoGpio.ctrl at 0x40028014: this board does not allow writing this register';
$g2.ctrl = 4;
$button = Pin.new(2, :in);
is $g2.ctrl +& 0x1F, 5, 'Pin.new routes a pin MMIO moved to another function back to SIO';

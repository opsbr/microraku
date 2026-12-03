# requires: chip rp2350
# repr('MMIO') on the board's registers (ADR 0011). Runs unchanged on the
# host (hal-fake's simulated RP2350 blocks), on QEMU (the suite board's
# copy of them) and on a Pico 2 (tools/run-hw), and the three must print
# the same: CPUID, the LED toggled through SIO's GPIO_OUT_XOR and read
# back, an unconnected GPIO following the pulls written to its PADS
# register, and the errors of a denied and an unlisted register. The
# loops at the end measure a register access on the M33: the static path
# (MMIOREAD/MMIOWRITE, the class known at compile time) and the dynamic
# one (a bound native through a variable); `# icount mmio-sio` is a
# ratchet in budgets.toml [qemu].
use Board;

class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;                                 # 0x000
    has uint32 $.gpio-in;                               # 0x004
    has uint32 $.gpio-out     is rw is offset(0x010);   # gap at 0x00C
    has uint32 $.gpio-out-xor is rw is offset(0x028);
    method toggle(Int $pin) { self.gpio-out-xor = 1 +< $pin }
}

# One pad of PADS_BANK0 per instance.
class Pad is repr('MMIO') {
    has uint32 $.ctrl is rw;
}

# Registers the boards refuse: CPUID declared writable, and an address
# outside every listed block.
class Bad is repr('MMIO') is address(0xD000_0000) { has uint32 $.cpuid is rw }
class Off is repr('MMIO') is address(0x5000_0000) { has uint32 $.reg }

say "cpuid: ", SIO.cpuid;

my $led = Pin.new(25, :out);
say "led before: ", SIO.gpio-out +> 25 +& 1;
SIO.toggle(25);
say "led after toggle: ", SIO.gpio-out +> 25 +& 1, " pad ", SIO.gpio-in +> 25 +& 1, " pin ", $led.value;
SIO.toggle(25);
say "led after second toggle: ", SIO.gpio-out +> 25 +& 1;

# GPIO 2 is not connected on a bare Pico 2: its pulls decide its level.
my $in = Pin.new(2, :in);
my $pad = Pad.new(address => 0x4003_8004 + 4 * 2);
$pad.ctrl = ($pad.ctrl +& +^0b1100) +| 0b1000;      # PUE
sleep 0.001;
say "pull-up: ", SIO.gpio-in +> 2 +& 1, " ", $in.value;
$pad.ctrl = ($pad.ctrl +& +^0b1100) +| 0b0100;      # PDE
sleep 0.001;
say "pull-down: ", SIO.gpio-in +> 2 +& 1, " ", $in.value;

try { Bad.cpuid = 1 };
say $!.^name, ": ", $!.message;
try { Off.reg };
say $!.^name, ": ", $!.message;

# The cost of one access: 200 static and 200 dynamic writes, then reads.
# They toggle the latch of GPIO 3, which is not an output (no pin writes,
# nothing driven on the board), an even number of times.
for ^200 { SIO.gpio-out-xor = 1 +< 3 }
my $sio = SIO;
for ^200 { $sio.gpio-out-xor = 1 +< 3 }
my $sum = 0;
$sum += SIO.cpuid for ^200;
$sum += $sio.cpuid for ^200;
say "loops: ", $sum, " latch ", SIO.gpio-out +> 3 +& 1, " led ", $led.value;

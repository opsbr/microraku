# requires: chip rp2040, led
# Tier 2: repr('MMIO') on an RP2040 board's real registers (ADR 0011), as
# t/hw/mmio.raku on the Pico 2, through the firmware's RP2040 allow-list
# (rp2_logic::mmio::RP2040, ADR 0014 D1): the same blocks at the RP2040's
# addresses and SIO offsets, and its pads have no ISO bit. UNVERIFIED on a
# Pico 1 and on a Nano RP2040 Connect (none was at hand when it was
# written, M6; the Nano's board definition came later). Board-only: what it
# checks is what only silicon has (the pad and function bits the chip
# reports back, its 1 MHz timer, the drive of a real pad), plus every kind
# of refused access, each of which must give its X::MMIO and leave the
# board running. t/spec/mmio.raku and t/qemu/mmio-sio.raku cover the
# language side and also run here through tools/run-hw's host comparison.
#
# Board-aware: the pins are the board's `TEST0` (unconnected, as for
# edges.raku) and `LED`, by their GPIO numbers (`Pin.number`), and every
# GPIO register address below is computed from those (IO_BANK0
# 0x4001_4000 + 8n, PADS_BANK0 0x4001_C004 + 4n, SIO bit n; the allow-list
# has all of GPIO 0-29). On a Pico TEST0 is GPIO 2 and the LED GPIO 25; on
# a Nano RP2040 Connect TEST0 is GPIO 25 (D2) and the LED GPIO 6 (D13),
# and its GPIO 2 (the NINA-W102's boot strap) is never touched.
use Test;
use Board;
plan 46;

class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;                                 # 0x000
    has uint32 $.gpio-in;                               # 0x004
    has uint32 $.gpio-hi-in;                            # 0x008
    has uint32 $.gpio-out      is rw is offset(0x010);
    has uint32 $.gpio-out-set  is rw;                   # 0x014
    has uint32 $.gpio-out-clr  is rw;                   # 0x018
    has uint32 $.gpio-out-xor  is rw;                   # 0x01C
    has uint32 $.gpio-oe       is rw;                   # 0x020
    has uint32 $.gpio-hi-out   is rw is offset(0x030);  # QSPI pins, denied
    has uint32 $.spinlock31    is offset(0x17C);        # reading claims it: denied
}

# IO_BANK0: one GPIO's STATUS/CTRL pair per instance.
class IoGpio is repr('MMIO') {
    has uint32 $.status;                                # OUTTOPAD 9, OETOPAD 13, INFROMPAD 17
    has uint32 $.ctrl is rw;                            # FUNCSEL 0-4, IRQOVER 28-29
}
sub io(Int $n) { IoGpio.new(address => 0x4001_4000 + 8 * $n) }

class IoBank0 is repr('MMIO') is address(0x4001_4000) {
    has uint32 $.intr0           is offset(0x0F0);
    has uint32 $.proc0-inte0     is rw is offset(0x100); # the firmware's: denied
}

# PADS_BANK0: VOLTAGE_SELECT, then one pad per GPIO; the atomic aliases
# of a pad are other instances (+0x1000 XOR, +0x2000 SET, +0x3000 CLR).
class PadsBank0 is repr('MMIO') is address(0x4001_C000) {
    has uint32 $.voltage-select is rw;
}
class Pad is repr('MMIO') { has uint32 $.ctrl is rw }
sub pad(Int $n, Int $alias = 0) { Pad.new(address => 0x4001_C004 + 4 * $n + $alias) }
constant PDE = 0b0100;
constant PUE = 0b1000;
constant IE  = 0x40;
constant OD  = 0x80;

class Timer0 is repr('MMIO') is address(0x4005_4000) {
    has uint32 $.timelr is offset(0x0C);                # latches TIMEHR: denied
    has uint32 $.alarm0 is rw;                          # 0x010: Embassy's: denied
    has uint32 $.timerawh is offset(0x24);
    has uint32 $.timerawl;                              # 0x028
}

# Other blocks: the QSPI pads (the flash), an SRAM word, nothing.
class PadsQspi is repr('MMIO') is address(0x4002_0000) { has uint32 $.sclk is offset(4) }
class Sram     is repr('MMIO') is address(0x2000_0000) { has uint32 $.word }
class Nowhere  is repr('MMIO') is address(0x6000_0000) { has uint32 $.reg is rw }

# The error an access gives ('' if none), and the board stays up.
my &err = -> &access { try { access(); '' } // $!.^name ~ ': ' ~ $!.message };

# ---- SIO ---------------------------------------------------------------------
is SIO.cpuid, 0, 'CPUID: core 0';
my $led = Pin.new('LED', :out);
my $L = $led.number;                                    # the LED's GPIO
my $LB = 1 +< $L;                                       # its SIO bit
nok SIO.gpio-out +& $LB, "Pin.new('LED', :out) starts the LED (GPIO{$L}) low (GPIO_OUT)";
ok SIO.gpio-oe +& $LB, 'and enables its output (GPIO_OE)';
$led.high;
ok SIO.gpio-in +& $LB, 'GPIO_IN shows the pad Pin.high drives';
SIO.gpio-out-xor = $LB;
nok SIO.gpio-in +& $LB, 'GPIO_OUT_XOR turned the LED off at the pad';
nok $led.read, 'and Pin.read sees the chip latch, not a copy';
$led.toggle;
ok SIO.gpio-out +& $LB, 'Pin.toggle starts from the latch MMIO left';
SIO.gpio-out-clr = $LB;
SIO.gpio-out-set = $LB;
ok SIO.gpio-in +& $LB, 'GPIO_OUT_CLR then GPIO_OUT_SET';
my $hi = SIO.gpio-hi-in;
ok 0 <= $hi < 2**32, 'GPIO_HI_IN (QSPI pin levels) reads';

# ---- IO_BANK0 ------------------------------------------------------------------
my $gL = io($L);
is $gL.ctrl +& 0x1F, 5, "GPIO{$L}_CTRL FUNCSEL: SIO";
is $gL.status +& (1 +< 9 +| 1 +< 13 +| 1 +< 17), 1 +< 9 +| 1 +< 13 +| 1 +< 17,
    "GPIO{$L}_STATUS: OUTTOPAD, OETOPAD and INFROMPAD high";
$led.low;
is $gL.status +& (1 +< 9 +| 1 +< 17), 0, 'and low after Pin.low';
ok 0 <= IoBank0.intr0 < 2**32, 'INTR0 (raw edge latches) reads';

# ---- PADS_BANK0 ------------------------------------------------------------------
is PadsBank0.voltage-select, 0, 'VOLTAGE_SELECT: 3.3 V';
my $in = Pin.new('TEST0', :in);
my $T = $in.number;                                     # the floating pin's GPIO
my $pT = pad($T);
is $pT.ctrl +& (PUE +| PDE +| IE +| OD), IE, "GPIO{$T} pad after Pin.new('TEST0', :in): input enabled, no pulls";
pad($T, 0x2000).ctrl = PUE;                             # SET alias
is $pT.ctrl +& (PUE +| PDE), PUE, 'PUE set through the SET alias';
ok SIO.gpio-in +& (1 +< $T), 'the floating pad follows it up (GPIO_IN)';
ok $in.read, 'Pin.read too';
ok io($T).status +& (1 +< 17), "GPIO{$T}_STATUS INFROMPAD";
pad($T, 0x1000).ctrl = PUE +| PDE;                      # XOR: up -> down in one write
is $pT.ctrl +& (PUE +| PDE), PDE, 'XOR alias swapped the pulls in one write';
nok $in.read, 'the pad follows down';
$in.pull('up');
is $pT.ctrl +& (PUE +| PDE), PUE, 'Pin.pull and the pad register agree';
pad($T, 0x3000).ctrl = PUE;                             # CLR alias
is $pT.ctrl +& (PUE +| PDE), 0, 'CLR alias';

# Pin.new undoes what MMIO did to the pin's function and pad.
io($T).ctrl = 4;                                        # FUNCSEL: PWM
pad($T, 0x2000).ctrl = OD;
is io($T).ctrl +& 0x1F, 4, 'FUNCSEL written through MMIO';
$in = Pin.new('TEST0', :in, :pull-down);
is io($T).ctrl +& 0x1F, 5, 'Pin.new routes the pin back to SIO';
is $pT.ctrl +& (PUE +| PDE +| IE +| OD), PDE +| IE, 'and re-enables its pad';

# ---- TIMER --------------------------------------------------------------------------
my $t1 = Timer0.timerawl;
my $t2 = Timer0.timerawl;
ok ($t2 - $t1) % 2**32 < 1000, 'TIMERAWL twice: monotonic, microseconds apart';
my $h1 = Timer0.timerawh;
my $n1 = now;
my $r1 = Timer0.timerawl;
sleep 0.05;
my $r2 = Timer0.timerawl;
my $n2 = now;
my $dt = ($r2 - $r1) % 2**32;
ok 50_000 <= $dt < 60_000, "50 ms of sleep is {$dt} raw counts (1 MHz)";
ok abs($dt - ($n2 - $n1) * 1e6) < 1000, 'TIMER is the clock behind now';
ok Timer0.timerawh >= $h1, 'TIMERAWH does not go back';

# ---- refused accesses: an X::MMIO each, and the board runs on ----------------------------
my $DENY-W = 'this board does not allow writing this register';
my $DENY-R = 'this board does not allow reading this register';
my $NONE = 'no register at this address on this board (not in its MMIO allow-list)';
is err({ SIO.gpio-hi-out = 0 }), "X::MMIO: Cannot write SIO.gpio-hi-out at 0xD0000030: $DENY-W",
    'GPIO_HI_OUT (drives the QSPI flash pins) is denied';
is err({ SIO.spinlock31 }), "X::MMIO: Cannot read SIO.spinlock31 at 0xD000017C: $DENY-R",
    'a spinlock (the critical section\'s) is denied';
is err({ IoBank0.proc0-inte0 = 0 }), "X::MMIO: Cannot write IoBank0.proc0-inte0 at 0x40014100: $DENY-W",
    'IO_BANK0 PROC0_INTE0 (the firmware\'s edge interrupts) is denied';
is err({ IoBank0.proc0-inte0 }), "X::MMIO: Cannot read IoBank0.proc0-inte0 at 0x40014100: $DENY-R",
    'also for reading';
is err({ io($T).ctrl = 5 +| 3 +< 28 }),
    "X::MMIO: Cannot write IoGpio.ctrl at {sprintf('0x%08X', 0x4001_4000 + 8 * $T + 4)}: $DENY-W",
    "GPIO{$T}_CTRL with IRQOVER set (would stall the firmware) is denied";
is io($T).ctrl, 5, 'and the register kept its value';
is err({ PadsBank0.voltage-select = 1 }), "X::MMIO: Cannot write PadsBank0.voltage-select at 0x4001C000: $DENY-W",
    'VOLTAGE_SELECT writes (1.8 V pads) are denied';
is err({ Timer0.alarm0 = 0 }), "X::MMIO: Cannot write Timer0.alarm0 at 0x40054010: $DENY-W",
    'TIMER ALARM0 (Embassy\'s) is denied';
is err({ Timer0.timelr }), "X::MMIO: Cannot read Timer0.timelr at 0x4005400C: $DENY-R",
    'TIMELR (latches TIMEHR) is denied';
is err({ PadsQspi.sclk }), "X::MMIO: Cannot read PadsQspi.sclk at 0x40020004: $NONE",
    'a QSPI pad is not in the allow-list';
is err({ Sram.word }), "X::MMIO: Cannot read Sram.word at 0x20000000: $NONE", 'nor is SRAM';
is err({ Nowhere.reg = 1 }), "X::MMIO: Cannot write Nowhere.reg at 0x60000000: $NONE", 'nor an unmapped address';
ok err({ Pad.new(address => 0x4001_C006) }).starts-with('X::MMIO: '), 'a misaligned address is refused before any access';
try { Nowhere.reg };
is ($!.register, $!.address, $!.access).join(' '), 'Nowhere.reg 1610612736 read', 'X::MMIO.register/.address/.access';

is SIO.cpuid, 0, 'the board is still running';
$led.low;
ok True, 'done';

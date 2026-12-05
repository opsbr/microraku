# requires: chip rp2040, led
# Blink through the registers on an RP2040 board: its LED toggled by
# writing SIO's GPIO_OUT_XOR register, described as a repr('MMIO') class
# (ADR 0011), as examples/mmio-blink.raku does on a Pico 2. The RP2040's
# SIO has no GPIO_HI_OUT registers between the bank-0 ones, so the same
# registers sit at other offsets (ADR 0014 D1, rp2_logic::mmio::RP2040):
# an image with MMIO records its chip (`?mmio`), and a Pico 2 refuses this
# one.
#
# Board-aware: the LED is the board's `LED` pin, and its SIO bit is that
# pin's GPIO number (`Pin.number`): GPIO 25 on a Pico, GPIO 6 on a Nano
# RP2040 Connect.
#
#   microraku --board auto examples/mmio-blink-rp2040.raku   # an RP2040 board
#
# The host simulates an RP2350's registers only, so tools/run-hw compares a
# board's output with examples/mmio-blink-rp2040.out instead of the host's.
use Board;

class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;                                # 0x000
    has uint32 $.gpio-in;                              # 0x004
    has uint32 $.gpio-out     is rw is offset(0x010);  # 0x00C is a gap
    has uint32 $.gpio-out-set is rw;                   # 0x014
    has uint32 $.gpio-out-clr is rw;                   # 0x018
    has uint32 $.gpio-out-xor is rw;                   # 0x01C

    method toggle(Int $pin) { self.gpio-out-xor = 1 +< $pin }
    method level(Int $pin) { $!gpio-out +> $pin +& 1 }
}

my $led = Pin.new('LED', :out);   # gives the pin to SIO, output enabled
my $gpio = $led.number;           # its bit in SIO's registers
say "core ", SIO.cpuid;
for ^6 {
    SIO.toggle($gpio);
    say "LED ", SIO.level($gpio) ?? 'on' !! 'off';
    sleep 0.25;
}

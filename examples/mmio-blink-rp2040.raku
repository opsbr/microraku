# requires: chip rp2040
# Blink through the registers on a Pico (RP2040): the LED (GPIO 25)
# toggled by writing SIO's GPIO_OUT_XOR register, described as a
# repr('MMIO') class (ADR 0011), as examples/mmio-blink.raku does on a
# Pico 2. The RP2040's SIO has no GPIO_HI_OUT registers between the bank-0
# ones, so the same registers sit at other offsets (ADR 0014 D1,
# rp2_logic::mmio::RP2040): an image with MMIO records its chip (`?mmio`),
# and a Pico 2 refuses this one.
#
#   microraku --board auto examples/mmio-blink-rp2040.raku   # a Pico
#
# UNVERIFIED on a Pico 1 (none was at hand when it was written, M6).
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

constant LED = 25;
Pin.new(LED, :out);
say "core ", SIO.cpuid;
for ^6 {
    SIO.toggle(LED);
    say "LED ", SIO.level(LED) ?? 'on' !! 'off';
    sleep 0.25;
}

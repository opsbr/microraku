# requires: chip rp2350
# Blink through the registers: the Pico 2's LED (GPIO 25) toggled by
# writing SIO's GPIO_OUT_XOR register, described as a repr('MMIO') class
# (ADR 0011). `Pin.new` gives the pin to SIO and enables its output; every
# `SIO.toggle` is then exactly one 32-bit store, compiled to one MMIOWRITE.
#
#   microraku --trace-pins examples/mmio-blink.raku     # host: hal-fake
#   microraku --board auto examples/mmio-blink.raku     # a Pico 2
#
# The board's HAL decides what Raku code may touch (on the Pico 2, an
# allow-list of GPIO registers, docs/board.md); anything else is an X::MMIO.
use Board;

class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;                                # 0x000
    has uint32 $.gpio-in;                              # 0x004
    has uint32 $.gpio-out     is rw is offset(0x010);  # 0x00C is a gap
    has uint32 $.gpio-out-set is rw is offset(0x018);  # 0x014 is GPIO_HI_OUT
    has uint32 $.gpio-out-clr is rw is offset(0x020);
    has uint32 $.gpio-out-xor is rw is offset(0x028);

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

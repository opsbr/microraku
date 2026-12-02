use Board;

#| The single-cycle IO block of the RP2350.
class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.cpuid;
    has uint32 $.gpio-in;
    has uint32 $.gpio-hi-in;
    has uint32 $!reserved;
    has uint32 $.gpio-out is rw;
}

constant GPIO-COUNT = 30;
my SIO $sio .= new;

sub pin-mask(uint8 $pin --> uint32) { 1 +< $pin }

for ^GPIO-COUNT -> $pin {
    my $level = ?($sio.gpio-in +& pin-mask($pin));
    say "pin $pin: { $level ?? 'high' !! 'low' }";
}

my int8 @buf[16];
@buf[$_] = $_ * 2 for ^16;
my uint16 $wrap = 65535;
$wrap++;
say $wrap;

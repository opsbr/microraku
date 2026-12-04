# requires: chip rp2350|rp2040
# A program linked with its modules into one image (ADR 0013): modules from
# t/qemu/lib (the program's project lib/), each mainline run once before
# the program, exports used through Board and an MMIO class whose address
# is a module's exported constant. Prints the same on the host and on the
# M33; `# icount modules` is a ratchet in budgets.toml [qemu]. Its MMIO
# class and GPIO 25 are the RP2 chips' (an ESP board skips it).
use Board;
use Qemu::Regs;
use Qemu::Blinker;

class SIO is repr('MMIO') is address(SIO-BASE) {
    has uint32 $.cpuid;
}

say 'main';
my $led = Pin.new(25, :out);
say blink($led, 4);
say toggles(), ' ', $reads, ' ', $Qemu::Regs::reads;
say SIO.cpuid.base(16);
say $led.read;

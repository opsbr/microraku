# tools/test-run-qemu: writes a pin only once the clock has moved, which on
# the host (a virtual clock that stands still while code runs) never
# happens and on QEMU (a real clock) soon does. The output is the same on
# both; tools/run-qemu must fail the run on the pin writes.
use Board;
my $led = Pin.new(25, :out);
for ^200 {
    $led.toggle if now > Instant.from-posix(0.001);
}
say 'done';

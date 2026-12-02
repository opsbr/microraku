# qemu-exit: 1
# tools/test-run-qemu: waits for a button nobody presses (no event script),
# so every task waits and nothing can wake one. Host and QEMU must both
# report the deadlock and exit 1: this program passes.
use Board;
my $button = Pin.new(15, :in, :pull-up);
say 'waiting';
react {
    whenever $button.falling { done }
}
say 'never reached';

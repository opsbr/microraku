# requires: chip rp2040
# Tier 2, a Pico (RP2040): t/hw/edge-storm.raku at the RP2040's register
# addresses (IO_BANK0 0x4001_4000, PWM 0x4005_0000; clk_sys 125 MHz).
# UNVERIFIED on a Pico 1 (none was at hand when it was written, M6).
# A listened pin driven far faster than the event path can take
# must not starve the board. GPIO 2 must be unconnected: PWM slice 1 drives
# it at 1 MHz (repr('MMIO'), no wires) while a react listens to its rising
# edges for 0.5 s next to a 100 Hz timer.
#
# Every edge interrupt wakes the pin's edge task, which runs before the VM,
# the tether server and the watchdog feed. Without a limit on how often it
# re-arms, this program kept the CPU in interrupts until the watchdog reset
# the board after 8 s. With the shared re-arm budget
# (ports/rp2/logic/src/edgebudget.rs) the edges merge in the pin's latch,
# the event ring overflows (`.dropped` counts it), and the program and the
# host connection keep running: the react ends on time (its Promise.in
# fires). The 100 Hz timer is only reported, not checked: while the ring
# is full of edges its ticks are dropped too (one shared ring, ADR 0005;
# docs/board.md "Throughput"). Prints TAP and
# `# metric hw.KEY VALUE` lines (budgets.toml [hw.<board>]); on the host, which has
# no PWM block, the PWM part is skipped.
use Test;
use Board;
plan 4;

class IoGpio is repr('MMIO') {
    has uint32 $.status;
    has uint32 $.ctrl is rw;
}
class PwmSlice is repr('MMIO') {
    has uint32 $.csr is rw;
    has uint32 $.div is rw;
    has uint32 $.ctr is rw;
    has uint32 $.cc  is rw;
    has uint32 $.top is rw;
}

my $p = Pin.new(2, :in, :pull-down);
my $io2 = IoGpio.new(address => 0x4001_4000 + 8 * 2);
my $slice = PwmSlice.new(address => 0x4005_0000 + 0x14 * 1);   # GPIO 2 is PWM1 A
unless try { $slice.top; True } {
    skip-rest 'no PWM block on this board';
    exit;
}
$slice.csr = 0;
$slice.div = 25 +< 4;       # 125 MHz / 25 = 5 MHz
$slice.top = 4;             # / 5 = 1 MHz
$slice.cc  = 2;
$slice.ctr = 0;
$slice.csr = 1;

my $rising = 0;
my $ticks = 0;
my $d0 = $p.dropped;
my $t0 = now;
react {
    whenever $p.rising { $rising++ }
    whenever Supply.interval(0.01) { $ticks++ }
    whenever Promise.in(0) { $io2.ctrl = 4 }      # FUNCSEL: PWM
    whenever Promise.in(0.5) { done }
}
my $elapsed = now - $t0;
my $dropped = $p.dropped - $d0;
$slice.csr = 0;
$p = Pin.new(2, :in, :pull-down);
cmp-ok $elapsed, '<', 1.5, 'the 0.5 s react ended on time';
ok $rising > 0, 'edges arrived';
ok $dropped > 0, 'the overflow is counted in .dropped';
is $io2.ctrl +& 0x1F, 5, 'PWM stopped, Pin.new routed GPIO 2 back to SIO';
say "# metric hw.edge_storm_elapsed_ms {($elapsed * 1000).round}";
say "# storm: {$rising} rising edges delivered, {$dropped} dropped, {$ticks} of 50 timer ticks in {($elapsed * 1000).round} ms";

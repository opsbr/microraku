# requires: chip rp2040
# Tier 2, an RP2040 board: t/hw/edge-storm.raku at the RP2040's register
# addresses (IO_BANK0 0x4001_4000, PWM 0x4005_0000; clk_sys 125 MHz).
# UNVERIFIED on a Pico 1 and on a Nano RP2040 Connect (none was at hand
# when it was written, M6; the Nano's board definition came later).
# A listened pin driven far faster than the event path can take
# must not starve the board. The board's test pin `TEST0` must be
# unconnected: its PWM channel drives it at 1 MHz (repr('MMIO'), no wires)
# while a react listens to its rising edges for 0.5 s next to a 100 Hz
# timer. The registers follow TEST0's GPIO number n (`Pin.number`):
# GPIOn_CTRL at IO_BANK0 + 8n + 4, PWM slice (n div 2) mod 8 at PWM +
# 0x14 * slice, channel A for an even n (CC bits 0-15) and B for an odd one
# (CC bits 16-31). On a Pico TEST0 is GPIO 2 (slice 1 A); on a Nano RP2040
# Connect GPIO 25 (D2, slice 4 B), and its GPIO 2 (the NINA-W102's boot
# strap) is never driven. Only TEST0 is routed to the slice (FUNCSEL), so
# its other pins (on the Nano GPIO 8 and 24, the NINA's and the IMU's
# outputs) keep their function.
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
# boards/pico2/README.md "Throughput"). Prints TAP and
# `# metric hw.KEY VALUE` lines (boards/<board>/budgets.toml [hw.<board>]);
# on the host, which has no PWM block, the PWM part is skipped.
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

my $p = Pin.new('TEST0', :in, :pull-down);
my $n = $p.number;
my $io = IoGpio.new(address => 0x4001_4000 + 8 * $n);
my $slice = PwmSlice.new(address => 0x4005_0000 + 0x14 * (($n div 2) % 8));
my $cc-shift = $n % 2 ?? 16 !! 0;                       # channel B: CC's high half
unless try { $slice.top; True } {
    skip-rest 'no PWM block on this board';
    exit;
}
$slice.csr = 0;
$slice.div = 25 +< 4;       # 125 MHz / 25 = 5 MHz
$slice.top = 4;             # / 5 = 1 MHz
$slice.cc  = 2 +< $cc-shift;
$slice.ctr = 0;
$slice.csr = 1;

my $rising = 0;
my $ticks = 0;
my $d0 = $p.dropped;
my $t0 = now;
react {
    whenever $p.rising { $rising++ }
    whenever Supply.interval(0.01) { $ticks++ }
    whenever Promise.in(0) { $io.ctrl = 4 }       # FUNCSEL: PWM
    whenever Promise.in(0.5) { done }
}
my $elapsed = now - $t0;
my $dropped = $p.dropped - $d0;
$slice.csr = 0;
$p = Pin.new('TEST0', :in, :pull-down);
cmp-ok $elapsed, '<', 1.5, 'the 0.5 s react ended on time';
ok $rising > 0, 'edges arrived';
ok $dropped > 0, 'the overflow is counted in .dropped';
is $io.ctrl +& 0x1F, 5, "PWM stopped, Pin.new routed GPIO {$n} back to SIO";
say "# metric hw.edge_storm_elapsed_ms {($elapsed * 1000).round}";
say "# storm: {$rising} rising edges delivered, {$dropped} dropped, {$ticks} of 50 timer ticks in {($elapsed * 1000).round} ms";

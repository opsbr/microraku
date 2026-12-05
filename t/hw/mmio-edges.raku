# requires: chip rp2350
# Tier 2, the M3 demo: `whenever` on real pin edges that repr('MMIO')
# makes, with no wires. GPIO 2 must be unconnected (as for edges.raku); the
# LED (GPIO 25) blinks through SIO's GPIO_OUT_XOR while it runs.
#
# 1. Pad flips: a timer body swaps the pulls of the floating GPIO 2 with
#    one write to its PADS_BANK0 register's XOR alias, so the pad follows,
#    and the edge goes through the IO_BANK0 interrupt, the edge task, the
#    EventRing and the scheduler to the `whenever` body.
#      lag      `now` before the register write -> Edge.at
# 2. PWM: slice 1 channel A drives GPIO 2 at exactly 100 Hz (`FUNCSEL` =
#    PWM in GPIO2_CTRL; RP2350 datasheet §12.5), a stimulus that runs while
#    the CPU sleeps in WFI and that no Raku code times.
#      latency  Edge.at -> `now` at the start of the whenever body: the
#               event path alone, from an idle board (`idle`), and with
#               collections running (`gc`: 100 KB live, a 1.6 KB array
#               dropped every 4.7 ms, like latency-gc.raku's load)
#      jitter   the spread of Edge.at against the PWM's exact schedule
#               (both clocks come from the same crystal): how far the
#               edge task's stamp lags the edge, from best to worst;
#               under `gc` it shows whether collections hold off the
#               interrupt (they do not: the edge task preempts them)
#    `Pin.new(2, ...)` afterwards routes GPIO 2 back to SIO.
#
# Prints TAP and `# metric hw.KEY VALUE` lines, which tools/run-hw checks
# against boards/<board>/budgets.toml [hw.<board>]. On the host (hal-fake)
# phase 1 passes too; phase 2 is skipped there, because only the board has
# the PWM block.
use Test;
use Board;
plan 12;

class SIO is repr('MMIO') is address(0xD000_0000) {
    has uint32 $.gpio-out-xor is rw is offset(0x028);
}
class Pad is repr('MMIO') { has uint32 $.ctrl is rw }
class IoGpio is repr('MMIO') {
    has uint32 $.status;
    has uint32 $.ctrl is rw;
}
# One PWM slice: CSR (EN in bit 0), DIV (8.4 fixed point), CTR, CC
# (channel A in the low half), TOP.
class PwmSlice is repr('MMIO') {
    has uint32 $.csr is rw;
    has uint32 $.div is rw;
    has uint32 $.ctr is rw;
    has uint32 $.cc  is rw;
    has uint32 $.top is rw;
}

constant PDE = 0b0100;
constant PUE = 0b1000;
my $EDGES = 100;

sub us($d) { ($d * 1e6).round }
sub median(@xs) { my @s = @xs.sort; @s[@s.elems div 2] }
my &blink = { SIO.gpio-out-xor = 1 +< 25 };

my $led = Pin.new(25, :out);
my $p = Pin.new(2, :in, :pull-down);
my $io2 = IoGpio.new(address => 0x4002_8000 + 8 * 2);
my $pad2-xor = Pad.new(address => 0x4003_8004 + 4 * 2 + 0x1000);

# ---- 1. pad flips through MMIO ----------------------------------------------------
my (@written, @lag, @kind);
my $flips = 0;
my $d0 = $p.dropped;
react {
    whenever $p.edges -> $e {
        @lag.push(us($e.at - @written[@kind.elems]));
        @kind.push($e.rising ?? 'r' !! 'f');
        blink() if @kind %% 10;
        done if @kind == $EDGES;
    }
    whenever Supply.interval(0.01) {
        if $flips++ < $EDGES {
            my $t0 = now;
            $pad2-xor.ctrl = PUE +| PDE;        # down <-> up in one write
            @written.push($t0);
        }
    }
    whenever Promise.in($EDGES * 0.01 + 2) { done }
}
is @kind.elems, $EDGES, 'pad flips through MMIO: every edge arrived';
is @kind.join, 'rf' x ($EDGES div 2), 'alternating rising and falling, in order';
is $p.dropped - $d0, 0, 'none dropped';
say "# metric hw.edge_mmio_lag_median_us {median(@lag)}";
say "# metric hw.edge_mmio_lag_max_us {@lag.max}";
say "# mmio: lag min {@lag.min} median {median(@lag)} max {@lag.max} us";

# ---- 2. PWM drives the pad ---------------------------------------------------------
my $slice = PwmSlice.new(address => 0x400A_8000 + 0x14 * 1);   # GPIO 2 is PWM1 A
unless try { $slice.top; True } {
    skip-rest 'no PWM block on this board (only the Pico 2 has one)';
    exit;
}
$slice.csr = 0;
$slice.div = 25 +< 4;                   # 150 MHz / 25 = 6 MHz
$slice.top = 59_999;                    # / 60,000 = 100 Hz
$slice.cc  = 30_000;                    # channel A high half the period
$slice.ctr = 0;
$slice.csr = 1;                         # EN

# Garbage, dropped on return (as in latency-gc.raku).
sub churn($n) {
    my @junk;
    @junk[$n - 1] = 1;
    @junk.elems
}

my &pwm-phase = -> $name, $load {
    $p = Pin.new(2, :in, :pull-down);   # SIO again: no edges until the switch
    my (@at, @lat);
    my $first = True;
    my $churned = 0;
    my $d0 = $p.dropped;
    react {
        whenever $p.rising -> $at {       # .rising emits the edge's Instant
            # The first edge is the switch to PWM below (the pad jumps to
            # the running PWM's level, off its schedule): left out.
            if $first {
                $first = False;
            } else {
                @lat.push(us(now - $at));
                @at.push($at);
                blink() if @at %% 25;
                done if @at == $EDGES;
            }
        }
        whenever Promise.in(0) { $io2.ctrl = 4 }   # FUNCSEL: PWM
        if $load {
            # Every 4.7 ms, not 5: a period that divides the PWM's 10 ms
            # would fix where the ~1.9 ms churn bodies fall against the
            # edges, and the median would be ~0.9 or ~2.9 ms depending on
            # how the two schedules happened to line up (seen 2026-12-03).
            whenever Supply.interval(0.0047) { $churned += churn(400) }
        }
        whenever Promise.in($EDGES * 0.01 + 2) { done }
    }
    is @at.elems, $EDGES, "pwm $name: every rising edge arrived";
    is $p.dropped - $d0, 0, "pwm $name: none dropped";
    my @gaps = (1 ..^ @at).map({ us(@at[$_] - @at[$_ - 1]) });
    is @gaps.grep({ !(9_000 < $_ < 11_000) }).elems, 0, "pwm $name: one edge every 10 ms, none lost or doubled";
    my @offsets = (^@at).map({ us(@at[$_] - @at[0]) - 10_000 * $_ });
    my $jitter = @offsets.max - @offsets.min;
    cmp-ok $jitter, '<', 2_000, "pwm $name: stamps follow the PWM's schedule (spread {$jitter} us)";
    say "# metric hw.edge_pwm_{$name}_latency_median_us {median(@lat)}";
    say "# metric hw.edge_pwm_{$name}_latency_max_us {@lat.max}";
    say "# metric hw.edge_pwm_{$name}_stamp_jitter_us {$jitter}";
    say "# pwm {$name}: latency min {@lat.min} median {median(@lat)} max {@lat.max} us; "
        ~ "stamp offsets {@offsets.min}..{@offsets.max} us; {$churned div 400} arrays dropped";
}

pwm-phase('idle', False);
# Under GC load: 100 KB live, a 1.6 KB array dropped every 4.7 ms, so
# collections (~23 ms each) run while edges arrive. The stamps come from
# the edge task, which preempts the collector.
my @live;
@live[24_999] = 0;
pwm-phase('gc', True);

$slice.csr = 0;
$p = Pin.new(2, :in, :pull-down);
is ($io2.ctrl +& 0x1F, $slice.csr), (5, 0), 'PWM stopped, Pin.new routed GPIO 2 back to SIO';
$led.low;

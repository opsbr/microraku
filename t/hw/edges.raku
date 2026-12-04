# Tier 2: real pin edges with no wiring. The board's test pins `TEST0`
# and `TEST1` must be unconnected (GPIO 2 and 3 on the Picos and in
# hal-fake, free on a bare board; each board names its own, ADR 0018
# D11): a floating input follows its internal pull, so `$pin.pull('up')`
# / `.pull('down')` drive the pad itself through the pull resistor, and
# every level change goes through the whole event path: the GPIO edge
# latch and interrupt (IO_BANK0 on the Picos), the firmware's edge task,
# the EventRing, the scheduler and the `whenever` body.
#
# tools/run-hw runs the programs in t/hw on the board only (real time,
# real pads) and checks their TAP. This one also passes on the host:
# hal-fake models a floating pin the same way.
use Test;
use Board;
plan 14;

my $p = Pin.new('TEST0', :in, :pull-down);
nok $p.read, 'a floating input pulled down reads low';
$p.pull('up');
ok $p.read, 'and high right after pulling it up';
$p.pull('down');

# Every pull change that moves the level is exactly one edge, in order.
# 30 edges from one body: they wait in the board's 32-event ring until
# the body ends.
my @log;
react {
    whenever $p.edges -> $e {
        @log.push($e.rising ?? 'r' !! 'f');
        done if @log == 30;
    }
    whenever Promise.in(0) { for ^15 { $p.pull('up'); $p.pull('down') } }
    whenever Promise.in(2) { done }
}
is @log.elems, 30, '30 pull changes in one body: 30 edges';
is @log.join, 'rf' x 15, 'alternating rising and falling, in order';

# Each Edge.at lies between the `now` before and after the pull call that
# made the edge.
my @stamps;
my @windows;
react {
    whenever $p.edges -> $e { @stamps.push($e.at); done if @stamps == 20 }
    whenever Promise.in(0) {
        for ^10 {
            my $a = now; $p.pull('up');   my $b = now; @windows.push(($a, $b));
            my $c = now; $p.pull('down'); my $d = now; @windows.push(($c, $d));
        }
    }
    whenever Promise.in(2) { done }
}
my $inside = 0;
for ^@windows -> $i {
    $inside++ if @stamps[$i].defined && @windows[$i][0] <= @stamps[$i] <= @windows[$i][1];
}
is $inside, 20, 'every edge is stamped inside the call that made it';

# Only listened edges arrive, and nothing arrives while nothing changes.
my ($rises, $falls) = 0, 0;
react {
    whenever $p.rising { $rises++ }
    whenever Pin.new('TEST1', :in, :pull-up).falling { $falls++ }
    whenever Promise.in(0) { for ^5 { $p.pull('up'); $p.pull('down') } }
    whenever Promise.in(0.2) { done }
}
is $rises, 5, '.rising: only the rising edges';
is $falls, 0, 'a quiet pulled-up pin: no spurious edges in 200 ms';

# A steady rate: one edge every 10 ms from a timer for a second; none
# lost, none extra.
my $seen = 0;
my $made = 0;
my $d0 = $p.dropped;
react {
    whenever $p.edges { $seen++; done if $seen == 100 }
    whenever Supply.interval(0.01) {
        $p.pull($made %% 2 ?? 'up' !! 'down') if $made < 100;
        $made++;
    }
    whenever Promise.in(3) { done }
}
is $seen, 100, '100 edges at 100 Hz: every one reached whenever';
is $p.dropped - $d0, 0, 'none dropped';
react {
    whenever $p.edges { $seen++ }
    whenever Promise.in(0.05) { done }
}
is $seen, 100, 'and none came late or twice';

# Flooding: 40 falling edges inside one body, before the scheduler can
# drain the board's 32-event ring: 32 arrive, 8 are counted as dropped.
my $n = 0;
$d0 = $p.dropped;
react {
    whenever $p.falling { $n++ }
    whenever Promise.in(0) {
        for ^40 { $p.pull('up'); $p.pull('down') }
    }
    whenever Promise.in(1) { done }
}
is $n, 32, 'a flood fills the event ring: the first 32 edges arrive';
is $p.dropped - $d0, 8, '.dropped counts the 8 the ring had no room for';

# Reconfiguring stops listening: no stale edge from before reaches a new
# react.
my $stale = 0;
$p = Pin.new('TEST0', :in, :pull-down);
react {
    whenever $p.edges { $stale++ }
    whenever Promise.in(0.05) { done }
}
is $stale, 0, 'no stale edges after reconfiguring';
nok $p.read, 'and the pin is low again';

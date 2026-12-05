# requires: pads
# use Board: `$pin.pull` changes an input's pull while it keeps listening
# (HAL `pin_pull`). A floating input follows its pull, so pulling it the
# other way is an edge: on the host and QEMU a simulated level, on a
# board the real pad and GPIO interrupt (tools/run-hw runs this file there
# too; its named test pins TEST0 and TEST1 must be unconnected: TEST1 is
# an output, then an input). Espressif's QEMU models no pad (`pads`, ADR
# 0018 D12). Every react ends when what it waits for has arrived, since
# on a board the bodies take real time.
use Test;
use Board;
plan 12;

my $p = Pin.new('TEST0', :in, :pull-down);
nok $p.read, 'pulled down: low';
is $p.pull('up'), $p, '.pull returns the pin';
ok $p.read, 'pulled up: high';
$p.pull('none');
ok $p.read, 'no pull: the level stays';
$p.pull('down');
nok $p.read, 'pulled down again: low';

# Edges, in order, while the pin listens.
my @seen;
react {
    whenever $p.edges -> $e { @seen.push($e.rising ?? 'r' !! 'f'); done if @seen == 6 }
    whenever Promise.in(0) {
        $p.pull('up');
        $p.pull('down');
        $p.pull('down');    # no change: no edge
        $p.pull('up');
        $p.pull('none');    # stays high
        $p.pull('down');
        $p.pull('up');
        $p.pull('down');
    }
    whenever Promise.in(5) { done }
}
is @seen.join, 'rfrfrf', 'every pull change that moves the level is one edge';

# Only listened edges count: two up-down pairs are two rising edges, and
# the level is low again (the falling ones happened, unseen).
my $rises = 0;
react {
    whenever $p.rising { done if ++$rises == 2 }
    whenever Promise.in(0) { $p.pull('up').pull('down') for ^2 }
    whenever Promise.in(5) { done }
}
is "$rises {$p.read}", '2 False', '.rising sees the rising edges';

# Flooding: 40 edges in one body, before the scheduler drains the event
# queue of 32.
my $n = 0;
my $d0 = $p.dropped;
react {
    whenever $p.falling { done if ++$n == 32 }
    whenever Promise.in(0) { $p.pull('up').pull('down') for ^40 }
    whenever Promise.in(5) { done }
}
is $n, 32, 'a full event queue keeps the first 32 edges';
is $p.dropped - $d0, 8, '.dropped counts the rest';

throws-like { $p.pull('sideways') }, X::AdHoc, message => "a pull is 'up', 'down' or 'none', not 'sideways'",
    'an unknown pull';
# A plain GPIO output (not `LED`: on a board whose LED is a WS2812 or
# active low, the LED pin has no pull at all, a different error).
throws-like { Pin.new('TEST1', :out).pull('up') }, X::AdHoc,
    message => 'cannot change the pull of pin: pin is not configured for this operation', 'outputs have no pull to change';
# Configuring TEST1 as an input again makes it one.
ok Pin.new('TEST1', :in, :pull-up).pull('down').read == False, 'a fresh input too';

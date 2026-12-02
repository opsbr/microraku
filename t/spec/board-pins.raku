# use Board: pins, their edge Supplies fed by HAL events, the overflow
# counter, and `now` (ADR 0009). Runs with the event script
# t/spec/board-pins.events (and a small event queue, to provoke overflow):
# on the host on hal-fake's virtual clock, where code takes no time; on QEMU
# (tools/run-qemu) the board replays it through its alarm interrupt on a
# real clock and a slow CPU (7.8 MIPS). So the script starts at 1 s and
# every react ends at an absolute time (`Promise.at`), never a time
# relative to how long the code before it took.
# microraku-args: --event-queue 8
use Test;
use Board;
plan 30;

# ---- outputs -----------------------------------------------------------------------
my $led = Pin.new(25, :out);
isa-ok $led, Pin, 'Pin.new';
is $led.number, 25, '.number';
is $led.gist, 'Pin(25, :out)', '.gist';
nok $led.read, 'an output starts low';
$led.high;
ok $led.read, '.high';
is $led.value, 1, '.value';
$led.low;
nok $led.read, '.low';
is $led.toggle, True, '.toggle returns the new level';
is $led.toggle, False, 'and toggles again';
$led.set(1);
ok $led.read, '.set';
throws-like { $led.rising.tap(-> $ { }) }, X::AdHoc, message => 'cannot listen to pin: pin is not configured for this operation',
    'an output has no edges to tap';
throws-like { Pin.new(99, :out) }, X::AdHoc, message => 'cannot configure pin: invalid pin number', 'a pin the board lacks';

# ---- inputs and edges (see board-pins.events) ------------------------------------------
my $button = Pin.new(15, :in, :pull-up);
ok $button.read, 'a pulled-up input reads high';
throws-like { $button.high }, X::AdHoc, message => 'cannot set pin: pin is not configured for this operation',
    'an input cannot be driven';

my @falls;
my @rises;
my @edges;
react {
    whenever $button.falling -> $t { @falls.push($t) }
    whenever $button.rising -> $t { @rises.push($t) }
    whenever $button.edges -> $e { @edges.push($e) }
    whenever Promise.at(Instant.from-posix(1.5)) { done }
}
is @falls.map(*.Num).join(' '), '1.1 1.3', 'falling edges, with their times';
is @rises.map(*.Num).join(' '), '1.15 1.35', 'rising edges';
isa-ok @falls[0], Instant, 'an edge time is an Instant';
is @edges.map({ .rising ?? 'r' !! 'f' }).join, 'frfr', '.edges: both directions in order';
isa-ok @edges[0], Edge, 'as Edge objects';
is @edges[0].gist, 'Edge(pin 15 falling at 1.1)', 'Edge.gist';
is @edges[0].pin, 15, 'Edge.pin';
ok $button.read, 'high again after the last rising edge';

my $pressed-at;
react {
    whenever $button.falling { $pressed-at = now; done }
}
# The time it takes to get to the body: none on the host, a few ms on QEMU.
ok 0 <= $pressed-at - Instant.from-posix(2) < 0.05, '`now` in the body is the HAL time, just after the event';
ok now >= Instant.from-posix(2), 'now is an Instant of the HAL clock';
isa-ok now - $pressed-at, Duration, 'Instant - Instant is a Duration';

# ---- overflow: 12 edges at 3s into a queue of 8 --------------------------------------------
my $n = 0;
react {
    whenever $button.falling { $n++ }
    whenever Promise.at(Instant.from-posix(3.5)) { done }
}
is $n, 8, 'events beyond the queue capacity are dropped';
is $button.dropped, 4, '.dropped counts them';

# A body that waits loses what overflows its subscription's buffer.
my $slow = 0;
react {
    whenever $button.falling {
        $slow++;
        sleep 0.2 if $slow == 1;
    }
    whenever Promise.at(Instant.from-posix(4.5)) { done }
}
is $slow, 9, 'a waiting body gets its buffered events afterwards';
is $button.dropped, 4 + 4, 'and the rest count as dropped';
is Pin.new(16, :in).dropped, 0, 'other pins are unaffected';

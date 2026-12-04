# microraku's Board module: the board's GPIO pins, wired to the HAL
# (docs/adr/0005-hal-and-event-queue.md) and to react/whenever
# (docs/adr/0009-supplies-react-and-hal-events.md).
#
#   use Board;
#   my $led    = Pin.new(25, :out);
#   my $button = Pin.new(15, :in, :pull-up);
#   $led.toggle;
#   say "pressed" if !$button.read;
#   $button.pull('down');        # change the pull, keep listening
#
# and in react blocks, `whenever $button.falling` (examples/button.raku).
#
# Edge events come from the HAL's event queue (filled by the pin's
# interrupt); when the queue is full, new events are dropped and counted
# (`$button.dropped`).

unit module Board;

# An edge of an input pin, as `.edges` emits it.
class Edge is export {
    has $.pin;
    has $.rising;
    has $.at;

    method falling() { !$!rising }
    method gist() { "Edge(pin $!pin {$!rising ?? 'rising' !! 'falling'} at {$!at.Num})" }
    method Str() { self.gist }
}

class Pin is export {
    has Int $.number;
    has $.output;

    # `Pin.new(25, :out)`, `Pin.new(15, :in, :pull-up)` (or `:pull-down`);
    # a pin may be named as the board names it: `Pin.new('LED', :out)`,
    # `Pin.new('GP15', :in)` (the board's pin table, ADR 0014 D6).
    method new($pin, :$out, :$in, :$pull-up, :$pull-down) {
        die 'a pin is either :in or :out' if $out && $in;
        my $number = $pin ~~ Str ?? __board-pin($pin) !! $pin;
        __pin-configure($number, ?$out, $pull-up ?? 1 !! $pull-down ?? 2 !! 0);
        self.bless(number => $number, output => ?$out);
    }

    # Drives an output pin.
    method set($level) { __pin-set($!number, ?$level); self }
    method high() { __pin-set($!number, True); self }
    method low() { __pin-set($!number, False); self }

    # Inverts an output pin; the new level.
    method toggle() { __pin-toggle($!number) }

    # The level (input) or the driven level (output): a Bool from `.read`,
    # 1 or 0 from `.value`.
    method read() { __pin-read($!number) }
    method value() { __pin-read($!number) ?? 1 !! 0 }

    # Supplies of the pin's edges: `.rising` and `.falling` emit the
    # Instant of each edge, `.edges` an Edge for both directions.
    method rising() { self.__edges(1) }
    method falling() { self.__edges(2) }
    method edges() { self.__edges(3) }

    # Changes an input's pull resistor, `'up'`, `'down'` or `'none'`;
    # unlike a new `Pin.new`, the pin keeps listening. A pin with nothing
    # attached follows its pull, so this is an edge source that needs no
    # wiring (the board tests in t/hw use it).
    method pull($which) {
        my $code = $which eq 'up' ?? 1 !! $which eq 'down' ?? 2 !! $which eq 'none' ?? 0
            !! die "a pull is 'up', 'down' or 'none', not '$which'";
        __pin-pull($!number, $code);
        self
    }

    # Edge events of this pin lost to a full event queue.
    method dropped() { __pin-dropped($!number) }

    method gist() { "Pin($!number, {$!output ?? ':out' !! ':in'})" }

    method __edges($mask) {
        my $pin = $!number;
        Supply.new(tapper => -> $s {
            my $ev = __event-pin($pin, $mask);
            $s.on-close({ __event-close($ev) });
            # No allocation per event but the Instant and, for `.edges`,
            # the Edge, built positionally (no named-argument Hash).
            __spawn({
                loop {
                    my $t = __event-next($ev);
                    last unless $t.defined;
                    $s.emit($mask == 3 ?? __instance(Edge, $pin, __event-edge($ev), $t) !! $t);
                }
            });
        })
    }
}

# The board's name (`pico2`, `pico`; `sim` on the host, `qemu` under
# QEMU) and the chip whose registers a program sees (`rp2350`, `rp2040`;
# the host and QEMU simulate an RP2350): `Board::name()`, `Board::chip()`
# (ADR 0014 D6). Programs that use raw register addresses can adapt to
# the chip.
our sub name() { __board('name') }
our sub chip() { __board('chip') }

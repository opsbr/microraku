# A mini "blink": a pure-Raku simulation of toggling an LED pin N times on a
# fixed schedule. (There is no `Pin` builtin yet; the port's fake GPIO
# records writes once there is one.) Uses classes, attributes and methods.

class Pin {
    has Int $.number;
    has Bool $.level = False;
    has @.history;

    method toggle(Int $at-ms) {
        $!level = !$!level;
        # `so` copies the level: a Pair keeps a value, not the attribute.
        @!history.push: $at-ms => so $!level;
        self
    }
    method rising-edges { @!history.grep(*.value).elems }
}

class Blinker {
    has Pin $.led;
    has Int $.period-ms = 500;

    method run(Int $times) {
        for ^$times -> $i {
            $!led.toggle($i * $!period-ms);
        }
    }
}

my $led = Pin.new(number => 25);
my $blinker = Blinker.new(led => $led, period-ms => 250);
$blinker.run(10);

say "pin {$led.number}: {$led.history.elems} toggles, {$led.rising-edges} rising edges";
for $led.history.head(4) -> $p {
    say "  t={$p.key}ms level={$p.value ?? 'high' !! 'low'}";
}
say "final level: ", $led.level ?? 'high' !! 'low';
say "duty: ", ($led.history.grep(*.value).elems / $led.history.elems * 100).round, '%';

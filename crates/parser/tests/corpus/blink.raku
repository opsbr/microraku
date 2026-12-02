# Blink an LED and react to a button: the M2 milestone program.
use Board;

my $led    = Pin.new(25, :out);
my $button = Pin.new(15, :in, :pull-up);

react {
    whenever Supply.interval(0.5) { $led.toggle }
    whenever $button.falling       { say "pressed at {now}" }
    whenever signal(SIGINT)        { done }
}

# Subs, closures and recursion. Raku frames live on the GC heap, so deep
# recursion grows the heap, not the M33's 37 KB Rust stack.

sub fib($n) { $n < 2 ?? $n !! fib($n - 1) + fib($n - 2) }
say fib(20);

sub fact(Int $n --> Int) { $n <= 1 ?? 1 !! $n * fact($n - 1) }
say fact(12);

sub depth($n) { $n == 0 ?? 0 !! 1 + depth($n - 1) }
say depth(2000);

sub make-counter($start = 0) {
    my $count = $start;
    return { $count++ };
}
my &c1 = make-counter();
my &c2 = make-counter(10);
c1() for ^3;
say c1(), ' ', c2(), ' ', c2();

sub adder($x) { -> $y { $x + $y } }
my @adders = (1, 10, 100).map({ adder($_) });
say @adders.map({ $_(5) });

sub apply(&f, *@xs) { @xs.map(&f) }
say apply(* + 1, 1, 2, 3);

sub named(:$greeting = 'Hello', :$name!) { "$greeting, $name!" }
say named(name => 'M33'), ' ', named(:greeting<Hi>, :name<Pico>);

sub swap($a, $b) { $b, $a }
my ($x, $y) = swap(1, 2);
say "$x $y";

my $compose = -> $s { $s.flip.uc };
say $compose('abc');

sub ackermann($m, $n) {
    $m == 0 ?? $n + 1
            !! $n == 0 ?? ackermann($m - 1, 1)
                       !! ackermann($m - 1, ackermann($m, $n - 1));
}
say ackermann(2, 3);

multi sub kind(Int $) { 'Int' }
multi sub kind(Str $) { 'Str' }
multi sub kind($)     { 'other' }
say kind(1), ' ', kind('a'), ' ', kind(1.5);

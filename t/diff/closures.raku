# Closures and pointy blocks.
sub make-counter {
    my $n = 0;
    return { $n++ };
}
my &c1 = make-counter();
my &c2 = make-counter();
c1() for ^3;
say c1(), ' ', c2();
my @subs;
for 1..3 -> $i { @subs.push({ $i * 10 }) }
say @subs.map({ $_() }).join(",");
my $adder = -> $x { -> $y { $x + $y } };
say $adder(5)(7);
my $sq = { $_ * $_ };
say $sq(9);
my $x = 1;
my $inc = { $x += 1 };
$inc() for ^4;
say $x;
say (1..5).map(-> $v { $v * $v }).join(" ");
say (1..4).reduce({ $^a * $^b });

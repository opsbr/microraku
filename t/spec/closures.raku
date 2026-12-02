# Closures: counters, generators, captured variables.
use Test;
plan 12;

sub make-counter {
    my $n = 0;
    return { $n++ };
}
my &c1 = make-counter();
my &c2 = make-counter();
c1() for ^3;
is c1(), 3, 'counter keeps state';
is c2(), 0, 'independent counters';
my @subs;
for 1..3 -> $i { @subs.push({ $i * 10 }) }
is @subs.map({ $_() }).join(','), '10,20,30', 'each iteration captures its own value';
my $adder = -> $x { -> $y { $x + $y } };
is $adder(5)(7), 12, 'nested closures';
my $x = 1;
my $inc = { $x += 1 };
$inc() for ^4;
is $x, 5, 'closure mutates an outer variable';
sub gen-fib {
    my ($a, $b) = 0, 1;
    return sub { my $r = $a; ($a, $b) = ($b, $a + $b); $r };
}
my &next-fib = gen-fib();
is (^8).map({ next-fib() }).join(' '), '0 1 1 2 3 5 8 13', 'generator';
sub make-acc($start) {
    my $sum = $start;
    sub ($n) { $sum += $n }
}
my &acc = make-acc(10);
acc(5);
is acc(10), 25, 'accumulator';
my @closures;
for 1..3 {
    my $v = $_;
    @closures.push(sub { $v++ });
}
@closures[0]();
is @closures.map({ $_() }).join(','), '2,2,3', 'per-iteration boxes';
sub outer {
    my $count = 0;
    my sub bump { $count++ }
    bump() for ^4;
    $count
}
is outer(), 4, 'named inner sub sees outer lexical';
my $later;
my $get = { $later };
$later = 'set';
is $get(), 'set', 'variable assigned after closure creation';
my $cnt = 0;
my &twice = -> &f { f(); f() };
twice({ $cnt++ });
is $cnt, 2, 'callable parameter';
sub compose(&f, &g) { -> $x { f(g($x)) } }
is compose(* + 1, * * 2)(5), 11, 'compose';

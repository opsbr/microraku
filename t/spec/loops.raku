# while, until, loop, repeat, last/next/redo, labels.
use Test;
plan 11;

my $i = 0;
my @w;
while $i < 3 { @w.push($i); $i++ }
is @w.join(','), '0,1,2', 'while';
my $j = 10;
until $j <= 7 { $j-- }
is $j, 7, 'until';
my @l;
loop (my $k = 0; $k < 3; $k++) { @l.push($k) }
is @l.join(','), '0,1,2', 'C-style loop';
my $n = 0;
loop { $n++; last if $n == 5 }
is $n, 5, 'bare loop with last';
my $r = 5;
repeat { $r-- } while $r > 2;
is $r, 2, 'repeat while';
my $once = 0;
repeat { $once++ } while False;
is $once, 1, 'repeat runs at least once';
my @odd;
for 1..10 -> $x { next if $x %% 2; last if $x > 7; @odd.push($x) }
is @odd.join(','), '1,3,5,7', 'next and last';
my @pairs;
OUTER: for 1..3 -> $a {
    for 1..3 -> $b {
        next OUTER if $b > $a;
        @pairs.push("$a$b");
    }
}
is @pairs.join(' '), '11 21 22 31 32 33', 'labeled next';
my $found;
OUT: for 1..5 -> $a {
    for 1..5 -> $b {
        if $a * $b == 12 { $found = "$a*$b"; last OUT }
    }
}
is $found, '3*4', 'labeled last';
my $tries = 0;
my @redo;
for 1..2 -> $x {
    $tries++;
    @redo.push($x);
    redo if $tries == 1;
}
is @redo.join(','), '1,1,2', 'redo';
my $sum = 0;
$sum += $_ for 1..100;
is $sum, 5050, 'for modifier';

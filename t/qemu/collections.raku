# Loops, arrays and hashes: the container code paths (allocation, growth,
# iteration, slot writes) running on the 400 KB GC heap.

my @a = 1 .. 5;
@a.push(6);
@a.unshift(0);
say @a, ' ', @a.elems, ' ', @a[*-1], ' ', @a[2 .. 4];
say @a.map(* * 2), ' ', @a.grep(* %% 2), ' ', @a.reverse;
say @a.first(* > 3), ' ', @a.sum, ' ', @a.sort({ $^b <=> $^a })[^3];

my @matrix = [1, 2, 3], [4, 5, 6];
for @matrix -> @row {
    say @row.join(' ');
}
say @matrix[1][2], ' ', @matrix.elems;

my %h = one => 1, two => 2, three => 3;
%h<four> = 4;
for %h.keys.sort -> $k {
    say "$k => %h{$k}";
}
say %h.elems, ' ', %h<two>, ' ', (%h<five>:exists), ' ', %h.values.sum;
%h<one>:delete;
say %h.keys.sort.join(',');

my %count;
%count{$_}++ for <a b a c b a>;
say %count.keys.sort.map({ "$_=%count{$_}" }).join(" ");

my $total = 0;
for 1 .. 100 -> $i {
    next if $i %% 2;
    last if $i > 50;
    $total += $i;
}
say $total;

my $n = 0;
while $n < 5 { $n++ }
repeat { $n-- } until $n <= 2;
say $n;

loop (my $i = 0; $i < 3; $i++) { print $i }
say '';

my @squares = (1 .. 10).map: -> $x { $x * $x };
say @squares.grep(* > 20).elems, ' ', @squares[*-1];
for @squares.kv -> $i, $v { print "$i:$v " if $i < 3 }
say '';
say (1, 2, 3) Z (4, 5, 6);
say [+] (1, 2, 3) X* (1, 10);

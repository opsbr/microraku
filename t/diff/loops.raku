# Loops and control flow.
my $i = 0;
while $i < 3 { say "while $i"; $i++ }
loop (my $j = 0; $j < 3; $j++) { say "loop $j" }
for 1..10 -> $n {
    next if $n %% 2;
    last if $n > 7;
    print "$n ";
}
print "\n";
my $k = 5;
repeat { $k-- } while $k > 2;
say $k;
say "unless" unless False;
say (1..20).grep(* %% 3).join(",");
say (1, 3 ... 11).join(",");
for 1..2 X 1..2 -> ($a, $b) { print "$a$b " }
print "\n";
say $_ for <x y>;

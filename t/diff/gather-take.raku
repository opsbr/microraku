# gather/take, including lazy sequences.
my @squares = gather for 1..5 { take $_ * $_ };
say @squares;
my $evens = gather { my $i = 0; loop { take $i; $i += 2 } };
say $evens[^5];
sub primes {
    gather for 2..* -> $n {
        take $n if (2..$n.sqrt.Int).grep($n %% *).elems == 0;
    }
}
say primes()[^10];
my @nested = gather {
    take 1;
    for <a b> -> $x { take $x }
    take 2;
};
say @nested.join(",");

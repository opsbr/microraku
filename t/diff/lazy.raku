# Lazy lists: infinite sequences, lazy map/grep, lazy Arrays.
my $pow = (1, 2, 4 ... *);
say $pow.is-lazy;
say $pow[^8];
say $pow.head(3);
say $pow.first(* > 1000);
say $pow;
say (1, 1, * + * ... *)[^12];
my @fib = 0, 1, * + * ... *;
say @fib[20];
say @fib[^5];
say (1..*).map(* ** 2).head(5);
say (1..*).grep(* %% 7)[^4];
say (1..*).map(* * 3).grep(*.is-prime).head(1);
say ('a', *.succ ... *).head(5).join;
say (0 xx *).head(4);
my $l = (1, 2, 3).lazy;
say $l.is-lazy, ' ', $l.eager;
say (1..3).map(* + 1).is-lazy;
try { (1, 2 ... *).elems; CATCH { default { say .^name, ': ', .message } } }
my $n = 0;
for (1, 3 ... *) -> $x { last if $x > 10; $n += $x }
say $n;
say (1, 2 ... 10).grep(* %% 2);

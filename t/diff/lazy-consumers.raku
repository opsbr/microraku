# Lazy Seqs and their consumers: sink context runs a gather, a take in a
# lazy map callback reaches the consumer's gather, list methods and zip
# stay lazy over infinite lists, and the lazy prefix delays its expression.
gather { say "sunk gather"; take 1 };
sub f { gather { say "in f"; take 1 } }
f();
(gather { take 1; say "after take" });
for ^2 { gather { say "loop sink $_"; take $_ } }
lazy gather { say "lazy sunk" };
my $g1 = gather { take 1; take 2; take 3 };
say gather { $g1.map({ take $_ }).eager; take 9 };
my $g2 = gather { take 1; take 2; take 3 };
say (gather { $g2.map({ take $_ }) }).head(2);
say gather { ((take 7) + 1 xx *).head(2).eager };
say (1, { take 100; $_ + 1 } ... *).head(5);
say (gather { take slip(1, 2); take 3 }).raku;
say (1, 2 ... *).batch(2).head(2);
say (1, 2 ... *).rotor(2).head(2);
say (1, 2 ... *).kv.head(4);
say (1..*).pairs.head(2);
say (1..*).map(* div 2).unique.head(3);
say (1, 2 ... *).join(",");
say (1..*).skip(2).head(2);
say <a b> Z=> 1..*;
say (1, 2 ... *) Z <a b>;
for <a b c> Z 1..* -> ($x, $y) { say "$x$y" }
say (gather loop { take 1 })[5]:exists;
my @seen;
my @a = lazy (1..3).map({ @seen.push($_); $_ });
say "after a: ", @seen.elems;
say @a[0];
my @b = (1..3).lazy;
say @b;
my $n = 0;
for gather { my $i = 0; loop { take $i++ } } { $n++; last if $_ >= 1000 }
say $n;
sub twice(@x) { my $c = 0; for @x { $c++ }; $c + @x.elems }
say twice(gather { take 1; take 2 });
my \sq = gather { take 1; take 2 };
for sq { }
say (try sq.elems) // $!.^name;

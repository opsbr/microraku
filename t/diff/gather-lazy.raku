# gather/take: laziness, interleaving, exceptions, dynamic scope.
my $g = gather { say "start"; take 1; say "middle"; take 2; say "end" };
say "created";
say $g[0];
say "after first";
say $g.elems;
my $s = gather { for 1..3 { say "make $_"; take $_ } };
for $s.list -> $x { say "use $x" }
my $m = gather { for 1..2 { say "gen $_"; take $_ } };
for $m.map({ say "map $_"; $_ * 10 }) -> $x { say "got $x" }
sub walk($n) { if $n > 0 { take $n; walk($n - 1) } }
say (gather walk(4)).List;
say (gather { take 1; take (gather { take 2; take 3 }).elems; take 4 }).List;
my $inf = gather { my $i = 0; loop { take $i++ } };
say $inf[^5];
say $inf.head(3);
say $inf.first(* > 41);
say (gather loop { take 1 }).head(2);
say (gather for 1..10 { take $_ if $_ %% 3 }).List;
my $bad = gather { take 'ok'; die 'oops' };
say $bad[0];
try { say $bad[1]; CATCH { default { say "caught: ", .message } } }
my @r = gather { take 1; die 'x'; CATCH { default { take 'handled' } } };
say @r;
try { take 1; CATCH { default { say .^name, ': ', .message } } }
say gather { take 1, 2; take 3 };
say (gather { }).elems;
say (gather loop { take 7 }).gist.chars;

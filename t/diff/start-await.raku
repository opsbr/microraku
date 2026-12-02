# start/await/Promise with deterministic output.
my $p = start { 6 * 7 };
say await $p;
say $p.status;
say await start { 1 }, start { 2 };
my @ps = (1..5).map: -> $i { start { $i * $i } };
say await @ps;
say (await Promise.allof(@ps));
my $b = start { die "boom" };
try { await $b; CATCH { default { say "caught: ", .message } } }
say $b.status;
say $b.cause.message;
my $q = Promise.new;
say $q.status;
my $w = start { await($q) + 1 };
$q.keep(41);
say await $w;
my $r = Promise.new;
$r.break("bad");
try { $r.result; CATCH { default { say "result: ", .message } } }
try { $q.keep(1); CATCH { default { say .^name, ": ", .message } } }
try { Promise.kept(1).cause; CATCH { default { say .^name, ": ", .message } } }
say await (start { 10 }).then(-> $x { $x.result * 2 });
say await (start { die "first" }).then(-> $x { $x.cause.message });
say await Promise.in(0.01);
my $t = now;
sleep 0.05;
say now - $t >= 0.049;
say await start { sleep 0.01; "slept" };
say Kept, " ", Broken, " ", Planned;
say (await (^50).map(-> $i { start { $i } })).sum;
say await Promise.anyof(Promise.in(0.05), Promise.kept(1));

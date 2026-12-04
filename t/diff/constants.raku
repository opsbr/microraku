# Constants (ADR 0016) against Rakudo: sigil coercions, `$` constants never
# itemized, Maps and their printing, mutation messages, run-time constants
# once per run. Exception classes differ (X::AdHoc here, recorded), so only
# messages are printed.
sub msg(&code) {
    my $m = 'lived';
    try { code(); CATCH { default { $m = .message } } }
    say $m;
}

constant @five = 5;
say @five.WHAT, ' ', @five.elems, ' ', @five.raku;
constant @range = 1..3;
say @range.WHAT;
constant @seq = (^4).map(* * 2);
say @seq.WHAT, ' ', @seq;
constant @nested = (1, (2, 3).map(* + 1));
say @nested[1].WHAT;
constant @pair = led => 25;
say @pair.WHAT, ' ', @pair;

constant %one = led => 25;
say %one.WHAT, ' ', %one<led>, ' ', %one.raku;
constant %arr = [a => 1];
say %arr.WHAT, ' ', %arr;
constant %hash = {a => 1};
say %hash.WHAT;
constant %m = b => 1, a => 2, c => 3;
say %m;
say %m.raku;
say %m.gist;
say %m.WHAT, ' ', %m ~~ Associative, ' ', %m ~~ Hash, ' ', %m.elems;
say %m.keys.sort, ' ', %m<a>, ' ', %m<z>:exists, ' ', %m<c>:exists;
put Map.new((a => 1));
constant @fromh = %m;
say @fromh.WHAT, ' ', @fromh.elems;

constant $r = 1..3;
for $r { .print }
say '';
constant $a = [1, 2];
for $a { .print }
say '';
class P { has $.x }
constant $objs = (P.new(x => 1), P.new(x => 2));
for $objs { .x.print }
say '';
constant $l = (1, 2, 3);
my @m = $l, 9;
say @m.elems;
for $l { .print }
say '';
constant $s = (1, 2).map(* + 1);
say $s.WHAT, ' ', $s.elems;
constant z = 4, 5;
say z.WHAT;
constant x = $(1, 2, 3);
for x { .say }

constant @w = (^4).map(* * 2);
for <push pop shift unshift append prepend> -> $name {
    msg({ @w."$name"(1) });
}
msg({ @w[0] = 5 });
msg({ @w[9] = 1 });
msg({ for @w { $_ *= 2 } });
my $long = (1..30).list;
msg({ $long[0] = 1 });
msg({ %m<new> = 1 });
msg({ %m<a> = 1 });
msg({ %m<a>:delete });
msg({ %m = c => 3 });
say %m;
say @w;

my $map = Map.new((a => 1, b => 2));
say $map.WHAT, ' ', $map.clone.WHAT, ' ', $map;
say Map.new.raku, ' ', Map.new.gist;
say (a => 1, b => 2).Map, ' ', {a => 1}.Map.WHAT, ' ', $map.Hash.WHAT;
my %copy = $map;
%copy<z> = 1;
say %copy.elems;
for Map.new((a => (1, 2)))<a> { .say }
say (1, 2).map(* + 1).cache.WHAT;

class O { has $.n }
my $prev;
for ^3 {
    constant $o = O.new(n => 1);
    say $prev === $o if $prev.defined;
    $prev = $o;
}
sub counter() { constant C = O.new(n => 7); C }
say counter() === counter();

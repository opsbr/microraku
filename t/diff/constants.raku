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

# Tables (ADR 0016 D1, D5, D7): computed once at compile time (the `init`
# line prints once, before the program runs), read in place.
constant @once = do { say "init"; (1, 2) };
say @once;
constant @tab = (^16).map(* * 2);
say @tab, ' ', @tab.WHAT, ' ', @tab[15], ' ', @tab.sum;
constant @font = (^3).map(-> $c { (^4).map({ $c * 4 + $_ }).List });
say @font, ' ', @font[1].WHAT, ' ', @font[2][3];
constant @items = ((1, 2), $(3, 4));
say @items.flat.elems;
constant %pins = led => 25, bus => (4, 5);
say %pins<bus>, ' ', %pins.WHAT;
constant @arr = [1, 2];
@arr.push(3);
say @arr, ' ', @arr.WHAT;
constant @holes = do { my @x; @x[3] = 7; @x };
say @holes.raku;
constant %hh = {a => [1]};
%hh<a>.push(2);
say %hh;
constant @la = (1, [2, 3]);
@la[1].push(4);
say @la;
sub tally { constant @c = [0]; @c[0]++; @c[0] }
tally();
say tally();

# Compile-time code sees the unit's earlier constants and subs (ADR 0016
# D6): each initialiser runs once; a table built from a table is built from
# the same object (identity, and `rand` agrees); an Array constant is used
# in place (`BEGIN @AB.push`, `constant @AR2 = @AR`).
sub tw($x) { note "tw"; $x * 2 }
constant @D1 = (1, 2, 3).map({ tw($_) });
constant @D2 = @D1.map(* + 1);
constant @D3 = @D2.map(* + 1);
say @D3;
constant @AR = [1];
constant @AR2 = @AR;
@AR2.push(2);
say @AR, ' ', @AR =:= @AR2;
constant @LL = (1, 2);
constant @MM = @LL;
say @LL === @MM;
constant @RA = (^3).map({ rand });
constant @RB = @RA.map(* * 10);
say @RB[0] == @RA[0] * 10;
constant @AB = [1];
BEGIN @AB.push(2);
say @AB;
constant N7 = 7;
constant @NN = (^N7).map(* * N7);
say @NN[6], ' ', @NN.WHAT;
# A constant that holds an earlier container constant (the M7 review).
constant @CA = (1, 2);
constant @CC = (@CA, 3);
say @CC, ' ', @CC[0] === @CA;
constant %CM = (a => @CA);
say %CM;
constant @CD = (@CA, @CA);
say @CD, ' ', @CD[0] === @CD[1];
constant @CE = (3, @CA);
say @CE;
# Sharing inside one constant: one Array reached twice is one object.
constant @SH = do { my @a = 1, 2; (@a, @a) };
@SH[0].push(3);
say @SH[1], ' ', @SH[0] === @SH[1];
constant %SHH = do { my @a = 1; %(x => @a, y => @a) };
%SHH<x>.push(9);
say %SHH<y>;
constant @DAG = do { my $x = [1]; for ^13 { $x = ($x, $x) }; $x.List };
say @DAG.elems, ' ', @DAG[0] === @DAG[1];
constant @DAG4 = do { my $x = (1,); for ^12 { $x = ($x, $x, $x, $x) }; $x.List };
say @DAG4.elems;
# An infinite generator that is not .is-lazy stays lazy.
constant @INF = gather { loop { take 1 } };
say @INF[0], ' ', @INF[5];
# `@` makes a gather Seq a List.
sub cgen { gather { take 1; take 2 } }
constant @CG = cgen();
say @CG.WHAT, ' ', @CG;
constant @CL = (1..Inf).map(* + 1);
say @CL.WHAT, ' ', @CL[2];

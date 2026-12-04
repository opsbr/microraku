# Constant tables (ADR 0016 D1, D2, D5, D7): a constant's List, Seq, Map or
# Pair is computed once when the program is compiled and stored in the
# image (format 1.3), where the program reads it in place; an Array or a
# Hash is stored as content and copied into the heap once when the program
# starts. Where nothing evaluates at compile time (a RAM run on a board
# whose max_ram_image the tables exceed, ADR 0016 D8) the same constants
# are computed at run time, with the same results.
use Test;

plan 66;

sub msg(&code) {
    my $m = 'lived';
    try { code(); CATCH { default { $m = .message } } }
    $m
}

# ---- tables of scalars -------------------------------------------------------------
constant @t = (^256).map({ $_ * 2 });
is @t.elems, 256, 'a 256-entry table';
is @t[255], 510, '... its last entry';
is @t.^name, 'List', '... a List';
ok @t === @t, 'one object';
ok @t eqv (^256).map(* * 2).List, 'eqv to the computed list';
is @t.sum, 65280, 'read in a loop';
constant @nums = (^8).map(* * 2.5e0);
is @nums[3], 7.5e0, 'a table of Nums';
constant @big = (^4).map(* + 2 ** 40);
is @big[3], 1099511627779, 'a table of 64-bit Ints';
constant @strs = <a b c>.map(* x 2);
is @strs.join(','), 'aa,bb,cc', 'a table of Strs';
constant @mixed = (1, 2.5e0, 'x', Nil, True, -2 ** 50);
is @mixed.raku, '(1, 2.5e0, "x", Nil, Bool::True, -1125899906842624)', 'mixed scalars';
constant @w4096 = (^4096).map(* * 3);
is @w4096.elems, 4096, 'a 4096-entry table';
is @w4096[4095], 12285, '... read';

# ---- nested ------------------------------------------------------------------------
constant @font = (^4).map(-> $c { (^8).map({ $c * 8 + $_ }).List });
is @font[3][7], 31, 'a font: a List of Lists';
is @font[2].^name, 'List', '... whose rows are Lists';
my $row = @font[1];
my $n = 0;
$n++ for $row;
is $n, 1, 'a row in a $ variable is one item';
is @font[1].elems, 8, '... of 8 entries';
constant @seqs = (1, (2, 3).map(* + 1));
is @seqs[1].^name, 'Seq', 'a Seq inside stays a Seq';
is @seqs[1].join(','), '3,4', '... with its elements';
constant @items = ((1, 2), $(3, 4));
is @items.flat.elems, 3, 'an itemized element does not flatten';
constant @pairs = (^3).map({ $_ => $_ * 3 });
is @pairs[2].value, 6, 'a table of Pairs';
constant %pins = led => 25, btn => 15, bus => (4, 5);
is %pins<bus>[1], 5, 'a Map holding a List';
is %pins.keys.join(','), 'led,btn,bus', '... keys in insertion order';
is %pins.gist, 'Map.new((btn => 15, bus => (4 5), led => 25))', '... gist sorted';
constant P = (a => (1, 2));
is P.value.^name, 'List', 'a Pair holding a List';
constant @shared = do { my $l = (7, 8); ($l, $l) };
ok @shared[0] === @shared[1], 'a list reached twice is one object';
constant @s1 = (1, 2, 3);
constant @s2 = (1, 2, 3);
nok @s1 === @s2, 'two equal constants are two objects';

# ---- immutable ---------------------------------------------------------------------
is msg({ @t[0] = 5 }), 'Cannot modify an immutable List ((0 2 4 6 8 10 12 14 ...)', 'element assignment';
is msg({ @font[0].push(1) }), "Cannot call 'push' on an immutable 'List'", 'a nested row';
is msg({ %pins<led> = 1 }), "Cannot change key 'led' in an immutable Map", 'a Map entry';

# ---- Arrays and Hashes: copied once, mutable (D5) ----------------------------------
constant @a = [1, 2, 3];
@a.push(4);
is @a.join(','), '1,2,3,4', 'an Array constant is mutable';
is @a.^name, 'Array', '... an Array';
sub sees-a { @a }
ok sees-a() =:= @a, 'a sub sees the same Array';
constant @holes = do { my @x; @x[3] = 7; @x };
is @holes.elems, 4, 'an Array with holes';
nok @holes[0].defined, '... a hole';
ok @holes[0]:!exists, '... does not exist';
is @holes[3], 7, '... and its element';
constant %h = {a => [1]};
%h<a>.push(2);
%h<b> = 3;
is %h<a>.join(','), '1,2', 'a Hash constant holding an Array';
is %h.keys.sort.join(','), 'a,b', '... mutable';
is %h.^name, 'Hash', '... a Hash';
constant @la = (1, [2, 3]);
@la[1].push(4);
is @la[1].join(','), '2,3,4', 'an Array inside a List is mutable';
is @la.^name, 'List', '... the List is not';
is msg({ @la.push(5) }), "Cannot call 'push' on an immutable 'List'", '... and refuses';
sub counter { constant @c = [0]; @c[0]++; @c[0] }
counter();
is counter(), 2, 'an Array constant in a sub is one object';
constant $arr = [5, 6];
my @got;
for $arr { @got.push($_) }
is @got.join(','), '5,6', 'a $ Array constant iterates';

# ---- BEGIN ---------------------------------------------------------------------------
my @bt = BEGIN (^4).map(* * 3).List;
is @bt[3], 9, 'a BEGIN value';
my $bh = BEGIN [1, 2];
$bh.push(3);
is $bh.elems, 3, 'a BEGIN Array is mutable';

# ---- what compile-time code sees (D6) ------------------------------------------------
sub sq($x) { $x * $x }
constant SIDE = 4;
constant @SQ = (^SIDE).map({ sq($_) });
is @SQ.join(','), '0,1,4,9', 'an earlier sub and scalar constant';
constant @SQ1 = @SQ.map(* + 1);
is @SQ1.join(','), '1,2,5,10', 'a table from an earlier table';
constant @SAME = @SQ;
ok @SAME === @SQ, '... the same object';
constant @RND = (^4).map({ rand });
constant @RND10 = @RND.map(* * 10);
ok @RND10[3] == @RND[3] * 10, 'built from the same values';
constant @MUT = [1];
BEGIN @MUT.push(2);
is @MUT.join(','), '1,2', 'BEGIN on an Array constant acts on the one Array';
constant @MUT2 = @MUT;
ok @MUT2 =:= @MUT, 'a constant naming an Array constant is that Array';
constant LATER = later-sub(3);
sub later-sub($x) { $x + 1 }
is LATER, 4, 'a later sub: computed at run time (recorded)';

# ---- the M7 review's findings ----------------------------------------------------------
constant @HA = (1, 2);
constant @HC = (@HA, 3);
is @HC.raku, '((1, 2), 3)', 'a constant holding an earlier container constant';
ok @HC[0] === @HA, '... the same object';
constant %HM = (a => @HA);
is %HM<a>.join(','), '1,2', '... in a Pair';
constant @HD = (@HA, $(@HA), @HA);
ok @HD[0] === @HD[2], '... twice';
is @HD.flat.elems, 5, '... itemized where it was';
constant @SHA = do { my @a = 1, 2; (@a, @a) };
@SHA[0].push(3);
is @SHA[1].join(','), '1,2,3', 'an Array reached twice is one copy';
constant %SHH = do { my @a = 1; %(x => @a, y => @a) };
%SHH<x>.push(9);
is %SHH<y>.join(','), '1,9', '... in a Hash too';
constant @DAG = do { my $x = [1]; for ^13 { $x = ($x, $x) }; $x.List };
ok @DAG.elems == 2 && @DAG[0] === @DAG[1], 'a deeply shared value is copied once per container';
constant @DAG4 = do { my $x = (1,); for ^12 { $x = ($x, $x, $x, $x) }; $x.List };
is @DAG4.elems, 4, 'a shared value is measured once per container';
constant @INF = gather { loop { take 1 } };
is @INF[3], 1, 'an infinite gather stays lazy (runs at run time)';
sub sgen { gather { take 1; take 2 } }
constant @SG = sgen();
is @SG.WHAT.raku, 'List', '@ makes a gather Seq a List';
constant @SL = (1..Inf).map(* + 1);
is @SL.WHAT.raku, 'List', '... a lazy one too';
is @SL[2], 4, '... and it stays lazy';

# Constants (ADR 0016): sigil coercions (D4), `$` constants never
# itemized, Maps, Rakudo's mutation messages (D3), run-time constants once
# per run (F10). Long literal lists (F6) are in long-literals*.raku; REPL
# lines (F9) in t/repl/constants.txt; t/diff/constants.raku compares the
# same semantics with Rakudo.
use Test;

plan 75;

sub msg(&code) {
    my $m = 'lived';
    try { code(); CATCH { default { $m = .message } } }
    $m
}

# ---- @: Positional kept, anything else .cache'd ----------------------------------
constant @five = 5;
is @five.^name, 'List', '@ of an Int is a List';
is @five.raku, '(5,)', '... of one element';
constant @range = 1..3;
is @range.^name, 'Range', '@ keeps a Range';
constant @arr = [1, 2];
is @arr.^name, 'Array', '@ keeps an Array';
constant @seq = (^4).map(* * 2);
is @seq.^name, 'List', '@ of a Seq is a List';
is @seq.join(','), '0,2,4,6', '... with its elements';
constant @nested = (1, (2, 3).map(* + 1));
is @nested[1].^name, 'Seq', 'a Seq inside stays a Seq';
constant @bare = 1, 2, 3;
is @bare.elems, 3, '@ of a bare list';
constant @pair = led => 25;
is @pair.^name, 'List', '@ of a Pair is a List';
is @pair[0].value, 25, '... holding the Pair';

# ---- %: Associative kept (Pair too), anything else a Map ----------------------------
constant %pins = led => 25, btn => 15;
is %pins.^name, 'Map', '% of a list of Pairs is a Map';
is %pins<led>, 25, 'Map lookup';
ok %pins<btn>:exists, ':exists';
nok %pins<nope>:exists, ':exists of a missing key';
is %pins.elems, 2, '.elems';
is %pins.keys.join(','), 'led,btn', '.keys in insertion order';
is %pins.keys.sort.join(','), 'btn,led', 'sorted keys';
ok %pins ~~ Associative, 'a Map is Associative';
ok %pins ~~ Map, '... a Map';
nok %pins ~~ Hash, '... not a Hash';
constant %one = led => 25;
is %one.^name, 'Pair', '% keeps a single Pair';
is %one<led>, 25, '... and looks it up';
constant %arr = [a => 1];
is %arr.^name, 'Map', '% of an Array of Pairs is a Map';
constant %hash = {a => 1};
is %hash.^name, 'Hash', '% keeps a Hash';
constant %m = b => 1, a => 2, c => 3;
is %m.gist, 'Map.new((a => 2, b => 1, c => 3))', 'Map gist, sorted';
is %m.raku, 'Map.new((:a(2),:b(1),:c(3)))', 'Map .raku';
is Map.new((a => 1)).Str, "a\t1", 'Map .Str';
constant @fromh = %m;
is @fromh.^name, 'List', '@ of a Map is a List of Pairs';
is @fromh.elems, 3, '... one per entry';

# ---- $ and sigilless: no coercion, never itemized ---------------------------------
constant $r = 1..3;
my @got;
for $r { @got.push($_) }
is @got.elems, 3, 'for over a $ Range constant iterates';
constant $a = [1, 2];
@got = ();
for $a { @got.push($_) }
is @got.elems, 2, 'for over a $ Array constant iterates';
class P { has $.x }
constant $objs = (P.new(x => 1), P.new(x => 2));
@got = ();
for $objs { @got.push(.x) }
is @got.join(','), '1,2', 'for over a $ List of objects';
constant $l = (1, 2, 3);
my @m = $l, 9;
is @m.elems, 2, 'a $ constant in a list is one element';
constant $s = (1, 2).map(* + 1);
is $s.^name, 'Seq', '$ keeps a Seq';
constant z = 4, 5;
is z.^name, 'List', 'sigilless list';
@got = ();
for z { @got.push($_) }
is @got.elems, 2, 'for over a sigilless list constant';
sub in-sub { my $n = 0; $n++ for $l; $n }
is in-sub(), 3, 'not itemized inside a sub either';

# ---- mutation refused, Rakudo's messages --------------------------------------------
constant @w = (^4).map(* * 2);
for <push pop shift unshift append prepend splice> -> $name {
    is msg({ @w."$name"(1) }), "Cannot call '$name' on an immutable 'List'", ".$name on an @ constant";
}
is msg({ @w[0] = 5 }), 'Cannot modify an immutable List ((0 2 4 6))', 'element assignment';
is msg({ @w[9] = 1 }), 'Cannot modify an immutable List ((0 2 4 6))', 'assignment past the end';
is msg({ @w[0]:delete }), 'Can not remove elements from a List', ':delete';
is msg({ for @w { $_ *= 2 } }), 'Cannot assign to an immutable value', 'assignment to the topic';
ok msg({ for @w -> $x is rw { $x = 1 } }).contains('expects a writable container'), 'an is rw loop parameter';
is msg({ @w = 1, 2 }), 'Cannot assign to an immutable value', 'whole-container assignment';
is @w.join(','), '0,2,4,6', 'unchanged';
my $long = (1..30).list;
is msg({ $long[0] = 1 }), 'Cannot modify an immutable List ((1 2 3 4 5 6 7 8 9 1...)', 'a long gist is cut';
is msg({ %m<new> = 1 }), "Cannot add key 'new' to an immutable Map", 'adding a key';
is msg({ %m<a> = 1 }), "Cannot change key 'a' in an immutable Map", 'changing a key';
is msg({ %m<a>:delete }), 'Can not remove values from a Map', 'deleting a key';
is msg({ %m = c => 3 }), 'Cannot modify an immutable Map (Map.new((a => 2, b =...)', 'whole-Map assignment';
is msg({ %m.push(d => 4) }), "Cannot call 'push' on an immutable 'Map'", '.push';
is msg({ %m.append(d => 4) }), "Cannot call 'append' on an immutable 'Map'", '.append';
is %m.gist, 'Map.new((a => 2, b => 1, c => 3))', 'unchanged';
is msg({ 5.push(1) }), "Cannot call 'push' on an immutable 'Int'", '.push on an Int';

# ---- heap Maps ----------------------------------------------------------------------
my $map = Map.new((a => 1, b => 2));
is $map.^name, 'Map', 'Map.new';
is $map.clone.^name, 'Map', '.clone keeps a Map';
is msg({ $map.clone<a> = 5 }), "Cannot change key 'a' in an immutable Map", '... immutable';
is (a => 1, b => 2).Map.^name, 'Map', '.Map of a list';
is {a => 1}.Map.^name, 'Map', '.Map of a Hash';
is $map.Hash.^name, 'Hash', '.Hash of a Map';
my %copy = $map;
%copy<z> = 1;
is %copy.elems, 3, 'a Hash assigned from a Map is mutable';
is Map.new.raku, 'Map.new', 'empty Map .raku';
is Map.new.gist, 'Map.new(())', 'empty Map gist';
my $mv = Map.new((a => (1, 2)));
@got = ();
for $mv<a> { @got.push($_) }
is @got.elems, 2, 'Map values are not itemized';
is (1, 2).map(* + 1).cache.^name, 'List', '.cache of a Seq is a List';

# ---- run-time constants: once per run (F10) -----------------------------------------
my $inits = 0;
sub make() { $inits++; P.new(x => $inits) }
my @seen;
for ^3 { constant $o = make(); @seen.push($o) }
is $inits, 1, 'a constant in a loop is initialised once (at run time: Rakudo runs it at compile time, recorded)';
ok @seen[0] === @seen[2], '... and is the same object';
sub f() { constant R = make(); R }
my $first = f();
ok f() === $first, 'a constant in a sub: once';
sub g($x) { constant C = $x * 2; C }
g(1);
is g(5), 2, 'a constant takes its first run-time value (recorded divergence)';

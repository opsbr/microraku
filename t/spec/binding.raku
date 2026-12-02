# Parameter binding: Seq and itemized arguments to @/% parameters,
# `is rw`, `is copy` and read-only parameters.
use Test;

plan 24;

# A Seq binds to an @ parameter (PositionalBindFailover).
sub count(@a) { @a.elems }
is count("a b c".words), 3, 'words Seq binds to @';
is count((1..4).map(* * 2)), 4, 'map Seq binds to @';
is count("abc".comb), 3, 'comb Seq binds to @';

my %h = b => 2, a => 1, c => 3;
is %h.keys.sort({ $^a cmp $^b }).join(','), 'a,b,c', 'keys.sort with a comparator';
is %h.pairs.sort(*.key).map(*.value).join(','), '1,2,3', 'pairs.sort(*.key)';
is %h.values.sort(-*).join(','), '3,2,1', 'values.sort(-*)';
is "cba".comb.sort(*.ord).join, 'abc', 'comb.sort(*.ord)';
is "b,a".split(',').sort(*.ord).join, 'ab', 'split.sort(&by)';

# An itemized Array bound to @ is iterated element by element.
my @rows = [1, 2], [3, 4];
my @seen;
for @rows -> @r { for @r -> $v { @seen.push($v) } }
is @seen.join(','), '1,2,3,4', 'for @rows -> @r iterates each row';
sub copy-len(@x) { my @y = @x; @y.elems }
my $ref = [1, 2, 3];
is copy-len($ref), 3, 'an Array in a $ variable binds to @x as a list';
my @hs = { a => 1 }, { b => 2 };
my @ks;
for @hs -> %x { @ks.push(%x.keys) }
is @ks.join(','), 'a,b', 'for @hashes -> %h';
my &p = sub (@a) { };
dies-ok { p(42) }, 'a non-Positional still fails to bind to @';

# is rw: the caller's container.
sub inc($x is rw) { $x++ }
my $v = 1;
inc($v);
inc($v);
is $v, 3, 'is rw writes back';
sub swap($a is rw, $b is rw) { ($a, $b) = ($b, $a) }
my ($p, $q) = 1, 2;
swap($p, $q);
is "$p $q", '2 1', 'swap through two rw parameters';
sub lexical { my $w = 10; inc($w); $w }
is lexical(), 11, 'rw on a lexical inside a sub';
try { inc(5) };
ok $!.message.contains('writable'), 'a literal for an rw parameter dies';

# is copy and read-only parameters.
sub bump($x is copy) { $x += 10; $x }
my $orig = 5;
is bump($orig), 15, 'is copy is assignable';
is $orig, 5, 'is copy leaves the argument alone';
sub assign($x) { $x = 5 }
dies-ok { assign(1) }, 'assigning to a read-only parameter dies';
sub readonly-msg($x) { $x = 1; CATCH { default { return .message } } }
ok readonly-msg(1).contains('readonly'), 'the message names a readonly variable';
my @nums = 1, 2;
for @nums -> $n { try { $n = 9 } }
is @nums.join(','), '1,2', 'loop parameters are read-only';
my @dbl = 1, 2;
for @dbl -> $n is rw { $n *= 2 }
is @dbl.join(','), '2,4', 'is rw loop parameter writes back';

# Named parameters are read-only too.
sub named(:$k) { try { $k = 2 }; $! ?? 'ro' !! 'rw' }
is named(k => 1), 'ro', 'named parameters are read-only';
is (1..3).map(-> $x { $x * 2 }).join(','), '2,4,6', 'pointy block parameters still work';

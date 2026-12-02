# Container semantics: Nil assignment, typed variables, array holes,
# Hash.push, .clone, .flat, splice and `xx`.
use Test;

plan 30;

my $x = 5;
$x = Nil;
is $x.WHAT.^name, 'Any', 'assigning Nil resets a scalar to Any';
ok !$x.defined, 'and it is undefined';
my Int $t = Nil;
is $t.WHAT.^name, 'Int', 'a typed scalar resets to its type';
my @a = 1, Nil, 3;
is @a.raku, '[1, Any, 3]', 'Nil in array assignment becomes Any';
my @h;
@h[2] = 1;
is @h.raku, '[Any, Any, 1]', 'array holes read as Any';
is @h.gist, '[(Any) (Any) 1]', 'and gist as (Any)';
my %m = a => 1;
%m<a> = Nil;
is %m<a>.WHAT.^name, 'Any', 'Nil into a hash value';

my Int $n = 5;
try { $n = 'x' };
is $!.^name, 'X::TypeCheck::Assignment', 'type check on assignment';
is $n, 5, 'the old value stays';
ok $!.message.contains('expected Int but got Str'), 'the message names both types';
my Str $s = 'a';
$s ~= 'b';
is $s, 'ab', 'compound assignment to a typed scalar';
try { my Int $bad = 'no' };
is $!.^name, 'X::TypeCheck::Assignment', 'type check on initialisation';

my %p;
%p.push: (a => 1);
%p.push: (a => 2);
%p.push: (a => 3, b => 4);
is %p<a>.join(','), '1,2,3', 'Hash.push accumulates in an Array';
is %p<b>, 4, 'Hash.push of a new key';

my @orig = 1, 2;
my @cl = @orig.clone;
@cl.push(3);
is @orig.elems, 2, 'Array.clone is a copy';
my %ho = a => 1;
my %hc = %ho.clone;
%hc<b> = 2;
is %ho.elems, 1, 'Hash.clone is a copy';
class P { has $.x; has $.y = 5 }
my $p = P.new(x => 1);
my $q = $p.clone(x => 9);
is "{$p.x} {$q.x} {$q.y}", '1 9 5', 'object clone with overrides';

is [1, [2, 3]].flat.elems, 2, 'flat does not descend into Array elements';
my @y = 1, (2, 3);
is @y.flat.elems, 2, 'elements of an assigned Array are items';
is (1, (2, 3)).flat.elems, 3, 'a List flattens';
is (1, $(2, 3)).flat.elems, 2, 'an itemized List stays whole';

my @b = 1..5;
is @b.splice(1, 1, <x y>).join(','), '2', 'splice returns the removed elements';
is @b.join(','), '1,x,y,3,4,5', 'splice flattens the replacement';
my @c = 1..3;
@c.splice(1, 0, [7, 8]);
is @c.join(','), '1,7,8,2,3', 'an Array replacement flattens too';

my @g = [0 xx 3] xx 3;
@g[0][0] = 1;
is @g.raku, '[[1, 0, 0], [0, 0, 0], [0, 0, 0]]', 'xx re-evaluates its left side';
my $i = 0;
is ($i++ xx 3).join(','), '0,1,2', 'xx thunk with side effects';
is (rand xx 3).unique.elems, 3, 'rand xx 3 gives three numbers';
is (1, 2) xx 2, ((1, 2), (1, 2)), 'a list repeated';
is ('a' xx 3).join, 'aaa', 'a literal repeated';
my @e;
is-deeply (try { @e.pop }), Nil, 'pop on an empty Array fails';

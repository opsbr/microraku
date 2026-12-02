# Classes: attributes, methods, inheritance, roles, construction.
use Test;
plan 28;

class Point {
    has $.x = 0;
    has $.y = 0;
    method sum { $!x + $!y }
    method moved($dx) { Point.new(x => $!x + $dx, y => $!y) }
    method gist { "Point($!x, $!y)" }
}
my $p = Point.new(x => 3, y => 4);
is $p.x, 3, 'accessor';
is $p.sum, 7, 'method using attributes';
is Point.new.x, 0, 'attribute default';
is $p.moved(2).x, 5, 'method returning a new object';
is $p.gist, 'Point(3, 4)', 'user gist';
is "{$p}", "Point<{$p.WHICH.split('|')[1]}>", 'default Str';
role Describable {
    method describe { "{self.name} ({self.kind})" }
}
class Animal does Describable {
    has $.name;
    has $.legs = 4;
    method kind { 'animal' }
    method speak { '...' }
}
class Dog is Animal {
    method kind { 'dog' }
    method speak { 'Woof' }
}
class Bird is Animal {
    method new(:$name) { self.bless(:$name, :legs(2)) }
    method speak { 'Tweet' }
}
my $d = Dog.new(name => 'Rex');
is $d.speak, 'Woof', 'overridden method';
is $d.legs, 4, 'inherited attribute default';
is $d.describe, 'Rex (dog)', 'role method with late binding';
my $b = Bird.new(name => 'Tweety');
is $b.legs, 2, 'custom new with bless';
ok $d ~~ Animal, 'subclass smartmatches parent';
ok $d ~~ Describable, 'does role';
nok $d ~~ Bird, 'not a sibling';
is $d.^name, 'Dog', '.^name';
is Dog.^name, 'Dog', 'type object .^name';
ok Dog.new(name => 'x').isa(Animal), 'isa';
class Counter {
    has $!count = 0;
    method inc { $!count++; self }
    method value { $!count }
}
is Counter.new.inc.inc.inc.value, 3, 'private attribute and chaining';
class Stack {
    has @.items;
    method push($x) { @!items.push($x); self }
    method pop { @!items.pop }
    method size { @!items.elems }
}
my $s = Stack.new;
$s.push(1).push(2);
is $s.size, 2, 'array attribute';
is $s.pop, 2, 'array attribute pop';
is Stack.new(items => [7, 8]).size, 2, 'array attribute from new';
class Temp {
    has $.celsius is rw = 0;
    method fahrenheit { $!celsius * 9 / 5 + 32 }
}
my $t = Temp.new;
$t.celsius = 100;
is $t.fahrenheit, 212, 'rw accessor';
is Point.new(x => 1).raku, 'Point.new(x => 1, y => 0)', 'default raku';
class Base { method hello { 'base' } }
class Derived is Base { method hello { 'derived' } }
is Derived.new.hello, 'derived', 'method resolution order';
dies-ok { Point.new.nope }, 'missing method dies';
is Point.new(x => 2, y => 2).sum, 4, 'constructor with named args';

# Assigning to an @ or % attribute assigns into its Array or Hash.
class Bag2 {
    has @.items;
    has %.index;
    method keep-big { @!items = @!items.grep(* > 1); self }
    method reset { @!items = (); @!items.push(9); %!index = a => 1; self }
}
my $bag = Bag2.new;
$bag.items.push(1, 2, 3);
is-deeply $bag.keep-big.items, [2, 3], '@!attr = a Seq stores its elements';
is-deeply $bag.reset.items, [9], 'and stays an Array';
is-deeply $bag.index, {a => 1}, '%!attr = pairs';

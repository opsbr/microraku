# Classes, attributes, methods, inheritance and roles.
role Describable {
    method describe { "{self.name} ({self.kind})" }
}
class Animal does Describable {
    has $.name;
    has $.legs = 4;
    method kind { "animal" }
    method speak { "..." }
}
class Dog is Animal {
    method kind { "dog" }
    method speak { "Woof" }
}
class Bird is Animal {
    method new(:$name) { self.bless(:$name, :legs(2)) }
    method speak { "Tweet" }
}
class Counter {
    has $!count = 0;
    method inc { $!count++; self }
    method value { $!count }
}
my @zoo = Dog.new(name => "Rex"), Bird.new(name => "Tweety"), Animal.new(name => "Generic");
for @zoo -> $a {
    say $a.describe, ": ", $a.speak, " legs=", $a.legs;
}
say Counter.new.inc.inc.inc.value;
say Dog.new(name => "x") ~~ Animal;
say Dog.new(name => "x").^name;
say Animal.new(name => "y").name;

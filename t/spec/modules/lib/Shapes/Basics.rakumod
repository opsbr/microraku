# Fixture for t/spec/modules: exports of every kind, tags, `our` names.
unit module Shapes::Basics;

my $calls = 0;                                  # private to this file
our $counter is export = 0;                     # one container: $counter = $Shapes::Basics::counter

sub hello($who) is export { $calls++; "hello $who" }
our sub ours() is export { "ours" }
our sub qualified-only() { "qualified" }
sub debug-info() is export(:debug) { "debug" }
sub always() is export(:MANDATORY) { "always" }
sub both() is export(:DEFAULT, :extra) { "both" }
sub bump() is export { ++$counter }
sub calls() is export { $calls }

constant ANSWER is export = 42;
constant answer is export = 43;                 # a lowercase term
constant %LIMITS is export = (low => 1, high => 9);

class Point is export {
    has $.x;
    has $.y;
    method sum { $!x + $!y }
}
my class Hidden is export { method name { self.^name } }

enum Colour is export <Red Green Blue>;

sub swap($a is rw, $b is rw) is export { ($a, $b) = ($b, $a) }

multi sub describe(Int $i) is export { "Int $i" }
multi sub describe(Str $s) is export { "Str $s" }

sub infix:<+++>($a, $b) is export is tighter(&infix:<*>) { "$a+++$b" }

module Inner {
    our sub deep() is export { "deep" }
}

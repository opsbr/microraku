role Shape {
    method area { ... }
    method describe { "{self.^name} with area {self.area}" }
}

class Point {
    has Num $.x = 0e0;
    has Num $.y = 0e0;
    method norm(--> Num) { sqrt($!x ** 2 + $!y ** 2) }
    method Str { "($!x, $!y)" }
}

class Circle does Shape {
    has Point $.center is required;
    has $.radius where * > 0 = 1;
    method area { pi * $!radius ** 2 }
    method !check { die "bad" unless $!radius > 0 }
    submethod TWEAK { self!check }
}

class Square is Circle {
    multi method scale(Int:D $k) { self.clone(radius => $.radius * $k) }
    multi method scale(Num:D $k) { self.clone(radius => $.radius * $k) }
}

my @shapes = Circle.new(center => Point.new, radius => 2),
             Circle.new(:center(Point.new(:x(1e0))), :radius(3));
.describe.say for @shapes;
say @shapes».area.sum;
say @shapes.map(*.area).max;
my %by-radius = @shapes.map({ .radius => $_ });
for %by-radius.kv -> $r, $s {
    printf "%d: %s\n", $r, $s.describe;
}
say %by-radius{2}:exists;

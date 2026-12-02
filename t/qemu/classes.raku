# Classes, roles, inheritance and multi dispatch: method resolution and the
# per-call-site inline caches (RAM side tables of the image in flash).

role Describe {
    method describe { "{self.^name}({self.area.round(0.01)})" }
}

class Shape does Describe {
    method area { 0 }
}

class Rect is Shape {
    has $.w;
    has $.h;
    method area { $!w * $!h }
}

class Square is Rect {
    method new(:$side) { self.bless(w => $side, h => $side) }
}

class Circle is Shape {
    has $.r;
    method area { 3.14159 * $!r ** 2 }
}

my @shapes = Rect.new(w => 2, h => 3), Square.new(side => 4), Circle.new(r => 1);
say .describe for @shapes;
say @shapes.map(*.area).sum.round(0.001);
say @shapes.grep(Rect).elems, ' ', Square ~~ Rect, ' ', Circle ~~ Describe;

class Counter {
    has $.count is rw = 0;
    method inc { $!count++; self }
}
my $c = Counter.new;
$c.inc.inc.inc;
$c.count = $c.count + 10;
say $c.count;

multi area(Rect $r)   { "rect {$r.w}x{$r.h}" }
multi area(Circle $c) { "circle r={$c.r}" }
multi area($)         { 'unknown' }
say @shapes.map({ area($_) }).join('; ');

class Point {
    has $.x = 0;
    has $.y = 0;
    method gist { "($!x, $!y)" }
}
say Point.new(x => 3, y => 4);
say Point.new;

my $total = 0;
for ^1000 -> $i {
    $total += @shapes[$i % 3].area;
}
say $total.round;

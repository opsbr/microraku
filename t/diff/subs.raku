# Subroutines: positional, optional, named, slurpy, recursion.
sub add($a, $b) { $a + $b }
say add(2, 3);
sub greet($name, $greeting = "Hello") { "$greeting, $name!" }
say greet("Ann");
say greet("Bob", "Hi");
sub area(:$width = 1, :$height = 1) { $width * $height }
say area(width => 3, height => 4);
say area(:height(5));
sub total(*@xs) { [+] @xs }
say total(1, 2, 3, 4);
sub fact(Int $n) { $n <= 1 ?? 1 !! $n * fact($n - 1) }
say fact(10);
sub fib($n) { $n < 2 ?? $n !! fib($n - 1) + fib($n - 2) }
say (^15).map(&fib).join(" ");
sub early($x) { return "neg" if $x < 0; "non-neg" }
say early(-1), ' ', early(1);
my &twice = sub ($f, $x) { $f($f($x)) };
say twice(* + 3, 10);

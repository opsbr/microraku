# Multi dispatch by type and arity.
multi describe(Int $x) { "Int $x" }
multi describe(Str $x) { "Str $x" }
multi describe(@xs) { "List of {@xs.elems}" }
multi describe($x, $y) { "Two: $x, $y" }
say describe(42);
say describe("hi");
say describe([1, 2, 3]);
say describe(1, 2);
multi fact(0) { 1 }
multi fact(Int $n) { $n * fact($n - 1) }
say fact(6);
multi sign(Int $n where * > 0) { "positive" }
multi sign(Int $n where * < 0) { "negative" }
multi sign(0) { "zero" }
say (-3, 0, 5).map(&sign).join(" ");

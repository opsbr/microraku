# Arrays and list methods.
my @a = 3, 1, 2;
@a.push(5);
@a.unshift(0);
say @a;
say @a.elems;
say @a.pop, ' ', @a.shift;
say @a;
say @a.sort;
say @a.reverse;
say @a[0], ' ', @a[*-1];
say @a[0..1];
say @a.map(* * 2);
say @a.grep(* > 1);
say @a.first(* > 1);
say @a.sum, ' ', @a.max, ' ', @a.min;
say (1..5).list;
say @a.join(",");
my @b = @a, 9;
say @b.elems;
say [1, [2, 3]].elems;
for @a.kv -> $i, $v { say "$i: $v" }
say (1, 2, 3) Z+ (10, 20, 30);
say (1, 2) X~ <a b>;
say @a.sort({ $^b <=> $^a });

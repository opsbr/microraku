# difftest: sort-lines
# Iterates a hash in its native (random) order; sort-lines normalises it.
my %h = one => 1, two => 2, three => 3, four => 4;
for %h.kv -> $k, $v { say "$k\t$v" }

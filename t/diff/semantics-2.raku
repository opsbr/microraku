# Semantics fixed after the first review (compared with Rakudo).
my %h = b => 2, a => 1;
say %h.pairs.sort(*.key);
say "cba".comb.sort(*.ord);
my @rows = [1, 2], [3, 4];
for @rows -> @r { say @r.elems }
my %s; %s<a b> = 1, 2; say %s.sort;
my @a = 1..5; my @i = 0, 2; @a[@i] = 10, 30; say @a;
@a[^2] = 0, 0; say @a;
say @a[2..*];
say (1..3).map({ default { $_ * 10 } });
say (1..3).map({ when 2 { "two" }; $_ });
my @r = do for 1..4 { when 2 { "two" }; default { $_ } }; say @r;
for ^3 { state $n = 10; $n++; print $n, " " }; say "";
constant N = 10; sub twice { N * 2 }; say twice();
sub o { my &f = -> $k { $k ?? f($k - 1) + 1 !! 0 }; f(3) }; say o();
my @m = 3, 10, 9; say max(@m), min(@m);
say exp(1); say 2 ** 0.5; say 100e0.log10; say sin(-0.48e0); say atan(2.4e0);
my $x = Nil; say $x; my @n = 1, Nil, 3; say @n;
my @g = [0 xx 3] xx 3; @g[0][0] = 1; say @g;
my @b = 1..5; @b.splice(1, 1, <x y>); say @b;
say [1, [2, 3]].flat.elems;
say sprintf("%.0f %.0f %.0f", 0.5e0, 1.5e0, 2.5e0);
say sprintf("%.2f|%05s|%2\$s", 2.675e0, "ab");
my $f = +"abc"; say $f.defined;
my %p; %p.push: (a => 1); %p.push: (a => 2); say %p;
given 5 { when Int { say "int"; proceed }; when 5 { say "five" } }
sub inc($v is rw) { $v++ }; my $c = 1; inc($c); say $c;
my Int $t = 5; try { $t = "x" }; say $!.^name;
say "a b".words.raku;
END { say "end" }
say "last";

# List assignment and flattening rules (single-argument rule, items).
use Test;
plan 14;

my @a = 1, 2;
my @b = @a, 9;
is @b.elems, 2, 'arrays in a list do not flatten in assignment';
my @c = @a;
is @c.elems, 2, 'single argument is iterated';
my @d = (1, 2), (3, 4);
is @d.elems, 2, 'nested lists stay nested';
my $x = [1, 2, 3];
my @e = $x;
is @e.elems, 1, 'an itemized array is one element';
my @f = @$x;
is @f.elems, 3, 'deitemized';
my @g = |@a, |@a;
is @g.elems, 4, 'slips flatten';
is flat(@a, @a).elems, 4, 'flat';
sub count(*@x) { @x.elems }
is count(@a, @a), 4, 'slurpy flattens';
is count($x), 1, 'slurpy keeps items';
sub first-arg(@x) { @x.elems }
is first-arg(@a), 2, 'array parameter';
my @h = 1..3, 4;
is @h.elems, 2, 'a range in a list is one element';
my ($p, $q, @rest) = 1, 2, 3, 4;
is @rest.join(','), '3,4', 'list declaration with an array';
my @empty = ();
is @empty.elems, 0, 'empty list';
is (1, 2, 3)[1], 2, 'indexing a list';

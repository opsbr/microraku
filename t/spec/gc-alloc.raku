# requires: gc-free 148000
# Allocation-heavy code (meant for gc-stress runs too).
use Test;
plan 6;

my $s = '';
$s ~= $_ for 1..2000;
is $s.chars, 6893, 'string built by concatenation';
my @a;
@a.push($_ * 2) for ^5000;
is @a.elems, 5000, 'large array';
is @a[4999], 9998, 'last element';
my %h;
%h{"k$_"} = $_ for ^2000;
is %h.elems, 2000, 'large hash';
is %h<k1234>, 1234, 'lookup after growth';
my @nested = (^200).map({ [$_, "v$_"] });
is @nested[150][1], 'v150', 'nested structures survive collections';

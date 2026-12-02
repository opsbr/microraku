# Slice subscripts: assignment through list, range and Seq keys chosen at
# run time, slice adverbs, and infinite ranges.
use Test;

plan 22;

my %h;
%h<a b> = 1, 2;
is-deeply %h, { a => 1, b => 2 }, '%h<a b> = ... assigns each key';
my @keys = <x y>;
%h{@keys} = 3, 4;
is %h<x> + %h<y>, 7, '%h{@keys} = ...';
my $k = 'z';
%h{$k} = 5, 6;
is %h<z>.elems, 2, 'a single key takes the whole list';

my @a = 1..5;
my @i = 0, 2;
@a[@i] = 10, 30;
is @a.join(','), '10,2,30,4,5', '@a[@i] = ...';
@a[^2] = 0, 0;
is @a.join(','), '0,0,30,4,5', '@a[^2] = ...';
@a[3, 4] = 9;
is @a.raku, '[0, 0, 30, 9, Any]', 'missing values assign Nil (Any)';
@a[1] = 7, 8;
is @a[1].elems, 2, 'a single index takes the whole list';

my %e = a => 1, b => 2;
is-deeply (%e<a c>:exists), (True, False), ':exists on a slice';
is-deeply (%e<a>:exists), True, ':exists on one key';
is (%e<a b>:delete).join(','), '1,2', ':delete on a slice returns the values';
is %e.elems, 0, ':delete on a slice removes the keys';
my @d = 1, 2, 3;
is-deeply (@d[0, 5]:exists), (True, False), ':exists on a positional slice';

# Infinite ranges.
my @r = 1..5;
is @r[2..*].join(','), '3,4,5', '@a[2..*] stops at the end';
is @r[*-2..*].join(','), '4,5', 'WhateverCode start with an infinite end';
@r[3..*] = 7, 8, 9;
is @r.join(','), '1,2,3,7,8', 'assignment to an infinite slice stops at the end';
is (1..*).head(3).join(','), '1,2,3', '(1..*).head(3)';
is (5..*).head, 5, '(5..*).head';
is (1..*).first(* > 5), 6, '(1..*).first';
is (1..10).first(* %% 3, :end), 9, 'first :end';
is [1, [2, 3]].first(Array).join(','), '2,3', 'first by type';

# Read slices keep working.
is %(a => 1, b => 2)<a b>.join(','), '1,2', 'read slice of a hash';
is (10, 20, 30)[0, 2].join(','), '10,30', 'read slice of a list';

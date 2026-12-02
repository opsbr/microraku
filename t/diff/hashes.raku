# Hashes, printed in sorted order.
my %h = a => 1, b => 2, c => 3;
%h<d> = 4;
say %h.elems;
say %h<b>;
say %h<z>:exists, ' ', %h<a>:exists;
%h<c>:delete;
for %h.keys.sort -> $k { say "$k => %h{$k}" }
say %h.values.sort;
say %h.keys.sort.join(",");
my %count;
%count{$_}++ for <a b a c a b>;
say %count.sort(*.key).map({ "{.key}={.value}" }).join(" ");
say %count.sort({ -.value, .key }).map(*.key).join(" ");
my $p = x => 10;
say $p.key, ' ', $p.value;
say %h;

# Deeply nested data on a board's GC root stack (ADR 0014, D3): boards
# root at most 256 values at once (the host 4,096), so building, printing,
# comparing and flattening 300 levels must give the same results on both;
# tools/run-qemu runs this file on the board too. Formatting stops at 64
# levels with `...`; eqv and cmp refuse more than 64 levels.
use Test;

plan 14;

sub nest($n) { my $a = [1]; $a = [$a, 2] for ^$n; $a }
sub hnest($n) { my $h = {x => 1}; $h = {x => $h} for ^$n; $h }
sub pnest($n) { my $p = 1; $p = $p => 1 for ^$n; $p }

my $a = nest(300);
is $a.gist.chars, 265, '.gist of 300 nested Arrays';
is $a.raku.chars, 330, '.raku of 300 nested Arrays';
is $a.Str.chars, 135, '.Str of 300 nested Arrays';
is $a.join(',').chars, 137, '.join of 300 nested Arrays';
is $a.flat.elems, 2, '.flat keeps the itemized inner Array';
is hnest(300).gist.chars, 460, '.gist of 300 nested Hashes';
is pnest(300).gist.chars, 330, '.gist of 300 nested Pairs';
ok nest(60) eqv nest(60), 'eqv of 60 levels';
is nest(60) cmp nest(60), Same, 'cmp of 60 levels';
sub too-deep(&code) {
    try { code(); return 'no exception' }
    $!.message.contains('nested too deeply') ?? 'too deep' !! $!.message
}
is too-deep({ $a eqv nest(300) }), 'too deep', 'eqv of 300 levels throws';
is too-deep({ $a cmp nest(300) }), 'too deep', 'cmp of 300 levels throws';
my @l = 1;
@l = (@l, 2).List for ^300;
is @l.flat.elems, 2, 'flattening an Array of 300 levels';
sub lnest($n) { $n == 0 ?? (1,) !! (lnest($n - 1), 1) }
is lnest(60).flat.elems, 61, 'flattening a List of 60 levels';
is too-deep({ lnest(300).flat.elems }), 'too deep', 'flattening a List of 300 levels throws';

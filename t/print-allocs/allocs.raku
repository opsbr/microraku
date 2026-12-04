# The fixture of `microraku --print-allocs` (ADR 0015 D6): its report is
# pinned in allocs.txt (crates/port-host/tests/cli.rs). Run with
# -I t/print-allocs/lib, so the module's sites carry its own file name.
use AllocsMod;

my @list = 1, 2, 3;              # NEWLIST, NEWARRAY (always), STORE (maybe)
my %h = a => 1;                  # NEWPAIR, NEWHASH (always)
my $s = 'n=' ~ @list.elems;      # CONCAT (always), CALLM (frame)
my $x = 0;
for ^10 -> $i { $x = $x + $i }   # RANGE, ITER (always), ADD (maybe)
sub twice($n) { $n * 2 }         # CLOSURE (always), MUL (maybe)
say twice($x), ' ', $s, ' ', pair-of(1, 2);

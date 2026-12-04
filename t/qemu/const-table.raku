# qemu-flags: heap
#
# A 256-entry constant table (ADR 0016 D7, D10): computed when the program
# is compiled and stored in the image, which the board reads in place, so
# the program leaves no GC heap in use (`# icount const-table-heap-added`,
# budgets.toml [qemu]: 0). Computed at run time, as `my @w`, the same table
# leaves 5,328 B (host, 2026-12-03). The benchmark: 10,000 reads at
# scattered indices; const-table-heap.raku reads a heap copy of the same
# table the same way, so the two counts differ by the reads' cost (and the
# one copy). Nothing else here allocates: the exit status is the check.
constant @w = (^256).map({ $_ * 2 });
my $i = 0;
my $k = 0;
my $s = 0;
while $i < 10000 {
    $s += @w[$k];
    $k = ($k + 97) % 256;
    $i++;
}
exit 1 unless $s == 2549744;

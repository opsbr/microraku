# qemu-flags: heap
#
# A 256-entry constant table (ADR 0016 D7, D10): computed when the program
# is compiled and stored in the image, which the board reads in place, so
# the program leaves no GC heap in use (`# icount const-table-heap-added`,
# budgets.toml [qemu]: 0). Computed at run time, as `my @w`, the same table
# leaves 5,328 B (host, 2026-12-03). Nothing else here allocates: the exit
# status is the check.
constant @w = (^256).map({ $_ * 2 });
my $i = 0;
my $s = 0;
while $i < 256 { $s += @w[$i]; $i++ }
exit 1 unless $s == 65280;

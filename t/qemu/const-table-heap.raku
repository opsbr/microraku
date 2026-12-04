# qemu-flags: heap
#
# const-table.raku's benchmark on a heap copy of its table (ADR 0016 D10):
# `my @h = @w` copies the 256 elements into an Array in the GC heap once,
# then the same 10,000 reads. The difference to const-table's count is
# what reading an image table costs over a heap one (plus the copy);
# `# icount const-table-heap-heap-added` is the copy's GC heap.
constant @w = (^256).map({ $_ * 2 });
my @h = @w;
my $i = 0;
my $k = 0;
my $s = 0;
while $i < 10000 {
    $s += @h[$k];
    $k = ($k + 97) % 256;
    $i++;
}
exit 1 unless $s == 2549744;

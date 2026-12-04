# Tier 2, installed (ADR 0016 D10): tools/run-hw's test "constant tables
# installed" installs this program, resets the board and reads what it
# prints on the console; it is not one of the board-only programs t/hw/*.raku,
# which run from RAM. The 4096-entry table is computed on the computer when
# the program is installed and stored in the image, so on the board it is
# read in place from flash, through the XIP cache.
#
# - `hw.const_table_first_line_us`: `now` at the first statement, the
#   microseconds from the program's start (its image loaded) to its first
#   line: no table code runs before it (printed after a pause, below).
# - `hw.const_table_gc_live_bytes`: the GC heap the program holds at its
#   start, after a collection, above the sealed boot objects: the least of
#   five readings (each a collection in a sub whose frame is gone at the
#   next one), since what else is live at a collection varies by a few
#   blocks from run to run (48 B in one run of the M7 merge). tools/run-hw
#   runs the same program (under the same file name) with a 2-entry table
#   from RAM and checks the difference
#   (`hw.const_table_gc_heap_delta_bytes`, ADR 0016's "GC heap free
#   unchanged, within 16 B").
# - `hw.const_read_flash_us`, `hw.const_read_heap_us`: microseconds per
#   iteration of 10,000 reads at scattered indices (a stride of 1,597
#   entries, 6,388 bytes), from the table in flash and from a heap copy of
#   it (`my @h = @T`). tools/run-hw also runs the program from RAM, where
#   the first figure is the RAM image's (`hw.const_read_ram_us`): flash
#   minus RAM is what XIP costs a read, RAM minus heap what the image path
#   costs over a heap read.
# - `hw.const_table_runtime_build_us`: building the same table at run time
#   (what an installed program paid before M7: F4), for the record.
use GC;

constant @T = (^4096).map({ $_ * 2 });
my $first = now;
sub live() {
    GC::collect;
    my %g = GC::info();
    %g<heap-live> - %g<heap-sealed>
}
my $live = live();
$live min= live() for ^4;
# The board comes back on USB after its reset meanwhile: what the program
# prints before tools/run-hw opens the console is lost, and the reads below
# are timed without the enumeration's interrupts. (The pause leaves an
# object live, so the GC heap is read before it: runs from RAM have none.)
sleep 5;
say "# metric hw.const_table_first_line_us {sprintf('%.0f', $first.Num * 1e6)}";
say "# metric hw.const_table_gc_live_bytes $live";

sub per-iter($n, $t) { sprintf("%.2f", $t * 1e6 / $n) }

if @T.elems == 4096 {
    my $N = 10000;
    my ($k, $s, $t0);
    $k = 0; $s = 0; $t0 = now;
    for ^$N { $s += @T[$k]; $k = ($k + 1597) % 4096 }
    my $flash = per-iter($N, now - $t0);
    my $sum-flash = $s;
    my @h = @T;
    $k = 0; $s = 0; $t0 = now;
    for ^$N { $s += @h[$k]; $k = ($k + 1597) % 4096 }
    my $heap = per-iter($N, now - $t0);
    die "the reads differ: $sum-flash $s" unless $s == $sum-flash;
    say "# metric hw.const_read_flash_us $flash";
    say "# metric hw.const_read_heap_us $heap";
    $t0 = now;
    my @r = (^4096).map({ $_ * 2 });
    say "# metric hw.const_table_runtime_build_us {sprintf('%.0f', (now - $t0) * 1e6)}";
    die "the run-time table differs" unless @r[4095] == @T[4095];
}
say "done";

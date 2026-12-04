# ADR 0015 D4 R3 on a 32-bit target: a free list's link can be object data
# (a stale entry's first word written while its blocks were in use, then
# freed again without a push). The small Ints -1 and -2 encode as
# 0xFFFFFFFF and 0xFFFFFFFD; with a 32-bit usize the range check `e + n
# <= n_blocks` wrapped for them and the pop indexed far outside the block
# table, a panic that reset the board (the M7 review's finding; the host's
# 64-bit usize never wrapped). Lists full of -1 (frame register 0 and list
# elements 3, 7, 11, ... sit at a block's first word) churn next to a
# ballast string that leaves 8,000 B free, so the run does not depend on
# the heap's size. The gc-level test is
# free_list_link_near_u32_max_is_dropped.
use GC;
my $cap = GC::info()<heap-capacity>;
my $ballast = 'x' x ($cap - GC::info()<heap-used> - 8000);
sub f1($a) { $a }
sub f2($a, $b) { my $c = $a; $c }
sub f3($a, $b, $c) { my $d = $a; my $e = $b; $d }
my @keep;
my $s = 0;
for ^2000 -> $i {
    my @a = -1, -1, -1, -1;
    $s += f1(-1);
    $s += f2(-1, -1) if $i %% 2;
    $s += f3(-1, -1, -1) if $i %% 3;
    @a.push(-1) for ^(4 + $i % 13);
    my @b = -1, -1;
    @keep.push(@b) if $i %% 5;
    @keep.push(@a) if $i %% 7;
    @keep = () if @keep > 40;
    GC::collect() if $i %% 97;
    $s += f1(-1) + f2(-1, -1) + f3(-1, -1, -1);
}
say $s;
say $ballast.chars > 0;

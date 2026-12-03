# 64-bit Ints on the M33 (ADR 0011): the boxed path (values beyond the
# 31-bit small range, one 16-byte heap block per result) next to the small
# one, in the shapes MCU code uses: 32-bit masks and register values,
# addresses, a 64-bit timestamp. `# icount int64` is a ratchet in
# budgets.toml [qemu].

# A 32-bit FNV-1a hash: every step is a boxed multiply, masked back.
my $h = 0x811C_9DC5;
for "microraku".ords -> $c {
    $h = (($h +^ $c) * 0x0100_0193) +& 0xFFFF_FFFF;
}
say "fnv1a: ", $h.base(16);

# Addresses of a register block.
my $sum = 0;
$sum += 0xD000_0000 + 4 * $_ for ^64;
say "addresses: ", $sum;

# Small and boxed accumulators.
my $small = 0;
$small += $_ for ^2000;
my $big = 2**40;
$big += $_ for ^2000;
say "sums: ", $small, " ", $big;

# Microseconds as a 64-bit count, split into words.
my $t = 5_000_000_123;
say "words: ", $t +> 32, " ", $t +& 0xFFFF_FFFF;

# Comparisons, ranges and formatting across the boundaries.
say (2**31 - 2 .. 2**31 + 1).list;
say sprintf("%08X %d", 0xDEAD_BEEF, -2**40);
try { say 2**62 * 4 };
say $!.message;

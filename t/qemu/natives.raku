# Native types on the M33 (ADR 0011): every store into a native container
# runs NCOERCE, which wraps the value to the width (inline for a small Int
# that fits, out of line otherwise). `# icount natives` is a ratchet in
# budgets.toml [qemu].
my uint8 $u8 = 0;
$u8++ for ^1000;
my int16 $i16 = 0;
$i16 += 100 for ^1000;
my uint32 $u32 = 0;
$u32 = $u32 * 33 + $_ for ^1000;
my int32 $i32 = 0x7FFF_FFF0;
$i32++ for ^32;
my num32 $f = 0e0;
$f += 0.1e0 for ^100;
say "wrapped: ", $u8, " ", $i16, " ", $u32, " ", $i32;
say "num32: ", $f;

class Reg { has uint16 $.v is rw; method bump { $!v += 4097 } }
my $r = Reg.new(v => 65535);
$r.bump for ^100;
say "attribute: ", $r.v;
sub low-byte(uint8 $b) { $b }
say "parameter: ", low-byte(-1), " ", low-byte(256 + 42);

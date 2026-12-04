# Native types (ADR 0011): int8..int64, uint8..uint32, num32/num64. A
# store into a native container wraps to its width; reads give ordinary
# Ints (or Nums), and arithmetic is ordinary Int arithmetic. Every
# expectation was checked against Rakudo v2026.09; the one difference is
# the class of a failed store: X::TypeCheck::Assignment here, X::AdHoc in
# Rakudo (same message for Nil and type objects; known-divergences.txt).
# Stores through closures, parameters, attributes and loops are in
# natives-stores.raku (split so each image fits the Pico's 16 KiB RAM-image
# limit, ADR 0014 D3).
use Test;
plan 49;

# ---- declarations and defaults ---------------------------------------------------
my uint8 $u8; my int8 $i8; my num32 $n32; my num $n; my str $s;
is $u8, 0, 'integer natives default to 0';
is $i8.raku, '0', 'and are defined';
is $n32.raku, '0e0', 'num natives default to 0e0';
is $n, 0, 'num is num64';
is $s.raku, '""', 'str defaults to ""';
my uint8 $x = 255;
is $x.WHAT.^name, 'Int', 'a native reads as an Int';

# ---- wraparound on every store ------------------------------------------------------
my uint8 $b = 255; $b++;
is $b, 0, 'uint8 ++ wraps to 0';
my int8 $c = 127; $c = $c + 1;
is $c, -128, 'int8 127 + 1 stores -128';
my uint8 $e = 0; $e -= 1;
is $e, 255, 'uint8 -= wraps';
my uint16 $f = 70000;
is $f, 4464, 'uint16 initialiser wraps';
my int16 $i = 1; $i +<= 15;
is $i, -32768, 'int16 +<= wraps into the sign bit';
my int32 $h = 2147483647;
is $h + 1, 2147483648, 'arithmetic on a read is not native-width';
my int32 $g = $h + 1;
is $g, -2147483648, 'the store wraps';
my uint32 $m = -1;
is $m, 4294967295, 'uint32 of -1';
my int32 $k = 0xFFFF_FFFF;
is $k, -1, 'int32 of 0xFFFF_FFFF';
my uint32 $big = 2**32 + 5;
is $big, 5, 'uint32 keeps the low 32 bits';
my int8 $t = 2**40 + 1;
is $t, 1, 'int8 of a boxed Int';
my uint8 $neg = -300;
is $neg, 212, 'uint8 of -300';
my int64 $w = 2**62;
is $w, 4611686018427387904, 'int64 keeps every 64-bit value';
my int $plain = -5;
is $plain, -5, 'int is int64';
my byte $byte = 256 + 7;
is $byte, 7, 'byte is uint8';

# ++ and -- past the edge of every width.
my int8 $a8 = 127; $a8++; is $a8, -128, 'int8 ++';
my int16 $a16 = 32767; $a16++; is $a16, -32768, 'int16 ++';
my int32 $a32 = 2147483647; $a32++; is $a32, -2147483648, 'int32 ++';
my uint8 $b8 = 0; $b8--; is $b8, 255, 'uint8 --';
my uint16 $b16 = 0; $b16--; is $b16, 65535, 'uint16 --';
my uint32 $b32 = 0; $b32--; is $b32, 4294967295, 'uint32 --';
my uint32 $c32 = 4294967295; $c32++; is $c32, 0, 'uint32 ++';
my int8 $p = 127;
is $p++, 127, 'postfix ++ returns the old value';
is $p, -128, 'and stores the wrapped one';
is ++$p, -127, 'prefix ++ returns the stored value';

# Sign extension.
my int8 $s8 = 0x80;
is $s8, -128, 'int8 sign extends 0x80';
my int16 $s16 = 0xFFFF;
is $s16, -1, 'int16 sign extends 0xFFFF';

# Meta-assignment forms.
my uint8 $ma = 255; $ma .= succ;
is $ma, 0, '.= wraps';
my uint8 $mx = 5; $mx max= 300;
is $mx, 44, 'max= wraps';
my uint8 $mo = 0; $mo ||= 300;
is $mo, 44, '||= wraps';
my uint8 $md; $md //= 7;
is $md, 0, '//= never assigns: natives are always defined';

# ---- what can be stored ---------------------------------------------------------------
my uint8 $tb = True;
is $tb, 1, 'Bool stores as 0/1';
my int8 $tl = Less;
is $tl, -1, 'Order enums store their value';
my num32 $f32 = 0.1e0;
is $f32, 0.10000000149011612e0, 'num32 rounds through f32';
my num32 $f24 = 16777217e0;
is $f24, 16777216e0, 'num32 loses the 25th bit';
my num32 $inf = 1e40;
is $inf, Inf, 'num32 overflows to Inf';
my num64 $f64 = 0.1e0;
is $f64, 0.1e0, 'num64 keeps a Num';
my $str = "12";
throws-like { my uint8 $k = $str }, X::TypeCheck::Assignment, 'a Str cannot be stored';
my $num = 3.7e0;
throws-like { my int8 $k = $num }, X::TypeCheck::Assignment, 'a Num cannot be stored into an integer native';
my $int = 1;
throws-like { my num32 $k = $int }, X::TypeCheck::Assignment, 'an Int cannot be stored into a num native';
my uint8 $nil = 5;
throws-like { $nil = Nil }, X::TypeCheck::Assignment,
    message => 'Cannot unbox a type object (Nil) to an unsigned int.', 'Nil cannot be stored';
throws-like { my int8 $q = Int }, X::TypeCheck::Assignment,
    message => 'Cannot unbox a type object (Int) to int.', 'nor a type object';
is $nil, 5, 'a failed store leaves the value';


# Native types (ADR 0011) against Rakudo: every store into a native
# container wraps to its width; reads are ordinary Ints and Nums.
my uint8 $b = 255; $b++; say $b;
my int8 $c = 127; $c = $c + 1; say $c;
my uint8 $e = 0; $e -= 1; say $e;
my uint16 $f = 70000; say $f;
my int16 $i = 1; $i +<= 15; say $i;
my int32 $h = 2147483647; say $h + 1;
my int32 $g = $h + 1; say $g;
my uint32 $m = -1; say $m;
my int32 $k = 0xFFFF_FFFF; say $k;
my uint32 $big = 2**32 + 5; say $big;
my int8 $t = 2**40 + 1; say $t;
my uint8 $neg = -300; say $neg;
my int64 $w = 2**62; say $w;
my int8 $s8 = 0x80; say $s8;
my int16 $s16 = 0xFFFF; say $s16;
my uint8 $n; my num32 $n32; my str $s; say $n, ' ', $n32.raku, ' ', $s.raku;
my int8 $a8 = 127; $a8++; say $a8;
my uint16 $b16 = 0; $b16--; say $b16;
my uint32 $c32 = 4294967295; $c32++; say $c32;
my int8 $p = 127; say $p++; say $p; say ++$p;
my uint8 $ma = 255; $ma .= succ; say $ma;
my uint8 $mx = 5; $mx max= 300; say $mx;
my uint8 $mo = 0; $mo ||= 300; say $mo;
my uint8 $md; $md //= 7; say $md;
my uint8 $tb = True; my int8 $tl = Less; say $tb, ' ', $tl;
my num32 $f32 = 0.1e0; say $f32;
my num32 $f24 = 16777217e0; say $f24;
my num32 $inf = 1e40; say $inf;
my uint8 $cl = 250; my &bump = { $cl += 10 }; bump(); say $cl;
sub take8(uint8 $v) { $v }
say take8(300);
sub opt8(int8 $v?) { $v }
say opt8();
sub copy8(int8 $v is copy) { $v = 300; $v }
say copy8(1);
sub set300($a is rw) { $a = 300 }
my int8 $rw; set300($rw); say $rw;
sub set300n(int8 $a is rw) { $a = 300 }
my int16 $rw16; set300n($rw16); say $rw16;
sub ret8(--> uint8) { 300 }
say ret8();
my int8 ($la, $lb) = 300, 1; say $la;
my (int8 $lc, $ld) = 300, 300; say $lc, ' ', $ld;
class A { has uint16 $.v is rw; has int8 $.w; has num32 $.f }
say A.new(v => 70000).v;
say A.new.raku;
my $obj = A.new; $obj.v = 70001; say $obj.v; $obj.v += 70000; say $obj.v;
class B { has uint8 $.v; method bump { $!v++ } }
my $bb = B.new(v => 255); $bb.bump; say $bb.v;
class C { has uint8 $.v; submethod TWEAK { $!v = 300 } }
say C.new.v;
class D { has int8 $.v = 200 }
say D.new.v;
my uint8 $nil = 5;
try { $nil = Nil }; say $!.message; say $nil;
my $str = "12";
try { my uint8 $q = $str }; say so $!;

# Stores from hoisted top-level subs and pointy-block parameters wrap too.
my uint8 $hoisted = 1;
sub bump-hoisted { $hoisted += 300; $hoisted++ }
bump-hoisted();
say $hoisted;
my uint8 $rwb;
sub set-rw($a is rw) { $a = 300 }
sub call-rw { set-rw($rwb) }
call-rw();
say $rwb;
for 254..257 -> uint8 $i { print $i, " " }
say "";
for (300, 301) -> uint8 $a, int8 $b { say "$a $b" }
with 300 -> uint8 $x { say $x }
given 70000 -> uint16 $x { say $x }
my @src = 300;
for @src -> uint8 $i is copy { $i++; say $i }
say 0e0 === -0e0;
say "-9223372036854775808".Int;
say "-0x8000000000000000".Int;

# Native types (ADR 0011), continued from natives.raku (split in M6 so each
# image fits the Pico's 16 KiB RAM-image limit, ADR 0014 D3): stores into
# natives through closures, parameters, rw write-back, list assignment,
# attributes, hoisted subs and pointy-block parameters. Every expectation
# was checked against Rakudo v2026.09; the one difference is the class of a
# failed store: X::TypeCheck::Assignment here, X::AdHoc in Rakudo
# (known-divergences.txt).
use Test;
plan 36;

# ---- closures, parameters, rw write-back ------------------------------------------------
my uint8 $cl = 250;
my &bump = { $cl += 10 };
bump();
is $cl, 4, 'a closure store wraps';
sub take8(uint8 $v) { $v }
is take8(300), 44, 'a native parameter wraps the argument';
sub opt8(int8 $v?) { $v }
is opt8(), 0, 'an optional native parameter defaults to 0';
sub named8(int8 :$v) { $v }
is named8(), 0, 'a named native parameter defaults to 0';
sub copy8(int8 $v is copy) { $v = 300; $v }
is copy8(1), 44, 'stores into an is copy native parameter wrap';
my $sv = "a";
throws-like { take8($sv) }, X::TypeCheck::Assignment, 'a Str argument for a native parameter dies';
sub set300($a is rw) { $a = 300 }
my int8 $rw;
set300($rw);
is $rw, 44, 'is rw write-back wraps by the caller variable';
sub set300n(int8 $a is rw) { $a = 300 }
my int16 $rw16;
set300n($rw16);
is $rw16, 300, '... not by the parameter type';
sub ret8(--> uint8) { 300 }
is ret8(), 300, 'return types do not wrap';

# ---- list assignment and declaration --------------------------------------------------------
my int8 ($la, $lb) = 300, 1;
is $la, 44, 'my int8 ($a, $b) = ...';
my (int8 $lc, $ld) = 300, 300;
is $lc, 44, 'my (int8 $a, $b) = ... wraps the native';
is $ld, 300, 'and not the other';
my uint8 $le; my $lf;
($le, $lf) = 256, 256;
is $le, 0, 'list assignment wraps';

# ---- attributes -------------------------------------------------------------------------------
class A { has uint16 $.v is rw; has int8 $.w; has num32 $.f }
is A.new(v => 70000).v, 4464, 'bless wraps a named argument';
is A.new.raku, 'A.new(v => 0, w => 0, f => 0e0)', 'native attributes default to 0 and 0e0';
my $obj = A.new;
$obj.v = 70001;
is $obj.v, 4465, 'an is rw setter wraps';
$obj.v += 70000;
is $obj.v, 8929, '+= through the setter wraps';
is ($obj.v = 65536), 0, 'the assignment gives the stored value';
class B {
    has uint8 $.v;
    method bump { $!v++ }
    method set($x) { $!v = $x }
}
my $bb = B.new(v => 255);
$bb.bump;
is $bb.v, 0, '$!v++ wraps';
$bb.set(-1);
is $bb.v, 255, '$!v = ... wraps';
class C { has uint8 $.v; submethod TWEAK { $!v = 300 } }
is C.new.v, 44, 'TWEAK stores wrap';
class D { has int8 $.v = 200 }
is D.new.v, -56, 'an attribute default wraps';
throws-like { A.new(v => "x") }, X::TypeCheck::Assignment, 'bless refuses a Str for a native';

# ---- stores from hoisted top-level subs (declared type known before the
# ---- sub body is compiled) -------------------------------------------------------
my uint8 $hs = 1;
sub hs-add { $hs += 300 }
sub hs-inc { $hs++ }
sub hs-str { $hs = "x" }
hs-add();
is $hs, 45, 'a top-level sub: += into an outer native wraps';
$hs = 255; hs-inc();
is $hs, 0, 'a top-level sub: ++ wraps';
throws-like { hs-str() }, X::TypeCheck::Assignment, 'a top-level sub: a Str is refused';
my uint8 $hr;
sub hr-set($a is rw) { $a = 300 }
sub hr-call { hr-set($hr) }
hr-call();
is $hr, 44, 'is rw write-back from a top-level sub wraps';
my Int $ht = 1;
sub ht-str { $ht = "x" }
throws-like { ht-str() }, X::TypeCheck::Assignment, 'a typed variable is checked from a top-level sub';

# ---- pointy-block parameters ------------------------------------------------------
my @seen;
for 254..257 -> uint8 $i { @seen.push($i) }
is @seen.join(' '), '254 255 0 1', 'a native for-loop parameter wraps';
my @pairs;
for (300, 301) -> uint8 $a, int8 $b { @pairs.push("$a $b") }
is @pairs[0], '44 45', 'several native loop parameters wrap';
my @arr = 300;
my $copied;
for @arr -> uint8 $i is copy { $i++; $copied = $i }
is $copied, 45, 'is copy: the binding and later stores wrap';
my $w;
with 300 -> uint8 $x { $w = $x }
is $w, 44, 'with -> uint8 wraps';
my $g;
given 300 -> uint8 $x { $g = $x }
is $g, 44, 'given -> uint8 binds and wraps';
throws-like { for "a" -> uint8 $i { } }, X::TypeCheck::Assignment, 'a Str into a native loop parameter dies';
throws-like { for "a" -> Int $i { } }, X::TypeCheck::Binding, 'a typed loop parameter is checked';
my $d;
for ((1, 300),) -> ($a, uint8 $b) { $d = $b }
is $d, 44, 'a destructured native parameter wraps';

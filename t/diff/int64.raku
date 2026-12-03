# The 64-bit Int (ADR 0011) against Rakudo: values across the 2**30,
# 2**31, 2**32 and 2**63 boundaries, operators, printing, conversions and
# ranges. Every value here fits 64 bits (beyond that microraku throws where
# Rakudo promotes to a bigint; see t/spec/int64.raku).
say 0xD000_0000;
say 2**30, ' ', 2**31, ' ', 2**32, ' ', 2**62;
say 9223372036854775807, ' ', -9223372036854775808;
say 1073741823 + 1, ' ', -1073741824 - 1;
say 2**62 - 1 + 2**62;
say (-2)**63;
say 0xFFFF_FFFF * 0xFFFF;
say 10**18 div 7, ' ', -10**18 div 7, ' ', 10**18 % 7, ' ', -10**18 % 7, ' ', 10**18 mod -7;
say 2**40 gcd 6**20, ' ', 2**20 lcm 3**10;
say (-2**40).abs, ' ', -(2**40), ' ', (2**40).succ, ' ', (-2**40).pred;
my $i = 1073741823; $i++; say $i; $i--; $i--; say $i;
say 2**40 / 2**20;
say 1e10.Int, ' ', (-1e18).Int;
say 2**40 == 2**40, ' ', 2**40 === 2**40, ' ', 2**40 eqv 2**40, ' ', 2**40 === 2**40 + 1;
say 2**40 <=> 2**41, ' ', 2**40 cmp 5, ' ', -2**40 < 2**30;
say (5, 2**40, -2**40, 0).sort;
say (2**40).WHICH, ' ', (2**40).WHAT.^name, ' ', (2**40).raku;
say 1 +< 31, ' ', 1 +< 62, ' ', 0xFFFF_FFFF +& 0xFF00, ' ', 0xD000_0000 +| 0x28;
say 0xFFFF_FFFF +^ 0xF0F0_F0F0, ' ', +^0, ' ', +^0xFFFF_FFFF, ' ', +^-4294967296;
say -2**40 +> 4, ' ', 2**40 +> 100;
say (2**40).msb, ' ', (-1).msb, ' ', (-2).msb, ' ', (-129).msb, ' ', (2**40).lsb, ' ', (-8).lsb;
say "9999999999".Int, ' ', +"0xD0000000", ' ', "-8000000000000000".parse-base(16);
say (2**40).base(16), ' ', (-255).base(16), ' ', (-9223372036854775808).base(16), ' ', 255.base(2);
say sprintf('%x|%X|%08X|%d|%u|%b|%o', 2**40, 0xDEAD_BEEF, 0xBEEF, -2**40, 2**40, 2**33, 2**33);
say sprintf('%x %X %o %b', -255, -255, -8, -5);
say (0xD000_0000..0xD000_0003).list;
say (2**40 ..^ 2**40 + 3).elems, ' ', (2**40 .. 2**40 + 2).sum, ' ', (1..2**40).elems;
for 2**31 - 1 .. 2**31 + 1 { .say }
say (2**40, 2**40 + 1 ... 2**40 + 3);
say (0..^5000000000).raku;
say (2**40 .. *).head(2);
say (2**62).polymod(10 xx 3);
say "{2**33}";
my %h; %h{2**40} = 'big'; say %h{'1099511627776'};
say (2**40, 2**40, 2**41).unique.elems;
say ?(2**40), ' ', (2**53 + 1).Num;

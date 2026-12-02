# Integer and Num arithmetic, string operations and formatting: the parts of
# the VM that differ most between a 64-bit host and the M33 (31-bit small
# ints, soft-float f64 on a single-precision FPU, shortest round-trip Num
# printing without core::fmt).

say 1 + 2 * 3 - 4;
say 7 div 2, ' ', 7 mod 3, ' ', -7 div 2, ' ', -7 mod 3;
say 2 ** 10, ' ', 2 ** 29, ' ', -2 ** 29;
say 1073741823 + 0;              # the largest small Int (2**30 - 1)
say (1..10).sum, ' ', [*] 1..10;
say 10 / 4, ' ', 1 / 3, ' ', 0.1 + 0.2;
say 1e10, ' ', 1.5e-7, ' ', 3.14159.round(0.01);
say sqrt(2), ' ', 2.sqrt.floor, ' ', (-3.7).abs, ' ', 17.5.Int;
say 255.base(16), ' ', 255.base(2), ' ', 0xff, ' ', 0b101;
say 84 gcd 36, ' ', 4 lcm 6, ' ', 10 %% 5, ' ', 10 %% 3;
say (3, 1, 2).max, ' ', (3, 1, 2).min, ' ', 5 <=> 3, ' ', 'a' cmp 'b';

my $s = "Hello, M33";
say $s.chars, ' ', $s.uc, ' ', $s.lc, ' ', $s.flip;
say $s.substr(7), ' ', $s.index('M'), ' ', $s.contains('33');
say $s.split(', ').join('|'), ' ', ('a' .. 'e').join;
say 'ab' x 3, ' ', 'x' ~ 'y' ~ 'z', ' ', 'raku'.tc;
say "interpolated: {1 + 1} and $s";
say sprintf('%05d|%-6s|%.3f|%x|%e', 42, 'ok', 3.14159, 255, 12345.678);
say 'λ-calculus'.chars, ' ', 'naïve'.uc;
say 'a,b,,c'.split(',').elems, ' ', '  trim me  '.trim, '|';
say 'abc'.comb.reverse.join('-'), ' ', 'hello world'.words.map(*.tc).join(' ');
say '42'.Int + 1, ' ', '3.5'.Num * 2, ' ', 42.Str.chars;

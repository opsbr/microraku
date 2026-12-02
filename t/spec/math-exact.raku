# Num functions print exactly like Rakudo (glibc): exp/log/pow and the
# trigonometric functions are below 1 ulp (correctly rounded in practice),
# and Num output is shortest-round-trip, so any 1-ulp error would show.
use Test;

plan 26;

is exp(1).Str, '2.718281828459045', 'exp(1)';
is 10e0.exp.Str, '22026.465794806718', '10.exp';
is 0.5e0.exp.Str, '1.6487212707001282', '0.5.exp';
is 100e0.log.Str, '4.605170185988092', '100.log';
is 0.1e0.log.Str, '-2.3025850929940455', '0.1.log';
is (2 ** 0.5).Str, '1.4142135623730951', '2 ** 0.5';
is (3e0 ** 0.5).Str, '1.7320508075688772', '3 ** 0.5';
is (11.878e0 ** 2.96e0).Str, '1517.8897559770787', 'pow';
is (1.5e0 ** -2.25e0).Str, '0.40160089049326436', 'pow with a negative exponent';
is 100e0.log10.Str, '2', '100.log10';
is 1000e0.log10.Str, '2.9999999999999996', '1000.log10 is log(x)/log(10), as in Rakudo';
is 8.log(2).Str, '3', 'log with a base';
is sin(-0.48e0).Str, '-0.4617791755414829', 'sin';
is cos(-0.65e0).Str, '0.7960837985490559', 'cos';
is cos(2.35e0).Str, '-0.702713076773554', 'cos past pi/2';
is atan(2.4e0).Str, '1.176005207095135', 'atan';
is atan(0.36e0).Str, '0.34555558058171215', 'atan small';
is sin(1e22).Str, '-0.8522008497671888', 'sin of a huge argument';
is (pi / 6).sin.Str, '0.49999999999999994', 'sin(pi/6)';
is 0.5e0.asin.Str, '0.5235987755982989', 'asin';
is 0.5e0.acos.Str, '1.0471975511965979', 'acos';
is 1e0.tan.Str, '1.5574077246549023', 'tan';
is atan2(1, -1).Str, '2.356194490192345', 'atan2';
is (-8) ** 3, -512, 'integer power stays exact';
ok 27.roots(3)[0] == 3, 'roots';
is ().minmax.gist, 'Inf..-Inf', 'minmax of nothing';

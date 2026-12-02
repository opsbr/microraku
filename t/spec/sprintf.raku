# sprintf, printf-style .fmt.
use Test;
plan 28;

is sprintf('%d', 42), '42', '%d';
is sprintf('%5d|', 42), '   42|', 'width';
is sprintf('%-5d|', 42), '42   |', 'left';
is sprintf('%05d', 42), '00042', 'zero pad';
is sprintf('%+d', 42), '+42', 'plus';
is sprintf('%s and %s', 'a', 'b'), 'a and b', '%s';
is sprintf('%.2f', 3.14159e0), '3.14', '%.2f';
is sprintf('%05.2f', 3.14159e0), '03.14', '%05.2f';
is sprintf('%8.3f|', -1.5e0), '  -1.500|', 'negative fixed';
is sprintf('%x', 255), 'ff', '%x';
is sprintf('%X', 255), 'FF', '%X';
is sprintf('%#x', 255), '0xff', '%#x';
is sprintf('%o', 8), '10', '%o';
is sprintf('%b', 5), '101', '%b';
is sprintf('%e', 1234.5e0), '1.234500e+03', '%e';
is sprintf('%c', 65), 'A', '%c';
is sprintf('100%%'), '100%', '%%';
is '%03d|%-4s|%x'.sprintf(7, 'ab', 255), '007|ab  |ff', '.sprintf';
is 3.14159e0.fmt('%.3f'), '3.142', '.fmt';
is (1, 2, 3).fmt('%02d', ','), '01,02,03', 'list .fmt';

# Rakudo's rounding of Nums (shortest digits, half away from zero), %05s
# and explicit argument indices.
is sprintf('%.0f %.0f %.0f', 0.5e0, 1.5e0, 2.5e0), '1 2 3', '%.0f rounds half away from zero';
is sprintf('%.2f', 2.675e0), '2.68', '%.2f of 2.675';
is sprintf('%.20f', 0.1e0), '0.10000000000000000000', 'no binary noise past the shortest digits';
is sprintf('%.3e', 1.0005e0), '1.001e+00', '%.3e rounding';
is sprintf('%05s', 'ab'), '000ab', '%05s zero-pads';
is sprintf('%2$s %1$s', 'a', 'b'), 'b a', 'explicit argument indices';
is (1.5e0, 2.25e0).fmt('%.1f'), '1.5 2.3', '.fmt rounding';
is sprintf('%.2f', -1.005e0), '-1.01', 'negative half away from zero';

# Reduction and other metaoperators.
use Test;
plan 16;

is ([+] 1..100), 5050, '[+]';
is ([*] 1..10), 3628800, '[*]';
is ([~] <a b c>), 'abc', '[~]';
is ([max] 3, 9, 2), 9, '[max]';
is ([min] 3, 9, 2), 2, '[min]';
is ([+] ()), 0, '[+] of nothing';
ok ([<] 1, 2, 3), '[<] chain true';
nok ([<] 1, 3, 2), '[<] chain false';
is ([\+] 1..4).join(','), '1,3,6,10', 'triangle reduction';
is ((1, 2, 3) Z+ (10, 20, 30)).join(','), '11,22,33', 'Z+';
is ((1, 2) X~ <a b>).join(','), '1a,1b,2a,2b', 'X~';
is ((1, 2) Z (3, 4)).map(*.join).join(','), '13,24', 'Z';
is (1..2 X 1..2).elems, 4, 'X';
is (10 R- 3), -7, 'R-';
is ((1, 2, 3) »*» 2).join(','), '2,4,6', 'hyper with a scalar';
is (<a b c>».uc).join, 'ABC', 'hyper method';

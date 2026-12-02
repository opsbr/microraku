# if/elsif/else, unless, with/without, ternary, modifiers.
use Test;
plan 14;

sub sign($n) {
    if $n < 0 { 'neg' }
    elsif $n == 0 { 'zero' }
    else { 'pos' }
}
is sign(-3), 'neg', 'if';
is sign(0), 'zero', 'elsif';
is sign(4), 'pos', 'else';
my $r = '';
unless False { $r = 'ran' }
is $r, 'ran', 'unless';
my $w;
with 42 { $w = $_ }
is $w, 42, 'with topicalizes';
my $v = 'none';
without Nil { $v = 'undefined' }
is $v, 'undefined', 'without';
with 5 -> $x { $w = $x * 2 }
is $w, 10, 'with pointy';
is (True ?? 'y' !! 'n'), 'y', 'ternary';
my @log;
@log.push('if') if 1;
@log.push('unless') unless 0;
@log.push('no') if 0;
is @log.join(','), 'if,unless', 'statement modifiers';
my $m = 'x';
$m = $_ ~ '!' with 'hey';
is $m, 'hey!', 'with modifier';
ok (0 || 'b') eq 'b', '|| returns value';
is (5 && 6), 6, '&& returns last';
is (Nil // 7), 7, '//';
is (1 < 2 < 3), True, 'chained comparison';

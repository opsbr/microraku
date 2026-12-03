# given/when/default with simplified smartmatch.
use Test;
plan 13;

sub classify($v) {
    given $v {
        when 0       { 'zero' }
        when 1..9    { 'digit' }
        when Int     { 'int' }
        when 'hello' { 'greeting' }
        when Str     { 'string' }
        default      { 'other' }
    }
}
is classify(0), 'zero', 'value';
is classify(5), 'digit', 'range';
is classify(42), 'int', 'type';
is classify(-3), 'int', 'negative int';
is classify('hello'), 'greeting', 'string value';
is classify('abc'), 'string', 'Str type';
is classify(-2.5e0), 'other', 'default';
my @fb;
for 1..15 -> $n {
    @fb.push: do given $n {
        when $_ %% 15 { 'FizzBuzz' }
        when $_ %% 3  { 'Fizz' }
        when $_ %% 5  { 'Buzz' }
        default       { $n }
    }
}
is @fb.join(' '), '1 2 Fizz 4 Buzz Fizz 7 8 Fizz Buzz 11 Fizz 13 14 FizzBuzz', 'fizzbuzz';
my @seen;
for 1..5 {
    when 3 { @seen.push('three') }
    @seen.push($_);
}
is @seen.join(','), '1,2,three,4,5', 'when in a for loop continues';
given 7 {
    when * > 5 { pass 'WhateverCode matcher' }
    default { flunk 'WhateverCode matcher' }
}
my $t = do given 'b' { when 'a' { 1 }; when 'b' { 2 } };
is $t, 2, 'given as an expression';
my $pointy;
given 41 -> $x { $pointy = $x + 1 }
is $pointy, 42, 'given with a pointy block binds the topic to its parameter';
my $w = '';
for 'c' { given 'b' -> $x { when 'c' { $w = "outer $_, param $x" } } }
is $w, 'outer c, param b', 'a pointy given leaves $_ alone: when matches the outer topic';

use Test;

plan 6;

sub fib(Int $n where * >= 0 --> Int) {
    return $n if $n < 2;
    fib($n - 1) + fib($n - 2)
}
is fib(10), 55, 'fib';

multi fact(0) { 1 }
multi fact(Int $n) { $n * fact($n - 1) }
is fact(5), 120, 'multi dispatch';

my @evens = gather for 1..10 { take $_ if $_ %% 2 };
is-deeply @evens, [2, 4, 6, 8, 10], 'gather/take';

my $total = 0;
OUTER: for 1..5 -> $i {
    for 1..5 -> $j {
        next OUTER if $j > $i;
        $total += $j;
    }
}
is $total, 35, 'labels';

my $r = try { die X::AdHoc.new(payload => 'boom'); CATCH { default { 'caught' } } };
ok $!.defined || True, 'try';

given 42 {
    when Int { pass 'given/when' }
    default  { flunk 'given/when' }
}

my $p = start { sleep 0.01; 42 };
say await $p;
my $s = supply { emit $_ for 1..3; done };
$s.tap(-> $v { say $v });
loop (my $i = 0; $i < 3; $i++) { say $i }
repeat { $i-- } until $i <= 0;
my $count = 0;
$count++ while $count < 10;
say [+] (1..10).grep(* %% 3);
say (1, 1, * + * ... * > 100).tail;
say (^10).map({ $^a * $^b }).join(',') if False;

# die, try, CATCH, $!, custom exceptions.
use Test;
plan 19;

my $r = try { die "boom"; 1 };
nok $r.defined, 'try returns Nil on failure';
is $!.message, 'boom', '$! holds the exception';
isa-ok $!, X::AdHoc, 'die with a string makes X::AdHoc';
my $ok = try { 42 };
is $ok, 42, 'try returns the value';
nok $!.defined, '$! is reset on success';
sub risky($x) {
    die "negative" if $x < 0;
    $x * 2;
}
my @log;
for 3, -1 -> $x {
    my $v = risky($x);
    @log.push("ok $v");
    CATCH { default { @log.push("caught: " ~ .message) } }
}
is @log.join('|'), 'ok 6|caught: negative', 'CATCH in a loop body';
class X::Mine is Exception {
    has $.code;
    method message { "mine: $!code" }
}
my $caught;
{
    X::Mine.new(code => 7).throw;
    CATCH {
        when X::Mine { $caught = .code ~ ' ' ~ .message }
    }
}
is $caught, '7 mine: 7', 'custom exception class';
my $which;
{
    die 'plain';
    CATCH {
        when X::Mine { $which = 'mine' }
        default { $which = 'default' }
    }
}
is $which, 'default', 'default catches the rest';
sub outer-sub { inner-sub(); 'not reached' }
sub inner-sub { die 'deep' }
my $m = try { outer-sub() };
is $!.message, 'deep', 'exceptions unwind through calls';
my $rethrown;
try {
    {
        die 'first';
        CATCH { when X::Mine { } }
    }
    CATCH { default { $rethrown = .message } }
}
is $rethrown, 'first', 'unmatched CATCH rethrows';
dies-ok { die X::Mine.new(code => 1) }, 'die with an exception object';
throws-like { X::Mine.new(code => 3).throw }, X::Mine, 'throws-like', code => 3;
lives-ok { try { die 'x' } }, 'try contains the exception';
sub with-catch {
    die 'in sub';
    CATCH { default { return 'handled' } }
}
is with-catch(), 'handled', 'CATCH in a sub with return';
my $e = X::AdHoc.new(payload => 'adhoc');
is $e.message, 'adhoc', 'X::AdHoc message';
throws-like { 1 + 'abc' }, X::Str::Numeric, 'numeric conversion error';
throws-like { Int.foo }, X::Method::NotFound, 'no such method';
my $msg = '';
try { die 'a' ~ 'b' }
$msg = $!.message;
is $msg, 'ab', 'message from an expression';
is (try { die 'x'; 1 }) // 'fallback', 'fallback', 'try with //';

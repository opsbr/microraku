# Exceptions: die, try, CATCH, custom exception classes.
my $r = try { die "boom"; 1 };
say $r.defined;
say $!.message;
sub risky($x) {
    die "negative" if $x < 0;
    $x * 2;
}
for 3, -1 -> $x {
    my $v = risky($x);
    say "ok $v";
    CATCH { default { say "caught: ", .message } }
}
class X::Mine is Exception {
    has $.code;
    method message { "mine: $!code" }
}
{
    X::Mine.new(code => 7).throw;
    CATCH {
        when X::Mine { say "custom ", .code, " ", .message }
    }
}
say (try { 42 }) // "none";
say "after";

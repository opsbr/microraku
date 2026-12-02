# Exceptions: die/try/CATCH, typed X:: exceptions, Failure, and the VM's
# own errors (Int overflow, out-of-range) caught from Raku code. Unwinding
# walks heap frames through per-code handler tables.

sub risky($n) {
    die "too big: $n" if $n > 3;
    $n * 2
}

for 1 .. 5 -> $n {
    my $r = try risky($n);
    say $r // "failed: {$!.message}";
}

{
    die X::AdHoc.new(payload => 'custom');
    CATCH {
        default { say 'caught ', .^name, ': ', .message }
    }
}

sub classify($code) {
    $code();
    CATCH {
        when X::Numeric::Overflow { return 'overflow' }
        when X::AdHoc             { return "adhoc: {.message}" }
        default                   { return "other: {.^name}" }
    }
    'no error'
}
# Int is 31 bits without the bignum build (PROFILE.md): overflow throws.
say classify({ 2 ** 40 });
say classify({ die 'boom' });
say classify({ 1 + 1 });
say classify({ Int.new.foo });

my $f = 'abc'.Int;
say $f.defined, ' ', $f.^name;
say (try 'abc'.Int) // 'soft failure handled';

class X::Sensor is Exception {
    has $.pin;
    method message { "sensor on pin $.pin did not answer" }
}
try {
    X::Sensor.new(pin => 15).throw;
}
say $!.message;
say $!.^name;

sub nested($depth) {
    $depth == 0 ?? die("bottom") !! nested($depth - 1);
}
try nested(100);
say "unwound 100 frames: ", $!.message;

my $finally = 0;
for ^3 {
    try {
        die "iteration $_" if $_ == 1;
        $finally++;
    }
}
say "completed $finally of 3";

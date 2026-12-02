# given/when with simplified smartmatch.
sub classify($v) {
    given $v {
        when 0       { "zero" }
        when 1..9    { "digit" }
        when Int     { "int" }
        when "hello" { "greeting" }
        when Str     { "string" }
        default      { "other" }
    }
}
say classify($_) for 0, 5, 42, -3, "hello", "abc";
given "zzz" {
    when "a" { say "a" }
    default  { say "default: $_" }
}
for 1..15 -> $n {
    print do given $n {
        when $_ %% 15 { "FizzBuzz" }
        when $_ %% 3  { "Fizz" }
        when $_ %% 5  { "Buzz" }
        default       { $n }
    };
    print " ";
}
print "\n";

grammar Calc {
    token TOP    { ^ <expr> $ }
    rule  expr   { <term>+ % <op> }
    token term   { <num> | '(' ~ ')' <expr> }
    token num    { \d+ [ '.' \d+ ]? }
    proto token op {*}
    token op:sym<+> { <sym> }
    token op:sym<-> { <sym> }
    token op:sym<*> { <sym> }
}

class Calc::Actions {
    method TOP($/)  { make $<expr>.made }
    method num($/)  { make +$/ }
}

my $m = Calc.parse('1 + 2 * (3 - 4)', actions => Calc::Actions);
say $m ?? $m.made !! 'no match';

my $s = "Hello World";
if $s ~~ /:i (hello) \s+ $<who>=[\w+]/ {
    say "greeting: $0, who: $<who>";
}
$s ~~ s:g/o/0/;
say $s.subst(/l+/, 'L', :g);
my @words = $s.comb(/\w+/);
say @words.elems;
say 'a1b2' ~~ m/ <[a..z]> \d /;

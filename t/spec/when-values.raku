# The value of `when`/`default` outside `given`, in `do for`, and
# `proceed`/`succeed`.
use Test;

plan 13;

is (1..3).map({ default { $_ * 10 } }).join(','), '10,20,30', 'default in a map block';
is (1..3).map({ when 2 { 'two' }; $_ }).join(','), '1,two,3', 'when in a map block';
my @r = do for 1..4 { when 2 { 'two' }; default { $_ } };
is @r.join(','), '1,two,3,4', 'do for collects when/default values';
is (do for 1..3 { $_ }).WHAT.^name, 'List', 'do for is a List';

sub kind($_) { when Int { 'int' }; when Str { 'str' }; 'other' }
is kind(1), 'int', 'when in a sub returns its value';
is kind('a'), 'str', 'second when';
is kind(1.5e0), 'other', 'fall through to the end';

my @log;
given 5 {
    when Int { @log.push('int'); proceed }
    when 5 { @log.push('five') }
    default { @log.push('default') }
}
is @log.join(','), 'int,five', 'proceed continues with the next when';
@log = ();
given 'x' {
    when Str { @log.push('str'); proceed }
    when Int { @log.push('int') }
    default { @log.push('default') }
}
is @log.join(','), 'str,default', 'proceed reaches default';

my $g = do given 3 { when 3 { 'three' } };
is $g, 'three', 'do given returns the when value';
my @seen;
for 1..3 { when 2 { @seen.push('two') }; @seen.push($_) }
is @seen.join(','), '1,two,3', 'when in a for loop skips the rest';

given 'x' {
    when * < 0 { flunk 'a non-numeric string is not < 0' }
    when Str { pass 'when * < 0 falls through for a Str topic' }
}
my $s = do given 7 { default { succeed 'early'; 'late' } };
is $s, 'early', 'succeed with a value';

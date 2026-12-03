unit module Counter;
my $n = 0;
sub next-id() is export { ++$n }

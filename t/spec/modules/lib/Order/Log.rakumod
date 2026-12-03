# Records the order in which module mainlines run.
unit module Order::Log;
our @seen;
sub seen() is export { @seen.join(' ') }
push @seen, 'Log';

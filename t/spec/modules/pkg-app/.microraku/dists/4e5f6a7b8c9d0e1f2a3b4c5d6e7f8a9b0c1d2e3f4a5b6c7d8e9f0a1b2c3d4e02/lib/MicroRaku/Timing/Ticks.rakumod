unit module MicroRaku::Timing::Ticks;
our $count = 0;
sub tick() is export { ++$count }

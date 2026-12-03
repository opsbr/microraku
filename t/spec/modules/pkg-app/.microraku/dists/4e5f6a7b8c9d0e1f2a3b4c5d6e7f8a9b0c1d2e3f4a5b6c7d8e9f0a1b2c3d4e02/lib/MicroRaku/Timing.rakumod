unit module MicroRaku::Timing;
use MicroRaku::Timing::Ticks;
sub pause($ms) is export { sleep $ms / 1000; tick() }
sub ticks() is export { $MicroRaku::Timing::Ticks::count }

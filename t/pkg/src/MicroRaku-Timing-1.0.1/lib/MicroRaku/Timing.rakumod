# MicroRaku::Timing (fixture package for t/pkg): pauses in milliseconds.
unit module MicroRaku::Timing;

use MicroRaku::Timing::Ticks;

#| Sleeps for $ms milliseconds.
sub pause-ms($ms) is export {
    sleep $ms / ms-per-second();
}

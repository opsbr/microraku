# MicroRaku::Timing::Ticks (fixture package for t/pkg).
unit module MicroRaku::Timing::Ticks;

#| Milliseconds in a second.
our sub ms-per-second() is export { 1000 }

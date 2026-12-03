# Register addresses a board-support module exports (ADR 0013): an
# importer's `is address(...)` needs them at compile time, so the host
# compiler folds an exported constant into the importer.
unit module Qemu::Regs;
constant SIO-BASE is export = 0xD000_0000;
our $reads is export = 0;
sub count-read() is export { ++$reads }

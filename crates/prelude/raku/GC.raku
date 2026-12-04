# microraku's GC module (docs/adr/0015-gc-pauses.md, D5 and D9): control
# and figures of the garbage collector. A MicroRaku extension (Rakudo has
# only `VM.request-garbage-collection`, which works here too).
#
#   use GC;
#   GC::collect();               # a full collection now; Nil
#   my %i = GC::info();          # heap-used, heap-free, gc-runs, gc-max-pause-us, ...
#   GC::trace(256);              # start a log of the next 256 stretches of GC work
#   ...
#   say "# gc-interval $_[0] $_[1] $_[2]" for GC::trace-log();   # µs, kind
#   GC::trace(0);                # stop it
#
# `GC::info` keys (the ones `microraku --info` also has mean the same):
# heap-bytes (the GC heap region, allocation table included),
# heap-capacity (allocatable bytes), heap-used, heap-peak, heap-free,
# heap-live (live after the last sweep), largest-free, gc-runs,
# gc-max-pause-us, gc-last-pause-us, gc-max-mark-us, gc-max-sweep-us,
# allocated-since-gc (net: claimed minus freed eagerly), alloc-max-us
# (the longest allocation while tracing), gc-tracing, gc-trace-wrapped
# (the log lost its oldest entries: incomplete).
#
# The log lives outside the GC heap, so tracing does not change when
# collections happen; at most 1024 entries (12 bytes each), counted
# against the Rust heap a program may use for temporaries.

unit module GC;

our sub collect() { __gc-collect(); Nil }
our sub info() { __gc-info() }
our sub trace(Int $n) { __gc-trace($n); Nil }
our sub trace-log() { __gc-trace-log() }

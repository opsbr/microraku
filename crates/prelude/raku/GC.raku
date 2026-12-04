# microraku's GC module (docs/adr/0015-gc-pauses.md, D5 and D9): control
# and figures of the garbage collector. A MicroRaku extension (Rakudo has
# only `VM.request-garbage-collection`, which works here too).
#
#   use GC;
#   GC::collect();               # a full collection now; Nil
#   my %i = GC::info();          # heap-used, heap-free, gc-runs, gc-max-pause-us, ...
#   GC::threshold(32_768);       # collect once 32 KiB more (net) is allocated
#   GC::threshold(Inf);          # no threshold (the default); GC::threshold() reads it
#   GC::idle(True);              # collect at idle when near full; GC::idle() reads it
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
# and alloc-sweep-max-us (the longest allocation off the free lists, and
# the most lazy sweeping inside one, while tracing), gc-idle-runs,
# gc-idle-overruns (idle collections that outlasted their slack),
# gc-tracing, gc-trace-wrapped (the log lost its oldest entries:
# incomplete).
#
# Collections other than GC::collect leave the sweep to allocations and
# idle time (lazy sweep), so heap-used counts garbage until it is swept;
# GC::collect sweeps before it returns. Idle time (every task waiting)
# finishes a pending sweep; with GC::idle on it also collects when the
# heap is near full and the next timer is at least 10 ms (and twice the
# expected pause) away.
#
# The log lives outside the GC heap, so tracing does not change when
# collections happen; at most 1024 entries (12 bytes each), counted
# against the Rust heap a program may use for temporaries.

unit module GC;

our sub collect() { __gc-collect(); Nil }
our sub info() { __gc-info() }
our sub trace(Int $n) { __gc-trace($n); Nil }
our sub trace-log() { __gc-trace-log() }
our sub threshold($bytes?) { defined($bytes) ?? __gc-threshold($bytes) !! __gc-threshold() }
our sub idle($on?) { defined($on) ?? __gc-idle($on) !! __gc-idle() }

# The GC module and VM.request-garbage-collection (ADR 0015 D5, D9):
# collections on request, the figures GC::info gives, and the interval log
# GC::trace keeps (in the Rust heap, capped, fallible). Runs on the host,
# under QEMU and on the boards, so no test depends on a time or a heap size.
use Test;
use GC;
plan 31;

is VM.request-garbage-collection, Nil, 'VM.request-garbage-collection returns Nil';
my $runs = GC::info()<gc-runs>;
is GC::collect(), Nil, 'GC::collect returns Nil';
ok GC::info()<gc-runs> > $runs, 'GC::collect ran a collection';

my %i = GC::info();
for <heap-bytes heap-capacity heap-used heap-peak heap-free heap-live largest-free
     gc-runs gc-max-pause-us gc-last-pause-us gc-max-mark-us gc-max-sweep-us
     allocated-since-gc alloc-max-us alloc-sweep-max-us gc-idle-runs
     gc-idle-overruns heap-sealed gc-seal-us> -> $k {
    die "GC::info has no $k" unless %i{$k} ~~ Int;
}
pass 'GC::info has every key, as Ints';
ok %i<heap-bytes> > %i<heap-capacity>, 'the region includes the allocation table';
is %i<heap-free>, %i<heap-capacity> - %i<heap-used>, 'heap-free is capacity minus used';
ok %i<largest-free> <= %i<heap-free>, 'the largest free run fits in the free bytes';
# Not `<= heap-used`: a frame freed on return after the last sweep (or,
# with the incremental prototype of ADR 0015 D8, a sweep that ended in the
# middle of these calls) leaves fewer bytes in use than that sweep found.
ok %i<heap-live> <= %i<heap-peak>, 'live after the last sweep';
ok 0 < %i<heap-sealed> <= %i<heap-live>, 'the prelude\'s objects are sealed (immortal)';
nok %i<gc-tracing>, 'no trace by default';

# Data dropped is collected.
my @data = (^100).map({ [$_, $_ + 1] });
GC::collect();
my $with = GC::info()<heap-used>;
@data = ();
GC::collect();
ok GC::info()<heap-used> < $with, 'collecting after dropping data lowers heap-used';
ok GC::info()<heap-live> < $with, 'and heap-live';

# Net allocation since the last collection.
GC::collect();
my @keep = (^50).map({ [$_] });
ok GC::info()<allocated-since-gc> > 0, 'allocations since the collection are counted';

# The interval log (under MICRORAKU_GC_STRESS every allocation collects
# too, and logs a `stress` entry).
sub explicit(@log) { @log.grep({ $_[2] eq 'explicit' }) }
GC::trace(1024);
ok GC::info()<gc-tracing>, 'GC::trace starts the log';
is explicit(GC::trace-log()).elems, 0, 'no explicit collection logged at first';
GC::collect() for ^2;
my @log = explicit(GC::trace-log());
is @log.elems, 2, 'one entry per collection';
is @log[0][2], 'explicit', 'the kind of an explicit collection';
ok @log[0][0] <= @log[0][1] <= @log[1][0], 'entries in order, start before end';
GC::trace(4);
GC::collect() for ^5;
is GC::trace-log().elems, 4, 'the ring keeps its size';
ok GC::info()<gc-trace-wrapped>, 'a ring that wrapped says so';
my $refused = '';
try { GC::trace(1025); CATCH { default { $refused = .message } } }
ok $refused.contains('at most 1024'), 'GC::trace refuses more than 1024 entries';
GC::trace(0);
nok GC::info()<gc-tracing>, 'GC::trace(0) stops the log';

# The threshold counts net allocation since the last collection.
is GC::threshold(), Inf, 'no threshold by default';
is GC::threshold(8_192), 8_192, 'GC::threshold sets it';
GC::collect();
my $before = GC::info()<gc-runs>;
my @hold;
@hold.push([$_ xx 8]) for ^300;
ok GC::info()<gc-runs> > $before, 'allocating past the threshold collects';
is GC::threshold(Inf), Inf, 'Inf turns it off';
@hold = ();

# Idle collection: near full, every task waiting, a timer far enough away.
my $was = GC::idle();
isa-ok $was, Bool, 'GC::idle is a Bool';
ok GC::idle(True), 'GC::idle(True) turns it on';
GC::collect();
my %i = GC::info();
my $want = (%i<heap-capacity> - %i<heap-live>) * 3 div 4;
my $runs = %i<gc-runs>;
loop {
    my @garbage = (^200).map({ [$_] });
    my %f = GC::info();
    last if %f<allocated-since-gc> >= $want || %f<gc-runs> != $runs;
}
# Under MICRORAKU_GC_STRESS every allocation collects: never near full.
my $filled = GC::info()<gc-runs> == $runs;
my $idle = GC::info()<gc-idle-runs>;
sleep 1;
if $filled {
    ok GC::info()<gc-idle-runs> > $idle, 'a collection at idle when near full';
}
else {
    skip 'collections while filling (GC stress)';
}
is GC::info()<gc-idle-overruns>, 0, 'no idle collection outlasted its slack';
GC::idle($was);
nok GC::idle() && !$was, 'GC::idle($was) restores it';

# microraku-args: --heap-limit 393216
# What a finished react's whenever bodies captured is garbage once the
# react has returned (the board's 384 KiB heap). A `done` throws CX::Done
# through the body; the VM's backtrace of that caught exception used to
# keep the body's closure, and so its data, alive until the next exception:
# the heap stayed fragmented and a later 100 KB array did not fit.
use Test;
plan 3;

my &keep-stamps = -> $n {
    my @keep;
    my $i = 0;
    react { whenever Supply.interval(0.001) { @keep.push(now); done if ++$i == $n } }
    @keep.elems
};
is keep-stamps(2000), 2000, 'the react kept 2000 timestamps';
my @live;
lives-ok { @live[24_999] = 0 }, 'a 100 KB array fits after the react returned';
is @live.elems, 25_000, 'and holds every element';

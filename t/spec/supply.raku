# Supplies: on-demand (Supply.from-list, supply blocks, Supply.interval),
# live (Supplier), taps and combinators (ADR 0009). Values reach a tap
# synchronously, as in Rakudo; Supply.interval runs on the HAL clock (the
# virtual clock on the host), so its timing here is exact.
use Test;
plan 44;

# ---- Supply.from-list and .tap ---------------------------------------------------
my @got;
my $done = False;
my $tap = Supply.from-list(1, 2, 3).tap(-> $v { @got.push($v) }, done => { $done = True });
is-deeply @got, [1, 2, 3], 'from-list emits every value at tap time';
ok $done, 'then calls done';
isa-ok $tap, Tap, '.tap returns a Tap';
isa-ok Supply.from-list(1), Supply, 'Supply.from-list is a Supply';
is Supply.from-list(1).gist, 'Supply.new', '.gist';
is-deeply Supply.from-list(1..4).list, (1, 2, 3, 4), '.list collects the values';
is-deeply (5, 6).Supply.list, (5, 6), 'List.Supply';
my @twice;
my $s = Supply.from-list(<a b>);
$s.tap({ @twice.push($_) });
$s.tap({ @twice.push($_) });
is @twice.join, 'abab', 'an on-demand Supply runs again for each tap';

# ---- supply blocks -----------------------------------------------------------------
my @log;
my $sb = supply {
    @log.push('start');
    emit 1;
    emit 2;
    done;
    @log.push('never');
}
is-deeply $sb.list, (1, 2), 'supply block: emit and done';
is @log.join(' '), 'start', 'done ends the block';
is-deeply supply { emit 'x' }.list, ('x',), 'a supply block without whenever is done at its end';
my $runs = 0;
my $counted = supply { $runs++; emit $runs };
is-deeply ($counted.list, $counted.list).flat.List, (1, 2), 'a supply block runs per tap';
is-deeply supply { whenever Supply.from-list(1, 2, 3) { emit $_ * 10 } }.list, (10, 20, 30),
    'whenever inside a supply block';
is-deeply supply {
    whenever Supply.from-list(1, 2) { emit "a$_" }
    whenever Supply.from-list(3) { emit "b$_" }
}.list, <a1 a2 b3>, 'a supply block is done when all its whenevers are';
my @order;
supply {
    whenever Supply.from-list(1, 2) { @order.push("w$_") }
    @order.push('setup');
}.tap;
is @order.join(' '), 'setup w1 w2', 'whenever bodies run after the block (one at a time)';

# ---- quit ----------------------------------------------------------------------------
my $bad = supply { emit 1; die 'oops' };
my $why;
my @vals;
$bad.tap({ @vals.push($_) }, quit => -> $e { $why = $e.message });
is-deeply @vals, [1], 'values before the failure';
is $why, 'oops', 'quit gets the exception';
throws-like { $bad.tap(-> $ { }) }, X::AdHoc, message => 'oops',
    'without quit, the exception is thrown from where it happened';
throws-like { $bad.wait }, X::AdHoc, message => 'oops', '.wait rethrows';

# ---- Supplier (live) -------------------------------------------------------------------
my $supplier = Supplier.new;
my $live = $supplier.Supply;
ok $live.live, 'a Supplier\'s Supply is live';
nok Supply.from-list(1).live, 'from-list is not';
my @a;
my @b;
$supplier.emit(0);
my $ta = $live.tap({ @a.push($_) });
$supplier.emit(1);
$live.tap({ @b.push($_) }, done => { @b.push('done') });
$supplier.emit(2);
$ta.close;
$supplier.emit(3);
$supplier.done;
$supplier.emit(4);
is-deeply @a, [1, 2], 'a tap sees emissions from when it tapped until it closed';
is-deeply @b, [2, 3, 'done'], 'done reaches every tap; later emits go nowhere';
my $failing = Supplier.new;
my $err;
$failing.Supply.tap(-> $ { }, quit => -> $e { $err = $e.message });
$failing.quit(X::AdHoc.new(payload => 'gone'));
is $err, 'gone', 'Supplier.quit';
my $sp2 = Supplier.new;
$sp2.Supply.tap({ die "bad $_" });
throws-like { $sp2.emit(7) }, X::AdHoc, message => 'bad 7', 'an emit runs the taps synchronously';

# ---- combinators -------------------------------------------------------------------------
is-deeply Supply.from-list(1..5).map(* * 2).list, (2, 4, 6, 8, 10), '.map';
is-deeply Supply.from-list(1..10).grep(* %% 3).list, (3, 6, 9), '.grep';
is-deeply Supply.from-list(1..10).head(3).list, (1, 2, 3), '.head';
is-deeply Supply.from-list(1..3).head(0).list, (), '.head(0)';
is-deeply Supply.merge(Supply.from-list(1, 2), Supply.from-list(3)).list, (1, 2, 3), 'Supply.merge';
is-deeply Supply.from-list(1).merge(Supply.from-list(2)).list, (1, 2), '.merge';
my $pulled = 0;
my $endless = supply { loop { $pulled++; emit $pulled } };
is-deeply $endless.head(3).list, (1, 2, 3), '.head closes the upstream tap';
is $pulled, 4, 'which stops producing at its next emit';
is await(Supply.from-list(4, 5, 6).Promise), 6, '.Promise is kept with the last value';

# ---- Supply.interval (HAL timer) ----------------------------------------------------------
is-deeply Supply.interval(0.01).head(4).list, (0, 1, 2, 3), 'interval emits 0, 1, 2, ...';
my $t0 = now;
Supply.interval(0.02).head(3).wait;
my $took = now - $t0;
ok $took >= 0.04, 'interval fires at once, then every period';
my $t1 = now;
Supply.interval(0.01, 0.03).head(1).wait;
ok now - $t1 >= 0.03, 'interval with a delay';
my @ticks;
my $it = Supply.interval(0.01).tap({ @ticks.push($_) });
sleep 0.035;
$it.close;
my $n = @ticks.elems;
sleep 0.03;
is @ticks.elems, $n, 'closing the tap stops the timer';
is-deeply @ticks, [0, 1, 2, 3], 'ticks while the mainline slept';

# ---- an exception in a map or grep callback quits the Supply --------------------------------
my @mq;
my $mx = Supplier.new;
$mx.Supply.map({ die 'in map' if $_ == 2; $_ }).tap({ @mq.push("v$_") }, quit => { @mq.push('quit ' ~ .message) });
$mx.emit($_) for 1..3;
is-deeply @mq, ['v1', 'quit in map'], 'map: quit, and no more values';
my @gq;
Supply.from-list(1..3).grep({ die 'in grep' if $_ == 2; True }).tap({ @gq.push("v$_") },
    quit => { @gq.push('quit ' ~ .message) });
is @gq[^2].join(','), 'v1,quit in grep', 'grep: quit';
my @rq;
my $rs = Supplier.new;
try {
    react {
        whenever $rs.Supply.map({ die 'map died' if $_ == 2; $_ }) { @rq.push("r$_") }
        $rs.emit(1);
        $rs.emit(2);
    }
    CATCH { default { @rq.push('caught ' ~ .message) } }
}
is-deeply @rq, ['r1', 'caught map died'], 'in react: values before the failure arrive, then it dies';

# ---- Supply.from-list and the single-argument rule ---------------------------------------------
my @fl;
Supply.from-list([1, 2], [3]).tap({ @fl.push($_) });
is @fl.elems, 2, 'from-list of two Arrays emits two values';
my @fl1;
my @arr = 4, 5;
Supply.from-list(@arr).tap({ @fl1.push($_) });
is-deeply @fl1, [4, 5], 'from-list of one Array emits its elements';

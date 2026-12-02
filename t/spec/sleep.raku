# sleep, Promise.in/at: timers on the HAL clock (ADR 0008). On the host the
# clock is hal-fake's virtual clock, so nothing here sleeps for real and
# elapsed times are exact; on a board they are at least the requested time.
use Test;
plan 15;

my $t0 = now;
sleep 0.05;
my $dt = now - $t0;
ok $dt >= 0.05, 'sleep waits at least the given time';
ok $dt < 0.06, 'and not much longer';
is sleep(0), Nil, 'sleep 0 returns at once';

# Sleeping tasks wake in deadline order.
my @order;
my @tasks = (3, 1, 2).map: -> $n { start { sleep $n / 100; @order.push($n); $n } };
is-deeply (await @tasks).List, (3, 1, 2), 'results in Promise order';
is @order.join(' '), '1 2 3', 'wake-ups in deadline order';

# The mainline sleeping lets tasks run.
my @log;
my $bg = start { for 1..3 { @log.push("t$_"); sleep 0.01 } };
sleep 0.015;
@log.push('main');
await $bg;
is @log.join(' '), 't1 t2 main t3', 'tasks run while the mainline sleeps';

# Promise.in / Promise.at
my $t1 = now;
my $in = Promise.in(0.02);
is $in.status, Planned, 'Promise.in is planned';
is await($in), True, 'and kept with True';
ok now - $t1 >= 0.02, 'after the delay';
my $at = Promise.at(now + 0.01);
await $at;
is $at.status, Kept, 'Promise.at';
my $first = Promise.anyof(Promise.in(0.03), Promise.in(0.01));
await $first;
ok now - $t1 >= 0.03, 'anyof of timers';

# A timer Promise kept while a task sleeps longer.
my $slow = start { sleep 0.02; 'slow' };
my $fast = Promise.in(0.01).then({ 'fast' });
is await($fast), 'fast', 'the earlier timer first';
is $slow.status, Planned, 'the later one still pending';
is await($slow), 'slow', 'then the later one';

# sleep inside a generator: the consumer waits for it.
my $g = gather { take 1; sleep 0.01; take 2 };
is $g.List, (1, 2), 'sleep inside gather';

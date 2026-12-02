# start/await and Promise: cooperative tasks on one core (ADR 0008).
use Test;
plan 44;

# ---- start / await ---------------------------------------------------------------
my $p = start { 6 * 7 };
isa-ok $p, Promise, 'start returns a Promise';
is await($p), 42, 'await returns the result';
is $p.status, Kept, 'kept';
is $p.result, 42, '.result';
ok $p.so, 'a resolved Promise is true';
is-deeply (await start { 1 }, start { 2 }).List, (1, 2), 'await of several Promises';
my @ps = (1..4).map: -> $i { start { $i * 10 } };
is-deeply (await @ps).List, (10, 20, 30, 40), 'await of an Array of Promises';

# Tasks run when the current one waits; a task runs until it waits too.
my @log;
my $t1 = start { @log.push('t1'); 1 };
my $t2 = start { @log.push('t2'); 2 };
@log.push('main');
await $t1, $t2;
is @log.join(' '), 'main t1 t2', 'tasks start when the mainline awaits, in order';

my @steps;
my $a = Promise.new;
my $w = start { @steps.push('waiting'); my $v = await $a; @steps.push("got $v"); $v * 2 };
my $k = start { @steps.push('keeping'); $a.keep(21); @steps.push('kept') };
is await($w), 42, 'a task awaiting a Promise another task keeps';
is @steps.join(', '), 'waiting, keeping, kept, got 21', 'and the order things happened';

# ---- exceptions ----------------------------------------------------------------------
my $b = start { die 'boom' };
throws-like { await $b }, X::AdHoc, message => 'boom', 'await rethrows the exception';
is $b.status, Broken, 'broken';
is $b.cause.message, 'boom', '.cause';
throws-like { $b.result }, X::AdHoc, message => 'boom', '.result rethrows too';
my $caught = '';
try {
    await start { die 'inside' };
    CATCH { default { $caught = .message } }
}
is $caught, 'inside', 'CATCH around await';
my $handled = await start { my $r = 'no'; { die 'x'; CATCH { default { $r = 'handled' } } }; $r };
is $handled, 'handled', 'CATCH inside the task';
my $never = start { die 'unseen' };
pass 'an exception in a task nobody awaits is silent';
throws-like { await 42 }, X::AdHoc,
    message => 'Can only specify Awaitable objects to await (got a Int)', 'await of a non-Promise';

# ---- Promise.new / keep / break --------------------------------------------------------
my $q = Promise.new;
is $q.status, Planned, 'a new Promise is Planned';
nok $q.so, 'not yet resolved';
$q.keep(7);
is $q.result, 7, 'keep';
throws-like { $q.keep(8) }, X::Promise::Vowed, 'keeping twice';
my $r = Promise.new;
$r.break('bad');
is $r.status, Broken, 'break';
is $r.cause.message, 'bad', 'the cause wraps a string';
throws-like { await $r }, X::AdHoc, message => 'bad', 'await of a broken Promise';
my $e = Promise.new;
$e.break;
is $e.cause.message, 'Died', 'break without a cause';
throws-like { (start { 1 }).keep(2) }, X::Promise::Vowed, 'a start Promise is vowed';
throws-like { Promise.kept(1).cause }, X::Promise::CauseOnlyValidOnBroken,
    message => 'Can only call cause on a broken promise (status: Kept)', '.cause of a kept Promise';
is Promise.kept(5).result, 5, 'Promise.kept';
is Promise.broken('x').status, Broken, 'Promise.broken';
is Promise.new.keep, Nil, 'keep returns Nil';

# ---- then / allof / anyof ------------------------------------------------------------------
my $then = (start { 5 }).then(-> $done { $done.result + 1 });
is await($then), 6, '.then';
my $tb = (start { die 'first' }).then(-> $done { $done.cause.message });
is await($tb), 'first', '.then of a broken Promise';
my @mixed = start { 1 }, start { die 'two' }, start { 3 };
is await(Promise.allof(@mixed)), True, 'allof is kept even if some broke';
is @mixed.map(*.status).join(','), 'Kept,Broken,Kept', 'every Promise resolved';
my $slow = Promise.new;
my $any = Promise.anyof($slow, start { 'fast' });
is await($any), True, 'anyof';
is $slow.status, Planned, 'the other one is still planned';

# ---- many tasks -------------------------------------------------------------------------
my @many = (^200).map: -> $i { start { $i } };
is (await @many).sum, (^200).sum, '200 tasks';

# ---- empty allof / anyof, awaiting a Supply ---------------------------------------------
is Promise.allof().status, Kept, 'allof of nothing is kept at once';
is await(Promise.anyof()), True, 'anyof of nothing is kept at once';
is await(Supply.from-list(1..3)), 3, 'await of a Supply is its last value';
is-deeply await(Supply.from-list(1, 2), Supply.from-list(3)), (2, 3), 'await of several Supplies';

# ---- start in sink context ----------------------------------------------------------------
my @ran;
start { @ran.push('sunk') };
sleep 0.01;
is-deeply @ran, ['sunk'], 'a sunk start runs (its exception would end the program)';
Promise.kept(1).then({ die 'not reported' });
my $quiet = start { die 'kept in its Promise' };
sleep 0.01;
is $quiet.status, Broken, 'a start whose Promise is used is not reported';

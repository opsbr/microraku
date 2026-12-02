# react / whenever (ADR 0009): subscribing, running whenever bodies one at
# a time, done, LAST/QUIT phasers, exceptions, timers and Promises, react
# inside start. Timers run on the HAL clock (virtual on the host).
use Test;
plan 33;

# ---- basics ----------------------------------------------------------------------
my @log;
react {
    whenever Supply.from-list(1, 2, 3) { @log.push($_) }
    @log.push('setup');
}
is @log.join(' '), 'setup 1 2 3', 'bodies run after the react block, in order';

@log = ();
react {
    whenever Supply.from-list(1, 2, 3) -> $v {
        @log.push($v);
        done if $v == 2;
        @log.push("after $v");
    }
}
is @log.join(' '), '1 after 1 2', 'done ends the react and the body';

@log = ();
react {
    whenever Supply.from-list(1, 2) { @log.push("a$_") }
    whenever Supply.from-list(3) { @log.push("b$_") }
}
is @log.join(' '), 'a1 a2 b3', 'react ends when every whenever is done';

react { };
ok True, 'an empty react ends at once';
nok (react { }).defined, 'react returns Nil';

@log = ();
react {
    whenever Supply.from-list(1, 2) {
        @log.push($_);
        LAST { @log.push('last') }
    }
}
is @log.join(' '), '1 2 last', 'LAST runs when the supply is done';

@log = ();
react {
    whenever (7, 8) { @log.push($_) }
}
is @log.join(' '), '7 8', 'whenever over a List';

@log = ();
for 1..2 -> $i {
    react {
        whenever Supply.from-list($i, $i * 10) { @log.push($_) }
    }
}
is @log.join(' '), '1 10 2 20', 'react in a loop';

# ---- exceptions ----------------------------------------------------------------------
throws-like {
    react { whenever Supply.from-list(1, 2) { die "boom $_" } }
}, X::AdHoc, message => 'boom 1', 'an exception in a body propagates out of react';
my $caught;
try {
    react { whenever Supply.from-list(1) { die 'inner' } }
    CATCH { default { $caught = .message } }
}
is $caught, 'inner', 'and can be caught around it';
throws-like { react { die 'in setup' } }, X::AdHoc, message => 'in setup',
    'an exception in the react block itself';

my $bad = supply { emit 1; die 'oops' };
throws-like {
    react { whenever $bad { } }
}, X::AdHoc, message => 'oops', 'a quitting supply kills the react';
my $handled;
react {
    whenever $bad {
        QUIT { default { $handled = .message } }
    }
}
is $handled, 'oops', 'QUIT with default handles it';
my $seen = '';
throws-like {
    react {
        whenever $bad {
            QUIT { $seen = .message }
        }
    }
}, X::AdHoc, message => 'oops', 'a QUIT without when/default does not handle it';
is $seen, 'oops', 'but it ran';
my $typed = '';
react {
    whenever $bad {
        QUIT { when X::AdHoc { $typed = 'adhoc' } }
    }
}
is $typed, 'adhoc', 'QUIT with a matching when';

# ---- timers, Promises, live supplies ----------------------------------------------------
my @ticks;
my $t0 = now;
react {
    whenever Supply.interval(0.01) { @ticks.push($_) }
    whenever Promise.in(0.035) { done }
}
is-deeply @ticks, [0, 1, 2, 3], 'interval ticks until a Promise.in whenever says done';
ok now - $t0 >= 0.035, 'the react waited for it';

my $kept;
react { whenever Promise.kept(42) { $kept = $_ } }
is $kept, 42, 'whenever over a kept Promise gets its result once';
my $p = Promise.new;
my $got;
start { sleep 0.01; $p.keep('later') };
react { whenever $p -> $v { $got = $v } }
is $got, 'later', 'whenever over a Promise kept later';
throws-like {
    react { whenever Promise.broken('nope') { } }
}, X::AdHoc, message => 'nope', 'a broken Promise kills the react';

my $supplier = Supplier.new;
start {
    for 1..3 { sleep 0.01; $supplier.emit($_) }
    $supplier.done;
}
@log = ();
react {
    whenever $supplier.Supply -> $v {
        @log.push($v);
        LAST { @log.push('done') }
    }
}
is @log.join(' '), '1 2 3 done', 'whenever over a Supplier fed by a task';

# Bodies of one react never interleave, even when one waits.
@log = ();
my $s2 = Supplier.new;
react {
    whenever $s2.Supply -> $v {
        @log.push("start $v");
        sleep 0.01;
        @log.push("end $v");
        done if $v == 2;
    }
    start { $s2.emit(1); $s2.emit(2) };
}
is @log.join(', '), 'start 1, end 1, start 2, end 2', 'one body at a time';

# Emitting into a whenever of the same react queues the value.
@log = ();
my $loop = Supplier.new;
react {
    whenever $loop.Supply -> $v {
        @log.push("got $v");
        $loop.emit($v + 1) if $v < 3;
        @log.push("sent $v");
        done if $v == 3;
    }
    $loop.emit(1);
}
is @log.join(', '), 'got 1, sent 1, got 2, sent 2, got 3, sent 3', 'emits from a body are queued';

# ---- react in start, nested react, supply + react ----------------------------------------
my $task = start {
    my @in;
    react { whenever Supply.interval(0.01).head(3) { @in.push($_) } }
    @in.sum;
}
is await($task), 3, 'react inside start';
my @nested;
react {
    whenever Supply.from-list(1, 2) -> $a {
        react { whenever Supply.from-list(<x y>) -> $b { @nested.push("$a$b") } }
    }
}
is @nested.join(' '), '1x 1y 2x 2y', 'nested react';

my $doubler = supply {
    whenever Supply.interval(0.01) -> $i {
        emit $i * 2;
        done if $i == 2;
    }
}
my @d;
react { whenever $doubler { @d.push($_) } }
is-deeply @d, [0, 2, 4], 'react over a supply block with a timer';

# Ending a react closes its subscriptions: the interval stops.
my $count = 0;
react {
    whenever Supply.interval(0.01) { $count++ }
    whenever Promise.in(0.025) { done }
}
my $at-end = $count;
sleep 0.05;
is $count, $at-end, 'no ticks after the react ended';

# ---- outside react ------------------------------------------------------------------------
throws-like { emit 1 }, X::ControlFlow, message => 'emit without supply or react', 'emit outside';
throws-like { done }, X::ControlFlow, message => 'done without supply or react', 'done outside';

# ---- next in a whenever body ------------------------------------------------------------
@log = ();
react {
    whenever Supply.from-list(1..4) {
        next if $_ %% 2;
        @log.push("v$_");
    }
}
is @log.join(' '), 'v1 v3', 'next ends this run of the body';
@log = ();
react {
    whenever Supply.from-list(1..3) -> $v {
        for 1..3 -> $i { next if $i == 2; @log.push("$v$i") }
        next if $v == 2;
        @log.push("e$v");
    }
}
is @log.join(' '), '11 13 e1 21 23 31 33 e3', 'next in a loop inside the body is that loop\'s';

# ---- reacts that end at once do not leave work behind -----------------------------------------
for ^200 {
    react {
        whenever Supply.interval(1000) { }
        whenever Supply.from-list(1, 2, 3) { done if $_ == 2 }
    }
}
pass 'many reacts ending while their whenevers are set up';

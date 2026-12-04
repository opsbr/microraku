# microraku prelude: builtins written in Raku.
#
# Natives (Rust) hand over to the subs prefixed `__` when they need to call
# user code; Rust never calls Raku directly. Methods declared in
# the `class Any` block here are added to the builtin class (the prelude is
# compiled as a library, where redeclaring a builtin class augments it).

# ---- closure-calling list methods ------------------------------------------------

class Any {
    method map(&f) {
        my $n = &f.count;
        if self.__lazy-source {
            # A lazy or infinite source: a lazy Seq computing one element
            # at a time when a consumer needs it (`(1..*).map(* * 2).head(3)`,
            # `gather ... .map`). The step runs in the consumer's coroutine,
            # so a `take` in &f reaches the consumer's `gather`.
            my $it = __iter(self);
            return __lazy-step(sub () {
                my $x := __next($it);
                $x =:= IterationEnd ?? IterationEnd !! f($x)
            }, self.is-lazy) if $n == Inf || $n <= 1;
            return __lazy-step(sub () {
                my @args;
                while @args.elems < $n {
                    my $x := __next($it);
                    last if $x =:= IterationEnd;
                    @args.push($x);
                }
                @args.elems ?? f(|@args) !! IterationEnd
            }, self.is-lazy);
        }
        my @out;
        if $n == Inf || $n <= 1 {
            for self.list -> $x { @out.__push-slip(f($x)) }
        } else {
            my @in = self.list;
            my $i = 0;
            my $len = @in.elems;
            while $i < $len {
                @out.__push-slip(f(|@in[$i ..^ ($i + $n min $len)]));
                $i += $n;
            }
        }
        @out.Seq
    }

    method grep($test, :$k) {
        if self.__lazy-source {
            my $it = __iter(self);
            my $i = 0;
            return __lazy-step(sub () {
                loop {
                    my $x := __next($it);
                    return IterationEnd if $x =:= IterationEnd;
                    my $j = $i++;
                    return ($k ?? $j !! $x) if $x ~~ $test;
                }
            }, self.is-lazy);
        }
        my @out;
        my $i = 0;
        for self.list -> $x {
            if $x ~~ $test { @out.push($k ?? $i !! $x) }
            $i++;
        }
        @out.Seq
    }

    method first($test = True, :$end, :$k) {
        unless $end {
            # Iterates without reifying (`(1..*).first(* > 5)`).
            my $i = 0;
            for self.__lazy-list -> $x {
                return ($k ?? $i !! $x) if $x ~~ $test;
                $i++;
            }
            return Nil;
        }
        my @l = self.list;
        my $n = @l.elems;
        my $i = $end ?? $n - 1 !! 0;
        while $end ?? $i >= 0 !! $i < $n {
            my $x = @l[$i];
            return ($k ?? $i !! $x) if $x ~~ $test;
            $i += $end ?? -1 !! 1;
        }
        Nil
    }

    method reduce(&f) {
        my @l = self.list;
        return Nil unless @l.elems;
        my $acc = @l[0];
        my $i = 1;
        my $n = @l.elems;
        while $i < $n {
            $acc = f($acc, @l[$i]);
            $i++;
        }
        $acc
    }

    method produce(&f) {
        my @out;
        my $first = True;
        my $acc;
        for self.list -> $x {
            if $first { $acc = $x; $first = False } else { $acc = f($acc, $x) }
            @out.push($acc);
        }
        @out.Seq
    }

    method classify(&f) {
        die X::Cannot::Lazy.new(message => 'Cannot .classify a lazy list onto a Hash') if self.is-lazy;
        my %h;
        for self.list -> $x {
            my $key = f($x);
            %h{$key} = [] unless %h{$key}:exists;
            %h{$key}.push($x);
        }
        %h
    }

    method categorize(&f) {
        die X::Cannot::Lazy.new(message => 'Cannot .categorize a lazy list onto a Hash') if self.is-lazy;
        my %h;
        for self.list -> $x {
            for f($x).list -> $key {
                %h{$key} = [] unless %h{$key}:exists;
                %h{$key}.push($x);
            }
        }
        %h
    }

    method batch($n) {
        if self.__lazy-source {
            my $it = __iter(self);
            return __lazy-step(sub () {
                my @cur;
                while @cur.elems < $n {
                    my $x := __next($it);
                    last if $x =:= IterationEnd;
                    @cur.push($x);
                }
                @cur.elems ?? @cur.List !! IterationEnd
            }, self.is-lazy);
        }
        my @out;
        my @cur;
        for self.list -> $x {
            @cur.push($x);
            if @cur.elems == $n {
                @out.push(@cur.List);
                @cur = ();
            }
        }
        @out.push(@cur.List) if @cur.elems;
        @out.Seq
    }

    method rotor($n) { self.batch($n).grep(*.elems == $n) }

    # Everything after the first `$n` elements.
    method skip($n = 1) {
        if self.__lazy-source {
            my $it = __iter(self);
            my $left = $n;
            return __lazy-step(sub () {
                while $left > 0 {
                    $left--;
                    return IterationEnd if __next($it) =:= IterationEnd;
                }
                __next($it)
            }, self.is-lazy);
        }
        my @l = self.list;
        @l[($n max 0) ..^ @l.elems].Seq
    }

    method combinations($k) {
        my @l = self.list;
        my @out;
        __combine(@l, 0, $k, (), @out);
        @out.Seq
    }

    method permutations() {
        my @l = self.list;
        return ((),).Seq unless @l.elems;
        my @out;
        for ^@l.elems -> $i {
            my @rest = @l;
            my $x = @rest.splice($i, 1)[0];
            for @rest.permutations -> $p {
                @out.push(($x, |$p).List);
            }
        }
        @out.Seq
    }

    method sum-by(&f) { self.map(&f).sum }

    method toggle(&f) { self.grep(&f) }

    method deepmap(&f) { self.map(-> $x { $x ~~ Positional ?? $x.deepmap(&f) !! f($x) }) }
}

sub __combine(@l, $start, $k, $prefix, @out) {
    if $k == 0 {
        @out.push($prefix.List);
        return;
    }
    my $i = $start;
    while $i <= @l.elems - $k {
        __combine(@l, $i + 1, $k - 1, (|$prefix, @l[$i]), @out);
        $i++;
    }
}

# ---- list subs ------------------------------------------------------------------

sub map(&f, *@l) { @l.map(&f) }
sub grep($test, *@l) { @l.grep($test) }
sub first($test, *@l) { @l.first($test) }

# `LHS xx N` with a non-literal left side: the compiler passes the left
# side as a thunk, evaluated once per repetition (`[0] xx 3` is three
# different Arrays).
sub __xx-thunk(&f, $n) {
    my $count = $n ~~ Whatever ?? Inf !! $n;
    # `x xx *`: a lazy, infinite Seq (the thunk runs when a value is read).
    return __lazy-step(sub () { f() }, True) if $count == Inf;
    # A List, not an Array: the values are not itemized (`((1..2) xx 3).flat`
    # has six elements).
    my $out = ().List;
    my $i = 0;
    while $i < $count {
        $out.__push-slip(f());
        $i++;
    }
    @$out
}
sub __xx-value($x) { __lazy-step(sub () { $x }, True) }
sub reduce(&f, *@l) { @l.reduce(&f) }
sub classify(&f, *@l) { @l.classify(&f) }
sub split($delim, $s, *%opts) { $s.split($delim, |%opts) }
sub comb($pat, $s) { $s.comb($pat) }
sub zip(**@lists) { __zip(|@lists) }
sub cross(**@lists) { __cross(|@lists) }

# ---- sorting ----------------------------------------------------------------------

sub __sort-with(@list, &by) {
    if &by.count == 1 {
        # A key extractor: sort by the keys (Schwartzian transform).
        my @keyed = @list.map(-> $x { [by($x), $x] });
        return __merge-sort(@keyed, -> $p, $q { $p[0] cmp $q[0] }).map(*[1]);
    }
    __merge-sort(@list, &by)
}

sub __merge-sort(@a, &by) {
    my $n = @a.elems;
    my @src = @a;
    my $width = 1;
    while $width < $n {
        my @dst;
        my $i = 0;
        while $i < $n {
            my $mid = $i + $width min $n;
            my $hi = $i + 2 * $width min $n;
            my $l = $i;
            my $r = $mid;
            while $l < $mid && $r < $hi {
                if by(@src[$r], @src[$l]) < 0 {
                    @dst.push(@src[$r]);
                    $r++;
                } else {
                    @dst.push(@src[$l]);
                    $l++;
                }
            }
            while $l < $mid { @dst.push(@src[$l]); $l++ }
            while $r < $hi { @dst.push(@src[$r]); $r++ }
            $i += 2 * $width;
        }
        @src = @dst;
        $width *= 2;
    }
    @src.Seq
}

sub __extreme-by($v, &by, $dir) {
    my @l = $v.list;
    return ($dir < 0 ?? Inf !! -Inf) unless @l.elems;
    my $best = @l[0];
    if &by.count == 1 {
        my $bk = by($best);
        for @l -> $x {
            my $k = by($x);
            if ($k cmp $bk) == $dir { $best = $x; $bk = $k }
        }
    } else {
        for @l -> $x {
            $best = $x if by($x, $best) == $dir;
        }
    }
    $best
}

sub __unique-by($v, $as, $with) {
    my @out;
    my @keys;
    for $v.list -> $x {
        my $k = $as ~~ Callable ?? $as($x) !! $x;
        my $seen = False;
        for @keys -> $s {
            if $with ~~ Callable ?? $with($s, $k) !! $s === $k { $seen = True; last }
        }
        unless $seen {
            @keys.push($k);
            @out.push($x);
        }
    }
    @out.Seq
}

# ---- formatting slow paths (objects with their own gist/Str) -----------------------

sub __fmt1($x, $mode) { $mode == 0 ?? $x.Str !! $mode == 1 ?? $x.gist !! $x.raku }

sub __fmt-slow($v, $mode) {
    if $v ~~ Pair {
        return $mode == 0
            ?? __fmt1($v.key, 0) ~ "\t" ~ __fmt1($v.value, 0)
            !! __fmt1($v.key, $mode) ~ ' => ' ~ __fmt1($v.value, $mode);
    }
    if $v ~~ Map {
        # A Map: `Map.new((a => 1, b => 2))`, `.raku` without spaces.
        my $hash = $v ~~ Hash;
        my $body = $v.keys.sort.map(-> $k { __fmt-slow($k => $v{$k}, $mode) })
            .join($mode == 0 ?? "\n" !! $mode == 2 && !$hash ?? ',' !! ', ');
        return $body if $mode == 0;
        return '{' ~ $body ~ '}' if $hash;
        return $mode == 2 && !$body ?? 'Map.new' !! 'Map.new((' ~ $body ~ '))';
    }
    my @parts = $v.list.map(-> $x { __fmt1($x, $mode) });
    my $body = @parts.join($mode == 2 ?? ', ' !! ' ');
    return $body if $mode == 0;
    $v ~~ Array ?? '[' ~ $body ~ ']' !! '(' ~ $body ~ ')'
}

sub __out-slow(@args, $which) {
    my $s = '';
    for @args -> $a {
        $s ~= ($which == 0 || $which == 3) ?? $a.gist !! $a.Str;
    }
    if $which == 3 { note $s }
    elsif $which == 1 { print $s }
    else { print $s ~ "\n" }
    True
}

sub __join-slow(@l, $sep) {
    my $s = '';
    my $first = True;
    for @l -> $x {
        $s ~= $sep unless $first;
        $first = False;
        $s ~= $x.Str;
    }
    $s
}

sub __substr-wc($s, $from, $len) {
    my $n = $s.chars;
    my $f = $from ~~ Callable ?? $from($n) !! $from;
    my $l = $len ~~ Callable ?? $len($n - $f) !! $len;
    $l.defined ?? $s.substr($f, $l) !! $s.substr($f)
}

# ---- multi dispatch -----------------------------------------------------------------

sub __multi-new(@cands, @matchers, $name) {
    -> **@pos, *%named { __multi-dispatch(@cands, @matchers, @pos, %named, $name) }
}

sub __multi-dispatch(@cands, @matchers, @pos, %named, $name) {
    my $i = 0;
    my $n = @cands.elems;
    while $i < $n {
        if try @matchers[$i](|@pos, |%named) {
            return @cands[$i](|@pos, |%named);
        }
        $i++;
    }
    die X::Multi::NoMatch.new(message =>
        "Cannot resolve caller $name(" ~ @pos.map(*.^name).join(', ')
        ~ "); none of these signatures matches");
}

# ---- metaoperators and list infixes --------------------------------------------------

sub __reverse-op(&op) { -> $a, $b { op($b, $a) } }
sub __negate-op(&op) { -> $a, $b { !op($a, $b) } }

sub __zip(**@lists) {
    return ().Seq unless @lists.elems;
    if @lists.first(*.__lazy-source).defined {
        # A lazy or infinite operand: a lazy Seq that stops at the first
        # exhausted operand (`<a b> Z=> 1..*`); `.is-lazy` only if every
        # operand is.
        my @its = @lists.map(-> $l { __iter($l.__lazy-list) });
        my $all = True;
        for @lists -> $l { $all = False unless $l.is-lazy }
        return __lazy-step(sub () {
            my @t;
            for @its -> $it {
                my $x := __next($it);
                return IterationEnd if $x =:= IterationEnd;
                @t.push($x);
            }
            @t.List
        }, $all);
    }
    my @ls = @lists.map(*.list);
    my $n = min(@ls.map(*.elems));
    my @out;
    for ^$n -> $i { @out.push(@ls.map(*[$i]).List) }
    @out.Seq
}

sub __zip-with(&op, **@lists) {
    __zip(|@lists).map(-> @t { @t.reduce(&op) })
}

sub __cross(**@lists) {
    my @acc = ((),);
    for @lists -> $l {
        my @next;
        for @acc -> $prefix {
            for $l.list -> $x { @next.push((|$prefix, $x).List) }
        }
        @acc = @next;
    }
    @acc.Seq
}

sub __cross-with(&op, **@lists) {
    __cross(|@lists).map(-> @t { @t.reduce(&op) })
}

sub __hyper(&op, $a, $b) {
    my $la = $a ~~ Positional;
    my $lb = $b ~~ Positional;
    if $la && $lb {
        my @x = $a.list;
        my @y = $b.list;
        my $n = @x.elems max @y.elems;
        return (^$n).map(-> $i { op(@x[$i % @x.elems], @y[$i % @y.elems]) }).List;
    }
    return $a.list.map(-> $x { op($x, $b) }).List if $la;
    return $b.list.map(-> $y { op($a, $y) }).List if $lb;
    op($a, $b)
}

sub __hyper-method($l, $name, *@args) {
    $l.list.map(-> $x { __call-method($x, $name, |@args) }).List
}

sub __reduce(&op, $list) {
    my @l = $list.list;
    return Nil unless @l.elems;
    @l.reduce(&op)
}

sub __reduce-triangle(&op, $list) { $list.list.produce(&op) }

sub __minmax(**@lists) {
    my @all = @lists.map(*.list).flat;
    @all.min .. @all.max
}

# `1, 2 ... 10`, `1, 2, 4 ... 64`, `1, 1, * + * ... * > 100`; without an
# end point (`1, 2, 4 ... *`) a lazy, infinite Seq.
sub __seq($init, $end, $exclude = False) {
    my @s = $init.list;
    my $gen;
    $gen = @s.pop if @s.elems && @s[@s.elems - 1] ~~ Callable;
    return __seq-lazy(@s, $gen) if $end ~~ Whatever || ($end ~~ Numeric && $end == Inf);
    my $code-end = $end ~~ Callable;
    my $step;
    my $ratio;
    my $down = False;
    unless $gen {
        my $k = @s.elems;
        if $k >= 3 && @s[1] - @s[0] != @s[2] - @s[1] && @s[0] != 0 && @s[1] %% @s[0] {
            $ratio = @s[1] div @s[0];
        } elsif $k >= 2 {
            $step = @s[$k - 1] - @s[$k - 2];
        } else {
            $step = (!$code-end && $end < @s[0]) ?? -1 !! 1;
        }
        $down = $step.defined && $step < 0;
    }
    my @out;
    my $i = 0;
    loop {
        my $x;
        if $i < @s.elems { $x = @s[$i] }
        elsif $gen { $x = $gen(|@out.tail($gen.count)) }
        elsif $ratio.defined { $x = @out[@out.elems - 1] * $ratio }
        else { $x = @out[@out.elems - 1] + $step }
        if $code-end {
            if $end($x) { @out.push($x) unless $exclude; last }
        } else {
            last if $down ?? $x < $end !! $x > $end;
            if $x == $end { @out.push($x) unless $exclude; last }
        }
        @out.push($x);
        $i++;
        die 'Sequence too long (no lazy lists yet)' if $i > 1_000_000;
    }
    @out.Seq
}

sub __seq-exmax($init, $end) { __seq($init, $end, True) }

# The infinite sequence: the initial values, then the generator, or the
# step (or ratio) of the last values, forever. Only the values the
# generator looks at are kept.
sub __seq-lazy(@s, $gen) {
    my $step;
    my $ratio;
    unless $gen {
        my $k = @s.elems;
        if $k >= 3 && @s[1] - @s[0] != @s[2] - @s[1] && @s[0] != 0 && @s[1] %% @s[0] {
            $ratio = @s[1] div @s[0];
        } elsif $k >= 2 {
            $step = @s[$k - 1] - @s[$k - 2];
        } else {
            $step = 1;
        }
    }
    my $keep = $gen ?? ($gen.count == Inf ?? Inf !! $gen.count max 1) !! 1;
    # A generator of its own, as in Rakudo: a `take` in the generator
    # block adds a value to the sequence.
    __gather({
        my @last;
        my $i = 0;
        loop {
            my $x;
            if $i < @s.elems { $x = @s[$i] }
            elsif $gen { $x = $gen(|@last.tail($gen.count)) }
            elsif $ratio.defined { $x = @last[@last.elems - 1] * $ratio }
            else { $x = @last[@last.elems - 1] + $step }
            @last.push($x);
            @last.shift if @last.elems > $keep;
            take $x;
            $i++;
        }
    }, True)
}

# `lazy EXPR`: EXPR runs when the first element is read.
sub __lazy-thunk(&f) {
    my $it;
    my $started = False;
    __lazy-step(sub () {
        unless $started {
            $it = __iter(f());
            $started = True;
        }
        __next($it)
    }, True)
}

# Lazy versions of list methods for `.is-lazy` invocants (infinite
# sequences, `.lazy`, infinite Ranges); the natives hand over to these.
sub __lazy-kv($src) {
    my $it = __iter($src);
    my $i = 0;
    __lazy-step(sub () {
        my $x := __next($it);
        $x =:= IterationEnd ?? IterationEnd !! slip($i++, $x)
    }, True)
}

sub __lazy-pairs($src) {
    my $it = __iter($src);
    my $i = 0;
    __lazy-step(sub () {
        my $x := __next($it);
        $x =:= IterationEnd ?? IterationEnd !! ($i++ => $x)
    }, True)
}

sub __lazy-flat($src) {
    my $it = __iter($src);
    __lazy-step(sub () {
        my $x := __next($it);
        $x =:= IterationEnd ?? IterationEnd !! ($x ~~ Iterable ?? slip($x.flat) !! $x)
    }, True)
}

sub __lazy-unique($src, $as, $with) {
    my $it = __iter($src);
    my @keys;
    __lazy-step(sub () {
        loop {
            my $x := __next($it);
            return IterationEnd if $x =:= IterationEnd;
            my $k = $as ~~ Callable ?? $as($x) !! $x;
            my $seen = False;
            for @keys -> $s {
                if $with ~~ Callable ?? $with($s, $k) !! $s === $k { $seen = True; last }
            }
            unless $seen {
                @keys.push($k);
                return $x;
            }
        }
    }, True)
}

# ---- start / await / Promise (docs/adr/0008-coroutines-and-scheduler.md) ---------

# `await $p`, `await @promises`, `await $p1, $p2`: the result(s); a broken
# Promise rethrows its cause.
sub await(**@awaitables) {
    if @awaitables.elems == 1 {
        my $a = @awaitables[0];
        return __await1($a) unless $a ~~ Iterable;
        return $a.list.map(-> $p { __await1($p) }).List;
    }
    @awaitables.map(-> $p { __await1($p) }).List
}

# A Supply is Awaitable too: its last value once it is done.
sub __await1($a) { $a ~~ Supply ?? __await($a.Promise) !! __await($a) }

class Promise {
    # A new Promise kept with the result of `&code($promise)` once this one
    # is resolved (broken if `&code` dies).
    # (Not reported when sunk and broken, as in Rakudo.)
    method then(&code) {
        my $p = self;
        __start({ __wait($p); code($p) }, True)
    }

    # Kept (with True) once every Promise is resolved, kept or broken.
    method allof(*@promises) {
        return Promise.kept(True) unless @promises.elems;
        __start({ for @promises -> $p { __wait($p) }; True }, True)
    }

    # Kept (with True) once any Promise is resolved (at once without any).
    method anyof(*@promises) {
        return Promise.kept(True) unless @promises.elems;
        my $any = Promise.new;
        for @promises -> $p {
            $p.then({ $any.keep(True) if $any.status ~~ Planned });
        }
        $any
    }

    method start(&code) { start { code() } }

    # A Supply that emits the result once the Promise is kept, then is
    # done (quits with the cause if it is broken): `whenever $promise`.
    method Supply() {
        my $p = self;
        Supply.new(tapper => -> $s {
            __spawn({
                __wait($p);
                if $p.status ~~ Kept {
                    $s.emit($p.result);
                    $s.done;
                } else {
                    $s.quit($p.cause);
                }
            });
        })
    }
}

# ---- Supplies, react and whenever (docs/adr/0009-supplies-react-and-hal-events.md) ----
#
# A Supply runs a producer (its `tapper`) once per tap: `Supply.from-list`,
# supply blocks, `Supply.interval`, a pin's edges. A Supplier's Supply is
# live: every tap shares the Supplier's emissions. Values reach a tap
# synchronously (`emit` calls the tap's callback), as in Rakudo; sources
# that wait for the HAL or a Promise are pumped by a detached task
# (`&__spawn`) that emits each event as it arrives.

# The producer's end of one tap: forwards to the tap's callbacks until
# it is closed (by `done`, `quit` or `Tap.close`), then runs its closers
# (cancel a HAL timer, close upstream taps).
class __Subscriber {
    has &.emit-cb;
    has &.done-cb;
    has &.quit-cb;
    has @.closers;
    has $.closed is rw = False;

    method emit($v) {
        &!emit-cb($v) unless $!closed;
        Nil
    }

    method done() {
        unless $!closed {
            self.close;
            &!done-cb() if &!done-cb;
        }
        Nil
    }

    method quit($e) {
        unless $!closed {
            self.close;
            if &!quit-cb { &!quit-cb($e) } else { die $e }
        }
        Nil
    }

    method on-close(&c) {
        if $!closed { c() } else { @!closers.push(&c) }
        Nil
    }

    method close() {
        unless $!closed {
            $!closed = True;
            my @c = @!closers;
            @!closers = ();
            for @c.reverse -> &c { c() }
        }
        Nil
    }
}

class Tap {
    has $.subscriber;
    method close() { $!subscriber.close; True }
}

class Supply {
    has &.tapper;
    has $.live = False;

    # Subscribes: `&emit` gets each value, `&done` runs when the Supply is
    # done, `&quit` gets the exception when it fails (without one, the
    # exception is thrown where the failure happened); `&tap` gets the
    # Tap before the first value.
    method tap(&emit = -> $ { }, :&done, :&quit, :&tap) {
        my $s = __Subscriber.new(emit-cb => &emit, done-cb => &done, quit-cb => &quit);
        my $t = Tap.new(subscriber => $s);
        tap($t) if &tap;
        &!tapper($s);
        $t
    }

    method act(&emit, *%cb) { self.tap(&emit, |%cb) }
    method Supply() { self }
    method gist() { 'Supply.new' }
    method raku() { 'Supply.new' }

    # `Supply.from-list(1, 2, 3)`: emits the values, then is done. The
    # single-argument rule applies (`from-list([1, 2], [3])` emits two
    # Arrays, `from-list(@a)` the elements of @a).
    method from-list(+@values) {
        Supply.new(tapper => -> $s {
            for @values -> $v {
                last if $s.closed;
                $s.emit($v);
            }
            $s.done;
        })
    }

    # `Supply.interval($seconds, $delay = 0)`: emits 0, 1, 2, ... every
    # `$seconds` (at least 1ms), the first after `$delay`. A HAL periodic
    # timer when one is free (absolute schedule, no drift), else the
    # scheduler's timers on the same schedule.
    method interval($period, $delay = 0) {
        my $p = $period max 0.001;
        Supply.new(tapper => -> $s {
            my $ev = __event-timer($delay, $p);
            if $ev.defined {
                $s.on-close({ __event-close($ev) });
                __spawn({
                    my $i = 0;
                    loop {
                        last unless __event-tick($ev).defined;
                        $s.emit($i++);
                    }
                });
            } else {
                my $t0 = __now-us() + ($delay max 0) * 1e6;
                my $us = $p * 1e6;
                __spawn({
                    my $i = 0;
                    loop {
                        __sleep-until($t0 + $i * $us);
                        last if $s.closed;
                        $s.emit($i++);
                    }
                });
            }
        })
    }

    # An exception in &f quits the Supply (Rakudo: the tap's `quit`).
    method map(&f) {
        my $src = self;
        Supply.new(live => $!live, tapper => -> $s {
            my &emit = -> $r { $s.emit($r) };
            $src.tap(-> $v { __supply-call(&f, $v, $s, &emit) },
                done => { $s.done },
                quit => -> $e { $s.quit($e) },
                tap => -> $t { $s.on-close({ $t.close }) });
        })
    }

    method grep($test) {
        my $src = self;
        my &match = -> $v { $v ~~ $test };
        Supply.new(live => $!live, tapper => -> $s {
            $src.tap(-> $v { __supply-call(&match, $v, $s, -> $ok { $s.emit($v) if $ok }) },
                done => { $s.done },
                quit => -> $e { $s.quit($e) },
                tap => -> $t { $s.on-close({ $t.close }) });
        })
    }

    # The first `$n` values, then done (the upstream tap is closed).
    method head($n = 1) {
        my $src = self;
        Supply.new(live => $!live, tapper => -> $s {
            my $left = $n;
            if $left <= 0 {
                $s.done;
            } else {
                $src.tap(-> $v {
                        if $left > 0 {
                            $left--;
                            $s.emit($v);
                            $s.done if $left == 0;
                        }
                    },
                    done => { $s.done },
                    quit => -> $e { $s.quit($e) },
                    tap => -> $t { $s.on-close({ $t.close }) });
            }
        })
    }

    # `$a.merge($b)`, `Supply.merge(@supplies)`: the values of all, done
    # when all are done.
    method merge(*@more) {
        my @all = self.defined ?? (self, |@more) !! @more;
        Supply.new(tapper => -> $s {
            my $left = @all.elems;
            $s.done unless $left;
            for @all -> $x {
                $x.Supply.tap(-> $v { $s.emit($v) },
                    done => { $left--; $s.done unless $left },
                    quit => -> $e { $s.quit($e) },
                    tap => -> $t { $s.on-close({ $t.close }) });
            }
        })
    }

    # A Promise kept with the last value once the Supply is done.
    method Promise() {
        my $p = Promise.new;
        my $last;
        self.tap(-> $v { $last = $v },
            done => { $p.keep($last) },
            quit => -> $e { $p.break($e) });
        $p
    }

    method wait() { await self.Promise }

    # Every value, once the Supply is done (waits for it).
    method list() {
        my @out;
        my $p = Promise.new;
        self.tap(-> $v { @out.push($v) },
            done => { $p.keep(True) },
            quit => -> $e { $p.break($e) });
        await $p;
        @out.List
    }

    method Seq() { self.list.Seq }
}

# `&k(f($v))`, unless &f dies: then the subscriber `$s` quits with the
# exception (closing its upstream tap). &k runs outside the handler, so
# an exception downstream still propagates.
sub __supply-call(&f, $v, $s, &k) {
    my $r;
    my $ok = False;
    {
        $r = f($v);
        $ok = True;
        CATCH { default { $s.quit($_) } }
    }
    k($r) if $ok;
    Nil
}

# A live Supply source: every tap of `.Supply` gets what is emitted from
# then on.
class Supplier {
    has @.subscribers;

    method Supply() {
        my $sr = self;
        Supply.new(live => True, tapper => -> $s {
            $sr.__subscribe($s);
            $s.on-close({ $sr.__unsubscribe($s) });
        })
    }

    method emit($v) {
        my @subs = @!subscribers;
        for @subs -> $s { $s.emit($v) }
        Nil
    }

    method done() {
        my @subs = @!subscribers;
        for @subs -> $s { $s.done }
        Nil
    }

    method quit($e) {
        my @subs = @!subscribers;
        for @subs -> $s { $s.quit($e) }
        Nil
    }

    method __subscribe($s) { @!subscribers.push($s) }
    method __unsubscribe($s) { @!subscribers = @!subscribers.grep(-> $x { !($x === $s) }) }
}

class Any {
    # `whenever @list`, `(1, 2, 3).Supply`.
    method Supply() { Supply.from-list(self.list) }
}

# Thrown by `done` inside a react or supply block to end the running
# body (the block itself is finished already).
class CX::Done is Exception {
    method message() { 'done without supply or react' }
}

# The state of one `react` block or one tap of a `supply` block: its
# whenevers' taps, and a lock so that its bodies never run concurrently.
# A body that arrives while another runs (on any coroutine) is queued and
# runs after it, in order (Rakudo's "protect or queue on recursion").
class __ReactState {
    has $.emitter;
    has @.taps;
    has $.active is rw = 0;
    has $.busy is rw = False;
    has @.queue;
    has $.finished is rw = False;
    has $.promise = Promise.new;

    method run(&code, $arg) {
        unless $!finished {
            if $!busy {
                @!queue.push(-> $ { code($arg) });
            } else {
                $!busy = True;
                self.exec(&code, $arg);
                while !$!finished && @!queue.elems {
                    self.exec(@!queue.shift, Nil);
                }
                $!busy = False;
            }
        }
        Nil
    }

    method exec(&code, $arg) {
        code($arg);
        CATCH {
            when CX::Done { }
            default { self.fail($_) }
        }
    }

    method add-tap($t) { @!taps.push($t) }

    # Closes every whenever's tap (without ending downstream).
    method close() {
        unless $!finished {
            $!finished = True;
            @!queue = ();
            my @t = @!taps;
            @!taps = ();
            for @t.reverse -> $t { $t.close }
        }
        Nil
    }

    # `done`, or every whenever finished: the block is done.
    method done() {
        unless $!finished {
            self.close;
            if $!emitter.defined { $!emitter.done } else { $!promise.keep(True) }
        }
        Nil
    }

    # A body died: the react rethrows, a supply block quits.
    method fail($e) {
        unless $!finished {
            self.close;
            if $!emitter.defined { $!emitter.quit($e) } else { $!promise.break($e) }
        }
        Nil
    }

    method whenever-done() {
        $!active--;
        self.done if $!active == 0;
    }
}

# `react BLOCK` (the compiler passes the block a hidden state parameter):
# runs the block, which sets up its whenevers, then waits until `done` or
# until every whenever is done; an exception in a body is rethrown here.
sub __react(&block) {
    my $r = __ReactState.new;
    $r.run(&block, $r);
    $r.done if !$r.finished && $r.active == 0;
    # One turn for the scheduler even when the react ended at once (`done`
    # while its whenevers were set up): the pumps of its closed taps run
    # and end instead of piling up in the run queue.
    __yield() if $r.finished;
    await $r.promise;
    Nil
}

# `supply BLOCK`: a Supply that runs the block for each tap.
sub __supply(&block) {
    Supply.new(tapper => -> $s {
        my $r = __ReactState.new(emitter => $s);
        $s.on-close({ $r.close });
        $r.run(&block, $r);
        $r.done if !$r.finished && $r.active == 0;
    })
}

# `whenever SOURCE BLOCK` (with the block's LAST and QUIT phasers, or Nil).
sub __whenever($r, $source, &body, $last, $quit) {
    unless $r.finished {
        $r.active++;
        $source.Supply.tap(
            -> $v { $r.run(&body, $v) },
            done => {
                $r.run(-> $ {
                    $last() if $last.defined;
                    $r.whenever-done;
                }, Nil)
            },
            quit => -> $e {
                $r.run(-> $x {
                    if $quit.defined && !($quit($x) === __QuitUnhandled) {
                        $r.whenever-done;
                    } else {
                        $r.fail($x);
                    }
                }, $e)
            },
            tap => -> $t { $r.add-tap($t) });
    }
    Nil
}

# What a QUIT phaser returns when no `when`/`default` in it handled the
# exception (the compiler appends a call of this to the phaser).
class __QuitUnhandled { }
sub __quit-unhandled() { __QuitUnhandled }

# `emit` in a supply block; once the tap is closed (or the block is done)
# it ends the running body instead, as in Rakudo.
sub __emit($r, $v) {
    CX::Done.new.throw if $r.finished;
    if $r.emitter.defined {
        $r.emitter.emit($v);
    } else {
        warn 'Useless use of emit in react';
    }
    Nil
}

sub __done($r) {
    $r.done;
    CX::Done.new.throw;
}

# ---- constants (ADR 0016 D4) --------------------------------------------------------

# `constant @x = ...`: a Positional (List, Array, Range) is kept, anything
# else is `.cache`d (a Seq becomes a List, `5` becomes `(5)`).
sub __const-positional(\v) { v ~~ Positional ?? v !! v.cache }

# `constant %x = ...`: an Associative (Hash, Map, Pair) is kept, anything
# else becomes a Map.
sub __const-associative(\v) { v ~~ Associative ?? v !! v.Map }

# `[<] 1, 2, 3`: chaining operators compare neighbours.
sub __reduce-chain(&op, $list) {
    my @l = $list.list;
    my $i = 0;
    while $i < @l.elems - 1 {
        return False unless op(@l[$i], @l[$i + 1]);
        $i++;
    }
    True
}

# ---- constructors of builtin types ----------------------------------------------------

class Array { method new(**@items) { my @a = @items; @a } }
class List { method new(**@items) { @items.List } }
class Hash { method new(*@items) { my %h = @items; %h } }
class Map { method new(*@items) { @items.Map } }
class Int { method new($v = 0) { $v.Int } }
class Num { method new($v = 0) { $v.Num } }
class Str { method new(:$value = '') { $value.Str } }

# ---- the VM (ADR 0015 D5) ---------------------------------------------------------------

# Rakudo's one GC method: `VM.request-garbage-collection` runs a full
# collection now and returns Nil. MicroRaku's other GC controls are in the
# built-in `GC` module (GC.raku).
class VM {
    method request-garbage-collection() { __gc-collect(); Nil }
}

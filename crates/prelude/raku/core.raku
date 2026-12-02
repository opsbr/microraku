# microraku prelude: builtins written in Raku.
#
# Natives (Rust) hand over to the subs prefixed `__` when they need to call
# user code; Rust never calls Raku directly. Methods declared in
# the `class Any` block here are added to the builtin class (the prelude is
# compiled as a library, where redeclaring a builtin class augments it).

# ---- closure-calling list methods ------------------------------------------------

class Any {
    method map(&f) {
        my @out;
        my $n = &f.count;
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
        my %h;
        for self.list -> $x {
            my $key = f($x);
            %h{$key} = [] unless %h{$key}:exists;
            %h{$key}.push($x);
        }
        %h
    }

    method categorize(&f) {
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
    die "Cannot repeat an infinite number of times (lazy lists are not supported yet)" if $count == Inf;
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
    if $v ~~ Hash {
        my @parts = $v.keys.sort.map(-> $k { __fmt-slow($k => $v{$k}, $mode) });
        return $mode == 0 ?? @parts.join("\n") !! '{' ~ @parts.join(', ') ~ '}';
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
    my @ls = @lists.map(*.list);
    return ().Seq unless @ls.elems;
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

# `1, 2 ... 10`, `1, 2, 4 ... 64`, `1, 1, * + * ... * > 100`.
sub __seq($init, $end, $exclude = False) {
    my @s = $init.list;
    my $gen;
    $gen = @s.pop if @s.elems && @s[@s.elems - 1] ~~ Callable;
    die 'Sequences without an end point need lazy lists, which are not supported yet'
        if $end ~~ Whatever;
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
class Int { method new($v = 0) { $v.Int } }
class Num { method new($v = 0) { $v.Num } }
class Str { method new(:$value = '') { $value.Str } }

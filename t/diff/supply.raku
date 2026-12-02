# Supplies whose behaviour is deterministic on Rakudo: synchronous taps,
# supply blocks, Supplier, combinators (ADR 0009).
my @log;
Supply.from-list(1, 2, 3).tap({ say "tap $_" }, done => { say 'done' });
say 'after tap';

my $s = supply {
    emit 'a';
    say 'between';
    emit 'b';
    done;
    say 'never';
}
$s.tap(-> $v { say "got $v" }, done => { say 'supply done' });
say $s.list;
say supply { emit 1 }.tap(&say).WHAT;
say Supply.from-list(1);

my $supplier = Supplier.new;
my $live = $supplier.Supply;
$supplier.emit(0);
my $t1 = $live.tap({ say "one $_" });
$live.tap({ say "two $_" }, done => { say 'two done' });
$supplier.emit(1);
$t1.close;
$supplier.emit(2);
$supplier.done;
$supplier.emit(3);

say Supply.from-list(1..10).grep(* %% 2).map(* * 10).head(3).list;
say Supply.merge(Supply.from-list(1, 2), Supply.from-list(3, 4)).list;
say Supply.from-list(<x y>).merge(Supply.from-list(<z>)).list;
say (5, 6, 7).Supply.list;
say await Supply.from-list(1, 2, 3).Promise;

my $pulled = 0;
my $endless = supply { loop { $pulled++; emit $pulled } };
say $endless.head(3).list;
say "pulled $pulled";

my $bad = supply { emit 1; die 'oops' };
$bad.tap({ say "bad $_" }, quit => -> $e { say "quit: {$e.message}" });
try { $bad.tap(-> $ { }) };
say "caught: {$!.message}";

my $nested = supply {
    whenever Supply.from-list(1, 2, 3) -> $v {
        emit $v * 100;
        done if $v == 2;
    }
}
say $nested.list;
supply {
    whenever Supply.from-list(1, 2) { @log.push("w$_") }
    @log.push('setup');
}.tap;
say @log.join(' ');
try emit 1;
say $!.message;
try done;
say $!.message;

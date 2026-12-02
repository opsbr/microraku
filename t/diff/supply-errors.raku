# Supplies: an exception in map/grep quits the tap, empty allof/anyof,
# await of a Supply, from-list's single-argument rule, next in whenever.
my $x = Supplier.new;
$x.Supply.map({ die "in map" if $_ == 2; $_ }).tap({ say "xs $_" }, quit => { say "xs quit ", .message });
$x.emit($_) for 1..3;
my $s = Supplier.new;
try {
    react {
        whenever $s.Supply.map({ die "map die" if $_ == 2; $_ }) { say "r $_" }
        $s.emit(1);
        $s.emit(2);
    }
    CATCH { default { say "react caught ", .message } }
}
say await Promise.anyof();
say Promise.allof().status;
say await Supply.from-list(1..3);
Supply.from-list([1, 2], [3]).tap({ say .^name, " ", .elems });
my @arr = 4, 5;
Supply.from-list(@arr).tap({ say .^name, " ", $_ });
react { whenever Supply.from-list(1..4) { next if $_ %% 2; say "v $_" } }

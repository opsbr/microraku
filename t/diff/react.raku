# react/whenever with deterministic sources (ADR 0009). Timer-driven
# whenevers are not deterministic on Rakudo's threads; see t/spec.
react {
    whenever Supply.from-list(1, 2, 3) {
        say $_;
        done if $_ == 2;
        say "after $_";
    }
    say 'setup end';
}
say 'out';

react {
    whenever Supply.from-list(1, 2) -> $v {
        say "a$v";
        LAST { say 'a last' }
    }
    whenever Supply.from-list(3) { say "b$_" }
}

react { whenever (7, 8) { say "list $_" } }
react { whenever Promise.kept(42) { say "kept $_" } }
react { };
say 'empty';

try {
    react { whenever Supply.from-list(1, 2) { die "boom $_" } }
}
say "caught: {$!.message}";

my $bad = supply { emit 1; die 'oops' };
react {
    whenever $bad {
        say "bad $_";
        QUIT { default { say "handled {.message}" } }
    }
}
try {
    react { whenever $bad { QUIT { say "saw {.message}" } } }
}
say "still died: {$!.message}";

my $loop = Supplier.new;
react {
    whenever $loop.Supply -> $v {
        say "got $v";
        $loop.emit($v + 1) if $v < 3;
        say "sent $v";
        done if $v == 3;
    }
    $loop.emit(1);
}

react {
    whenever Supply.from-list(1, 2) -> $a {
        react { whenever Supply.from-list(<x y>) -> $b { say "$a$b" } }
    }
}

my $doubled = supply { whenever Supply.from-list(1..5) { emit $_ * 2 } };
react {
    whenever $doubled.grep(* > 4) { say "d $_" }
}
say 'end';

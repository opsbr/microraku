my $name = 'World';
my @list = <a b c>;
my %h = :a(1), :b(2);
say "Hello, $name!";
say "List: @list[] / first: @list[0] / joined: @list.join('-')";
say "Hash: %h<a> and %h{'b'}";
say "Expr: { 1 + 2 } and method: $name.lc()";
say 'single $name {not} \n';
say q{braces {nested}};
say Q[raw\n];
say "esc: \t\x[41]\c[65]\$\{";
say qq:to/END/;
    Dear $name,
      indented
    END
say «a $name c».elems;
say "email@example.com";
printf("%5.2f\n", 3.14159);

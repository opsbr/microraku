# Generates t/pkg/versions.tsv (raku tools/pkg-versions-table.raku > t/pkg/versions.tsv):
# Rakudo's Version smartmatch and zef's padded
# matcher (Zef::Distribution::DependencySpecification!version-matcher, zef a528911).
sub zef-match(Str $cand, Str $spec) {
  return True if $spec eq '*';
  my $self-version = Version.new($cand); my $spec-version = Version.new($spec);
  my $self-add = $spec-version.parts.elems - $self-version.parts.elems;
  $self-version = Version.new((|$self-version.parts, |(0 xx $self-add), ("+" if $self-version.plus)).join('.')) if $self-add > 0;
  my $spec-add = $self-version.parts.elems - $spec-version.parts.elems;
  $spec-version = Version.new((|$spec-version.parts, |(0 xx $spec-add), ("+" if $spec-version.plus)).join('.')) if $spec-add;
  so $self-version ~~ $spec-version
}
my @c = <0.1 0.9.9 1 1.0 1.0.0 1.0.0.0 1.0.1 1.1 1.1.9 1.2 1.2.0 1.2.1 1.2.3 1.2.5 1.2.5.1 1.3 1.3.0 1.9 1.10 2 2.0 2.0.1 10.0>;
my @s = <* 1 1+ 1.* 1.*+ 1.0 1.0+ 1.0.0+ 1.2 1.2+ 1.2.0 1.2.0+ 1.2.* 1.2.*+ 1.2.3 1.2.3+ 1.*.3 1.10+ 2+ 2.0 0+>;
say "# candidate\tspec\trakudo\tzef";
say "# Generated on 2026-12-03 with Rakudo {$*RAKU.compiler.version}: Version.new(c) ~~ Version.new(s),";
say "# and zef a528911's padded matcher (DependencySpecification!version-matcher).";
for @s -> $s { for @c -> $c {
  say "$c\t$s\t{so Version.new($c) ~~ Version.new($s)}\t{zef-match($c,$s)}";
} }
say "# cmp: a\tb\tOrder";
my @o = <0.1 0.9.9 1 1.0 1.0.0 1.0.1 1.1 1.2 1.2.0 1.2.1 1.9 1.10 2 2.0 10.0>;
for @o X @o -> ($a, $b) { say "cmp\t$a\t$b\t{Version.new($a) cmp Version.new($b)}" }

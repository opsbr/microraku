# A module whose mainline dies (t/repl/modules.txt): a REPL forgets it,
# and the next `use` loads it again.
unit module DiesOnLoad;
say "loading DiesOnLoad";
die "boom in the mainline";
sub ready is export { "ready" }

# The later import of a name wins, for the whole block (statements before
# the `use` included, and subs of the block).
use lib 't/diff/lib';
say sack();
use DiffSackA;
say sack();
use DiffSackB;
say sack();
sub g { sack() }
say g();
{
    say sack();
    use DiffSackA;
    say sack();
}
say sack();

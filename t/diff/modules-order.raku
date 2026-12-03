# Module mainlines run once each, depth first in post-order of first use,
# before the program's first statement: Log, Base, Left, Right, then main.
use lib 't/diff/lib';
say 'main';
use DiffOrder::Left;
use DiffOrder::Right;
use DiffOrder::Left;
say left();
say right();

# Module mainlines run once each, depth first in post-order of first use,
# before the program's first statement (ADR 0013); `need` loads without
# importing; qualified names are visible where their module was loaded.
use Test;
plan 9;

is seen(), 'Log Base Left Right', 'mainlines ran in depth-first post-order';
is left(), 'base-left', 'a module uses its own dependency';

use Order::Log;
use Order::Left;
need Order::Right;
use Order::Left;          # loaded once

is @Order::Log::seen.elems, 4, 'every mainline ran once';
{
    need Order::Base;
    is Order::Base::base(), 'base', 'need makes our names reachable qualified';
}
{
    import Order::Log;
    is seen().words.elems, 4, 'import of a loaded module in an inner block';
}
use Plain;
is plain(), 'plain', 'a module file without a package declarator';
is PLAIN-VALUE, 7, 'its exported constants';
use Multi;
try { die Multi::Error.new };
is $!.message, 'multi error', 'several packages in one module file';
use Unit;
is make-unit(4).twice, 8, 'unit class: the class is the module';

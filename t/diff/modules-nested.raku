# Packages nested in a module and in the program: `our` symbols are visible
# from hoisted subs (compiled before the package's statement), fully
# qualified or relative to the enclosing package. (The subs of a nested
# package are installed when its statement runs: PROFILE.md, Simplified.)
use lib 't/diff/lib';
use DiffNested;
say third();
say early();
sub h { Outer::f() + Outer::Inner::g() }
module Outer {
    our sub f { 1 }
    module Inner { our sub g { 2 } }
    say Inner::g();
    sub inner-call { Inner::g() * 10 }
    say inner-call();
}
say h();
say Outer::Inner::g();

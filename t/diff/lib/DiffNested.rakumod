# Packages nested in a module file: their `our` symbols are reachable from
# any sub of the file, fully qualified or relative to the module.
unit module DiffNested;

sub early is export { Sub::s() ~ ' ' ~ DiffNested::Sub::Deeper::d() }

module Sub {
    our $v = 'v';
    our sub s { 's' }
    class K { method m { 'K.m' } }
    module Deeper { our sub d { 'd' ~ Sub::s() } }
}

sub third is export {
    join ' ', DiffNested::Sub::s(), Sub::s(), $DiffNested::Sub::v,
        DiffNested::Sub::K.m, Sub::K.m, Sub::Deeper::d()
}
